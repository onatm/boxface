//! Serving routers on Unix sockets and TCP, with TLS from certificate files.

use std::future::Future;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto;
use hyper_util::service::TowerToHyperService;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, UnixListener};
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt;

use super::ListenerIdentity;
use crate::{Identity, Peer};

/// Where the API listens, and the identity that says who calls through it: each listener has
/// one, so a request is judged only by the identity of the listener it came on.
#[derive(Debug)]
pub struct Listener {
    transport: Transport,
    identity: ListenerIdentity,
}

impl Listener {
    /// Requests on `transport` are judged by `identity`.
    pub fn new(transport: Transport, identity: impl Identity + 'static) -> Self {
        Self {
            transport,
            identity: ListenerIdentity(Arc::new(identity)),
        }
    }
}

/// How the API is reached. Making a socket, and setting who may open it, are the caller's.
#[derive(Debug)]
#[non_exhaustive]
pub enum Transport {
    /// A Unix socket: each request carries the caller's user id ([`Peer::Unix`]).
    Unix(UnixListener),
    /// Plain HTTP over TCP: for loopback, or behind a proxy that serves TLS.
    Tcp(TcpListener),
    /// TLS over TCP.
    Tls(TcpListener, Tls),
}

/// A certificate and its key, for [`Transport::Tls`].
#[derive(Clone)]
pub struct Tls {
    acceptor: TlsAcceptor,
}

impl std::fmt::Debug for Tls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tls").finish_non_exhaustive()
    }
}

impl Tls {
    /// The certificate chain in `certificate` and the private key in `key`, both PEM. Offers
    /// HTTP/2 and HTTP/1.1.
    pub fn from_files(certificate: &Path, key: &Path) -> Result<Self, TlsError> {
        let chain = CertificateDer::pem_file_iter(certificate)
            .and_then(|certificates| certificates.collect::<Result<Vec<_>, _>>())
            .map_err(|e| TlsError::Read {
                path: certificate.display().to_string(),
                message: e.to_string(),
            })?;
        let key = PrivateKeyDer::from_pem_file(key).map_err(|e| TlsError::Read {
            path: key.display().to_string(),
            message: e.to_string(),
        })?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| TlsError::Config(e.to_string()))?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .map_err(|e| TlsError::Config(e.to_string()))?;
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Self {
            acceptor: TlsAcceptor::from(Arc::new(config)),
        })
    }
}

/// A certificate or key that couldn't be used.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TlsError {
    /// A file couldn't be read as PEM.
    #[error("{path}: {message}")]
    Read {
        /// The file.
        path: String,
        /// Why.
        message: String,
    },
    /// The certificate and key don't make a TLS configuration.
    #[error("the TLS configuration: {0}")]
    Config(String),
}

/// A server that stopped because a listener failed.
#[derive(Debug, thiserror::Error)]
#[error("accepting a connection: {0}")]
pub struct ServeError(#[from] io::Error);

/// Serves `app` on every listener until `shutdown` completes. Each request carries the
/// [`Peer`] it came from and its listener's [`ListenerIdentity`], which the routes ask who
/// called.
///
/// `header_timeout` is how long a client may take to send a request's headers, a TLS handshake
/// included, before its connection is closed.
///
/// Shutting down doesn't wait for requests in flight, which a long stream of events would hold
/// up: they are dropped, and a client sends them again. A listener that fails to accept a
/// connection, for any reason but a connection the client gave up on, stops the server.
pub async fn serve(
    app: Router,
    listeners: Vec<Listener>,
    header_timeout: Duration,
    shutdown: impl Future<Output = ()>,
) -> Result<(), ServeError> {
    let mut accepting = JoinSet::new();
    for listener in listeners {
        accepting.spawn(accept(listener, app.clone(), header_timeout));
    }
    tokio::select! {
        () = shutdown => Ok(()),
        Some(stopped) = accepting.join_next() => match stopped {
            Ok(result) => result,
            Err(e) => Err(ServeError(io::Error::other(e))),
        },
        else => Ok(()),
    }
    // Dropping `accepting` stops every listener, and their connections with them.
}

/// Accepts connections until the listener fails; dropping this drops its connections.
async fn accept(
    listener: Listener,
    app: Router,
    header_timeout: Duration,
) -> Result<(), ServeError> {
    let Listener {
        transport,
        identity,
    } = listener;
    let mut connections = JoinSet::new();
    loop {
        // Reap finished connections, so the set holds only live ones.
        while connections.try_join_next().is_some() {}
        match &transport {
            Transport::Unix(listener) => {
                let Some((stream, _)) = accepted(listener.accept().await)? else {
                    continue;
                };
                let Ok(credentials) = stream.peer_cred() else {
                    continue;
                };
                let peer = Peer::Unix {
                    uid: credentials.uid(),
                };
                connections.spawn(connection(
                    stream,
                    peer,
                    identity.clone(),
                    app.clone(),
                    header_timeout,
                ));
            }
            Transport::Tcp(listener) => {
                let Some((stream, address)) = accepted(listener.accept().await)? else {
                    continue;
                };
                let peer = Peer::Tcp { address };
                connections.spawn(connection(
                    stream,
                    peer,
                    identity.clone(),
                    app.clone(),
                    header_timeout,
                ));
            }
            Transport::Tls(listener, tls) => {
                let Some((stream, address)) = accepted(listener.accept().await)? else {
                    continue;
                };
                let peer = Peer::Tcp { address };
                let (acceptor, app, identity) =
                    (tls.acceptor.clone(), app.clone(), identity.clone());
                connections.spawn(async move {
                    let handshake = tokio::time::timeout(header_timeout, acceptor.accept(stream));
                    if let Ok(Ok(stream)) = handshake.await {
                        connection(stream, peer, identity, app, header_timeout).await;
                    }
                });
            }
        }
    }
}

/// An accepted connection; `None` for one the client gave up on before it was accepted, which
/// is no error; or the error that stops the listener.
fn accepted<T>(accepted: io::Result<T>) -> Result<Option<T>, ServeError> {
    match accepted {
        Ok(connection) => Ok(Some(connection)),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(ServeError(e)),
    }
}

/// Serves one connection, with `peer` and `identity` in each request's extensions.
async fn connection<S>(
    stream: S,
    peer: Peer,
    identity: ListenerIdentity,
    app: Router,
    header_timeout: Duration,
) where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let service = app.map_request(move |mut request: axum::http::Request<Incoming>| {
        request.extensions_mut().insert(peer);
        request.extensions_mut().insert(identity.clone());
        request
    });
    let mut builder = auto::Builder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(header_timeout);
    let served = builder
        .serve_connection_with_upgrades(TokioIo::new(stream), TowerToHyperService::new(service))
        .await;
    if let Err(error) = served {
        tracing::debug!(%error, ?peer, "a connection ended with an error");
    }
}

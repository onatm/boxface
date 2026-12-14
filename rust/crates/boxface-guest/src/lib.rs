//! Boxface's guest agent: the program in each VM that the host asks to run commands, read
//! and write files, and relay ports. It serves the
//! [guest protocol](https://github.com/onatm/boxface/blob/main/rust/docs/guest-protocol.md)'s
//! gRPC services, defined in [`boxface_proto`].
//!
//! The guest agent runs as the guest user, so everything a call runs or touches is that
//! user's. It serves whatever stream of connections it is given: vsock in a VM, a Unix socket
//! in tests or on a machine of your own.
//!
//! | Item | What it is |
//! | --- | --- |
//! | [`Guest`] | The services, as the user the process runs as; [`Guest::serve`] serves them |
//! | [`Config`] | `guest.toml`: the vsock port the binary serves on |
//! | `vsock` | On Linux: the connections from the host |
//!
//! Serving on a Unix socket:
//!
//! ```no_run
//! use boxface_guest::Guest;
//! use tokio_stream::wrappers::UnixListenerStream;
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let listener = tokio::net::UnixListener::bind("/tmp/guest.sock")?;
//! Guest::new()?.serve(UnixListenerStream::new(listener)).await?;
//! # Ok(())
//! # }
//! ```

mod background;
mod config;
mod credentials;
mod files;
mod ports;
mod process;
mod status;
mod terminals;
#[cfg(target_os = "linux")]
pub mod vsock;

use std::path::PathBuf;

use boxface_proto::v1::{
    self, agent_server, credentials_server, files_server, ports_server, process_server,
    terminals_server,
};
use boxface_proto::{MAX_MESSAGE, REVISION};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_stream::Stream;
use tonic::transport::Server;
use tonic::transport::server::Connected;
use tonic::{Request, Response, Status};

pub use config::{Config, ConfigError};
pub use credentials::{RunError, Shims, run};

/// The guest agent's services, run as the user this process runs as.
#[derive(Debug, Clone)]
pub struct Guest {
    user: String,
    home: PathBuf,
    shims: Option<Shims>,
}

/// Why the guest agent couldn't start or stopped serving.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The user this process runs as couldn't be looked up.
    #[error("who am I: {0}")]
    User(String),
    /// The shims' socket couldn't be served.
    #[error("shims: {0}")]
    Shims(std::io::Error),
    /// Serving failed.
    #[error(transparent)]
    Serve(#[from] tonic::transport::Error),
}

impl Guest {
    /// The services, as the user this process runs as, with that user's home as the default
    /// working directory.
    pub fn new() -> Result<Self, Error> {
        let uid = nix::unistd::geteuid();
        let user = nix::unistd::User::from_uid(uid)
            .map_err(|e| Error::User(e.to_string()))?
            .ok_or_else(|| Error::User(format!("uid {uid} has no entry")))?;
        Ok(Self {
            user: user.name,
            home: user.dir,
            shims: None,
        })
    }

    /// Keeps shims for the commands credentials are delivered for, so a terminal's shell
    /// gives each its variables. Without them, credentials reach the programs the guest
    /// agent starts, but not what those programs start.
    pub fn shims(mut self, shims: Shims) -> Self {
        self.shims = Some(shims);
        self
    }

    /// Serves the guest protocol on each connection `incoming` yields, until it ends.
    pub async fn serve<I, IO, IE>(self, incoming: I) -> Result<(), Error>
    where
        I: Stream<Item = Result<IO, IE>>,
        IO: AsyncRead + AsyncWrite + Connected + Unpin + Send + 'static,
        IO::ConnectInfo: Clone + Send + Sync + 'static,
        IE: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let credentials = credentials::Credentials::new(self.shims.clone());
        let lookups = credentials.listen().map_err(Error::Shims)?;
        let terminals = terminals::Terminals::new(self.home.clone(), credentials.clone());
        let process = process::Process {
            home: self.home.clone(),
            background: background::Background::default(),
            credentials: credentials.clone(),
        };
        let served = Server::builder()
            .add_service(
                agent_server::AgentServer::new(self)
                    .max_decoding_message_size(MAX_MESSAGE)
                    .max_encoding_message_size(MAX_MESSAGE),
            )
            .add_service(
                process_server::ProcessServer::new(process)
                    .max_decoding_message_size(MAX_MESSAGE)
                    .max_encoding_message_size(MAX_MESSAGE),
            )
            .add_service(
                files_server::FilesServer::new(files::Files)
                    .max_decoding_message_size(MAX_MESSAGE)
                    .max_encoding_message_size(MAX_MESSAGE),
            )
            .add_service(
                ports_server::PortsServer::new(ports::Ports)
                    .max_decoding_message_size(MAX_MESSAGE)
                    .max_encoding_message_size(MAX_MESSAGE),
            )
            .add_service(
                terminals_server::TerminalsServer::new(terminals)
                    .max_decoding_message_size(MAX_MESSAGE)
                    .max_encoding_message_size(MAX_MESSAGE),
            )
            .add_service(
                credentials_server::CredentialsServer::new(credentials)
                    .max_decoding_message_size(MAX_MESSAGE)
                    .max_encoding_message_size(MAX_MESSAGE),
            )
            .serve_with_incoming(incoming)
            .await;
        if let Some(lookups) = lookups {
            lookups.abort();
        }
        served?;
        Ok(())
    }
}

#[tonic::async_trait]
impl agent_server::Agent for Guest {
    async fn info(
        &self,
        _: Request<v1::InfoRequest>,
    ) -> Result<Response<v1::InfoResponse>, Status> {
        Ok(Response::new(v1::InfoResponse {
            agent: env!("CARGO_PKG_VERSION").to_owned(),
            revision: REVISION,
            user: self.user.clone(),
            home: self.home.to_string_lossy().into_owned(),
        }))
    }
}

//! Connections to a guest agent: through a Firecracker VM's vsock socket, or a Unix socket
//! the guest agent serves on directly.
//!
//! Each returns a [`Channel`] for [`Guest::new`](crate::Guest::new). The channel opens its
//! connection again when it breaks, and pings it when idle so a dead guest is noticed.

use std::path::{Path, PathBuf};
use std::time::Duration;

use hyper_util::rt::TokioIo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tonic::transport::{Channel, Endpoint};

use crate::Error;

/// How a channel connects and keeps its connection. Every value is stated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// How long opening the connection may take.
    pub connect_timeout: Duration,
    /// How often an idle connection is pinged.
    pub keepalive: Duration,
}

/// A channel to the guest agent of a Firecracker VM: through the VM's vsock Unix socket
/// (`uds_path` in Firecracker's configuration), to the guest agent's vsock `port`.
pub async fn firecracker(uds: &Path, port: u32, options: &Options) -> Result<Channel, Error> {
    let uds = uds.to_owned();
    channel(options, move || {
        let uds = uds.clone();
        async move { handshake(UnixStream::connect(&uds).await?, port).await }
    })
    .await
}

/// A channel to a guest agent serving on the Unix socket at `path`.
pub async fn unix(path: &Path, options: &Options) -> Result<Channel, Error> {
    let path: PathBuf = path.to_owned();
    channel(options, move || {
        let path = path.clone();
        async move { UnixStream::connect(&path).await }
    })
    .await
}

async fn channel<F, Fut>(options: &Options, connect: F) -> Result<Channel, Error>
where
    F: Fn() -> Fut + Send + Clone + 'static,
    Fut: Future<Output = std::io::Result<UnixStream>> + Send + 'static,
{
    // The URI names no address: every connection goes through `connect`.
    let channel = Endpoint::from_static("http://guest")
        .connect_timeout(options.connect_timeout)
        .http2_keep_alive_interval(options.keepalive)
        .keep_alive_timeout(options.keepalive)
        .keep_alive_while_idle(true)
        .connect_with_connector(tower::service_fn(move |_| {
            let connect = connect.clone();
            async move { connect().await.map(TokioIo::new) }
        }))
        .await?;
    Ok(channel)
}

/// Firecracker's handshake: `CONNECT <port>\n`, answered by `OK <host port>\n`. The answer is
/// read a byte at a time, since the guest's HTTP/2 data may follow it at once.
async fn handshake(mut stream: UnixStream, port: u32) -> std::io::Result<UnixStream> {
    stream
        .write_all(format!("CONNECT {port}\n").as_bytes())
        .await?;
    let mut line = Vec::new();
    loop {
        let byte = stream.read_u8().await?;
        if byte == b'\n' {
            break;
        }
        line.push(byte);
        if line.len() > 32 {
            break;
        }
    }
    if line.starts_with(b"OK ") {
        Ok(stream)
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            format!(
                "vsock port {port}: Firecracker answered {:?}",
                String::from_utf8_lossy(&line)
            ),
        ))
    }
}

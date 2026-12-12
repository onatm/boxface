//! vsock, on Linux: connections from the host, and the ready signal.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_vsock::{VMADDR_CID_ANY, VMADDR_CID_HOST, VsockAddr, VsockListener, VsockStream};
use tonic::transport::server::Connected;

/// A connection from the host.
#[derive(Debug)]
pub struct Connection(VsockStream);

/// The connections from the host on vsock `port`. A connection from anywhere else, such as
/// a process in the guest over vsock loopback, is closed at once.
pub fn incoming(port: u32) -> io::Result<ReceiverStream<io::Result<Connection>>> {
    let listener = VsockListener::bind(VsockAddr::new(VMADDR_CID_ANY, port))?;
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        loop {
            let connection = match listener.accept().await {
                Ok((stream, peer)) if peer.cid() == VMADDR_CID_HOST => Ok(Connection(stream)),
                Ok((_, peer)) => {
                    tracing::warn!(cid = peer.cid(), "closed a connection not from the host");
                    continue;
                }
                Err(e) => Err(e),
            };
            if tx.send(connection).await.is_err() {
                return;
            }
        }
    });
    Ok(ReceiverStream::new(rx))
}

/// Tells the host on vsock `port` that the guest agent serves: writes `ready\n`, waiting
/// `retry` between attempts until the host takes it.
pub async fn announce_ready(port: u32, retry: Duration) {
    loop {
        match send_ready(port).await {
            Ok(()) => return,
            Err(e) => {
                tracing::debug!(error = %e, "ready signal not delivered; retrying");
                tokio::time::sleep(retry).await;
            }
        }
    }
}

async fn send_ready(port: u32) -> io::Result<()> {
    let mut stream = VsockStream::connect(VsockAddr::new(VMADDR_CID_HOST, port)).await?;
    stream.write_all(b"ready\n").await?;
    AsyncWriteExt::shutdown(&mut stream).await
}

impl Connected for Connection {
    type ConnectInfo = ();

    fn connect_info(&self) -> Self::ConnectInfo {}
}

impl AsyncRead for Connection {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

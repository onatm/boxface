//! TCP ports in the guest: forwarded connections, and what listens.

use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use boxface_proto::v1::{self, forward_input, forward_output};
use boxface_proto::{MAX_CHUNK, Port};
use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::io::StreamReader;
use tokio_util::sync::PollSender;

use crate::Error;

/// A TCP connection to a port in the guest, from [`Guest::forward`](crate::Guest::forward).
/// It reads and writes as a socket does, so `tokio::io::copy_bidirectional` relays it to a
/// connection on the host. Shutting down its write side ends the guest side's input; dropping
/// it closes the connection.
pub struct Forwarded {
    reader: Pin<Box<dyn AsyncRead + Send>>,
    writer: PollSender<Vec<u8>>,
}

impl std::fmt::Debug for Forwarded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Forwarded").finish_non_exhaustive()
    }
}

/// A port something listens on in the guest, from
/// [`Guest::listening`](crate::Guest::listening).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListeningPort {
    /// The port.
    pub port: Port,
    /// The address it listens on, such as `0.0.0.0` or `127.0.0.1`.
    pub address: IpAddr,
    /// The process listening, when it is the guest user's.
    pub pid: Option<u32>,
    /// That process's program name.
    pub program: Option<String>,
}

impl TryFrom<v1::ListeningPort> for ListeningPort {
    type Error = Error;

    fn try_from(port: v1::ListeningPort) -> Result<Self, Self::Error> {
        Ok(Self {
            port: Port::try_from(port.port).map_err(|e| Error::protocol(e.to_string()))?,
            address: port
                .address
                .parse()
                .map_err(|_| Error::protocol(format!("{}: not an address", port.address)))?,
            pid: port.pid,
            program: port.program,
        })
    }
}

pub(crate) async fn forward(
    client: &mut v1::ports_client::PortsClient<tonic::transport::Channel>,
    port: Port,
) -> Result<Forwarded, Error> {
    let (sender, receiver) = mpsc::channel::<Vec<u8>>(16);
    let first = v1::ForwardInput {
        input: Some(forward_input::Input::Port(port.into())),
    };
    let inputs = tokio_stream::once(first).chain(ReceiverStream::new(receiver).map(|data| {
        v1::ForwardInput {
            input: Some(forward_input::Input::Data(data)),
        }
    }));
    let mut outputs = client.forward(inputs).await?.into_inner();
    match outputs.message().await?.and_then(|o| o.output) {
        Some(forward_output::Output::Connected(_)) => {}
        _ => return Err(Error::protocol("expected connected")),
    }
    let bytes = outputs.map(|output| match output {
        Ok(v1::ForwardOutput {
            output: Some(forward_output::Output::Data(data)),
        }) => Ok(Bytes::from(data)),
        Ok(_) => Err(io::Error::other(Error::protocol("expected data"))),
        Err(status) => Err(io::Error::other(Error::from(status))),
    });
    Ok(Forwarded {
        reader: Box::pin(StreamReader::new(bytes)),
        writer: PollSender::new(sender),
    })
}

fn closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "the forwarded connection has ended",
    )
}

impl AsyncRead for Forwarded {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.reader.as_mut().poll_read(cx, buf)
    }
}

impl AsyncWrite for Forwarded {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        ready!(self.writer.poll_reserve(cx)).map_err(|_| closed())?;
        let n = buf.len().min(MAX_CHUNK);
        self.writer
            .send_item(buf[..n].to_vec())
            .map_err(|_| closed())?;
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.writer.close();
        Poll::Ready(Ok(()))
    }
}

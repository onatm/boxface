//! Terminals and ports in an environment's guest, over WebSockets.

use boxface_api::wire::{Attachment, TerminalOpen, TerminalReply, TerminalRequest, TerminalSize};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{
    CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use reqwest::{RequestBuilder, StatusCode};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role};

use crate::{ClientError, failure};

type Socket = WebSocketStream<reqwest::Upgraded>;

/// Upgrades `request` to a WebSocket. An error answer is the API's error, as for any request.
pub(crate) async fn upgrade(request: RequestBuilder) -> Result<Socket, ClientError> {
    let key = generate_key();
    let response = request
        .header(CONNECTION, "upgrade")
        .header(UPGRADE, "websocket")
        .header(SEC_WEBSOCKET_VERSION, "13")
        .header(SEC_WEBSOCKET_KEY, &key)
        .send()
        .await
        .map_err(ClientError::Transport)?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(failure(response).await);
    }
    let accepted = response
        .headers()
        .get(SEC_WEBSOCKET_ACCEPT)
        .is_some_and(|accept| accept.as_bytes() == derive_accept_key(key.as_bytes()).as_bytes());
    if !accepted {
        return Err(ClientError::Decode(
            "the server's WebSocket handshake didn't answer this client's key".into(),
        ));
    }
    let upgraded = response.upgrade().await.map_err(ClientError::Transport)?;
    Ok(WebSocketStream::from_raw_socket(upgraded, Role::Client, None).await)
}

fn broken(error: impl std::fmt::Display) -> ClientError {
    ClientError::Closed {
        code: 1006,
        reason: error.to_string(),
    }
}

fn closed(frame: Option<CloseFrame>) -> ClientError {
    match frame {
        Some(frame) => ClientError::Closed {
            code: frame.code.into(),
            reason: frame.reason.to_string(),
        },
        None => ClientError::Closed {
            code: 1005,
            reason: "closed with no reason".into(),
        },
    }
}

fn request_text(request: &TerminalRequest) -> Result<Message, ClientError> {
    let text = serde_json::to_string(request).map_err(|e| ClientError::Decode(e.to_string()))?;
    Ok(Message::Text(text.into()))
}

/// What an attached [`Terminal`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalEvent {
    /// Bytes its program wrote. The first are what the terminal kept from before.
    Output(Vec<u8>),
    /// Its program exited, or the terminal was closed, with this code: `128 + n` when signal
    /// `n` ended it. Nothing follows.
    Exited(i32),
}

/// A terminal attached to by [`ApiClient::attach`](crate::ApiClient::attach). Dropping it
/// detaches; the terminal runs on. [`split`](Self::split) it to type and read at once.
#[derive(Debug)]
pub struct Terminal {
    attachment: Attachment,
    pid: u32,
    input: TerminalInput,
    output: TerminalOutput,
}

impl Terminal {
    pub(crate) async fn attach(
        mut socket: Socket,
        size: TerminalSize,
        open: Option<TerminalOpen>,
    ) -> Result<Self, ClientError> {
        socket
            .send(request_text(&TerminalRequest::Attach { size, open })?)
            .await
            .map_err(broken)?;
        let (sink, stream) = socket.split();
        let mut output = TerminalOutput {
            stream,
            exited: None,
        };
        let (attachment, pid) = match output.message().await? {
            Some(Message::Text(text)) => match serde_json::from_str(&text) {
                Ok(TerminalReply::Attached { attachment, pid }) => (attachment, pid),
                _ => return Err(ClientError::Decode(format!("expected attached: {text}"))),
            },
            Some(Message::Close(frame)) => return Err(closed(frame)),
            Some(other) => return Err(ClientError::Decode(format!("expected attached: {other}"))),
            None => return Err(broken("closed before attaching")),
        };
        Ok(Self {
            attachment,
            pid,
            input: TerminalInput { sink },
            output,
        })
    }

    /// Whether this attach opened it.
    pub fn attachment(&self) -> Attachment {
        self.attachment
    }

    /// Its program's process id in the guest.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Types into it. The window takes this client's size.
    pub async fn stdin(&mut self, bytes: &[u8]) -> Result<(), ClientError> {
        self.input.stdin(bytes).await
    }

    /// This client's window changed. The window takes its size.
    pub async fn resize(&mut self, size: TerminalSize) -> Result<(), ClientError> {
        self.input.resize(size).await
    }

    /// What it did next; `None` after [`TerminalEvent::Exited`].
    pub async fn next(&mut self) -> Result<Option<TerminalEvent>, ClientError> {
        self.output.next().await
    }

    /// Its input and its output, to type in one task while another reads.
    pub fn split(self) -> (TerminalInput, TerminalOutput) {
        (self.input, self.output)
    }
}

/// What is typed into a [`Terminal`], and its window.
#[derive(Debug)]
pub struct TerminalInput {
    sink: SplitSink<Socket, Message>,
}

impl TerminalInput {
    /// Types into the terminal. The window takes this client's size.
    pub async fn stdin(&mut self, bytes: &[u8]) -> Result<(), ClientError> {
        self.sink
            .send(Message::Binary(bytes.to_vec().into()))
            .await
            .map_err(broken)
    }

    /// This client's window changed. The window takes its size.
    pub async fn resize(&mut self, size: TerminalSize) -> Result<(), ClientError> {
        self.sink
            .send(request_text(&TerminalRequest::Resize { size })?)
            .await
            .map_err(broken)
    }

    /// Detaches, closing the WebSocket; the terminal runs on.
    pub async fn detach(mut self) -> Result<(), ClientError> {
        self.sink.close().await.map_err(broken)
    }
}

/// What a [`Terminal`]'s program writes.
#[derive(Debug)]
pub struct TerminalOutput {
    stream: SplitStream<Socket>,
    exited: Option<i32>,
}

impl TerminalOutput {
    /// The next data or close message, past pings.
    async fn message(&mut self) -> Result<Option<Message>, ClientError> {
        loop {
            match self.stream.next().await {
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                Some(Ok(message)) => return Ok(Some(message)),
                Some(Err(e)) => return Err(broken(e)),
                None => return Ok(None),
            }
        }
    }

    /// What the program did next; `None` after [`TerminalEvent::Exited`].
    /// [`ClientError::Closed`] with [`close::DETACHED`](boxface_api::wire::close::DETACHED)
    /// when the guest agent detached this client, which read too slowly; it may attach again.
    pub async fn next(&mut self) -> Result<Option<TerminalEvent>, ClientError> {
        match self.message().await? {
            Some(Message::Binary(bytes)) => Ok(Some(TerminalEvent::Output(bytes.to_vec()))),
            Some(Message::Text(text)) => match serde_json::from_str(&text) {
                Ok(TerminalReply::Exited { code }) => {
                    self.exited = Some(code);
                    Ok(Some(TerminalEvent::Exited(code)))
                }
                _ => Err(ClientError::Decode(format!("expected exited: {text}"))),
            },
            Some(Message::Close(frame)) => match (self.exited, frame) {
                (Some(_), _) => Ok(None),
                (None, frame) => Err(closed(frame)),
            },
            Some(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) | None => {
                match self.exited {
                    Some(_) => Ok(None),
                    None => Err(broken("closed without a close message")),
                }
            }
        }
    }
}

/// A connection to a port on an environment's guest, from
/// [`ApiClient::port`](crate::ApiClient::port).
#[derive(Debug)]
pub struct PortStream {
    socket: Socket,
}

impl PortStream {
    pub(crate) fn new(socket: Socket) -> Self {
        Self { socket }
    }

    /// Relays a local connection, such as one accepted on a local port with the same number,
    /// or stdin and stdout, until either side closes: how a forward relays each connection.
    /// What arrives is flushed to `local` as it comes.
    pub async fn relay<L: AsyncRead + AsyncWrite + Unpin>(
        self,
        mut local: L,
    ) -> Result<(), ClientError> {
        let (mut sink, mut stream) = self.socket.split();
        let mut chunk = vec![0; 64 * 1024];
        loop {
            tokio::select! {
                read = local.read(&mut chunk) => match read {
                    Ok(0) | Err(_) => {
                        let _ = sink.close().await;
                        return Ok(());
                    }
                    Ok(n) => sink
                        .send(Message::Binary(chunk[..n].to_vec().into()))
                        .await
                        .map_err(broken)?,
                },
                message = stream.next() => match message {
                    Some(Ok(Message::Binary(bytes))) => {
                        // Flushed at once: a buffered writer, such as stdout, would otherwise
                        // hold what doesn't end a line.
                        let written = async {
                            local.write_all(&bytes).await?;
                            local.flush().await
                        };
                        if written.await.is_err() {
                            let _ = sink.close().await;
                            return Ok(());
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                    Some(Ok(Message::Close(Some(frame))))
                        if u16::from(frame.code) >= 4000 =>
                    {
                        return Err(closed(Some(frame)));
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        let _ = local.shutdown().await;
                        return Ok(());
                    }
                    Some(Ok(Message::Text(text))) => {
                        return Err(ClientError::Decode(format!("a port sent text: {text}")));
                    }
                    Some(Err(e)) => return Err(broken(e)),
                },
            }
        }
    }
}

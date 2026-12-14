//! Terminals and ports in an environment's guest, over WebSockets.

use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use boxface_client::{Attach, ErrorKind, Guest, TerminalEvent, TerminalProgram, TtySize};
use boxface_core::{Boxface, EnvironmentId, ObservedState};
use boxface_proto::{Argv, GuestPath, Port, Scrollback, TerminalName, Variable};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::Failure;
use crate::Caller;
use crate::wire::{
    ApiError, Attachment, ErrorCode, ListeningPortView, TerminalReply, TerminalRequest,
    TerminalSize, TerminalView, close,
};

/// Reaches the guest agent of an environment's running VM. The app gives one to
/// [`guests`](crate::guests): Boxface's server asks the worker where the guest is, a test
/// gives a guest agent of its own.
#[async_trait]
pub trait Guests: Send + Sync + 'static {
    /// The guest agent of `environment`'s VM, which is running.
    async fn guest(&self, environment: EnvironmentId) -> Result<Guest, GuestError>;

    /// One connection to that guest agent, speaking the guest protocol, which the API relays
    /// to a client of its own: [`connect::vsock`](boxface_client::connect::vsock) for a VM.
    async fn connection(&self, environment: EnvironmentId) -> Result<GuestConnection, GuestError>;
}

/// A connection to a guest agent, as [`Guests::connection`] opens it.
pub type GuestConnection = Box<dyn GuestStream>;

/// What a [`GuestConnection`] is: bytes both ways.
pub trait GuestStream: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> GuestStream for T {}

/// Why a guest agent couldn't be reached.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct GuestError(pub String);

#[derive(Clone)]
struct Reach {
    boxface: Boxface,
    guests: Arc<dyn Guests>,
}

pub(super) fn router(boxface: Boxface, guests: Arc<dyn Guests>) -> Router {
    Router::new()
        .route("/v1/environments/{id}/terminals", get(terminals))
        .route(
            "/v1/environments/{id}/terminals/{name}",
            get(attach).delete(close_terminal),
        )
        .route("/v1/environments/{id}/agent", get(agent))
        .route("/v1/environments/{id}/ports", get(listening))
        .route("/v1/environments/{id}/ports/{port}", get(port))
        .with_state(Reach { boxface, guests })
}

fn invalid(message: impl Into<String>) -> Failure {
    Failure(ApiError::new(ErrorCode::InvalidRequest, message))
}

fn guest_failed(message: impl std::fmt::Display) -> Failure {
    Failure(ApiError::new(ErrorCode::GuestFailed, message.to_string()))
}

/// An environment the caller may use, whose VM runs.
async fn running(reach: &Reach, caller: &Caller, raw: &str) -> Result<EnvironmentId, Failure> {
    let id: EnvironmentId = raw
        .parse()
        .map_err(|_| invalid(format!("{raw:?} isn't an environment id")))?;
    let accessible = reach.boxface.environment(&caller.principal, id).await?;
    if accessible.environment.observed != ObservedState::Running {
        return Err(Failure(ApiError::new(
            ErrorCode::EnvironmentNotRunning,
            format!("environment {id} isn't running"),
        )));
    }
    Ok(id)
}

/// The guest of an environment the caller may use, whose VM runs.
async fn reach(state: &Reach, caller: &Caller, raw: &str) -> Result<Guest, Failure> {
    let id = running(state, caller, raw).await?;
    state.guests.guest(id).await.map_err(guest_failed)
}

/// A tunnel to the guest agent: the guest protocol's bytes both ways, as binary messages, for
/// a client of the guest agent's own.
async fn agent(
    State(state): State<Reach>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Failure> {
    let id = running(&state, &caller, &raw).await?;
    let connection = state.guests.connection(id).await.map_err(guest_failed)?;
    Ok(upgrade
        .on_upgrade(move |socket| relay(socket, connection))
        .into_response())
}

fn terminal_name(raw: String) -> Result<TerminalName, Failure> {
    TerminalName::try_from(raw).map_err(|e| invalid(e.to_string()))
}

async fn terminals(
    State(state): State<Reach>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> Result<Json<Vec<TerminalView>>, Failure> {
    let guest = reach(&state, &caller, &raw).await?;
    let terminals = guest.terminals().await.map_err(guest_failed)?;
    let views = terminals
        .into_iter()
        .map(|t| {
            Ok(TerminalView {
                name: t.name.as_str().to_owned(),
                pid: t.pid,
                argv: t.argv.into(),
                started_at: boxface_core::Timestamp::try_from(t.started)
                    .map_err(|e| guest_failed(format!("terminal {}'s start time: {e}", t.name)))?,
                clients: t.clients,
                size: TerminalSize {
                    rows: t.size.rows,
                    cols: t.size.cols,
                },
            })
        })
        .collect::<Result<_, Failure>>()?;
    Ok(Json(views))
}

async fn close_terminal(
    State(state): State<Reach>,
    Extension(caller): Extension<Caller>,
    Path((raw, name)): Path<(String, String)>,
) -> Result<StatusCode, Failure> {
    let name = terminal_name(name)?;
    let guest = reach(&state, &caller, &raw).await?;
    match guest.close_terminal(&name).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(e) if e.kind() == ErrorKind::NotFound => Err(Failure(ApiError::new(
            ErrorCode::NotFound,
            format!("{name}: no such terminal"),
        ))),
        Err(e) => Err(guest_failed(e)),
    }
}

async fn listening(
    State(state): State<Reach>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> Result<Json<Vec<ListeningPortView>>, Failure> {
    let guest = reach(&state, &caller, &raw).await?;
    let ports = guest.listening().await.map_err(guest_failed)?;
    Ok(Json(
        ports
            .into_iter()
            .map(|p| ListeningPortView {
                port: p.port.get(),
                address: p.address,
                pid: p.pid,
                program: p.program,
            })
            .collect(),
    ))
}

/// Attaches to a terminal: the first message says how, then bytes flow both ways.
async fn attach(
    State(state): State<Reach>,
    Extension(caller): Extension<Caller>,
    Path((raw, name)): Path<(String, String)>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Failure> {
    let name = terminal_name(name)?;
    let guest = reach(&state, &caller, &raw).await?;
    Ok(upgrade.on_upgrade(move |socket| terminal(socket, guest, name)))
}

/// Why a WebSocket closes, past the handshake.
struct Closing(u16, String);

impl Closing {
    fn invalid(message: impl Into<String>) -> Self {
        Self(close::INVALID, message.into())
    }

    fn from_guest(error: &boxface_client::Error) -> Self {
        let code = match error.kind() {
            ErrorKind::NotFound => close::NOT_FOUND,
            ErrorKind::InvalidArgument => close::INVALID,
            ErrorKind::Ended => close::DETACHED,
            _ => close::GUEST_FAILED,
        };
        Self(code, error.to_string())
    }
}

async fn send_close(mut socket: WebSocket, closing: Closing) {
    // A close reason is at most 123 bytes.
    let mut reason = closing.1;
    while reason.len() > 123 {
        reason.pop();
    }
    let frame = CloseFrame {
        code: closing.0,
        reason: Utf8Bytes::from(reason),
    };
    let _ = socket.send(Message::Close(Some(frame))).await;
}

async fn terminal(mut socket: WebSocket, guest: Guest, name: TerminalName) {
    match attached(&mut socket, &guest, name).await {
        Ok(()) => {
            let _ = socket.send(Message::Close(None)).await;
        }
        Err(closing) => send_close(socket, closing).await,
    }
}

fn text(reply: &TerminalReply) -> Message {
    // A reply always serializes.
    Message::Text(serde_json::to_string(reply).unwrap_or_default().into())
}

fn size(size: TerminalSize) -> TtySize {
    TtySize {
        rows: size.rows,
        cols: size.cols,
    }
}

fn program(open: crate::wire::TerminalOpen) -> Result<TerminalProgram, Closing> {
    let invalid = |e: boxface_proto::InvalidValue| Closing::invalid(e.to_string());
    let mut program = TerminalProgram::new(
        Argv::try_from(open.argv).map_err(invalid)?,
        Scrollback::try_from(open.scrollback).map_err(invalid)?,
    );
    if let Some(cwd) = open.cwd {
        program = program.cwd(GuestPath::try_from(cwd).map_err(invalid)?);
    }
    for variable in open.env {
        program = program.env(Variable::try_from(variable).map_err(invalid)?);
    }
    Ok(program)
}

/// Runs an attached terminal until its program exits, the client leaves, or either fails.
async fn attached(
    socket: &mut WebSocket,
    guest: &Guest,
    name: TerminalName,
) -> Result<(), Closing> {
    let first = match socket.recv().await {
        Some(Ok(Message::Text(text))) => serde_json::from_str::<TerminalRequest>(&text)
            .map_err(|e| Closing::invalid(format!("the attach: {e}")))?,
        _ => {
            return Err(Closing::invalid(
                "the first message must be an attach, as text",
            ));
        }
    };
    let TerminalRequest::Attach { size: window, open } = first else {
        return Err(Closing::invalid("the first message must be an attach"));
    };
    let mut attach = Attach::new(name, size(window));
    if let Some(open) = open {
        attach = attach.or_open(program(open)?);
    }
    let mut terminal = guest
        .attach(attach)
        .await
        .map_err(|e| Closing::from_guest(&e))?;
    let attachment = match terminal.attachment() {
        boxface_client::Attachment::Opened => Attachment::Opened,
        boxface_client::Attachment::Joined => Attachment::Joined,
    };
    let reply = TerminalReply::Attached {
        attachment,
        pid: terminal.pid(),
    };
    if socket.send(text(&reply)).await.is_err() {
        return Ok(());
    }
    let control = terminal.control();
    loop {
        tokio::select! {
            event = terminal.next() => match event.map_err(|e| Closing::from_guest(&e))? {
                Some(TerminalEvent::Output(bytes)) => {
                    if socket.send(Message::Binary(bytes.into())).await.is_err() {
                        return Ok(());
                    }
                }
                Some(TerminalEvent::Exited(code)) => {
                    let _ = socket.send(text(&TerminalReply::Exited { code })).await;
                    return Ok(());
                }
                None => return Ok(()),
            },
            message = socket.recv() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    control.stdin(&bytes).await.map_err(|e| Closing::from_guest(&e))?;
                }
                Some(Ok(Message::Text(text))) => {
                    match serde_json::from_str::<TerminalRequest>(&text) {
                        Ok(TerminalRequest::Resize { size: window }) => control
                            .resize(size(window))
                            .await
                            .map_err(|e| Closing::from_guest(&e))?,
                        Ok(TerminalRequest::Attach { .. }) => {
                            return Err(Closing::invalid("attached already"));
                        }
                        Err(e) => return Err(Closing::invalid(format!("a message: {e}"))),
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                // The client left: the terminal runs on.
                Some(Ok(Message::Close(_)) | Err(_)) | None => return Ok(()),
            },
        }
    }
}

/// A connection to a port on the guest's `127.0.0.1`: bytes both ways, as binary messages.
async fn port(
    State(state): State<Reach>,
    Extension(caller): Extension<Caller>,
    Path((raw, port)): Path<(String, String)>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Failure> {
    let port = port
        .parse::<u32>()
        .ok()
        .and_then(|port| Port::try_from(port).ok())
        .ok_or_else(|| invalid(format!("{port:?} isn't a port")))?;
    let guest = reach(&state, &caller, &raw).await?;
    let forwarded = match guest.forward(port).await {
        Ok(forwarded) => forwarded,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(Failure(ApiError::new(
                ErrorCode::NotFound,
                format!("nothing listens on port {}", port.get()),
            )));
        }
        Err(e) => return Err(guest_failed(e)),
    };
    Ok(upgrade
        .on_upgrade(move |socket| relay(socket, forwarded))
        .into_response())
}

/// Relays a WebSocket and a connection in the guest until either closes.
async fn relay(mut socket: WebSocket, mut forwarded: impl AsyncRead + AsyncWrite + Unpin) {
    let mut chunk = vec![0; 64 * 1024];
    loop {
        tokio::select! {
            read = forwarded.read(&mut chunk) => match read {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if socket.send(Message::Binary(chunk[..n].to_vec().into())).await.is_err() {
                        return;
                    }
                }
            },
            message = socket.recv() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    if forwarded.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Text(_))) => {
                    send_close(socket, Closing::invalid("a port carries binary messages")).await;
                    return;
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                // The client closed: so does the guest's side.
                Some(Ok(Message::Close(_)) | Err(_)) | None => {
                    let _ = forwarded.shutdown().await;
                    return;
                }
            },
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

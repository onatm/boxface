//! Terminals that outlive their clients.

use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use boxface_proto::v1::{self, terminal_input, terminal_output};
use boxface_proto::{Argv, GuestPath, MAX_CHUNK, Scrollback, TerminalName, Variable};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::{Stream, StreamExt};
use tonic::Streaming;

use crate::{Error, ErrorKind, TtySize};

/// What a terminal runs, for [`Attach::or_open`].
#[derive(Clone, Debug)]
pub struct TerminalProgram {
    argv: Argv,
    cwd: Option<GuestPath>,
    env: Vec<Variable>,
    scrollback: Scrollback,
}

impl TerminalProgram {
    /// Runs `argv` on the terminal, which keeps `scrollback` bytes of its latest output for
    /// the clients that attach.
    pub fn new(argv: Argv, scrollback: Scrollback) -> Self {
        Self {
            argv,
            cwd: None,
            env: Vec::new(),
            scrollback,
        }
    }

    /// Runs it in `cwd` instead of the guest user's home.
    pub fn cwd(mut self, cwd: GuestPath) -> Self {
        self.cwd = Some(cwd);
        self
    }

    /// Adds a variable to its environment, such as `TERM`.
    pub fn env(mut self, variable: Variable) -> Self {
        self.env.push(variable);
        self
    }

    fn into_proto(self) -> v1::TerminalProgram {
        v1::TerminalProgram {
            argv: self.argv.into(),
            cwd: self.cwd.map(Into::into),
            env: self.env.into_iter().map(Into::into).collect(),
            scrollback: self.scrollback.into(),
        }
    }
}

/// An attach to a terminal, for [`Guest::attach`](crate::Guest::attach).
#[derive(Clone, Debug)]
pub struct Attach {
    name: TerminalName,
    size: TtySize,
    open: Option<TerminalProgram>,
}

impl Attach {
    /// Attaches to the terminal `name`, with this client's window. [`ErrorKind::NotFound`]
    /// when it isn't open.
    pub fn new(name: TerminalName, size: TtySize) -> Self {
        Self {
            name,
            size,
            open: None,
        }
    }

    /// Opens the terminal with `program` when it isn't open; one that is open is attached to
    /// as it is.
    pub fn or_open(mut self, program: TerminalProgram) -> Self {
        self.open = Some(program);
        self
    }
}

/// How an attach found its terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attachment {
    /// It opened it.
    Opened,
    /// It was open already.
    Joined,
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

/// A terminal [`Guest::terminals`](crate::Guest::terminals) lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalInfo {
    /// Its name.
    pub name: TerminalName,
    /// Its program's process id.
    pub pid: u32,
    /// Its program and arguments.
    pub argv: Argv,
    /// When it was opened.
    pub started: SystemTime,
    /// How many clients are attached.
    pub clients: u32,
    /// Its window.
    pub size: TtySize,
}

impl TryFrom<v1::TerminalInfo> for TerminalInfo {
    type Error = Error;

    fn try_from(info: v1::TerminalInfo) -> Result<Self, Self::Error> {
        let invalid = |e: boxface_proto::InvalidValue| Error::protocol(e.to_string());
        let size = info
            .size
            .ok_or_else(|| Error::protocol("a terminal with no size"))?;
        Ok(Self {
            name: TerminalName::try_from(info.name).map_err(invalid)?,
            pid: info.pid,
            argv: Argv::try_from(info.argv).map_err(invalid)?,
            started: UNIX_EPOCH + Duration::from_nanos(info.started_ns),
            clients: info.clients,
            size: TtySize::try_from(size)?,
        })
    }
}

enum Message {
    Stdin(Vec<u8>),
    Resize(TtySize),
}

/// Types into an attached terminal and resizes this client's window. Cloned freely; once
/// the [`Terminal`] is gone, sending fails with [`ErrorKind::Ended`].
#[derive(Clone, Debug)]
pub struct TerminalControl {
    sender: Weak<mpsc::Sender<Message>>,
}

impl TerminalControl {
    /// Types into the terminal. The window takes this client's size.
    pub async fn stdin(&self, bytes: &[u8]) -> Result<(), Error> {
        for chunk in bytes.chunks(MAX_CHUNK) {
            self.send(Message::Stdin(chunk.to_vec())).await?;
        }
        Ok(())
    }

    /// This client's window changed. The window takes its size.
    pub async fn resize(&self, size: TtySize) -> Result<(), Error> {
        self.send(Message::Resize(size)).await
    }

    async fn send(&self, message: Message) -> Result<(), Error> {
        let sender = self.sender.upgrade().ok_or_else(detached)?;
        sender.send(message).await.map_err(|_| detached())
    }
}

fn detached() -> Error {
    Error::new(ErrorKind::Ended, "detached from the terminal")
}

/// A terminal attached to by [`Guest::attach`](crate::Guest::attach). Dropping it detaches;
/// the terminal runs on.
#[derive(Debug)]
pub struct Terminal {
    attachment: Attachment,
    pid: u32,
    sender: Arc<mpsc::Sender<Message>>,
    outputs: Streaming<v1::TerminalOutput>,
    /// Its exit code, once told.
    exited: Option<i32>,
}

impl Terminal {
    /// Whether this attach opened it.
    pub fn attachment(&self) -> Attachment {
        self.attachment
    }

    /// Its program's process id in the guest.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Types into it and resizes this client's window.
    pub fn control(&self) -> TerminalControl {
        TerminalControl {
            sender: Arc::downgrade(&self.sender),
        }
    }

    /// What it did next; `None` after [`TerminalEvent::Exited`]. [`ErrorKind::Ended`] when
    /// the guest agent detached this client, which falls behind when it reads too slowly;
    /// it may attach again.
    pub async fn next(&mut self) -> Result<Option<TerminalEvent>, Error> {
        let Some(output) = self.outputs.message().await? else {
            return match self.exited {
                Some(_) => Ok(None),
                None => Err(Error::new(
                    ErrorKind::Ended,
                    "the guest agent detached this client",
                )),
            };
        };
        match output.output {
            Some(terminal_output::Output::Data(bytes)) => Ok(Some(TerminalEvent::Output(bytes))),
            Some(terminal_output::Output::Exited(exited)) => {
                self.exited = Some(exited.code);
                Ok(Some(TerminalEvent::Exited(exited.code)))
            }
            Some(terminal_output::Output::Attached(_)) | None => {
                Err(Error::protocol("expected data or exited"))
            }
        }
    }
}

fn inputs(
    attach: v1::TerminalAttach,
) -> (
    Arc<mpsc::Sender<Message>>,
    impl Stream<Item = v1::TerminalInput> + Send + 'static,
) {
    let (sender, receiver) = mpsc::channel(16);
    let first = v1::TerminalInput {
        input: Some(terminal_input::Input::Attach(attach)),
    };
    let rest = ReceiverStream::new(receiver).map(|message| {
        let input = match message {
            Message::Stdin(bytes) => terminal_input::Input::Stdin(bytes),
            Message::Resize(size) => terminal_input::Input::Resize(size.into()),
        };
        v1::TerminalInput { input: Some(input) }
    });
    (Arc::new(sender), tokio_stream::once(first).chain(rest))
}

pub(crate) async fn attach(
    client: &mut v1::terminals_client::TerminalsClient<tonic::transport::Channel>,
    attach: Attach,
) -> Result<Terminal, Error> {
    let (sender, stream) = inputs(v1::TerminalAttach {
        name: attach.name.into(),
        size: Some(attach.size.into()),
        open: attach.open.map(TerminalProgram::into_proto),
    });
    let mut outputs = client.attach(stream).await?.into_inner();
    let Some(terminal_output::Output::Attached(attached)) =
        outputs.message().await?.and_then(|o| o.output)
    else {
        return Err(Error::protocol("expected attached"));
    };
    let attachment = match v1::Attachment::try_from(attached.attachment) {
        Ok(v1::Attachment::Opened) => Attachment::Opened,
        Ok(v1::Attachment::Joined) => Attachment::Joined,
        Ok(v1::Attachment::Unspecified) | Err(_) => {
            return Err(Error::protocol(format!(
                "{}: not an attachment",
                attached.attachment
            )));
        }
    };
    Ok(Terminal {
        attachment,
        pid: attached.pid,
        sender,
        outputs,
        exited: None,
    })
}

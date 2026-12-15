//! Commands and programs in the guest.

use std::sync::{Arc, Weak};

use boxface_proto::v1::{self, exec_input, exec_output, spawn_input, spawn_output};
use boxface_proto::{Argv, GuestPath, MAX_CHUNK, Variable};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::{Stream, StreamExt};
use tonic::Streaming;

use crate::{Error, ErrorKind};

/// A command whose output goes to files, for [`Guest::exec`](crate::Guest::exec).
#[derive(Clone, Debug)]
pub struct Exec {
    argv: Argv,
    cwd: Option<GuestPath>,
    env: Vec<Variable>,
    stdin: bool,
    stdout: GuestPath,
    stderr: GuestPath,
    tty: Option<TtySize>,
}

impl Exec {
    /// Runs `argv` with its stdout and stderr going to these files, created or truncated.
    /// They may be the same file, which then gets both in order.
    pub fn new(argv: Argv, stdout: GuestPath, stderr: GuestPath) -> Self {
        Self {
            argv,
            cwd: None,
            env: Vec::new(),
            stdin: false,
            stdout,
            stderr,
            tty: None,
        }
    }

    /// Runs it in `cwd` instead of the guest user's home.
    pub fn cwd(mut self, cwd: GuestPath) -> Self {
        self.cwd = Some(cwd);
        self
    }

    /// Adds a variable to its environment.
    pub fn env(mut self, variable: Variable) -> Self {
        self.env.push(variable);
        self
    }

    /// Streams its stdin from [`Control::stdin`]; otherwise stdin is closed.
    pub fn stdin(mut self) -> Self {
        self.stdin = true;
        self
    }

    /// Runs it in a terminal of this size. Everything it writes goes to stdout's file, and
    /// stdin is what is typed.
    pub fn tty(mut self, size: TtySize) -> Self {
        self.tty = Some(size);
        self
    }

    fn into_start(self) -> v1::ExecStart {
        v1::ExecStart {
            argv: self.argv.into(),
            cwd: self.cwd.map(Into::into),
            env: self.env.into_iter().map(Into::into).collect(),
            stdin: self.stdin || self.tty.is_some(),
            stdout: self.stdout.into(),
            stderr: self.stderr.into(),
            tty: self.tty.map(Into::into),
        }
    }
}

/// A program spoken to over pipes, for [`Guest::spawn`](crate::Guest::spawn).
#[derive(Clone, Debug)]
pub struct Spawn {
    argv: Argv,
    cwd: Option<GuestPath>,
    env: Vec<Variable>,
}

impl Spawn {
    /// Runs `argv` with pipes for stdin, stdout and stderr.
    pub fn new(argv: Argv) -> Self {
        Self {
            argv,
            cwd: None,
            env: Vec::new(),
        }
    }

    /// Runs it in `cwd` instead of the guest user's home.
    pub fn cwd(mut self, cwd: GuestPath) -> Self {
        self.cwd = Some(cwd);
        self
    }

    /// Adds a variable to its environment.
    pub fn env(mut self, variable: Variable) -> Self {
        self.env.push(variable);
        self
    }

    fn into_start(self) -> v1::SpawnStart {
        v1::SpawnStart {
            argv: self.argv.into(),
            cwd: self.cwd.map(Into::into),
            env: self.env.into_iter().map(Into::into).collect(),
        }
    }
}

/// A terminal's size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TtySize {
    /// Rows.
    pub rows: u16,
    /// Columns.
    pub cols: u16,
}

impl TryFrom<v1::TtySize> for TtySize {
    type Error = Error;

    fn try_from(size: v1::TtySize) -> Result<Self, Self::Error> {
        match (u16::try_from(size.rows), u16::try_from(size.cols)) {
            (Ok(rows), Ok(cols)) => Ok(Self { rows, cols }),
            _ => Err(Error::protocol(format!(
                "{}x{}: not a terminal size",
                size.rows, size.cols
            ))),
        }
    }
}

impl From<TtySize> for v1::TtySize {
    fn from(size: TtySize) -> Self {
        Self {
            rows: size.rows.into(),
            cols: size.cols.into(),
        }
    }
}

/// A signal for a command's process group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// `SIGINT`, as Ctrl-C.
    Interrupt,
    /// `SIGTERM`.
    Terminate,
    /// `SIGKILL`.
    Kill,
}

impl From<Signal> for v1::Signal {
    fn from(signal: Signal) -> Self {
        match signal {
            Signal::Interrupt => Self::Interrupt,
            Signal::Terminate => Self::Terminate,
            Signal::Kill => Self::Kill,
        }
    }
}

/// What a [`Control`] sends.
#[derive(Debug)]
enum Message {
    Stdin(Vec<u8>),
    CloseStdin,
    Signal(Signal),
    Resize(TtySize),
}

/// Sends input and signals to a running command. Cloned freely, so one task can wait for the
/// command while another controls it. Once the [`Execution`] or [`Spawned`] is gone, sending
/// fails with [`ErrorKind::Ended`].
#[derive(Clone, Debug)]
pub struct Control {
    sender: Weak<mpsc::Sender<Message>>,
    tty: bool,
}

impl Control {
    /// Writes to its stdin, or types into its terminal.
    pub async fn stdin(&self, bytes: &[u8]) -> Result<(), Error> {
        for chunk in bytes.chunks(MAX_CHUNK) {
            self.send(Message::Stdin(chunk.to_vec())).await?;
        }
        Ok(())
    }

    /// Closes its stdin. A terminal has no end of input to close: type `^D` instead.
    pub async fn close_stdin(&self) -> Result<(), Error> {
        self.send(Message::CloseStdin).await
    }

    /// Signals its process group.
    pub async fn signal(&self, signal: Signal) -> Result<(), Error> {
        self.send(Message::Signal(signal)).await
    }

    /// Signals its process group without waiting, for code that can't: a synchronous `kill`,
    /// or a `Drop`. [`ErrorKind::ResourceExhausted`] when input sent before it is still
    /// queued and fills the call's queue; [`signal`](Self::signal) waits for room instead.
    pub fn try_signal(&self, signal: Signal) -> Result<(), Error> {
        let sender = self.sender.upgrade().ok_or_else(ended)?;
        sender
            .try_send(Message::Signal(signal))
            .map_err(|e| match e {
                mpsc::error::TrySendError::Full(_) => Error::new(
                    ErrorKind::ResourceExhausted,
                    "the command's input queue is full",
                ),
                mpsc::error::TrySendError::Closed(_) => ended(),
            })
    }

    /// Resizes its terminal. [`ErrorKind::InvalidArgument`] when it has none.
    pub async fn resize(&self, size: TtySize) -> Result<(), Error> {
        if !self.tty {
            return Err(Error::new(ErrorKind::InvalidArgument, "not a terminal"));
        }
        self.send(Message::Resize(size)).await
    }

    async fn send(&self, message: Message) -> Result<(), Error> {
        let sender = self.sender.upgrade().ok_or_else(ended)?;
        sender.send(message).await.map_err(|_| ended())
    }
}

fn ended() -> Error {
    Error::new(ErrorKind::Ended, "the command's call has ended")
}

/// A command started by [`Guest::exec`](crate::Guest::exec). Dropping it ends the call, and
/// the guest agent kills the command's process group.
#[derive(Debug)]
pub struct Execution {
    pid: u32,
    tty: bool,
    sender: Arc<mpsc::Sender<Message>>,
    outputs: Streaming<v1::ExecOutput>,
}

impl Execution {
    /// Its process id in the guest.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Sends it input and signals.
    pub fn control(&self) -> Control {
        Control {
            sender: Arc::downgrade(&self.sender),
            tty: self.tty,
        }
    }

    /// Waits for it to exit, and returns its exit code: `128 + n` when signal `n` ended it.
    pub async fn wait(mut self) -> Result<i32, Error> {
        let output = self.outputs.message().await?.and_then(|o| o.output);
        match output {
            Some(exec_output::Output::Exited(exited)) => Ok(exited.code),
            _ => Err(Error::protocol("expected exited")),
        }
    }
}

/// What a [`Spawned`] program did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Bytes it wrote to stdout.
    Stdout(Vec<u8>),
    /// Bytes it wrote to stderr.
    Stderr(Vec<u8>),
    /// It exited with this code: `128 + n` when signal `n` ended it. Nothing follows.
    Exited(i32),
}

/// A program started by [`Guest::spawn`](crate::Guest::spawn). Dropping it ends the call, and
/// the guest agent kills the program's process group.
#[derive(Debug)]
pub struct Spawned {
    pid: u32,
    sender: Arc<mpsc::Sender<Message>>,
    outputs: Streaming<v1::SpawnOutput>,
}

impl Spawned {
    /// Its process id in the guest.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Sends it input and signals.
    pub fn control(&self) -> Control {
        Control {
            sender: Arc::downgrade(&self.sender),
            tty: false,
        }
    }

    /// What it did next; `None` after [`Event::Exited`].
    pub async fn next(&mut self) -> Result<Option<Event>, Error> {
        let Some(output) = self.outputs.message().await? else {
            return Ok(None);
        };
        match output.output {
            Some(spawn_output::Output::Stdout(bytes)) => Ok(Some(Event::Stdout(bytes))),
            Some(spawn_output::Output::Stderr(bytes)) => Ok(Some(Event::Stderr(bytes))),
            Some(spawn_output::Output::Exited(exited)) => Ok(Some(Event::Exited(exited.code))),
            Some(spawn_output::Output::Started(_)) | None => {
                Err(Error::protocol("expected stdout, stderr or exited"))
            }
        }
    }
}

/// The request stream of a command's call: `start`, then what its [`Control`]s send.
fn inputs<I: Send + 'static>(
    start: I,
    convert: fn(Message) -> Option<I>,
) -> (
    Arc<mpsc::Sender<Message>>,
    impl Stream<Item = I> + Send + 'static,
) {
    let (sender, receiver) = mpsc::channel(16);
    let stream = tokio_stream::once(start).chain(ReceiverStream::new(receiver).filter_map(convert));
    (Arc::new(sender), stream)
}

pub(crate) async fn exec(
    client: &mut v1::process_client::ProcessClient<tonic::transport::Channel>,
    command: Exec,
) -> Result<Execution, Error> {
    let tty = command.tty.is_some();
    let start = v1::ExecInput {
        input: Some(exec_input::Input::Start(command.into_start())),
    };
    let (sender, stream) = inputs(start, |message| {
        let input = match message {
            Message::Stdin(bytes) => exec_input::Input::Stdin(bytes),
            Message::CloseStdin => exec_input::Input::CloseStdin(v1::CloseStdin {}),
            Message::Signal(signal) => exec_input::Input::Signal(v1::Signal::from(signal).into()),
            Message::Resize(size) => exec_input::Input::Resize(size.into()),
        };
        Some(v1::ExecInput { input: Some(input) })
    });
    let mut outputs = client.exec(stream).await?.into_inner();
    match outputs.message().await?.and_then(|o| o.output) {
        Some(exec_output::Output::Started(started)) => Ok(Execution {
            pid: started.pid,
            tty,
            sender,
            outputs,
        }),
        _ => Err(Error::protocol("expected started")),
    }
}

pub(crate) async fn spawn(
    client: &mut v1::process_client::ProcessClient<tonic::transport::Channel>,
    command: Spawn,
) -> Result<Spawned, Error> {
    let start = v1::SpawnInput {
        input: Some(spawn_input::Input::Start(command.into_start())),
    };
    let (sender, stream) = inputs(start, |message| {
        let input = match message {
            Message::Stdin(bytes) => spawn_input::Input::Stdin(bytes),
            Message::CloseStdin => spawn_input::Input::CloseStdin(v1::CloseStdin {}),
            Message::Signal(signal) => spawn_input::Input::Signal(v1::Signal::from(signal).into()),
            // Its control refuses a resize: a spawned program has no terminal.
            Message::Resize(_) => return None,
        };
        Some(v1::SpawnInput { input: Some(input) })
    });
    let mut outputs = client.spawn(stream).await?.into_inner();
    match outputs.message().await?.and_then(|o| o.output) {
        Some(spawn_output::Output::Started(started)) => Ok(Spawned {
            pid: started.pid,
            sender,
            outputs,
        }),
        _ => Err(Error::protocol("expected started")),
    }
}

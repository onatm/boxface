//! The `Process` service: commands and programs, which never outlive the call that started
//! them.

use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};

use boxface_proto::v1::{self, exec_input, exec_output, process_server, spawn_input, spawn_output};
use boxface_proto::{Argv, GuestPath, MAX_CHUNK, Variable};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming};

use crate::status;

/// Commands and programs, run as the user the guest agent runs as.
#[derive(Debug)]
pub(crate) struct Process {
    /// Where a command runs when its call names no directory.
    pub(crate) home: PathBuf,
    /// The background processes.
    pub(crate) background: crate::background::Background,
    /// What every program gets besides its call's variables.
    pub(crate) credentials: crate::credentials::Credentials,
}

type Outputs<O> = ReceiverStream<Result<O, Status>>;

#[tonic::async_trait]
impl process_server::Process for Process {
    type ExecStream = Outputs<v1::ExecOutput>;
    type SpawnStream = Outputs<v1::SpawnOutput>;

    async fn exec(
        &self,
        request: Request<Streaming<v1::ExecInput>>,
    ) -> Result<Response<Self::ExecStream>, Status> {
        let mut inputs = request.into_inner();
        let start = match inputs.message().await?.and_then(|i| i.input) {
            Some(exec_input::Input::Start(start)) => start,
            _ => return Err(status::first("start")),
        };
        let (tx, rx) = mpsc::channel(16);
        let running = exec(start, &self.home, &self.credentials)?;
        // The channel is empty: `started` always fits.
        let started = exec_output::Output::Started(v1::Started { pid: running.pid });
        let _ = tx.try_send(Ok(v1::ExecOutput {
            output: Some(started),
        }));
        tokio::spawn(drive(running, inputs, tx));
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn spawn(
        &self,
        request: Request<Streaming<v1::SpawnInput>>,
    ) -> Result<Response<Self::SpawnStream>, Status> {
        let mut inputs = request.into_inner();
        let start = match inputs.message().await?.and_then(|i| i.input) {
            Some(spawn_input::Input::Start(start)) => start,
            _ => return Err(status::first("start")),
        };
        let (tx, rx) = mpsc::channel(16);
        let running = spawn(start, &self.home, &self.credentials, &tx)?;
        tokio::spawn(drive(running, inputs, tx));
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn start(
        &self,
        request: Request<v1::StartRequest>,
    ) -> Result<Response<v1::StartResponse>, Status> {
        let pid = self
            .background
            .start(request.into_inner(), &self.home, &self.credentials)?;
        Ok(Response::new(v1::StartResponse { pid }))
    }

    async fn list(
        &self,
        _: Request<v1::ListProcessesRequest>,
    ) -> Result<Response<v1::ListProcessesResponse>, Status> {
        let processes = self.background.list();
        Ok(Response::new(v1::ListProcessesResponse { processes }))
    }

    async fn stop(
        &self,
        request: Request<v1::StopRequest>,
    ) -> Result<Response<v1::StopResponse>, Status> {
        self.background.stop(request.get_ref())?;
        Ok(Response::new(v1::StopResponse {}))
    }
}

/// What the host sent a running command, after its `start`.
enum Control {
    /// For the process group.
    Signal(i32),
    /// For the command's stdin or terminal.
    Feed(ToFeed),
}

enum ToFeed {
    Stdin(Vec<u8>),
    CloseStdin,
    Resize(v1::TtySize),
}

/// An input message of `Exec` or `Spawn`.
trait Input: Send + 'static {
    fn control(self) -> Result<Control, Status>;
}

impl Input for v1::ExecInput {
    fn control(self) -> Result<Control, Status> {
        match self.input {
            Some(exec_input::Input::Stdin(bytes)) => Ok(Control::Feed(ToFeed::Stdin(bytes))),
            Some(exec_input::Input::CloseStdin(_)) => Ok(Control::Feed(ToFeed::CloseStdin)),
            Some(exec_input::Input::Signal(signal)) => Ok(Control::Signal(signal)),
            Some(exec_input::Input::Resize(size)) => Ok(Control::Feed(ToFeed::Resize(size))),
            Some(exec_input::Input::Start(_)) | None => Err(after_start()),
        }
    }
}

impl Input for v1::SpawnInput {
    fn control(self) -> Result<Control, Status> {
        match self.input {
            Some(spawn_input::Input::Stdin(bytes)) => Ok(Control::Feed(ToFeed::Stdin(bytes))),
            Some(spawn_input::Input::CloseStdin(_)) => Ok(Control::Feed(ToFeed::CloseStdin)),
            Some(spawn_input::Input::Signal(signal)) => Ok(Control::Signal(signal)),
            Some(spawn_input::Input::Start(_)) | None => Err(after_start()),
        }
    }
}

fn after_start() -> Status {
    Status::invalid_argument("after start: stdin, close_stdin, signal or resize")
}

/// An output message of `Exec` or `Spawn`.
trait Output: Send + 'static {
    fn exited(code: i32) -> Self;
}

impl Output for v1::ExecOutput {
    fn exited(code: i32) -> Self {
        Self {
            output: Some(exec_output::Output::Exited(v1::Exited { code })),
        }
    }
}

impl Output for v1::SpawnOutput {
    fn exited(code: i32) -> Self {
        Self {
            output: Some(spawn_output::Output::Exited(v1::Exited { code })),
        }
    }
}

/// A process group. Dropping it kills every process left in the group, so nothing a command
/// started outlives its call.
#[derive(Debug)]
pub(crate) struct Group(Pid);

impl Group {
    pub(crate) fn new(pid: u32) -> Result<Self, Status> {
        i32::try_from(pid)
            .map(|pid| Self(Pid::from_raw(pid)))
            .map_err(|_| Status::internal(format!("{pid}: not a process id")))
    }

    pub(crate) fn signal(&self, signal: Signal) {
        // The group may already be gone; there is nothing left to signal then.
        let _ = killpg(self.0, signal);
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.signal(Signal::SIGKILL);
    }
}

/// Where the host's input goes.
enum Feed {
    /// No stdin: the command's stdin is closed.
    None,
    /// The command's stdin pipe, until the host closes it.
    Pipe(Option<ChildStdin>),
    /// The command's terminal.
    Pty(pty_process::OwnedWritePty),
}

impl Feed {
    async fn control(&mut self, control: ToFeed) -> Result<(), Status> {
        match (self, control) {
            (Self::Pipe(Some(pipe)), ToFeed::Stdin(bytes)) => {
                // A command that closed its stdin takes no more; the rest is dropped.
                let _ = pipe.write_all(&bytes).await;
            }
            (Self::Pipe(pipe), ToFeed::CloseStdin) => *pipe = None,
            (Self::Pty(pty), ToFeed::Stdin(bytes)) => {
                let _ = pty.write_all(&bytes).await;
            }
            // A terminal has no end of input to close: the host types ^D.
            (Self::Pty(_), ToFeed::CloseStdin) => {}
            (Self::Pty(pty), ToFeed::Resize(size)) => {
                pty.resize(pty_size(size)?)
                    .map_err(|e| Status::internal(format!("resize: {e}")))?;
            }
            (Self::Pipe(None), ToFeed::Stdin(_)) => {
                return Err(Status::failed_precondition("stdin is closed"));
            }
            (Self::None, ToFeed::Stdin(_) | ToFeed::CloseStdin) => {
                return Err(Status::invalid_argument("stdin was not asked for"));
            }
            (Self::None | Self::Pipe(_), ToFeed::Resize(_)) => {
                return Err(Status::invalid_argument("not a terminal"));
            }
        }
        Ok(())
    }
}

/// A command that is running, with what it needs until it exits.
struct Running {
    pid: u32,
    child: Child,
    group: Group,
    feed: Feed,
    /// Copies of its output that must finish before `exited` is sent.
    drains: Vec<JoinHandle<()>>,
}

/// Starts a command for `Exec`: its output goes to files.
fn exec(
    start: v1::ExecStart,
    home: &std::path::Path,
    credentials: &crate::credentials::Credentials,
) -> Result<Running, Status> {
    let argv = Argv::try_from(start.argv)?;
    let cwd = cwd(start.cwd, home)?;
    let launch = credentials.launch(argv.program(), env(start.env)?);
    let stdout_path = GuestPath::try_from(start.stdout)?;
    let stdout = create(&stdout_path)?;

    if let Some(size) = start.tty {
        let (pty, pts) = pty_process::open().map_err(|e| Status::internal(format!("pty: {e}")))?;
        pty.resize(pty_size(size)?)
            .map_err(|e| Status::internal(format!("pty: {e}")))?;
        let child = pty_process::Command::new(&launch.program)
            .arg0(argv.program())
            .args(argv.args())
            .current_dir(cwd)
            .envs(launch.env)
            .spawn(pts)
            .map_err(|e| pty_spawn(argv.program(), e))?;
        let (output, input) = pty.into_split();
        let drain = tokio::spawn(copy_to_file(output, stdout));
        return running(child, Feed::Pty(input), vec![drain]);
    }

    let stderr_path = GuestPath::try_from(start.stderr)?;
    let stderr = if stderr_path == stdout_path {
        stdout
            .try_clone()
            .map_err(|e| status::io(&stdout_path, &e))?
    } else {
        create(&stderr_path)?
    };
    let child = tokio::process::Command::new(&launch.program)
        .arg0(argv.program())
        .args(argv.args())
        .current_dir(cwd)
        .envs(launch.env)
        .process_group(0)
        .stdin(if start.stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(stdout)
        .stderr(stderr)
        .spawn();
    let mut child = child.map_err(|e| status::io(argv.program(), &e))?;
    let feed = match child.stdin.take() {
        Some(pipe) => Feed::Pipe(Some(pipe)),
        None => Feed::None,
    };
    running(child, feed, Vec::new())
}

/// Starts a program for `Spawn`: its output streams back as it comes.
fn spawn(
    start: v1::SpawnStart,
    home: &std::path::Path,
    credentials: &crate::credentials::Credentials,
    tx: &mpsc::Sender<Result<v1::SpawnOutput, Status>>,
) -> Result<Running, Status> {
    let argv = Argv::try_from(start.argv)?;
    let launch = credentials.launch(argv.program(), env(start.env)?);
    let child = tokio::process::Command::new(&launch.program)
        .arg0(argv.program())
        .args(argv.args())
        .current_dir(cwd(start.cwd, home)?)
        .envs(launch.env)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = child.map_err(|e| status::io(argv.program(), &e))?;
    let pid = child.id().unwrap_or_default();
    // The channel is empty: `started` always fits, ahead of any output.
    let started = spawn_output::Output::Started(v1::Started { pid });
    let _ = tx.try_send(Ok(v1::SpawnOutput {
        output: Some(started),
    }));
    let mut drains = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        drains.push(tokio::spawn(stream(
            stdout,
            tx.clone(),
            spawn_output::Output::Stdout,
        )));
    }
    if let Some(stderr) = child.stderr.take() {
        drains.push(tokio::spawn(stream(
            stderr,
            tx.clone(),
            spawn_output::Output::Stderr,
        )));
    }
    let feed = Feed::Pipe(child.stdin.take());
    running(child, feed, drains)
}

fn running(child: Child, feed: Feed, drains: Vec<JoinHandle<()>>) -> Result<Running, Status> {
    let pid = child
        .id()
        .ok_or_else(|| Status::internal("the process ended before it started"))?;
    Ok(Running {
        pid,
        group: Group::new(pid)?,
        child,
        feed,
        drains,
    })
}

/// Runs a command's call to its end: applies the host's input, and sends `exited` once the
/// command exits and its output is copied. If the call ends first, the group is killed.
async fn drive<I: Input, O: Output>(
    running: Running,
    mut inputs: Streaming<I>,
    tx: mpsc::Sender<Result<O, Status>>,
) {
    let Running {
        mut child,
        group,
        mut feed,
        drains,
        ..
    } = running;
    let mut open = true;
    let exited = loop {
        tokio::select! {
            exited = child.wait() => break Some(exited),
            input = inputs.message(), if open => match input {
                Ok(Some(input)) => {
                    let applied = match input.control() {
                        Ok(Control::Signal(signal)) => signal_of(signal).map(|s| group.signal(s)),
                        Ok(Control::Feed(control)) => feed.control(control).await,
                        Err(status) => Err(status),
                    };
                    if let Err(status) = applied {
                        let _ = tx.send(Err(status)).await;
                        break None;
                    }
                }
                // The host sends nothing more; the command runs on.
                Ok(None) => open = false,
                // The call broke.
                Err(_) => break None,
            },
            () = tx.closed() => break None,
        }
    };
    // Whatever is left of the group goes with the call, so its output ends too.
    drop(group);
    drop(feed);
    match exited {
        Some(Ok(status)) => {
            for drain in drains {
                let _ = drain.await;
            }
            let _ = tx.send(Ok(O::exited(code(status)))).await;
        }
        Some(Err(e)) => {
            let _ = tx.send(Err(Status::internal(format!("wait: {e}")))).await;
        }
        None => {}
    }
}

pub(crate) fn signal_of(signal: i32) -> Result<Signal, Status> {
    match v1::Signal::try_from(signal) {
        Ok(v1::Signal::Interrupt) => Ok(Signal::SIGINT),
        Ok(v1::Signal::Terminate) => Ok(Signal::SIGTERM),
        Ok(v1::Signal::Kill) => Ok(Signal::SIGKILL),
        Ok(v1::Signal::Unspecified) | Err(_) => {
            Err(Status::invalid_argument(format!("{signal}: not a signal")))
        }
    }
}

/// The exit code, or `128 + n` for a process ended by signal `n`.
pub(crate) fn code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or_default())
}

pub(crate) fn cwd(cwd: Option<String>, home: &std::path::Path) -> Result<PathBuf, Status> {
    Ok(match cwd {
        Some(cwd) => GuestPath::try_from(cwd)?.as_path().to_owned(),
        None => home.to_owned(),
    })
}

pub(crate) fn env(env: Vec<v1::Variable>) -> Result<Vec<Variable>, Status> {
    Ok(env
        .into_iter()
        .map(Variable::try_from)
        .collect::<Result<_, _>>()?)
}

pub(crate) fn pty_size(size: v1::TtySize) -> Result<pty_process::Size, Status> {
    let rows = u16::try_from(size.rows);
    let cols = u16::try_from(size.cols);
    match (rows, cols) {
        (Ok(rows), Ok(cols)) if rows > 0 && cols > 0 => Ok(pty_process::Size::new(rows, cols)),
        _ => Err(Status::invalid_argument(format!(
            "{}x{}: not a terminal size",
            size.rows, size.cols
        ))),
    }
}

/// Why a program couldn't start on a terminal: an I/O error is mapped as any other, so a
/// program that isn't there is `NOT_FOUND`.
pub(crate) fn pty_spawn(program: &str, e: pty_process::Error) -> Status {
    match e {
        pty_process::Error::Io(e) => status::io(program, &e),
        e => status::io(program, &std::io::Error::other(e)),
    }
}

/// Creates or truncates an output file.
fn create(path: &GuestPath) -> Result<std::fs::File, Status> {
    std::fs::File::create(path.as_path()).map_err(|e| status::io(path, &e))
}

/// Copies a terminal's output to a file until the terminal closes.
///
/// Each chunk is written before the next read: a terminal whose processes have all exited
/// reads as an error on Linux, and `tokio::io::copy` reads ahead while a write is pending,
/// so that error would drop the last output it already held.
async fn copy_to_file(mut from: impl AsyncRead + Unpin, to: std::fs::File) {
    let mut to = tokio::fs::File::from_std(to);
    let mut chunk = vec![0; 64 * 1024];
    while let Ok(n @ 1..) = from.read(&mut chunk).await {
        if to.write_all(&chunk[..n]).await.is_err() {
            break;
        }
    }
    let _ = to.flush().await;
}

/// Streams a pipe's output in chunks until it closes.
async fn stream(
    mut from: impl AsyncRead + Unpin,
    tx: mpsc::Sender<Result<v1::SpawnOutput, Status>>,
    output: fn(Vec<u8>) -> spawn_output::Output,
) {
    loop {
        let mut chunk = vec![0; MAX_CHUNK];
        match from.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                chunk.truncate(n);
                let message = v1::SpawnOutput {
                    output: Some(output(chunk)),
                };
                if tx.send(Ok(message)).await.is_err() {
                    return;
                }
            }
        }
    }
}

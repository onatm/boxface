//! The `Terminals` service: programs on a terminal that outlive their clients, kept by name
//! until they exit or are closed, or the guest agent stops.
//!
//! Each terminal keeps the end of its output, which a client gets when it attaches, then
//! the output as it comes. Every client may type. The window takes the size of the client
//! that last attached, typed or resized, as tmux's `window-size latest`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use boxface_proto::v1::{self, terminal_input, terminal_output, terminals_server};
use boxface_proto::{Argv, MAX_CHUNK, MAX_SCROLLBACK, Scrollback, TerminalName};
use nix::sys::signal::Signal;
use pty_process::OwnedWritePty;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming};

use crate::process::{Group, code, cwd, env, pty_size, pty_spawn};
use crate::status;

/// How many messages a client may fall behind by before it is detached. It holds what a
/// terminal keeps, in chunks, with room to spare; a client detached this way may attach
/// again and gets the terminal's output from what it kept.
const CLIENT_QUEUE: usize = MAX_SCROLLBACK / MAX_CHUNK + 64;

/// The terminals, by name.
#[derive(Debug)]
pub(crate) struct Terminals {
    /// Where a program runs when its attach names no directory.
    pub(crate) home: PathBuf,
    /// What every program gets besides its call's variables.
    credentials: crate::credentials::Credentials,
    open: Arc<Mutex<BTreeMap<TerminalName, Arc<Terminal>>>>,
}

impl Terminals {
    pub(crate) fn new(home: PathBuf, credentials: crate::credentials::Credentials) -> Self {
        Self {
            home,
            credentials,
            open: Arc::default(),
        }
    }

    fn open(&self) -> MutexGuard<'_, BTreeMap<TerminalName, Arc<Terminal>>> {
        lock(&self.open)
    }
}

/// A terminal and its program.
#[derive(Debug)]
struct Terminal {
    pid: u32,
    argv: Vec<String>,
    started_ns: u64,
    /// Where typing and resizing go.
    input: tokio::sync::Mutex<OwnedWritePty>,
    state: Mutex<State>,
    next_client: AtomicU64,
}

#[derive(Debug)]
struct State {
    /// The end of its output, at most `keep` bytes.
    kept: VecDeque<u8>,
    keep: usize,
    clients: HashMap<u64, Client>,
    /// Its window.
    size: v1::TtySize,
    /// Its process group while its program runs; taken, and so killed, once it exits.
    group: Option<Group>,
}

#[derive(Debug)]
struct Client {
    tx: mpsc::Sender<Result<v1::TerminalOutput, Status>>,
    size: v1::TtySize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding the lock leaves the value whole: each change is a single step.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn output(output: terminal_output::Output) -> Result<v1::TerminalOutput, Status> {
    Ok(v1::TerminalOutput {
        output: Some(output),
    })
}

impl Terminal {
    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Adds a client: it gets `attached`, then what the terminal kept, then what comes.
    /// `None` once the program has exited.
    fn attach(
        &self,
        attachment: v1::Attachment,
        size: v1::TtySize,
    ) -> Option<(u64, mpsc::Receiver<Result<v1::TerminalOutput, Status>>)> {
        let mut state = self.state();
        state.group.as_ref()?;
        let (tx, rx) = mpsc::channel(CLIENT_QUEUE);
        // The channel is empty, and holds what the terminal keeps: each of these fits.
        let attached = v1::TerminalAttached {
            attachment: attachment.into(),
            pid: self.pid,
        };
        let _ = tx.try_send(output(terminal_output::Output::Attached(attached)));
        let kept: Vec<u8> = state.kept.iter().copied().collect();
        for chunk in kept.chunks(MAX_CHUNK) {
            let _ = tx.try_send(output(terminal_output::Output::Data(chunk.to_vec())));
        }
        let id = self.next_client.fetch_add(1, Ordering::Relaxed);
        state.clients.insert(id, Client { tx, size });
        Some((id, rx))
    }

    /// Gives the window this client's size, if it isn't already.
    async fn follow(&self, client: u64) -> Result<(), Status> {
        let size = {
            let mut state = self.state();
            let Some(size) = state.clients.get(&client).map(|c| c.size) else {
                return Ok(());
            };
            if state.size == size {
                return Ok(());
            }
            state.size = size;
            size
        };
        self.input
            .lock()
            .await
            .resize(pty_size(size)?)
            .map_err(|e| Status::internal(format!("resize: {e}")))
    }

    async fn typed(&self, client: u64, bytes: &[u8]) -> Result<(), Status> {
        self.follow(client).await?;
        // A program that stopped reading takes no more; the rest is dropped.
        let _ = self.input.lock().await.write_all(bytes).await;
        Ok(())
    }

    async fn resized(&self, client: u64, size: v1::TtySize) -> Result<(), Status> {
        pty_size(size)?;
        if let Some(c) = self.state().clients.get_mut(&client) {
            c.size = size;
        }
        self.follow(client).await
    }

    fn detach(&self, client: u64) {
        self.state().clients.remove(&client);
    }

    /// Keeps a chunk of output and gives it to every client; one too far behind is detached.
    fn output(&self, chunk: &[u8]) {
        let mut state = self.state();
        state.kept.extend(chunk);
        let over = state.kept.len().saturating_sub(state.keep);
        state.kept.drain(..over);
        state.clients.retain(|_, client| {
            client
                .tx
                .try_send(output(terminal_output::Output::Data(chunk.to_vec())))
                .is_ok()
        });
    }

    /// Its program exited: kills what is left of its group, and tells every client.
    fn exited(&self, code: i32) {
        let mut state = self.state();
        drop(state.group.take());
        for (_, client) in state.clients.drain() {
            let exited = terminal_output::Output::Exited(v1::Exited { code });
            let _ = client.tx.try_send(output(exited));
        }
    }

    fn info(&self, name: &TerminalName) -> v1::TerminalInfo {
        let state = self.state();
        v1::TerminalInfo {
            name: name.as_str().to_owned(),
            pid: self.pid,
            argv: self.argv.clone(),
            started_ns: self.started_ns,
            clients: u32::try_from(state.clients.len()).unwrap_or(u32::MAX),
            size: Some(state.size),
        }
    }
}

/// Starts a terminal's program, and the tasks that copy its output and wait for it.
fn open(
    terminals: &Arc<Mutex<BTreeMap<TerminalName, Arc<Terminal>>>>,
    name: TerminalName,
    program: v1::TerminalProgram,
    size: v1::TtySize,
    home: &std::path::Path,
    credentials: &crate::credentials::Credentials,
) -> Result<Arc<Terminal>, Status> {
    let argv = Argv::try_from(program.argv)?;
    let cwd = cwd(program.cwd, home)?;
    let launch = credentials.launch(argv.program(), env(program.env)?);
    let keep = Scrollback::try_from(program.scrollback)?.get();

    let (pty, pts) = pty_process::open().map_err(|e| Status::internal(format!("pty: {e}")))?;
    pty.resize(pty_size(size)?)
        .map_err(|e| Status::internal(format!("pty: {e}")))?;
    let mut child = pty_process::Command::new(&launch.program)
        .arg0(argv.program())
        .args(argv.args())
        .current_dir(cwd)
        .envs(launch.env)
        .spawn(pts)
        .map_err(|e| pty_spawn(argv.program(), e))?;
    let pid = child
        .id()
        .ok_or_else(|| Status::internal("the program ended before it started"))?;
    let (mut from, input) = pty.into_split();

    let terminal = Arc::new(Terminal {
        pid,
        argv: argv.into(),
        started_ns: crate::background::now_ns(),
        input: tokio::sync::Mutex::new(input),
        state: Mutex::new(State {
            kept: VecDeque::new(),
            keep,
            clients: HashMap::new(),
            size,
            group: Some(Group::new(pid)?),
        }),
        next_client: AtomicU64::new(0),
    });

    let copying = {
        let terminal = terminal.clone();
        tokio::spawn(async move {
            let mut chunk = vec![0; MAX_CHUNK];
            // A terminal whose processes have all exited reads as an error on Linux.
            while let Ok(n @ 1..) = from.read(&mut chunk).await {
                terminal.output(&chunk[..n]);
            }
        })
    };
    let terminals = terminals.clone();
    let waiting = terminal.clone();
    tokio::spawn(async move {
        let code = match child.wait().await {
            Ok(status) => code(status),
            // It can't be waited for; it is treated as killed.
            Err(_) => 128 + Signal::SIGKILL as i32,
        };
        // Whatever is left of its group goes with it, so its output ends too.
        drop(waiting.state().group.take());
        let _ = copying.await;
        {
            let mut open = lock(&terminals);
            if open.get(&name).is_some_and(|t| Arc::ptr_eq(t, &waiting)) {
                open.remove(&name);
            }
        }
        waiting.exited(code);
    });
    Ok(terminal)
}

type Outputs = ReceiverStream<Result<v1::TerminalOutput, Status>>;

#[tonic::async_trait]
impl terminals_server::Terminals for Terminals {
    type AttachStream = Outputs;

    async fn attach(
        &self,
        request: Request<Streaming<v1::TerminalInput>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        let mut inputs = request.into_inner();
        let attach = match inputs.message().await?.and_then(|i| i.input) {
            Some(terminal_input::Input::Attach(attach)) => attach,
            _ => return Err(status::first("attach")),
        };
        let name = TerminalName::try_from(attach.name)?;
        let size = attach
            .size
            .ok_or_else(|| Status::invalid_argument("attach needs a size"))?;
        pty_size(size)?;

        let (terminal, attachment) = {
            let mut open_terminals = self.open();
            match (open_terminals.get(&name), attach.open) {
                (Some(terminal), _) => (terminal.clone(), v1::Attachment::Joined),
                (None, Some(program)) => {
                    let terminal = open(
                        &self.open,
                        name.clone(),
                        program,
                        size,
                        &self.home,
                        &self.credentials,
                    )?;
                    open_terminals.insert(name.clone(), terminal.clone());
                    (terminal, v1::Attachment::Opened)
                }
                (None, None) => {
                    return Err(Status::not_found(format!("{name}: no such terminal")));
                }
            }
        };
        let (client, rx) = terminal
            .attach(attachment, size)
            .ok_or_else(|| Status::not_found(format!("{name}: no such terminal")))?;
        terminal.follow(client).await?;

        tokio::spawn(async move {
            loop {
                let applied = match inputs.message().await {
                    Ok(Some(input)) => match input.input {
                        Some(terminal_input::Input::Stdin(bytes)) => {
                            terminal.typed(client, &bytes).await
                        }
                        Some(terminal_input::Input::Resize(size)) => {
                            terminal.resized(client, size).await
                        }
                        Some(terminal_input::Input::Attach(_)) | None => {
                            Err(Status::invalid_argument("after attach: stdin or resize"))
                        }
                    },
                    // The client detached, or its call broke.
                    Ok(None) | Err(_) => break,
                };
                if let Err(status) = applied {
                    let tx = terminal.state().clients.get(&client).map(|c| c.tx.clone());
                    if let Some(tx) = tx {
                        let _ = tx.send(Err(status)).await;
                    }
                    break;
                }
            }
            terminal.detach(client);
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn list(
        &self,
        _: Request<v1::ListTerminalsRequest>,
    ) -> Result<Response<v1::ListTerminalsResponse>, Status> {
        let terminals = self
            .open()
            .iter()
            .map(|(name, terminal)| terminal.info(name))
            .collect();
        Ok(Response::new(v1::ListTerminalsResponse { terminals }))
    }

    async fn close(
        &self,
        request: Request<v1::CloseTerminalRequest>,
    ) -> Result<Response<v1::CloseTerminalResponse>, Status> {
        let name = TerminalName::try_from(request.into_inner().name)?;
        let terminal = self
            .open()
            .get(&name)
            .cloned()
            .ok_or_else(|| Status::not_found(format!("{name}: no such terminal")))?;
        if let Some(group) = &terminal.state().group {
            group.signal(Signal::SIGKILL);
        }
        Ok(Response::new(v1::CloseTerminalResponse {}))
    }
}

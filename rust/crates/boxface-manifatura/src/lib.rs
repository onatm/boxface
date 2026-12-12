//! [manifatura](https://github.com/onatm/manifatura)'s `Env` on a Boxface VM.
//!
//! [`VmEnv`] is an `Env` whose files and commands are a VM's, through its guest agent: an
//! agent built with manifatura works in the VM with its tools unchanged, while the agent itself,
//! its model and its keys stay where it runs. Nothing from that machine's environment reaches
//! the VM; commands get the guest's own environment and the variables a spec names.
//!
//! The VM is the sandbox. A command that asks to run unsandboxed ([`ExecSpec::unsandboxed`])
//! runs in the VM like any other: there is no inner sandbox to leave, and nowhere else to run.
//!
//! ```no_run
//! use std::time::Duration;
//! use boxface_client::{Guest, connect};
//! use boxface_manifatura::VmEnv;
//! use boxface_proto::GuestPath;
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let options = connect::Options {
//!     connect_timeout: Duration::from_secs(5),
//!     keepalive: Duration::from_secs(30),
//! };
//! let channel = connect::firecracker("/run/vm/v.sock".as_ref(), 1026, &options).await?;
//! let env = VmEnv::new(
//!     Guest::new(channel),
//!     GuestPath::try_from("/home/dev/project")?,
//!     GuestPath::try_from("/home/dev/.cache/agent")?,
//! )
//! .await?;
//! // Give `env` to manifatura's runtime: `Runtime::builder().env(env)`.
//! # Ok(())
//! # }
//! ```

use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use boxface_client::{Control, ErrorKind, Event, Exec, Guest, Signal, Spawn, TtySize};
use boxface_proto::{Argv, GuestPath, MAX_CHUNK, Variable};
use manifatura_core::{
    DirEntry, Env, ExecSpec, FileKind, Process, ProcessInput, SpawnSpec, Spawned, Stat, async_trait,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::JoinHandle;

/// manifatura's `Env` on one VM, through its guest agent: files are the VM's, and commands
/// run in it. Cheap to clone; clones share the connection.
#[derive(Clone, Debug)]
pub struct VmEnv {
    guest: Guest,
    cwd: PathBuf,
    temp_dir: PathBuf,
    description: String,
}

impl VmEnv {
    /// An env on the VM `guest` reaches, with `cwd` as the workspace and `temp_dir` as its
    /// scratch directory. Both are the VM's paths, and should exist: nothing is assumed about
    /// the guest's layout. Asks the guest agent who it runs as, which also checks it answers.
    pub async fn new(
        guest: Guest,
        cwd: GuestPath,
        temp_dir: GuestPath,
    ) -> Result<Self, boxface_client::Error> {
        let info = guest.info().await?;
        Ok(Self {
            guest,
            cwd: cwd.as_path().to_owned(),
            temp_dir: temp_dir.as_path().to_owned(),
            description: format!(
                "Boxface VM, as {} (guest agent revision {})",
                info.user, info.revision
            ),
        })
    }

    /// The guest agent's client, for calls `Env` doesn't have: background processes, ports.
    pub fn guest(&self) -> &Guest {
        &self.guest
    }

    /// `path` resolved against the workspace, as the guest protocol names it.
    fn path(&self, path: &Path) -> io::Result<GuestPath> {
        let resolved = self.resolve(path);
        let text = resolved.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{}: not UTF-8", resolved.display()),
            )
        })?;
        GuestPath::try_from(text).map_err(invalid)
    }
}

#[async_trait]
impl Env for VmEnv {
    fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn temp_dir(&self) -> &Path {
        &self.temp_dir
    }

    fn describe(&self) -> String {
        self.description.clone()
    }

    fn is_local(&self) -> bool {
        false
    }

    async fn exec(&self, spec: ExecSpec) -> io::Result<Box<dyn Process>> {
        let argv = Argv::try_from(spec.argv).map_err(invalid)?;
        let cwd = self.path(spec.cwd.as_deref().unwrap_or(&self.cwd))?;
        let mut command =
            Exec::new(argv, self.path(&spec.stdout)?, self.path(&spec.stderr)?).cwd(cwd);
        for variable in spec.env {
            command = command.env(Variable::try_from(variable).map_err(invalid)?);
        }
        if spec.stdin.is_some() {
            command = command.stdin();
        }
        if let Some(size) = spec.tty {
            command = command.tty(TtySize {
                rows: size.rows,
                cols: size.cols,
            });
        }
        let execution = self.guest.exec(command).await.map_err(io_error)?;
        let control = execution.control();
        if let Some(bytes) = spec.stdin {
            // Written beside the command, so one that doesn't read its input can't hold up
            // the call.
            let control = control.clone();
            tokio::spawn(async move {
                if control.stdin(&bytes).await.is_ok() {
                    let _ = control.close_stdin().await;
                }
            });
        }
        let pid = execution.pid();
        let call = tokio::spawn(async move { execution.wait().await.map_err(io_error) });
        Ok(Box::new(VmProcess::new(
            pid,
            control,
            call,
            spec.tty.is_some(),
        )))
    }

    async fn spawn(&self, spec: SpawnSpec) -> io::Result<Spawned> {
        let argv = Argv::try_from(spec.argv).map_err(invalid)?;
        let cwd = self.path(spec.cwd.as_deref().unwrap_or(&self.cwd))?;
        let mut program = Spawn::new(argv).cwd(cwd);
        for variable in spec.env {
            program = program.env(Variable::try_from(variable).map_err(invalid)?);
        }
        let spawned = self.guest.spawn(program).await.map_err(io_error)?;
        let control = spawned.control();
        let pid = spawned.pid();

        let (stdin, mut from_stdin) = tokio::io::duplex(MAX_CHUNK);
        let (stdout, mut to_stdout) = tokio::io::duplex(MAX_CHUNK);
        let (stderr, mut to_stderr) = tokio::io::duplex(MAX_CHUNK);
        let feeder = control.clone();
        tokio::spawn(async move {
            let mut chunk = vec![0; MAX_CHUNK];
            while let Ok(n @ 1..) = from_stdin.read(&mut chunk).await {
                if feeder.stdin(&chunk[..n]).await.is_err() {
                    return;
                }
            }
            let _ = feeder.close_stdin().await;
        });
        let call = tokio::spawn(async move {
            let mut spawned = spawned;
            loop {
                // A pipe nobody reads any more is dropped, as a closed pipe's output is.
                match spawned.next().await.map_err(io_error)? {
                    Some(Event::Stdout(bytes)) => {
                        let _ = to_stdout.write_all(&bytes).await;
                    }
                    Some(Event::Stderr(bytes)) => {
                        let _ = to_stderr.write_all(&bytes).await;
                    }
                    Some(Event::Exited(code)) => return Ok(code),
                    None => {
                        return Err(io::Error::other(
                            "the program's call ended without its exit code",
                        ));
                    }
                }
            }
        });
        let process = VmProcess::new(pid, control, call, false);
        Ok(Spawned::new(stdin, stdout, stderr, Box::new(process)))
    }

    async fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let contents = self.guest.read(&self.path(path)?, 0, None).await;
        Ok(contents.map_err(io_error)?.bytes)
    }

    async fn read_tail(&self, path: &Path, max: u64) -> io::Result<(Vec<u8>, u64)> {
        let contents = self.guest.read_tail(&self.path(path)?, max).await;
        let contents = contents.map_err(io_error)?;
        Ok((contents.bytes, contents.len))
    }

    async fn read_range(&self, path: &Path, offset: u64, max: u64) -> io::Result<(Vec<u8>, u64)> {
        let contents = self.guest.read(&self.path(path)?, offset, Some(max)).await;
        let contents = contents.map_err(io_error)?;
        Ok((contents.bytes, contents.len))
    }

    async fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let path = self.path(path)?;
        self.guest.write(&path, bytes).await.map_err(io_error)?;
        Ok(())
    }

    async fn stat(&self, path: &Path) -> io::Result<Option<Stat>> {
        let stat = self.guest.stat(&self.path(path)?).await.map_err(io_error)?;
        Ok(stat.map(|stat| Stat {
            kind: kind(stat.kind),
            len: stat.len,
            modified: stat
                .modified
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        }))
    }

    async fn list(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let entries = self.guest.list(&self.path(path)?).await.map_err(io_error)?;
        Ok(entries
            .into_iter()
            .map(|entry| DirEntry {
                name: entry.name,
                kind: kind(entry.kind),
            })
            .collect())
    }

    async fn remove(&self, path: &Path, recursive: bool) -> io::Result<()> {
        let path = self.path(path)?;
        let removed = if recursive {
            self.guest.remove_all(&path).await
        } else {
            self.guest.remove(&path).await
        };
        removed.map_err(io_error)
    }
}

/// A command or program in the VM. Waiting is safe to cancel: the call runs in a task of its
/// own, which only dropping the process ends, and the guest agent then kills the command's
/// process group.
struct VmProcess {
    pid: u32,
    control: Control,
    call: Option<JoinHandle<io::Result<i32>>>,
    code: Option<i32>,
    /// What is typed into its terminal, until handed out.
    input: Option<Control>,
}

impl VmProcess {
    fn new(pid: u32, control: Control, call: JoinHandle<io::Result<i32>>, tty: bool) -> Self {
        Self {
            pid,
            input: tty.then(|| control.clone()),
            control,
            call: Some(call),
            code: None,
        }
    }

    fn signal(&mut self, signal: Signal) {
        match self.control.try_signal(signal) {
            Err(e) if e.kind() == ErrorKind::ResourceExhausted => {
                // Input sent before it fills the queue: send it once there is room.
                let control = self.control.clone();
                tokio::spawn(async move {
                    let _ = control.signal(signal).await;
                });
            }
            // Sent, or the call has ended and there is nothing to signal.
            _ => {}
        }
    }
}

#[async_trait]
impl Process for VmProcess {
    fn id(&self) -> Option<u32> {
        self.code.is_none().then_some(self.pid)
    }

    async fn wait(&mut self) -> io::Result<i32> {
        if let Some(code) = self.code {
            return Ok(code);
        }
        let call = self
            .call
            .as_mut()
            .ok_or_else(|| io::Error::other("the command's call has already failed"))?;
        let ended = call.await;
        self.call = None;
        let code = ended.map_err(io::Error::other)??;
        self.code = Some(code);
        Ok(code)
    }

    fn kill(&mut self) {
        self.signal(Signal::Kill);
    }

    fn interrupt(&mut self) {
        self.signal(Signal::Interrupt);
    }

    fn take_input(&mut self) -> Option<Box<dyn ProcessInput>> {
        self.input
            .take()
            .map(|control| Box::new(VmInput { control }) as Box<dyn ProcessInput>)
    }
}

impl Drop for VmProcess {
    fn drop(&mut self) {
        // Ending the call is what stops the command: the guest agent kills its group.
        if let Some(call) = self.call.take() {
            call.abort();
        }
    }
}

/// What is typed into a command's terminal.
struct VmInput {
    control: Control,
}

#[async_trait]
impl ProcessInput for VmInput {
    async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.control.stdin(bytes).await.map_err(io_error)
    }
}

fn kind(kind: boxface_client::FileKind) -> FileKind {
    match kind {
        boxface_client::FileKind::File => FileKind::File,
        boxface_client::FileKind::Dir => FileKind::Dir,
        boxface_client::FileKind::Symlink => FileKind::Symlink,
        boxface_client::FileKind::Other => FileKind::Other,
    }
}

fn invalid(e: boxface_proto::InvalidValue) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, e)
}

/// A guest agent's error as the `io::Error` an `Env` gives, keeping its message.
fn io_error(e: boxface_client::Error) -> io::Error {
    let kind = match e.kind() {
        ErrorKind::NotFound => io::ErrorKind::NotFound,
        ErrorKind::AlreadyExists => io::ErrorKind::AlreadyExists,
        ErrorKind::PermissionDenied => io::ErrorKind::PermissionDenied,
        ErrorKind::InvalidArgument => io::ErrorKind::InvalidInput,
        ErrorKind::Unimplemented => io::ErrorKind::Unsupported,
        ErrorKind::Unavailable => io::ErrorKind::NotConnected,
        ErrorKind::Ended => io::ErrorKind::BrokenPipe,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, e)
}

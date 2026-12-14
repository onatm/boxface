//! Credentials the host delivers: kept in memory, given to every program the guest agent
//! starts, and, with shims, to the commands a terminal's shell runs.
//!
//! A program gets, over the guest agent's own environment and in this order: `PATH` with the
//! shim directory first (with shims), the session's variables, those of the command its
//! program's file name names, and what its call gives, which wins. The program itself is found
//! on `PATH` past the shims: it has its command's variables already, and a shim would apply
//! them again over its call's.
//!
//! With shims, the guest agent keeps a directory, `0700`: `bin/` holds a shim for each command
//! delivered, and `credentials.sock` answers a shim's [`Lookup`](v1::Lookup). A shim runs
//! `boxface-guest run <dir> <command> <args>…`, which asks for the command's variables and
//! runs the real command, the first on `PATH` past `bin/`, with them. Shims follow every
//! delivery, so a shell opened before one gets its commands' variables.

use std::convert::Infallible;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use boxface_proto::{CommandName, Delivery, Variable, v1};
use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;
use tonic::{Request, Response, Status};

/// The most a message on the local socket may hold.
const MAX_LOCAL: u32 = 1 << 20;

/// The directory shims go in, made ready, with the socket they ask bound in it, and the
/// program they run: the guest agent's own binary, which answers `run`.
#[derive(Clone, Debug)]
pub struct Shims {
    dir: PathBuf,
    program: PathBuf,
    /// Bound when prepared, so a failure comes before the guest agent says it serves; taken
    /// once, by the first serve.
    listener: Arc<std::sync::Mutex<Option<std::os::unix::net::UnixListener>>>,
}

impl Shims {
    /// Makes `dir` `0700` with an empty `bin/` for shims running `program`, and binds the
    /// socket they ask, `0600`, replacing one left by an earlier run.
    pub fn prepare(dir: impl Into<PathBuf>, program: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        private_dir(&dir)?;
        let bin = dir.join("bin");
        if bin.exists() {
            std::fs::remove_dir_all(&bin)?;
        }
        private_dir(&bin)?;
        let socket = dir.join("credentials.sock");
        match std::fs::remove_file(&socket) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            dir,
            program: program.into(),
            listener: Arc::new(std::sync::Mutex::new(Some(listener))),
        })
    }

    /// Shims in `dir` as a shim sees them, to find its socket and its own directory.
    fn seen_from(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            program: PathBuf::new(),
            listener: Arc::default(),
        }
    }

    fn bin(&self) -> PathBuf {
        self.dir.join("bin")
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("credentials.sock")
    }
}

/// How to start a program: [`Credentials::launch`].
#[derive(Debug)]
pub(crate) struct Launch {
    /// The program to run, found past the shims; as given when it names a path or isn't
    /// found, so starting it fails as it would have.
    pub(crate) program: PathBuf,
    /// What it gets over the guest agent's environment.
    pub(crate) env: Vec<(String, String)>,
}

/// What was delivered last, and the shims that follow it.
#[derive(Clone, Debug)]
pub(crate) struct Credentials {
    held: Arc<RwLock<Delivery>>,
    shims: Option<Shims>,
}

impl Credentials {
    pub(crate) fn new(shims: Option<Shims>) -> Self {
        Self {
            held: Arc::default(),
            shims,
        }
    }

    fn held(&self) -> std::sync::RwLockReadGuard<'_, Delivery> {
        // Each change replaces the whole value, so a poisoned lock still holds a whole one.
        self.held
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// How to start `program`: where it is, and what it gets over the guest agent's
    /// environment, its call's `given` last.
    pub(crate) fn launch(&self, program: &str, given: Vec<Variable>) -> Launch {
        let mut env = Vec::new();
        if let Some(shims) = &self.shims {
            let bin = shims.bin().display().to_string();
            let path = match std::env::var("PATH") {
                Ok(path) if !path.is_empty() => format!("{bin}:{path}"),
                _ => bin,
            };
            env.push(("PATH".to_owned(), path));
        }
        let held = self.held();
        let command = Path::new(program)
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| CommandName::try_from(name).ok())
            .and_then(|name| held.commands.get(&name));
        let delivered = held.session.iter().chain(command.into_iter().flatten());
        env.extend(
            delivered
                .chain(given.iter())
                .map(|v| (v.name().to_owned(), v.value().to_owned())),
        );
        let found = match &self.shims {
            // A name without a `/` is looked up on the PATH it gets, past the shims.
            Some(shims) if !program.contains('/') => {
                let path = env
                    .iter()
                    .rev()
                    .find(|(name, _)| name == "PATH")
                    .map(|(_, path)| OsString::from(path))
                    .or_else(|| std::env::var_os("PATH"))
                    .unwrap_or_default();
                past(&shims.bin(), &path, program)
            }
            _ => None,
        };
        Launch {
            program: found.unwrap_or_else(|| PathBuf::from(program)),
            env,
        }
    }

    fn command(&self, name: &CommandName) -> Vec<Variable> {
        self.held().commands.get(name).cloned().unwrap_or_default()
    }

    /// Replaces what was delivered, and the shims with it.
    fn deliver(&self, delivery: Delivery) -> io::Result<()> {
        if let Some(shims) = &self.shims {
            write_shims(shims, delivery.commands.keys())?;
        }
        *self
            .held
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = delivery;
        Ok(())
    }

    /// Answers shims on their socket until the listener fails. Without shims, nothing.
    pub(crate) fn listen(&self) -> io::Result<Option<tokio::task::JoinHandle<()>>> {
        let Some(shims) = &self.shims else {
            return Ok(None);
        };
        let taken = shims
            .listener
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let listener = UnixListener::from_std(taken.ok_or_else(|| {
            io::Error::other("these shims are served already; prepare them again")
        })?)?;
        let credentials = self.clone();
        Ok(Some(tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let credentials = credentials.clone();
                tokio::spawn(async move {
                    if let Err(e) = answer(&credentials, stream).await {
                        tracing::warn!("a shim's lookup: {e}");
                    }
                });
            }
        })))
    }
}

fn private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Writes a shim for each command, and removes the others.
fn write_shims<'a>(
    shims: &Shims,
    commands: impl Iterator<Item = &'a CommandName>,
) -> io::Result<()> {
    let bin = shims.bin();
    let commands: Vec<&CommandName> = commands.collect();
    for entry in std::fs::read_dir(&bin)? {
        let entry = entry?;
        let keep = entry
            .file_name()
            .to_str()
            .is_some_and(|name| commands.iter().any(|c| c.as_str() == name));
        if !keep {
            std::fs::remove_file(entry.path())?;
        }
    }
    for command in commands {
        let script = format!(
            "#!/bin/sh\n# Runs {command} with the credentials Boxface delivers for it.\nexec {} run {} {command} \"$@\"\n",
            quote(&shims.program),
            quote(&shims.dir),
        );
        // A name never starts with `.`, so the file being written is never a shim.
        let partial = bin.join(format!(".{command}"));
        std::fs::write(&partial, script)?;
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o700))?;
        std::fs::rename(&partial, bin.join(command.as_str()))?;
    }
    Ok(())
}

/// A path in single quotes for `sh`.
fn quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}

async fn answer(credentials: &Credentials, mut stream: tokio::net::UnixStream) -> io::Result<()> {
    let length = stream.read_u32().await?;
    if length > MAX_LOCAL {
        return Err(io::Error::other(format!("a lookup of {length} bytes")));
    }
    let mut message = vec![0; length as usize];
    stream.read_exact(&mut message).await?;
    let lookup = v1::Lookup::decode(message.as_slice()).map_err(io::Error::other)?;
    let name = CommandName::try_from(lookup.command).map_err(io::Error::other)?;
    let reply = v1::CommandCredentials {
        variables: credentials
            .command(&name)
            .into_iter()
            .map(Into::into)
            .collect(),
        command: name.as_str().to_owned(),
    }
    .encode_to_vec();
    let length = u32::try_from(reply.len()).map_err(io::Error::other)?;
    stream.write_u32(length).await?;
    stream.write_all(&reply).await?;
    Ok(())
}

#[tonic::async_trait]
impl v1::credentials_server::Credentials for Credentials {
    async fn deliver(
        &self,
        request: Request<v1::Delivery>,
    ) -> Result<Response<v1::Delivered>, Status> {
        let delivery = Delivery::try_from(request.into_inner())?;
        let commands = delivery.commands.len();
        self.deliver(delivery)
            .map_err(|e| Status::internal(format!("shims: {e}")))?;
        tracing::info!(commands, "credentials delivered");
        Ok(Response::new(v1::Delivered {}))
    }
}

/// Why `boxface-guest run` couldn't run a command.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The command's name isn't one credentials are delivered for.
    #[error(transparent)]
    Name(#[from] boxface_proto::InvalidValue),
    /// The guest agent didn't answer.
    #[error("the guest agent's credentials ({socket}): {source}")]
    Lookup {
        /// Its socket.
        socket: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// No such command on `PATH` past the shims.
    #[error("{0}: not found on PATH")]
    NotFound(String),
    /// The command couldn't be run.
    #[error("{command}: {source}")]
    Exec {
        /// The command.
        command: PathBuf,
        /// Why.
        source: io::Error,
    },
}

/// `boxface-guest run <dir> <command> <args>…`, a shim's work: asks the guest agent whose
/// shims are in `dir` for `command`'s variables, and replaces this process with the real
/// command and them. It never runs the command without them: a failed lookup is an error.
pub fn run(dir: &Path, command: &str, args: &[OsString]) -> Result<Infallible, RunError> {
    let name = CommandName::try_from(command)?;
    let shims = Shims::seen_from(dir);
    let socket = shims.socket();
    let variables = lookup(&socket, &name).map_err(|source| RunError::Lookup {
        socket: socket.clone(),
        source,
    })?;
    let program = real(&shims.bin(), command)?;
    let error = std::process::Command::new(&program)
        .arg0(command)
        .args(args)
        .envs(
            variables
                .iter()
                .map(|v| (v.name.as_str(), v.value.as_str())),
        )
        .exec();
    Err(RunError::Exec {
        command: program,
        source: error,
    })
}

fn lookup(socket: &Path, name: &CommandName) -> io::Result<Vec<v1::Variable>> {
    let mut stream = std::os::unix::net::UnixStream::connect(socket)?;
    let message = v1::Lookup {
        command: name.as_str().to_owned(),
    }
    .encode_to_vec();
    let length = u32::try_from(message.len()).map_err(io::Error::other)?;
    stream.write_all(&length.to_be_bytes())?;
    stream.write_all(&message)?;
    let mut length = [0; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length);
    if length > MAX_LOCAL {
        return Err(io::Error::other(format!("an answer of {length} bytes")));
    }
    let mut reply = vec![0; length as usize];
    stream.read_exact(&mut reply)?;
    let reply = v1::CommandCredentials::decode(reply.as_slice()).map_err(io::Error::other)?;
    Ok(reply.variables)
}

/// The first `command` on this process's `PATH` that is a file someone may run, past the
/// shims' directory.
fn real(bin: &Path, command: &str) -> Result<PathBuf, RunError> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    past(bin, &path, command).ok_or_else(|| RunError::NotFound(command.to_owned()))
}

/// The first `command` on `path` that is a file someone may run, past `bin`.
fn past(bin: &Path, path: &std::ffi::OsStr, command: &str) -> Option<PathBuf> {
    let shims = bin.canonicalize().ok();
    for dir in std::env::split_paths(path) {
        if dir.as_os_str().is_empty() || dir.canonicalize().ok() == shims {
            continue;
        }
        let candidate = dir.join(command);
        let runnable = std::fs::metadata(&candidate)
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
        if runnable {
            return Some(candidate);
        }
    }
    None
}

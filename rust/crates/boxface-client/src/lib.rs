//! The host's side of Boxface's
//! [guest protocol](https://github.com/onatm/boxface/blob/main/rust/docs/guest-protocol.md):
//! a typed client for the guest agent in a VM. No caller sees protobuf or a gRPC status.
//!
//! | Item | What it is |
//! | --- | --- |
//! | [`connect`] | A channel to a guest agent: through a Firecracker VM's vsock socket, or a Unix socket |
//! | [`Guest`] | The calls: [`info`](Guest::info), commands, background processes, files and ports |
//! | [`Exec`], [`Execution`] | A command whose output goes to files, and its handle |
//! | [`Spawn`], [`Spawned`], [`Event`] | A program spoken to over pipes, its handle, and what it does |
//! | [`Control`], [`Signal`], [`TtySize`] | Input and signals for a running command |
//! | [`Background`], [`ProcessInfo`] | A command that outlives its call, and what is known of it |
//! | [`Forwarded`], [`ListeningPort`] | A TCP connection to a port in the guest, and a port something listens on |
//! | [`Error`], [`ErrorKind`] | A failed call, and what kind of failure it is |
//!
//! A command never outlives its handle: dropping an [`Execution`] or a [`Spawned`] ends the
//! call, and the guest agent kills the command's process group.
//!
//! ```no_run
//! use std::time::Duration;
//! use boxface_client::{Exec, Guest, connect};
//! use boxface_proto::{Argv, GuestPath};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let options = connect::Options {
//!     connect_timeout: Duration::from_secs(5),
//!     keepalive: Duration::from_secs(30),
//! };
//! let channel = connect::firecracker("/run/vm/v.sock".as_ref(), 1026, &options).await?;
//! let guest = Guest::new(channel);
//!
//! let log = GuestPath::try_from("/tmp/test.log")?;
//! let argv = Argv::try_from(vec!["cargo".to_owned(), "test".to_owned()])?;
//! let command = Exec::new(argv, log.clone(), log.clone()).cwd(GuestPath::try_from("/workspace")?);
//! let code = guest.exec(command).await?.wait().await?;
//! let output = guest.read_tail(&log, 4096).await?.bytes;
//! # Ok(())
//! # }
//! ```

mod background;
pub mod connect;
mod error;
mod ports;
mod process;
mod terminals;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use boxface_proto::v1::{
    self, agent_client::AgentClient, credentials_client::CredentialsClient,
    files_client::FilesClient, ports_client::PortsClient, process_client::ProcessClient,
    read_response, terminals_client::TerminalsClient, write_input,
};
use boxface_proto::{Delivery, GuestPath, MAX_CHUNK, MAX_MESSAGE, Port, ProcessName, TerminalName};
use tonic::transport::Channel;

pub use background::{Background, ProcessInfo};
pub use error::{Error, ErrorKind};
pub use ports::{Forwarded, ListeningPort};
pub use process::{Control, Event, Exec, Execution, Signal, Spawn, Spawned, TtySize};
pub use terminals::{
    Attach, Attachment, Terminal, TerminalControl, TerminalEvent, TerminalInfo, TerminalProgram,
};

/// The guest agent of one VM. Cheap to clone; every clone shares the channel.
#[derive(Clone, Debug)]
pub struct Guest {
    agent: AgentClient<Channel>,
    process: ProcessClient<Channel>,
    files: FilesClient<Channel>,
    ports: PortsClient<Channel>,
    terminals: TerminalsClient<Channel>,
    credentials: CredentialsClient<Channel>,
}

/// What [`Guest::info`] reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    /// The guest agent's version.
    pub agent: String,
    /// The protocol revision within v1 it speaks.
    pub revision: u32,
    /// The guest user every call runs as.
    pub user: String,
    /// That user's home.
    pub home: String,
}

/// What a path is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    /// A regular file.
    File,
    /// A directory.
    Dir,
    /// A symbolic link.
    Symlink,
    /// A socket, a device, a pipe.
    Other,
}

/// What [`Guest::stat`] reports about a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    /// What it is.
    pub kind: FileKind,
    /// Its length in bytes.
    pub len: u64,
    /// When it was last modified.
    pub modified: SystemTime,
}

/// An entry of a directory, from [`Guest::list`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    /// Its name in the directory.
    pub name: String,
    /// What it is; a symbolic link is not followed.
    pub kind: FileKind,
}

/// Part of a file, as [`Guest::read`] and [`Guest::read_tail`] return it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents {
    /// The bytes read.
    pub bytes: Vec<u8>,
    /// The file's length when it was opened, so a caller following a growing file, such as a
    /// command's output, knows where the next read starts and how much is left.
    pub len: u64,
}

impl Guest {
    /// The guest agent at the other end of `channel`, from [`connect`].
    pub fn new(channel: Channel) -> Self {
        Self {
            agent: AgentClient::new(channel.clone())
                .max_decoding_message_size(MAX_MESSAGE)
                .max_encoding_message_size(MAX_MESSAGE),
            process: ProcessClient::new(channel.clone())
                .max_decoding_message_size(MAX_MESSAGE)
                .max_encoding_message_size(MAX_MESSAGE),
            files: FilesClient::new(channel.clone())
                .max_decoding_message_size(MAX_MESSAGE)
                .max_encoding_message_size(MAX_MESSAGE),
            ports: PortsClient::new(channel.clone())
                .max_decoding_message_size(MAX_MESSAGE)
                .max_encoding_message_size(MAX_MESSAGE),
            credentials: CredentialsClient::new(channel.clone())
                .max_decoding_message_size(MAX_MESSAGE)
                .max_encoding_message_size(MAX_MESSAGE),
            terminals: TerminalsClient::new(channel)
                .max_decoding_message_size(MAX_MESSAGE)
                .max_encoding_message_size(MAX_MESSAGE),
        }
    }

    /// What the guest agent is, and who it runs as.
    pub async fn info(&self) -> Result<Info, Error> {
        let info = self.agent.clone().info(v1::InfoRequest {}).await?;
        let info = info.into_inner();
        Ok(Info {
            agent: info.agent,
            revision: info.revision,
            user: info.user,
            home: info.home,
        })
    }

    /// Starts a command whose output goes to files.
    pub async fn exec(&self, command: Exec) -> Result<Execution, Error> {
        process::exec(&mut self.process.clone(), command).await
    }

    /// Starts a program spoken to over pipes.
    pub async fn spawn(&self, command: Spawn) -> Result<Spawned, Error> {
        process::spawn(&mut self.process.clone(), command).await
    }

    /// Starts a background process, and returns its process id. [`ErrorKind::AlreadyExists`]
    /// while one by that name runs; one that has ended is replaced.
    pub async fn start(&self, process: Background) -> Result<u32, Error> {
        let started = self.process.clone().start(process.into_request()).await?;
        Ok(started.into_inner().pid)
    }

    /// The background processes, by name, including those that have ended until they are
    /// started again.
    pub async fn processes(&self) -> Result<Vec<ProcessInfo>, Error> {
        let request = v1::ListProcessesRequest {};
        let listed = self.process.clone().list(request).await?.into_inner();
        listed
            .processes
            .into_iter()
            .map(TryInto::try_into)
            .collect()
    }

    /// Signals a background process's group. [`ErrorKind::NotFound`] for an unknown name,
    /// [`ErrorKind::FailedPrecondition`] for one that has ended.
    pub async fn stop(&self, name: &ProcessName, signal: Signal) -> Result<(), Error> {
        let request = v1::StopRequest {
            name: name.as_str().to_owned(),
            signal: v1::Signal::from(signal).into(),
        };
        self.process.clone().stop(request).await?;
        Ok(())
    }

    /// Opens a TCP connection to `port` on the guest's `127.0.0.1`. [`ErrorKind::NotFound`]
    /// when nothing listens there.
    pub async fn forward(&self, port: Port) -> Result<Forwarded, Error> {
        ports::forward(&mut self.ports.clone(), port).await
    }

    /// Attaches to a terminal, opening it first when [`Attach::or_open`] says how.
    pub async fn attach(&self, attach: Attach) -> Result<Terminal, Error> {
        terminals::attach(&mut self.terminals.clone(), attach).await
    }

    /// The terminals open, by name.
    pub async fn terminals(&self) -> Result<Vec<TerminalInfo>, Error> {
        let request = v1::ListTerminalsRequest {};
        let listed = self.terminals.clone().list(request).await?.into_inner();
        listed
            .terminals
            .into_iter()
            .map(TryInto::try_into)
            .collect()
    }

    /// Kills a terminal's process group; its clients get [`TerminalEvent::Exited`].
    /// [`ErrorKind::NotFound`] when it isn't open.
    pub async fn close_terminal(&self, name: &TerminalName) -> Result<(), Error> {
        let request = v1::CloseTerminalRequest {
            name: name.as_str().to_owned(),
        };
        self.terminals.clone().close(request).await?;
        Ok(())
    }

    /// Gives the guest agent the credentials its programs get, replacing what it held: the
    /// session's variables for every program it starts, and each command's for the programs
    /// with that file name and, through shims, the commands a terminal's shell runs. The
    /// guest agent keeps them in memory only; [`Delivery::default`] clears them.
    pub async fn deliver(&self, delivery: &Delivery) -> Result<(), Error> {
        let request = v1::Delivery::from(delivery.clone());
        self.credentials.clone().deliver(request).await?;
        Ok(())
    }

    /// The TCP ports something listens on in the guest.
    pub async fn listening(&self) -> Result<Vec<ListeningPort>, Error> {
        let request = v1::ListeningRequest {};
        let listening = self.ports.clone().listening(request).await?.into_inner();
        listening.ports.into_iter().map(TryInto::try_into).collect()
    }

    /// Reads a file from byte `offset`, at most `max` bytes, or to the end when `max` is
    /// `None`, with the file's length.
    pub async fn read(
        &self,
        path: &GuestPath,
        offset: u64,
        max: Option<u64>,
    ) -> Result<Contents, Error> {
        let request = v1::ReadRequest {
            path: path.clone().into(),
            offset,
            max,
        };
        let outputs = self.files.clone().read(request).await?.into_inner();
        collect(outputs).await
    }

    /// Reads the last `max` bytes of a file, or all of it when it is shorter, with the file's
    /// length.
    pub async fn read_tail(&self, path: &GuestPath, max: u64) -> Result<Contents, Error> {
        let request = v1::ReadTailRequest {
            path: path.clone().into(),
            max,
        };
        let outputs = self.files.clone().read_tail(request).await?.into_inner();
        collect(outputs).await
    }

    /// Writes a whole file, creating its parent directories. A reader never sees half of it.
    /// Returns the bytes written.
    pub async fn write(&self, path: &GuestPath, contents: &[u8]) -> Result<u64, Error> {
        let path = write_input::Input::Path(path.clone().into());
        let chunks = contents
            .chunks(MAX_CHUNK)
            .map(|c| write_input::Input::Data(c.to_vec()));
        let inputs: Vec<_> = std::iter::once(path)
            .chain(chunks)
            .map(|input| v1::WriteInput { input: Some(input) })
            .collect();
        let written = self.files.clone().write(tokio_stream::iter(inputs)).await?;
        Ok(written.into_inner().written)
    }

    /// What a path is, following a symbolic link; `None` when it doesn't exist.
    pub async fn stat(&self, path: &GuestPath) -> Result<Option<Stat>, Error> {
        let request = v1::StatRequest {
            path: path.clone().into(),
        };
        let Some(stat) = self.files.clone().stat(request).await?.into_inner().stat else {
            return Ok(None);
        };
        Ok(Some(Stat {
            kind: kind(stat.kind)?,
            len: stat.len,
            modified: UNIX_EPOCH + Duration::from_nanos(stat.modified_ns),
        }))
    }

    /// A directory's entries, in no particular order.
    pub async fn list(&self, path: &GuestPath) -> Result<Vec<DirEntry>, Error> {
        let request = v1::ListRequest {
            path: path.clone().into(),
        };
        let listing = self.files.clone().list(request).await?.into_inner();
        listing
            .entries
            .into_iter()
            .map(|entry| {
                Ok(DirEntry {
                    kind: kind(entry.kind)?,
                    name: entry.name,
                })
            })
            .collect()
    }

    /// Removes a file, a symbolic link (not what it points at) or an empty directory.
    pub async fn remove(&self, path: &GuestPath) -> Result<(), Error> {
        self.remove_path(path, false).await
    }

    /// Removes a path, and everything in it when it is a directory.
    pub async fn remove_all(&self, path: &GuestPath) -> Result<(), Error> {
        self.remove_path(path, true).await
    }

    async fn remove_path(&self, path: &GuestPath, recursive: bool) -> Result<(), Error> {
        let request = v1::RemoveRequest {
            path: path.clone().into(),
            recursive,
        };
        self.files.clone().remove(request).await?;
        Ok(())
    }
}

/// Collects a read: `opened`, then data.
async fn collect(mut outputs: tonic::Streaming<v1::ReadResponse>) -> Result<Contents, Error> {
    let Some(read_response::Output::Opened(opened)) =
        outputs.message().await?.and_then(|r| r.output)
    else {
        return Err(Error::protocol("expected opened"));
    };
    let mut bytes = Vec::new();
    while let Some(output) = outputs.message().await? {
        match output.output {
            Some(read_response::Output::Data(data)) => bytes.extend(data),
            _ => return Err(Error::protocol("expected data")),
        }
    }
    Ok(Contents {
        bytes,
        len: opened.len,
    })
}

fn kind(kind: i32) -> Result<FileKind, Error> {
    match v1::FileKind::try_from(kind) {
        Ok(v1::FileKind::File) => Ok(FileKind::File),
        Ok(v1::FileKind::Dir) => Ok(FileKind::Dir),
        Ok(v1::FileKind::Symlink) => Ok(FileKind::Symlink),
        Ok(v1::FileKind::Other) => Ok(FileKind::Other),
        Ok(v1::FileKind::Unspecified) | Err(_) => {
            Err(Error::protocol(format!("{kind}: not a file kind")))
        }
    }
}

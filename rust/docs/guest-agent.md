# The guest agent and its client

`boxface-guest` is the program in each VM that runs commands and works with files for the host. `boxface-client` is how the host calls it. They speak the [guest protocol](guest-protocol.md): gRPC over vsock in a VM, or over a Unix socket anywhere else.

Both are libraries first. The `boxface-guest` binary is a few lines that read [`guest.toml`](configuration.md), serve on vsock and send the ready signal. An app that wants the guest agent somewhere else, such as on a machine of its own or in a test, embeds `Guest` and gives it connections.

## Serving

`Guest::new()` takes the user the process runs as, and that user's home. `Guest::serve` serves on every connection a stream yields, until the stream ends:

```rust
use boxface_guest::Guest;
use tokio_stream::wrappers::UnixListenerStream;

let listener = tokio::net::UnixListener::bind("/tmp/guest.sock")?;
Guest::new()?.serve(UnixListenerStream::new(listener)).await?;
```

In a VM, `boxface_guest::vsock::incoming(port)` yields the host's connections and closes any other, and `vsock::announce_ready(port, retry)` tells the host the guest agent serves. That is all the binary does.

The guest agent runs as the guest user, not as root. Its systemd unit names the user with `User=`, so everything a command runs or touches is that user's, and the guest agent can't do anything the user can't.

## Connecting

`boxface_client::connect` makes a channel, and `Guest::new(channel)` wraps it:

```rust
use std::time::Duration;
use boxface_client::{Guest, connect};

let options = connect::Options {
    connect_timeout: Duration::from_secs(5),
    keepalive: Duration::from_secs(30),
};
let guest = Guest::new(connect::firecracker(vsock_uds, 1026, &options).await?);
```

| Function | Connects |
| --- | --- |
| `connect::firecracker(uds, port, &options)` | through a Firecracker VM's vsock Unix socket (`uds_path`), with Firecracker's `CONNECT` handshake |
| `connect::unix(path, &options)` | to a guest agent serving on a Unix socket |

A channel carries every call over one connection, opens it again when it breaks, and pings it when idle. `Guest` is cheap to clone, and the clones share the channel.

## Running commands

`Guest::exec` runs a command whose output goes to files, as manifatura's `Env::exec` does:

```rust
use boxface_client::Exec;
use boxface_proto::{Argv, GuestPath};

let log = GuestPath::try_from("/tmp/build.log")?;
let argv = Argv::try_from(vec!["cargo".to_owned(), "build".to_owned()])?;
let command = Exec::new(argv, log.clone(), log.clone()).cwd(GuestPath::try_from("/workspace")?);
let code = guest.exec(command).await?.wait().await?;
let tail = guest.read_tail(&log, 4096).await?;
```

`Exec` also takes variables (`env`), streamed stdin (`stdin`) and a terminal (`tty`). `Guest::spawn` runs a program spoken to over pipes, such as an MCP server on stdio, and `Spawned::next` yields what it writes and how it exits.

**A command never outlives its handle.** Dropping an `Execution` or a `Spawned` ends the call, and the guest agent kills the command's process group: a cancelled agent turn leaves nothing behind. When the command exits, what is left of its group is killed too. Programs meant to keep running are background processes, which come next.

**Control from another task.** `control()` returns a `Control` that sends stdin, signals and terminal sizes. Clone it freely: one task waits while another sends `Signal::Interrupt`. Once the handle is gone, a `Control` fails with `ErrorKind::Ended`.

## Files

| Call | Does |
| --- | --- |
| `read(path, offset, max)` | reads part of a file, or to its end when `max` is `None` |
| `read_tail(path, max)` | reads its last `max` bytes |
| `write(path, contents)` | writes a whole file, creating parent directories; a reader never sees half of it, and an existing file keeps its permissions |
| `stat(path)` | what a path is, or `None` when it doesn't exist |
| `list(path)` | a directory's entries |
| `remove(path)`, `remove_all(path)` | removes a file, a link or an empty directory; or a whole tree |

## Errors

Every call returns `Result<_, boxface_client::Error>`. `Error::kind()` says what to act on: `NotFound`, `AlreadyExists`, `PermissionDenied`, `InvalidArgument`, `FailedPrecondition`, `ResourceExhausted`, `Unimplemented` (the image's guest agent is older than the host), `Unavailable` (the guest can't be reached), `Ended`, `Protocol` or `Internal`. `Error::message()` is for logs.

Paths, commands and variables are checked before they are sent: a `GuestPath` is absolute, an `Argv` is never empty, and a `Variable`'s name is valid. So a call can't be malformed by mistake, and a variable's value never appears in `Debug` output.

## Not built yet

Background processes (`Process.Start`, `List`, `Stop`), port forwarding and listening ports answer `Unimplemented` until the next step of Phase 1.

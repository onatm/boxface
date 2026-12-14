# The guest agent and its client

`boxface-guest` is the program in each VM that runs commands, works with files and reaches ports for the host. `boxface-client` is how the host calls it. "Guest agent" is the usual name for such a daemon, as in QEMU's guest agent; it has nothing to do with AI. Whatever drives the VM, whether a person's tools, a CI runner, an editor or a coding agent, uses the same calls. They speak the [guest protocol](guest-protocol.md): gRPC over vsock in a VM, or over a Unix socket anywhere else.

Both are libraries first. The `boxface-guest` binary is a few lines that read [`guest.toml`](configuration.md), serve on vsock and tell systemd they serve. An app that wants the guest agent somewhere else, such as on a machine of its own or in a test, embeds `Guest` and gives it connections.

## Serving

`Guest::new()` takes the user the process runs as, and that user's home. `Guest::serve` serves on every connection a stream yields, until the stream ends:

```rust
use boxface_guest::Guest;
use tokio_stream::wrappers::UnixListenerStream;

let listener = tokio::net::UnixListener::bind("/tmp/guest.sock")?;
Guest::new()?.serve(UnixListenerStream::new(listener)).await?;
```

`Guest::shims(Shims::new(dir, program))` keeps shims for the commands credentials are delivered for, in `dir`, running `program`, the guest agent's own binary; without them, credentials reach the programs the guest agent starts, but not what those start.

In a VM, `boxface_guest::vsock::incoming(port)` yields the host's connections and closes any other. That, telling systemd it serves, and keeping shims in the `shims` directory `guest.toml` names, is all the binary does. `boxface-guest run <dir> <command> <args>…` is what a shim runs.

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
| `connect::through(&options, connect)` | over the connections a function opens, such as tunnels: `boxface-api-client`'s `ApiClient::guest` reaches a guest through the API this way |

`connect::vsock(uds, port)` opens one connection through a VM's vsock socket, past Firecracker's handshake, for an app that relays the guest protocol's bytes itself, as Boxface's API does for its tunnel.

A channel carries every call over one connection, opens it again when it breaks, and pings it when idle. `Guest` is cheap to clone, and the clones share the channel.

## Running commands

`Guest::exec` runs a command whose output goes to files. Output of any length stays in the guest, and the caller reads the part it needs, often the end:

```rust
use boxface_client::Exec;
use boxface_proto::{Argv, GuestPath};

let log = GuestPath::try_from("/tmp/build.log")?;
let argv = Argv::try_from(vec!["cargo".to_owned(), "build".to_owned()])?;
let command = Exec::new(argv, log.clone(), log.clone()).cwd(GuestPath::try_from("/workspace")?);
let code = guest.exec(command).await?.wait().await?;
let tail = guest.read_tail(&log, 4096).await?.bytes;
```

`Exec` also takes variables (`env`), streamed stdin (`stdin`) and a terminal (`tty`). `Guest::spawn` runs a program spoken to over pipes, such as a language server, and `Spawned::next` yields what it writes and how it exits.

**A command never outlives its handle.** Dropping an `Execution` or a `Spawned` ends the call, and the guest agent kills the command's process group, so cancelled work leaves nothing behind. When the command exits, what is left of its group is killed too. Programs meant to keep running are background processes.

**Control from another task.** `control()` returns a `Control` that sends stdin, signals and terminal sizes. Clone it freely: one task waits while another sends `Signal::Interrupt`. Once the handle is gone, a `Control` fails with `ErrorKind::Ended`. Code that can't wait, such as a synchronous `kill` or a `Drop`, uses `try_signal`, which queues the signal and returns at once.

## Background processes

A dev server, a watcher or a long build keeps running after the call that started it. `Guest::start` runs one under a name, with its output in a log file:

```rust
use boxface_client::{Background, Signal};
use boxface_proto::{Argv, GuestPath, ProcessName};

let name = ProcessName::try_from("web".to_owned())?;
let argv = Argv::try_from(vec!["npm".to_owned(), "run".to_owned(), "dev".to_owned()])?;
let log = GuestPath::try_from("/tmp/web.log")?;
guest.start(Background::new(name.clone(), argv, log.clone()).cwd(GuestPath::try_from("/workspace")?)).await?;

let recent = guest.read_tail(&log, 8192).await?.bytes;
guest.stop(&name, Signal::Terminate).await?;
```

`Guest::processes` lists them by name, with each one's exit code once it has ended. A name can be started again once its process has ended, not while it runs. When the guest agent stops, its background processes stop with it.

## Terminals

A terminal is a shell, or any program, on a PTY that outlives the clients attached to it. `Guest::attach` attaches to one by name, opening it first when `or_open` says how; any number of clients attach at once, each gets what the terminal kept of its output, and every one may type:

```rust
use boxface_client::{Attach, TerminalEvent, TerminalProgram, TtySize};
use boxface_proto::{Argv, Scrollback, TerminalName, Variable};

let shell = TerminalProgram::new(Argv::try_from(vec!["bash".to_owned(), "-l".to_owned()])?, Scrollback::try_from(256 * 1024)?)
    .env(Variable::try_from(("TERM".to_owned(), "xterm-256color".to_owned()))?);
let attach = Attach::new(TerminalName::try_from("main")?, TtySize { rows: 24, cols: 80 }).or_open(shell);
let mut terminal = guest.attach(attach).await?;

let control = terminal.control();
control.stdin(b"ls\n").await?;
while let Some(event) = terminal.next().await? {
    match event {
        TerminalEvent::Output(bytes) => print(&bytes),
        TerminalEvent::Exited(code) => println!("exited {code}"),
    }
}
```

Dropping the `Terminal` detaches; the program runs on, and `Attach::new` without `or_open` finds it again. `attachment()` says whether this attach opened it. The window takes the size of the client that last attached, typed or resized. A client that reads too slowly for its program is detached, and `next` returns `ErrorKind::Ended`; it may attach again. `Guest::terminals` lists them, and `Guest::close_terminal` kills one, which every client sees as `Exited`.

The guest agent sets nothing in a terminal's environment: a client that wants `TERM`, or a login shell, says so.

## Files

| Call | Does |
| --- | --- |
| `read(path, offset, max)` | reads part of a file, or to its end when `max` is `None` |
| `read_tail(path, max)` | reads its last `max` bytes |
| `write(path, contents)` | writes a whole file, creating parent directories; a reader never sees half of it, and an existing file keeps its permissions |
| `stat(path)` | what a path is, or `None` when it doesn't exist |
| `list(path)` | a directory's entries |
| `remove(path)`, `remove_all(path)` | removes a file, a link or an empty directory; or a whole tree |

`read` and `read_tail` return `Contents`: the bytes, and the file's length when it was opened. A caller following a command's output reads from where it stopped, and knows how much is left, without a separate `stat`.

## Ports

`Guest::forward(port)` opens a TCP connection to a port on the guest's `127.0.0.1`. The `Forwarded` it returns reads and writes like a socket, so the host relays a connection of its own with `tokio::io::copy_bidirectional`. That is all a preview of a dev server needs:

```rust
let (mut browser, _) = listener.accept().await?;
let mut guest_side = guest.forward(Port::try_from(3000)?).await?;
tokio::io::copy_bidirectional(&mut browser, &mut guest_side).await?;
```

`Guest::listening` lists the ports something listens on, with the program for the guest user's own processes. It reads `/proc`, so it needs a Linux guest; elsewhere it is `Unimplemented`.

## Credentials

`Guest::deliver(&delivery)` gives the guest agent the credentials its programs get, replacing what it held; `Delivery::default()` clears them.

```rust
let delivery = Delivery {
    session: vec![Variable::try_from(("EDITOR_TOKEN".to_owned(), token))?],
    commands: [(CommandName::try_from("gh")?, vec![Variable::try_from(("GH_TOKEN".to_owned(), gh))?])].into(),
};
guest.deliver(&delivery).await?;
```

Every program started afterwards gets the session's variables, and those of its command when its `argv[0]`'s file name is one, under what its call gives. With shims, a terminal's shell finds a shim for each command first on `PATH`, so `gh` typed there gets `gh`'s variables, the latest delivered. The [guest protocol](guest-protocol.md#credentials) says how.

## Errors

Every call returns `Result<_, boxface_client::Error>`. `Error::kind()` says what to act on: `NotFound`, `AlreadyExists`, `PermissionDenied`, `InvalidArgument`, `FailedPrecondition`, `ResourceExhausted`, `Unimplemented` (the image's guest agent is older than the host), `Unavailable` (the guest can't be reached), `Ended`, `Protocol` or `Internal`. `Error::message()` is for logs.

Paths, commands and variables are checked before they are sent: a `GuestPath` is absolute, an `Argv` is never empty, and a `Variable`'s name is valid. So a call can't be malformed by mistake, and a variable's value never appears in `Debug` output.


## Testing

`boxface-testing`'s `GuestHarness` serves the guest agent on a Unix socket in a temporary directory, as the user running the tests, and connects a `Guest` to it. Code that talks to a guest agent is tested on any machine, without a VM:

```rust
use boxface_testing::GuestHarness;

let harness = GuestHarness::start().await?;
let file = harness.path("notes.txt")?;
harness.guest().write(&file, b"hello").await?;
```

`root()` is the temporary directory as the guest agent sees it, for the test's files; `socket()` is the socket, for a test that connects a client of its own.

## In an image

`task rust:guest` builds the guest agent as a static Linux binary, `bin/linux-amd64/boxface-guest`. Run it on Linux, such as the host that builds images, after `rustup target add x86_64-unknown-linux-musl`; CI builds and checks the same binary. Image builds add it when `BOXFACE_GUEST` names that binary:

```sh
BOXFACE_GUEST=$PWD/bin/linux-amd64/boxface-guest images/image.sh
```

The build installs `images/guest-agent/`: the systemd unit `boxface-guest.service`, which runs it as `dev` with the environment from `/etc/environment`; `/etc/boxface/guest.toml`; `/etc/profile.d/zz-boxface-shims.sh`, which puts the shims, in the unit's `RuntimeDirectory`, first on a login shell's `PATH`, after the other profile scripts have put theirs; and a drop-in that makes `boxface-ready.service` wait for it. The [image contract](../../docs/designs/guest.md#image-contract) checks these whenever the binary is in the image. Stopping the unit stops every command and background process the guest agent started.

The guest agent is optional while the Go version is the one in use; it becomes part of every image when the Rust server replaces it.

To check a booted image, run `guest_check` as root on the host against the environment's vsock socket; it makes every call of the protocol and times each one, and exits non-zero if any fails:

```sh
cargo run --release -p boxface-client --example guest_check -- /var/lib/boxface/environments/<id>/vsock.sock 1026
```

The [first boot](../../docs/research/2026-12-guest-agent.md) records what it found on a test droplet.

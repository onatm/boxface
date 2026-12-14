# The guest protocol

The host talks to every VM through the **guest agent**, the in-VM daemon (as in QEMU's guest agent, not an AI agent): a small static binary in the image that systemd starts at boot. The two speak **gRPC over vsock**: one HTTP/2 connection per VM carries every call, and the services are defined in protobuf. This is the contract between them. `boxface-proto` holds the `.proto` files and the code generated from them, `boxface-guest` is the guest side, and `boxface-client` is the host side.

Status: draft, built in `boxface-guest` and `boxface-client`, and reviewed with them. It covers what Phase 1 builds: information, commands, programs that keep running, files, port streams and listening ports. Terminals that survive a disconnect (PTY sessions) and per-command credentials come later, as new methods.

## Why gRPC

The operations are Boxface's own, for any program that works in a VM: a person's tools, a CI runner, an editor, a coding agent. They run everything as the guest user, keep long output in files the caller reads when it wants, and kill a command when its caller goes away. How they cross the wire is not, and gRPC already solves it:
- many calls and streams on one connection;
- streaming in both directions;
- schema evolution;
- typed status codes;
- tools such as `grpcurl` and `buf`;
- clients generated for any language.

The services borrow their shape from E2B's `envd`, the daemon in E2B's Firecracker sandboxes: a process service and a filesystem service. Their behaviour is Boxface's.

The services are in [`boxface/guest/v1/guest.proto`](../crates/boxface-proto/proto/boxface/guest/v1/guest.proto). This document says what they mean; the `.proto` file says what they carry.

## Connecting

| Port | Direction | What |
| --- | --- | --- |
| agent port, `1026` in the image | host → guest | the gRPC connection |
| ready port, `1024` | guest → host | the ready signal |
| broker port, `1025` | guest → host | the credential broker, unchanged until the guest agent takes it over |

The ports are set in the guest agent's configuration and the host's ([configuration](configuration.md)).

**The host connects.** It opens the VM's vsock Unix socket (Firecracker's `uds_path`), writes `CONNECT 1026\n` and reads `OK <port>\n`. Firecracker closes the socket if nothing listens. The stream then carries HTTP/2 with gRPC, as a TCP connection would. The host keeps one connection per VM, opens it again when it fails, and sends HTTP/2 keepalive pings so a dead guest is noticed. In tests, the guest agent serves on a Unix socket or an in-memory stream instead.

**Only the host may connect.** The guest agent serves connections from CID 2 only. A connection from inside the guest, through vsock loopback, is closed at once.

**Ready.** Once it listens, the guest agent tells systemd (`Type=notify`). `boxface-ready.service`, ordered after it and after SSH, then connects to host CID 2 on the ready port, writes `ready\n` and closes, retrying until it is delivered. It is the Go version's ready signal, unchanged, so the worker's side doesn't change; the guest agent only delays it until it can be reached.

## Versions

The package is `boxface.guest.v1`. Within v1, changes are additive only, by protobuf's rules: new methods and new fields, never a renumbered or retyped field. Each additive change raises the `revision` that `Agent.Info` reports. The host refuses a guest agent whose revision is older than it needs, with an error that names the image to rebuild. A breaking change would be a new package, `v2`, which a guest agent could serve beside `v1` during a transition.

## Errors

A failed call ends with a gRPC status. The host acts on the code; the message is for logs.

| Code | Meaning |
| --- | --- |
| `INVALID_ARGUMENT` | a malformed request: a relative path, an empty `argv`, a bad variable name, a port of 0, a stream that didn't start with its first message |
| `NOT_FOUND` | a path, program, process or port that isn't there |
| `ALREADY_EXISTS` | something is already there, such as a background process with that name |
| `PERMISSION_DENIED` | the guest user may not do this |
| `FAILED_PRECONDITION` | the guest isn't in a state that allows it: removing a directory that isn't empty without `recursive`, reading a directory as a file, writing to the read-only image or removing a mount point, writing to stdin after closing it |
| `RESOURCE_EXHAUSTED` | the disk is full, or a limit was reached |
| `UNIMPLEMENTED` | a method this guest agent doesn't have: an older revision |
| `INTERNAL` | anything else the system reported |

`boxface-client` turns these into a typed error, so no caller reads a status code.

## Who runs things

The guest agent runs as the guest user, `dev` in the image: its systemd unit names the user with `User=`. So everything a call runs or touches is that user's, with that user's home, groups and environment, and the guest agent holds no privilege the user doesn't. No call can choose another user. A command's working directory is the user's home unless the call names one.

Paths are absolute: a relative path is `INVALID_ARGUMENT`, and the host resolves paths against its own working directory before sending them. Variables passed with a call go to that process only and are never written to disk. The generated code never prints a variable's value in `Debug` output.

Bytes travel in chunks of at most 256 KiB, and no message may exceed 1 MiB.

## The services

### `Agent`

`Info` replies with the guest agent's version, the protocol `revision`, the guest user and its home.

### `Process`

`Exec` runs a command whose output goes to files, so output of any length stays in the guest until the caller reads the part it needs (often the end, with `Files.ReadTail`). It is a bidirectional stream:
- **The first input message is `start`:** `argv` (never empty; no shell unless `argv` names one), `cwd` (the guest user's home when absent), `env`, whether stdin is streamed, the `stdout` and `stderr` files (created or truncated, possibly the same file, which then gets both in order), and an optional `tty` size. With a terminal, everything goes to `stdout`, `stderr` is unused, and stdin is what is typed: `close_stdin` does nothing, since a terminal has no end of input to close (type `^D`).
- **The first output is `started`,** with the pid.
- **The host may then send** stdin bytes, `close_stdin`, a `signal` (`INTERRUPT`, `TERMINATE` or `KILL`) for the process group, or `resize` for a terminal.
- **The last output is `exited`,** with the exit code; a process ended by signal `n` has code `128 + n`.
- **When the call ends early,** whether the host cancels it or the connection drops, the guest agent kills the process group. A command never outlives the call that started it; that's what background processes are for.
- **When the command exits,** the guest agent kills what is left of its process group, such as a child started with `&`, then sends `exited`. The host closing its side of the call (no more input) doesn't end the command.
- Input the command can't take is an error that ends the call: stdin when it wasn't asked for, `resize` without a terminal.

`Spawn` runs a program spoken to over pipes, such as a language server or any other program with a protocol on stdio. The first input is `start` (`argv`, `cwd`, `env`). The outputs are `started`, then `stdout` and `stderr` chunks, then `exited`. Stdin, `close_stdin`, signals and early ends work as for `Exec`.

**Background processes** are commands that outlive the call that started them: dev servers, watchers, long builds. The guest agent keeps them, with their output in a log file, until they end, are stopped, or the VM stops.
- **`Start`** takes a `name` (1–64 letters, digits, `-`, `_` or `.`), `argv`, `cwd`, `env` and `log`, and replies with the pid. Its stdout and stderr go to `log`, created or truncated, and stdin is closed. `ALREADY_EXISTS` if a process with that name is running; one that has ended is replaced.
- **`List`** replies with every process, by name: pid, argv, log, start time in nanoseconds since the Unix epoch, and its exit code once it has ended, until it is started again.
- **`Stop`** sends a signal to the named process's group. `NOT_FOUND` for an unknown name, `FAILED_PRECONDITION` for one that has ended.
- **When it exits,** what is left of its process group is killed, as for `Exec`. When the guest agent stops, so do its background processes.

Their output is read with `Files.ReadTail` on `log`.

### `Files`

| Method | Does |
| --- | --- |
| `Read` | streams part of a file: first `opened` with the file's length, then `data` chunks. `offset` is the first byte; `max`, when set, the most bytes |
| `ReadTail` | as `Read`, with the last `max` bytes |
| `Write` | the first input is the `path`, then `data` chunks; replies with the bytes written. Parent directories are created. The file is written under a temporary name and renamed, so a reader never sees half of it |
| `Stat` | what a path is: kind, length and modification time in nanoseconds since the Unix epoch. Absent when the path doesn't exist. A symbolic link is followed |
| `List` | a directory's entries, in no particular order. A symbolic link is listed as one, not followed |
| `Remove` | removes a path, or a directory and everything in it when `recursive`. A symbolic link is removed, not what it points at |

### `Ports`

`Forward` relays a TCP connection to `127.0.0.1` in the guest. The first input is the `port` (1–65535). The first output is `connected`, once the TCP connection is open, or the call ends with `NOT_FOUND` if nothing listens. Then `data` chunks flow both ways. When the host ends its input, the guest's side reads the end of its input and may still answer. When the guest's side closes the connection, the call ends. WebSockets and any other TCP pass through unchanged.

`Listening` replies with the TCP ports in the `LISTEN` state, on any address, read from `/proc/net/tcp` and `tcp6`. The `pid` and `program` are given for the guest user's own processes, the only ones whose sockets the guest agent may see.

### `Terminals`

A terminal is a program on a PTY that outlives its clients: a shell someone comes back to, from the same device or another. The guest agent keeps it by name until its program exits, it is closed, or the VM stops; any number of clients attach to it and detach from it, as with tmux or Coder's reconnecting PTY. Added in revision 2.

`Attach` is a bidirectional stream:
- **The first input is `attach`:** the terminal's `name` (1–64 letters, digits, `-`, `_` or `.`), this client's window `size`, and, optionally, the program to `open` it with when it isn't open: `argv`, `cwd`, `env`, and `scrollback`, how many bytes of its latest output it keeps for clients that attach (1 to 4 MiB, `MAX_SCROLLBACK`). Without `open`, a terminal that isn't open is `NOT_FOUND`; with it, one that is open is attached to as it is, and `open` is unused.
- **The first output is `attached`,** with the program's pid and whether this call `OPENED` the terminal or `JOINED` one already open. Then `data`: first what the terminal kept, then what its program writes, as it comes.
- **The client may then send** stdin bytes, typed into the terminal, or `resize` when its window changes. Every client may type.
- **The window takes the size of the client that last attached, typed or resized,** as tmux's `window-size latest`; a client whose window differs sees the program draw for another size until it types.
- **The last output is `exited`,** with the exit code, sent to every client when the program exits or the terminal is closed. What is left of its process group is killed, as for `Exec`.
- **Ending the call detaches;** the terminal runs on. A client that falls behind, reading more slowly than the program writes, is detached: its call ends with no `exited`, and it may attach again.

`List` replies with each terminal open: its name, pid, argv, start time in nanoseconds since the Unix epoch, how many clients are attached, and its window. `Close` kills a terminal's process group (`NOT_FOUND` when it isn't open); its clients get `exited`.

### `Credentials`

The host delivers the credentials the guest's programs get, and the guest agent keeps them in memory only. Added in revision 3.

`Deliver` replaces what was delivered before with a `Delivery`: the `session` variables, which every program the guest agent starts gets, and `commands`, each a command's name and the variables it gets besides. A command is named by its program's file name, such as `gh`: a lowercase letter or digit, then up to 63 lowercase letters, digits, `.`, `_`, `+` and `-`. A delivery naming a command twice, or an invalid name or variable, is `INVALID_ARGUMENT` and changes nothing. An empty delivery clears what was held.

A program the guest agent starts, by `Exec`, `Spawn`, `Start` or a terminal, gets over the guest agent's own environment, in this order:
1. with shims, `PATH` with the shims' directory first;
2. the session's variables;
3. the variables of the command its `argv[0]`'s file name names;
4. the variables its call gives, which win.

The program is found on `PATH` past the shims, since it has its command's variables already.

**Shims** carry a command's variables to what those programs start, such as `gh` typed in a terminal's shell. The guest agent keeps a directory, `0700`: `bin/` holds a shim for each command delivered, replaced at every delivery, and `credentials.sock` answers a shim's lookup. A shim runs `boxface-guest run <dir> <command> <args>…`, which asks the socket for the command's variables and replaces itself with the real command, the first on `PATH` past `bin/`, with them. A lookup is a `Lookup` with the command's name, answered with its `CommandCredentials`, with no variables when it has none; each message is a 4-byte big-endian length, then the message. A shim that can't ask doesn't run the command, and exits with 127 saying why.

So a change reaches the next program started, and the next command a shell runs, without opening the shell again. A shell's own session variables are what they were when it was opened.

Variables are readable by every process the guest user runs, and by the programs that get them. They are never written to the guest's disk: the shims' directory is on a tmpfs, and a shim holds no value.

## Not in v1 yet

- Credentials swapped into a program's requests on the host, so the guest never holds them, after the switch.

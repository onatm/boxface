# The guest protocol

The host talks to every VM through the **guest agent**, a small static binary in the image that systemd starts at boot. This is the contract between the two. `boxface-proto` holds its types, `boxface-guest` is the guest side, and `boxface-client` is the host side.

Version 1. Status: draft, for review before the code is written. It covers what Phase 1 builds: information, commands, programs that keep running, files, port streams and listening ports. Terminals that survive a disconnect (PTY sessions) and per-command credentials are added in later versions.

## Who connects to whom

| Port | Direction | What |
| --- | --- | --- |
| guest agent port, `1026` in the image's configuration | host → guest | every request in this document |
| ready port, `1024` | guest → host | the guest agent's ready signal, sent once after it listens |
| broker port, `1025` | guest → host | the credential broker, unchanged until the guest agent takes it over |

The ports are set in the guest agent's configuration and in the server's ([configuration](configuration.md)); this document uses the image's values.

**From the host.** The host connects to the VM's vsock Unix socket (Firecracker's `uds_path`), writes `CONNECT 1026\n` and reads `OK <port>\n`. Firecracker closes the socket if nothing listens. From then on the connection carries this protocol. In tests, the guest agent listens on a Unix socket instead, and a connection starts directly with the protocol.

**From the guest.** The guest agent connects to host CID 2 on the ready port and writes one frame (below) carrying `{"ready": {"version": 1}}`, retrying until it is delivered, as the Go version's `boxface-ready` service does. The worker listens on `<uds_path>_1024`.

**Who may connect.** The guest agent accepts connections only from the host (CID 2). A connection from inside the guest, through vsock loopback, is closed without a reply.

**How many.** Each request is one connection, and a stream keeps its connection open. Firecracker allows 1023 vsock connections per VM in all. The guest agent refuses a request with `busy` once it has `max_connections` open (its configuration), which must leave room for the ready signal and the broker.

## Frames

Every message is a frame:

```text
length: u32, big-endian    the number of bytes that follow: kind and payload
kind:   u8
payload: length - 1 bytes
```

| Kind | Payload | Sent by |
| --- | --- | --- |
| `0` control | one JSON object | both |
| `1` stdin | bytes for the program's standard input or terminal; an empty payload closes it | host |
| `2` stdout | bytes from standard output, or from the terminal | guest |
| `3` stderr | bytes from standard error | guest |
| `4` data | file contents | both |

A control payload is at most 64 KiB, and any other payload at most 256 KiB. A frame over its limit, an unknown kind, or a control payload that isn't a JSON object ends the connection: the side that sees it sends an `invalid` error if it can, then closes.

Port streams don't use frames after their reply: see [port streams](#port-streams).

## Starting a connection

The host's first frame is a control frame with the request:

```json
{"version": 1, "request": {"exec": {"argv": ["make", "test"], "cwd": "/workspace"}}}
```

- `version` is the protocol version the host speaks. The guest agent supports a range, which `info` reports. A version outside it is refused with `unsupported_version`, naming the range, before anything else happens. The host refuses a guest agent older than its minimum, with an error that names the image to rebuild.
- `request` holds exactly one request, keyed by its name.
- Unknown fields and unknown requests are refused with `invalid` and `unsupported`. Additions come with a new version, which `info` advertises.

The guest agent's first frame back is a control frame: `{"ok": {...}}` with the request's reply, or `{"error": {...}}`. After an error the guest agent closes the connection.

## Errors

```json
{"error": {"kind": "not_found", "message": "/workspace/missing: no such file or directory"}}
```

| Kind | Meaning |
| --- | --- |
| `unsupported_version` | the host's version is outside the guest agent's range; `message` names the range, and the reply carries `{"min": 1, "max": 1}` |
| `unsupported` | a request this version doesn't have |
| `invalid` | a malformed frame or request: a bad path, an empty `argv`, a field of the wrong type |
| `not_found` | a path, process or port that isn't there |
| `exists` | something is already there, where a request needs it absent |
| `permission_denied` | the guest user may not do this |
| `busy` | too many open connections |
| `io` | anything else the system reported; `message` has it |

`message` is for logs. A caller acts on `kind`.

## Who runs things

The guest agent runs as root, only so it can start processes as the guest user. Everything a request runs or touches runs as the guest user, `dev` in the image (named in the guest agent's configuration), with that user's home, groups and login environment. No request can choose another user.

Paths are absolute. A relative path is `invalid`; the host resolves paths against its own working directory before sending them.

## Requests

### `info`

No fields. Replies with what the guest agent is:

```json
{"ok": {"agent": "0.1.0", "protocol": {"min": 1, "max": 1}, "user": "dev", "home": "/home/dev"}}
```

### `exec`: a command whose output goes to files

Matches manifatura's `Env::exec`:

```json
{"exec": {
  "argv": ["cargo", "test"],
  "cwd": "/workspace",
  "env": [["RUST_LOG", "debug"]],
  "stdin": "closed",
  "stdout": "/tmp/job-1.out",
  "stderr": "/tmp/job-1.out",
  "tty": null
}}
```

- `argv` must not be empty; no shell runs unless `argv` names one.
- `cwd` is optional: `null` means the guest user's home.
- `env` adds variables to the login environment. They are passed to the process only and never written to disk.
- `stdin` is `"closed"`, or `"stream"` to send stdin frames.
- `stdout` and `stderr` are files the guest agent creates or truncates. They may be the same file: both streams then go to it in the order they are written.
- `tty`, when set (`{"rows": 24, "cols": 80}`), runs the command in a terminal of that size. Everything goes to `stdout`, `stderr` isn't written, and stdin frames are what is typed.

The reply is `{"ok": {"pid": 4242}}`. Then the guest agent sends `{"exited": {"code": 0}}` when the process ends; a process ended by signal `n` reports code `128 + n`. The host may send, as control frames:
- `{"signal": "interrupt"}`, which sends `SIGINT` to the process group;
- `{"signal": "kill"}`, which sends `SIGKILL` to it;
- `{"resize": {"rows": 40, "cols": 120}}`, for a terminal.

**When the connection closes, the process group is killed,** whatever the reason: the host closed it, or the host went away. A command never outlives the connection that started it; that's what [background processes](#background-processes) are for.

### `spawn`: a program spoken to over pipes

Matches manifatura's `Env::spawn`, such as an MCP server on stdio:

```json
{"spawn": {"argv": ["node", "server.js"], "cwd": "/workspace", "env": []}}
```

The reply is `{"ok": {"pid": 4243}}`. Then stdin frames go to its standard input, and its output comes back as stdout and stderr frames; `exited`, the signals and closing the connection work as for `exec`.

### Files

All match manifatura's `Env`. Each replies once and closes, except where data frames follow.

| Request | Fields | Reply |
| --- | --- | --- |
| `read` | `path`, `offset`, `max` (`null` for the rest of the file) | `{"len": <file length>}`, then data frames, then an empty data frame |
| `read_tail` | `path`, `max` | as `read`, with the last `max` bytes |
| `write` | `path` | `{}`; then the host sends data frames and an empty one; then the guest agent replies `{"written": <bytes>}`. Parent directories are created. The file is written to a temporary name and renamed, so a reader never sees half of it |
| `stat` | `path` | `{"stat": null}` when the path doesn't exist, or `{"stat": {"kind": "file", "len": 12, "modified_ns": 1765500000000000000}}`. Symbolic links are followed |
| `list` | `path` | `{"entries": [{"name": "src", "kind": "dir"}]}`, in no particular order. Symbolic links are listed as `symlink`, not followed |
| `remove` | `path`, `recursive` | `{}`. A symbolic link is removed, not what it points at |

`kind` is `file`, `dir`, `symlink` or `other`.

### Background processes

Commands that outlive the connection that started them: dev servers, watchers, long builds. The guest agent keeps them, with their output in a log file, until they end or are stopped. They end when the VM stops.

| Request | Fields | Reply |
| --- | --- | --- |
| `start` | `name`, `argv`, `cwd`, `env`, `log` (a file path) | `{"pid": 4244}`. `exists` if a process with that name is running |
| `processes` | none | `{"processes": [{"name": "web", "pid": 4244, "argv": [...], "log": "/tmp/web.log", "started_ns": ..., "exited": null}]}`; `exited` is `{"code": 1}` once it has ended, until the next `start` with that name |
| `stop` | `name`, `signal` (`"interrupt"`, `"terminate"` or `"kill"`) | `{}` once the signal is sent |

Their output is read with `read_tail` on `log`.

### Port streams

Opens a TCP connection from the guest agent to a port in the guest, and relays bytes:

```json
{"connect": {"port": 3000}}
```

`port` is 1–65535; the address is always `127.0.0.1`. The reply is `{"ok": {}}` once the TCP connection is open, or `not_found` if nothing listens. **After the reply, the connection carries raw bytes in both directions, with no frames,** until either side closes it. WebSockets and any other TCP pass through unchanged.

### `listening`: ports in use

No fields. Replies with the TCP ports in the `LISTEN` state, on any address, and the program listening on each:

```json
{"ok": {"ports": [{"port": 3000, "address": "0.0.0.0", "pid": 4244, "program": "node"}]}}
```

`pid` and `program` are `null` when the guest agent can't tell.

## Not in version 1

- Terminals that keep running when the client detaches, with several clients attached (PTY sessions). They come with Phase 3d as new requests.
- Credentials per command for interactive shells, which today go through the broker on port 1025. They come with Phase 5.
- Copying whole directory trees in one request.

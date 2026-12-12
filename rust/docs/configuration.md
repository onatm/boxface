# Configuration

Boxface's binaries each read one TOML file: the server (`boxface`), the worker (`boxface-worker`) and the guest agent (`boxface-guest`, inside the image). Status: draft, for review before the code reads it. Keys for later phases are marked with the phase that adds them.

## The rules

- **Every value is stated.** No binary assumes a path, a listener, an address range, a limit or a timeout. A missing key stops startup with a message that lists every missing key, not only the first.
- **Unknown keys are an error,** so a typo can't silently leave a setting at nothing.
- **`boxface init` writes a complete file,** every key with a value and a comment. Being explicit costs one command.
- **One key, one piece.** Each table maps to one call in the composition the binary makes, as an app embedding Boxface would write it ([philosophy](philosophy.md)).
- Durations are strings with a unit: `"30s"`, `"2m"`, `"1h"`. Sizes are integers with the unit in the key's name: `memory_mib`, `disk_gib`.
- A table that names a choice, such as the database or the identity, holds exactly one of its options.

## Server: `/etc/boxface/boxface.toml`

```toml
[listen]
# Every address the API listens on. Each is a TCP address or a Unix socket.
addresses = ["127.0.0.1:7443", "unix:/run/boxface/api.sock"]

[tls]                                   # optional table: without it, TCP listeners speak plain HTTP
# Exactly one of:
acme = { domains = ["boxface.example.com"], cache = "/var/lib/boxface/acme" }
# files = { certificate = "/etc/boxface/tls.crt", key = "/etc/boxface/tls.key" }

[database]
# Exactly one of:
sqlite = { path = "/var/lib/boxface/boxface.db" }
# postgres = { url_file = "/etc/boxface/database-url" }   # Phase 3h; the URL is read from a file, never written here

[worker]
socket = "/run/boxface/worker.sock"

[guest]
agent_port = 1026
connect_timeout = "5s"
keepalive = "30s"

[identity]
# Exactly one of, or several in `any`, tried in order:
local = { }                            # no users: refused unless every listener is loopback or a Unix socket
# tailscale = { socket = "/run/boxface/api.sock", admin = "you@example.com" }
# oidc = { ... }                       # Phase 4
# any = [{ tailscale = { ... } }, { oidc = { ... } }]

[secrets]
key_file = "/var/lib/boxface/secrets.key"   # 32 bytes, mode 0600; created by `boxface init`, never by the server

[images]
directory = "/var/lib/boxface/images"
imports = "/var/tmp/boxface-images"

[limits]
environments = 4
vcpus = 8
memory_mib = 16384
disk_gib = 200

[lifecycle]
reconcile_every = "30s"
ready_timeout = "2m"
stop_timeout = "30s"

[builds]
vcpus = 2
memory_mib = 2048
timeout = "1h"
```

| Key | Meaning |
| --- | --- |
| `listen.addresses` | where the API listens. `unix:` paths are created with mode 0660 |
| `tls` | how TCP listeners serve TLS. `acme` gets certificates from Let's Encrypt for `domains`, keeping them in `cache`; `files` uses a certificate and key you supply. Without the table, TCP listeners serve plain HTTP, which is only sensible on loopback or behind a proxy |
| `database.sqlite.path` | the SQLite file; created on first start |
| `database.postgres.url_file` | a file holding the Postgres URL (Phase 3h). A URL holds a password, so it never goes in this file |
| `worker.socket` | the worker's Unix socket |
| `guest.agent_port` | the vsock port the guest agent serves on; must match the guest agent's `port` ([guest protocol](guest-protocol.md)) |
| `guest.connect_timeout` | how long opening the gRPC connection to a guest may take |
| `guest.keepalive` | how often an idle connection to a guest is pinged, so a dead guest is noticed |
| `identity.local` | no users: every request is the one local principal. The server refuses to start if any listener is a non-loopback TCP address |
| `identity.tailscale` | the identity `tailscale serve` passes on, trusted only on `socket`, which must be one of the Unix listeners. `admin` is the Tailscale login that may manage images, profiles, templates and limits |
| `identity.oidc` | an auth server's tokens (Phase 4): `issuer`, `audience`, `algorithms`, `admin_claim`, `admin_value`, `clock_skew`, `max_token_lifetime` |
| `identity.any` | several identities, tried in order; the first that recognises a request decides |
| `secrets.key_file` | the key that encrypts stored secrets |
| `images.directory`, `images.imports` | where imported images are kept, and where `boxfacectl image import` looks for them |
| `limits` | the host's totals across all environments: how many, and their vCPUs, memory and disk |
| `lifecycle.reconcile_every` | how often the server compares what it recorded with what the worker reports |
| `lifecycle.ready_timeout`, `stop_timeout` | how long a VM may take to report ready, and to shut down before it is stopped by force |
| `builds` | the size and time limit of a profile build VM |

Per-owner limits come with many users in Phase 4.

## Worker: `/etc/boxface/worker.toml`

```toml
[socket]
path = "/run/boxface/worker.sock"
group = "boxface"                      # the server's group; the socket is mode 0660

[paths]
state = "/var/lib/boxface/worker"
images = "/var/lib/boxface/images"
firecracker = "/usr/local/bin/firecracker"

[vms]
user = "boxface-vm"
memory_overhead_mib = 256              # added to each VM's memory for its systemd unit's MemoryMax

[network]
pool = "172.20.0.0/16"
tap_prefix = "bfx"

[guest]
ready_port = 1024
broker_port = 1025

[builds]
image = "/var/lib/boxface/images/builder"
```

| Key | Meaning |
| --- | --- |
| `socket.path`, `socket.group` | the worker's socket, and the group that may connect to it; peers are also checked by their credentials |
| `paths.state` | per-environment state: disks, sockets, network slots |
| `paths.images`, `paths.firecracker` | images to boot, and the Firecracker binary |
| `vms.user` | the unprivileged user each VM runs as |
| `vms.memory_overhead_mib` | memory each VM's unit may use beyond the guest's own |
| `network.pool`, `network.tap_prefix` | the address range each environment gets a `/30` from, and the prefix of tap device names |
| `guest.ready_port`, `guest.broker_port` | the vsock ports the worker listens on for each VM, which must match the guest agent's ([guest protocol](guest-protocol.md)) |
| `builds.image` | the builder image for profile builds |

## Guest agent: `/etc/boxface/guest.toml`, in the image

```toml
port = 1026
ready_port = 1024
ready_retry = "1s"
```

| Key | Meaning |
| --- | --- |
| `port` | the vsock port the guest agent serves gRPC on |
| `ready_port` | the host port it sends its ready signal to |
| `ready_retry` | how long it waits before sending the ready signal again while the host isn't listening |

The guest agent runs as whichever user starts it: the image's systemd unit names the guest user with `User=`.

The image build writes this file, and the image contract checks that it is there.

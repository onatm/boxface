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
| `limits` | the host's totals across all environments: how many, and their vCPUs, memory and disk |
| `lifecycle.reconcile_every` | how often the server compares what it recorded with what the worker reports |
| `lifecycle.ready_timeout`, `stop_timeout` | how long a VM may take to report ready, and to shut down before it is stopped by force |
| `builds` | the size and time limit of a profile build VM |

Per-owner limits come with many users in Phase 4.

## Worker: `/etc/boxface/worker.toml`

`boxface-worker` reads this file, as built in 3b: every key is required, and an unknown key is an error.

```toml
[socket]
path = "/run/boxface/worker.sock"
group = "boxface"                      # owns the socket, whose mode is 0660
users = ["boxface"]                    # who may call, checked by each connection's credentials

[paths]
state = "/var/lib/boxface/worker"
images = "/var/lib/boxface/images"
imports = "/var/lib/boxface/imports"   # where an admin stages an image to import
firecracker = "/usr/local/bin/firecracker"

[vms]
user = "boxface-vm"
memory_overhead_mib = 256              # added to each VM's memory for its systemd unit's MemoryMax
ready_timeout = "2m"
stop_timeout = "30s"
check_every = "250ms"

[disks]
min_free_gib = 2

[imports]
min_free_gib = 10

[network]
pool = "172.20.0.0/16"
tap_prefix = "bfx"
nft_table = "boxface"

[guest]
ready_port = 1024
# broker_port = 1025                   # Phase 5

[builds]
image = "/var/lib/boxface/images/builder"
cache_gib = 40
output_gib = 16
min_free_gib = 10
log_lines = 200
```

| Key | Meaning |
| --- | --- |
| `socket.path`, `socket.group` | the worker's socket, and the group that owns it; only that group's members and root can open it |
| `socket.users` | the users who may call, by name; each connection's credentials are checked, and nobody else is served, root included |
| `paths.state` | the worker's state: each environment's directory (network slot, Firecracker's config and sockets) and the data disks |
| `paths.images`, `paths.firecracker` | images to boot, each a directory named by its digest's 64 hex digits, with `vmlinux` and `rootfs.ext4`; and the Firecracker binary |
| `paths.imports` | where an admin stages an image to import: a directory per image, with `vmlinux` and `rootfs.ext4`. The worker copies an import into `paths.images` and leaves the staged directory, for whoever staged it to remove |
| `imports.min_free_gib` | the free space an import must leave on the images directory's filesystem |
| `vms.user` | the unprivileged user each VM runs as |
| `vms.memory_overhead_mib` | memory each VM's unit may use beyond the guest's own |
| `vms.ready_timeout` | how long a guest may take to say it is ready |
| `vms.stop_timeout` | how long a guest may take to shut down, and then Firecracker to stop, before each is stopped by force |
| `vms.check_every` | how often the worker looks at a VM that is starting or stopping |
| `disks.min_free_gib` | the free space a new data disk must leave on the state directory's filesystem |
| `network.pool`, `network.tap_prefix` | the address range each environment gets a `/30` from (the last is kept for builds), and the one to three characters tap device names start with |
| `network.nft_table` | the nftables table the worker replaces at start with its ruleset; nothing else may use it |
| `guest.ready_port` | the vsock port the guest says it is ready on, which must match the image's ready unit |
| `builds.image` | the builder image: a directory with `vmlinux` and `rootfs.ext4` |
| `builds.cache_gib`, `builds.output_gib` | the size of each owner's Nix store cache, and the most a profile drive may hold |
| `builds.min_free_gib` | the free space a build must leave beyond its drive |
| `builds.log_lines` | how many lines of the builder's console to keep when it leaves no result |

Durations are written as a number and a unit: `ms`, `s`, `m` or `h`.

## Guest agent: `/etc/boxface/guest.toml`, in the image

```toml
port = 1026
```

| Key | Meaning |
| --- | --- |
| `port` | the vsock port the guest agent serves gRPC on |

The rest is the image's systemd unit, `images/guest-agent/etc/systemd/system/boxface-guest.service`: the user it runs as (`User=`), the environment its commands get, and the ready signal, which `boxface-ready.service` sends once the guest agent tells systemd it serves.

The image build installs this file, and the image contract checks that it sets `port`.

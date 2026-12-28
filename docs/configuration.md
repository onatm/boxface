# Configuration

Boxface's binaries each read one TOML file: the server (`boxface`), the worker (`boxface-worker`) and the guest agent (`boxface-guest`, inside the image); [`boxfacectl`](boxfacectl.md#configuration-boxfacectltoml) reads its own.

## The rules

- **Every value is stated.** No binary assumes a path, a listener, an address range, a limit or a timeout. A missing key stops startup with a message that lists every missing key, not only the first.
- **Unknown keys are an error,** so a typo can't silently leave a setting at nothing.
- **`boxface init` writes a complete file,** every key with a value and a comment. Being explicit costs one command.
- **One key, one piece.** Each table maps to one call in the composition the binary makes, as an app embedding Boxface would write it ([philosophy](philosophy.md)).
- Durations are strings with a unit: `"30s"`, `"2m"`, `"1h"`. Sizes are integers with the unit in the key's name: `memory_mib`, `disk_gib`.
- A table that names a choice, such as the database or the identity, holds exactly one of its options.

## Server: `/etc/boxface/boxface.toml`

`boxface serve` reads this file: every key is required, and an unknown key is an error. `boxface init <config> <owner>` writes it as below, for `owner`, and makes the secrets key it names; it never replaces either.

```toml
# Boxface's server. Every key is required, and an unknown key is an error:
# see docs/configuration.md.

[database]
# Where environments, the catalog and secrets are kept; made on the first start.
sqlite = { path = "/var/lib/boxface/server/boxface.db" }

[worker]
# The worker's socket, and how long connecting to it may take.
socket = "/run/boxface-worker/worker.sock"
connect_timeout = "5s"

[guest]
# Reaching each running environment's guest agent, for terminals and ports: how long
# connecting may take, and how often an idle connection is pinged. The worker says where each
# is; this server's user must be in the worker's `guest.group`.
connect_timeout = "5s"
keepalive = "30s"

# Each listener has one transport (unix; tcp, on loopback only; or tls, with a certificate
# and key) and one identity (local, every caller on this host; or tailscale).
[[listeners]]
unix = { path = "/run/boxface/api.sock", mode = "0660", group = "boxface" }
identity = { local = { owner = "you" } }

# For `tailscale serve`, a socket of its own, which tailscaled connects to as root;
# `boxface tailscale` adds it, with this host's login:
# [[listeners]]
# unix = { path = "/run/boxface/tailscale.sock", mode = "0600", group = "boxface" }
# identity = { tailscale = { tailscaled_uid = 0, login = "you@example.com", owner = "you" } }

[server]
# How long a client may take to send a request's headers, a TLS handshake included.
header_timeout = "10s"

[lifecycle]
# How long to wait before trying a step again when the worker didn't answer, and how often
# environments whose VMs are gone are found and stopped, and operations the store failed on
# are run again.
retry_every = "5s"
reconcile_every = "30s"

[limits]
# The host's totals across every environment not deleted.
environments = 4
vcpus = 8
memory_mib = 16384
disk_gib = 200

[catalog]
# The flake lock every profile is pinned to: nixpkgs and home-manager.
flake_lock = "/etc/boxface/flake.lock"

[builds]
# Each profile build VM's size and time limit; how often the builder looks at its build;
# how often drives nothing keeps are removed, sparing those changed within the grace.
vcpus = 2
memory_mib = 2048
timeout = "1h"
check_every = "5s"
prune_every = "1h"
prune_grace = "15m"

[secrets]
# The 32-byte key secrets are sealed with, mode 0600. `boxface init` makes it. Running
# environments get their owner's secrets when they start and when the secrets change, and
# again every deliver_every, which also reaches a guest agent that restarted.
key_file = "/var/lib/boxface/server/secrets.key"
deliver_every = "1m"

[tailscale]
# tailscaled's local API, and how long it may take to answer. The host page reads this
# host's tailnet state from it, and `boxface tailscale` sets the tailscale listener up from
# it; neither changes tailscaled's settings. Leave the table out to name no Tailscale way.
socket = "/var/run/tailscale/tailscaled.sock"
timeout = "2s"
```

| Key | Meaning |
| --- | --- |
| `database.sqlite.path` | the SQLite file; made on the first start |
| `worker.socket`, `worker.connect_timeout` | the worker's Unix socket, and how long connecting to it may take |
| `guest.connect_timeout`, `guest.keepalive` | how long connecting to an environment's guest agent may take, and how often an idle connection to it is pinged. The worker says where each is; the server's user must be in the worker's `guest.group` |
| `listeners` | where the API listens: one or more, each with one transport and one identity |
| `listeners[].unix` | a Unix socket: `path`, a socket there from before replaced; `mode`, in octal, never letting others open it; and the `group` that owns it |
| `listeners[].tcp` | plain HTTP on `address`, which must be loopback |
| `listeners[].tls` | TLS on `address`, with the PEM `certificate` chain and `key` files |
| `listeners[].identity.local` | every caller on this host is `owner`: on a Unix socket, or `tcp` on loopback. Refused on `tls` |
| `listeners[].identity.tailscale` | the Tailscale user `tailscale serve` passes on: requests from `tailscaled_uid` (0 where tailscaled runs as root) carrying `login` are `owner`'s, and no one else's. On a Unix socket of its own, which `tailscale serve` connects to. `boxface tailscale` adds it ([over Tailscale](install.md#over-tailscale)) |
| `server.header_timeout` | how long a client may take to send a request's headers, a TLS handshake included |
| `lifecycle.retry_every` | how long to wait before trying a step again when the worker didn't answer |
| `lifecycle.reconcile_every` | how often environments whose VMs are gone are found and stopped, and operations left unfinished by a store failure are run again (`kick`) |
| `limits` | the host's totals across every environment not deleted, stopped ones included: how many, and their vCPUs, memory and disk. They are what you allow, not what the host has: the worker checks its [memory](worker.md#memory) when a VM starts |
| `catalog.flake_lock` | the flake lock every profile is pinned to: nixpkgs and home-manager, each to a GitHub commit. The repository's is `images/profile/flake.lock`, which `install.sh` copies |
| `builds.vcpus`, `builds.memory_mib`, `builds.timeout` | each profile build VM's size and time limit |
| `builds.check_every` | how often the builder looks at the build running, or starts the next |
| `builds.prune_every`, `builds.prune_grace` | how often profile drives nothing keeps are removed, and how recently a drive changed that spares it |
| `secrets.key_file` | the 32-byte key [secrets](secrets.md) are sealed with, mode 0600. `boxface init` or `boxface key <path>` makes it; the server never does |
| `secrets.deliver_every` | how often every running environment is given its owner's secrets again, besides when it starts and when they change; this also reaches a guest agent that restarted ([giving them out](secrets.md#giving-them-out)) |
| `tailscale.socket`, `tailscale.timeout` | tailscaled's local API, and how long it may take to answer: the host page reads this host's tailnet state from it, and `boxface tailscale` sets the Tailscale listener up from it. Neither changes tailscaled's settings. Optional: without the table, the host page names no Tailscale way |

The server takes no other input: no environment variables and no flags. At start it runs what was running before a restart, then reconciles and runs again what a store failure left unfinished every `reconcile_every`, steps the builder every `check_every`, prunes every `prune_every`, gives running environments their owner's secrets every `deliver_every` and as they change, and tells systemd it is ready (`Type=notify`) once it listens. SIGTERM or SIGINT stops it.

Per-owner limits come with many users. An idle timeout comes with the first TLS listener open beyond the host: the header timeout stops a client that never finishes a request, and an idle limit must spare event streams, which stay open while an operation runs, so it means closing idle HTTP/1 connections and pinging HTTP/2 ones.

### Running it

[Installing](install.md) puts both binaries under systemd with the units in `deploy`: the worker as root, with `/run/boxface-worker` for its socket, and the server as `boxface`, with `/run/boxface` for its sockets and `/var/lib/boxface/server` (0700) for its database and key. The server's user must be one of the worker's `socket.users`, in its `socket.group` and `guest.group`.

## Worker: `/etc/boxface/worker.toml`

`boxface-worker serve` reads this file: every key is required, and an unknown key is an error. `boxface-worker init <config>` writes it as below, and never replaces one.

```toml
# Boxface's worker, which runs as root. Every key is required, and an unknown key is an
# error: see docs/configuration.md.

[socket]
# The worker's socket, the group that owns it (mode 0660), and the users who may call,
# checked by each connection's credentials: Boxface's server.
path = "/run/boxface-worker/worker.sock"
group = "boxface"
users = ["boxface"]

[paths]
# The worker's state (each environment's directory and the data disks); images to boot, each
# a directory named by its digest; where an admin stages an image to import; Firecracker.
state = "/var/lib/boxface/worker"
images = "/var/lib/boxface/images"
imports = "/var/lib/boxface/imports"
firecracker = "/usr/local/bin/firecracker"

[vms]
# The unprivileged user each VM runs as; memory each VM's unit may use beyond the guest's;
# memory kept for the host: a VM or a build that would take from it isn't started; how long a
# guest may take to say it is ready, and to shut down; how often a VM starting or stopping is
# looked at.
user = "boxface-vm"
memory_overhead_mib = 256
host_reserve_mib = 1024
ready_timeout = "2m"
stop_timeout = "30s"
check_every = "250ms"

[disks]
# The free space a new data disk must leave on the state directory's filesystem, once every
# disk and build cache there is full.
min_free_gib = 2

[imports]
# The free space an import must leave on the images directory's filesystem, counted the same.
min_free_gib = 10

[network]
# The range each environment gets a /30 from (the last is kept for builds), which must not
# overlap a route the host has; the one to three characters tap devices start with; the
# nftables table the worker replaces at start, which nothing else may use.
pool = "172.20.0.0/16"
tap_prefix = "bfx"
nft_table = "boxface"

[guest]
# The vsock ports the image's ready unit and guest agent use, and the group that may reach
# each running VM's guest agent, which Boxface's server must be in.
ready_port = 1024
agent_port = 1026
group = "boxface"

[builds]
# The builder image (a directory with vmlinux and rootfs.ext4); each owner's Nix store cache
# and the most a profile drive may hold; the free space a build must leave, counted the same;
# how many lines of the builder's console to keep when it leaves no result.
image = "/var/lib/boxface/builder"
cache_gib = 40
output_gib = 16
min_free_gib = 10
log_lines = 200
```

| Key | Meaning |
| --- | --- |
| `socket.path`, `socket.group` | the worker's socket, and the group that owns it; only that group's members and root can open it |
| `socket.users` | the users who may call, by name; each connection's credentials are checked, and nobody else is served, root included |
| `paths.state` | the worker's state: each environment's directory (network slot, Firecracker's config and sockets, and `guest/` with its vsock socket) and the data disks |
| `paths.images`, `paths.firecracker` | images to boot, each a directory named by its digest's 64 hex digits, with `vmlinux` and `rootfs.ext4`; and the Firecracker binary |
| `paths.imports` | where an admin stages an image to import: a directory per image, with `vmlinux` and `rootfs.ext4`. The worker copies an import into `paths.images` and leaves the staged directory, for whoever staged it to remove |
| `imports.min_free_gib` | the free space an import must leave on the images directory's filesystem, less what the disks and caches on it may still [grow into](worker.md#disk-space) |
| `vms.user` | the unprivileged user each VM runs as |
| `vms.memory_overhead_mib` | memory each VM's unit may use beyond the guest's own |
| `vms.host_reserve_mib` | memory kept for the host. A VM or a build starts only if its memory and overhead, with those of every one running, leave this much of the host's total ([memory](worker.md#memory)) |
| `vms.ready_timeout` | how long a guest may take to say it is ready |
| `vms.stop_timeout` | how long a guest may take to shut down, and then Firecracker to stop, before each is stopped by force |
| `vms.check_every` | how often the worker looks at a VM that is starting or stopping |
| `disks.min_free_gib` | the free space a new data disk must leave on the state directory's filesystem, once every disk and build cache there is full ([disk space](worker.md#disk-space)) |
| `network.pool`, `network.tap_prefix` | the address range each environment gets a `/30` from (the last is kept for builds), and the one to three characters tap device names start with |
| `network.nft_table` | the nftables table the worker replaces at start with its ruleset; nothing else may use it |
| `guest.ready_port` | the vsock port the guest says it is ready on, which must match the image's ready unit |
| `guest.agent_port` | the vsock port the guest agent serves on, which must match the image's `guest.toml`; the worker gives it, with the socket, to whoever asks where a VM's guest agent is |
| `guest.group` | the group that may reach each running VM's guest agent, which Boxface's server must be a member of. Each VM's vsock socket is alone in its directory's `guest/` (`2750`, this group's), and Firecracker runs with `UMask=0007`, so the socket is the group's to connect to; the VM's directory (`0710`) lets the group through without listing it, so Firecracker's API socket and the ready socket stay the VM user's |
| `builds.image` | the builder image: a directory with `vmlinux` and `rootfs.ext4` |
| `builds.cache_gib`, `builds.output_gib` | the size of each owner's Nix store cache, and the most a profile drive may hold |
| `builds.min_free_gib` | the free space a build must leave beyond its drive, and its owner's cache if it is the first, counted as for `disks.min_free_gib` |
| `builds.log_lines` | how many lines of the builder's console to keep when it leaves no result |

Durations are written as a number and a unit: `ms`, `s`, `m` or `h`.

## Guest agent: `/etc/boxface/guest.toml`, in the image

```toml
port = 1026
shims = "/run/boxface-guest"
```

| Key | Meaning |
| --- | --- |
| `port` | the vsock port the guest agent serves gRPC on |
| `shims` | the directory for the shims of the commands credentials are delivered for, and the socket they ask ([credentials](guest-protocol.md#credentials)); on a tmpfs, so nothing delivered reaches a disk: the image's is its unit's `RuntimeDirectory`. The guest agent makes it `0700` and empties it at start |

The rest is the image's systemd unit, `images/guest-agent/etc/systemd/system/boxface-guest.service`: the user it runs as (`User=`), the environment its commands get, and the ready signal, which `boxface-ready.service` sends once the guest agent tells systemd it serves.

The image build installs this file, and the image contract checks that it sets `port`, and `shims` to the unit's `RuntimeDirectory`, which a login shell's `/etc/profile.d/zz-boxface-shims.sh` puts first on `PATH`.

//! `boxface init`: a complete configuration file, and the key secrets are sealed with.

/// The file `boxface init` writes, with `{owner}` for the owner it is given. Every key is
/// stated, each with what it means; the paths are the ones `docs/configuration.md` uses.
pub(crate) const TEMPLATE: &str = r#"# Boxface's server. Every key is required, and an unknown key is an error:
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
identity = { local = { owner = "{owner}" } }

# For `tailscale serve`, a socket of its own, which tailscaled connects to as root;
# `boxface tailscale` adds it, with this host's login:
# [[listeners]]
# unix = { path = "/run/boxface/tailscale.sock", mode = "0600", group = "boxface" }
# identity = { tailscale = { tailscaled_uid = 0, login = "you@example.com", owner = "{owner}" } }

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
# tailscaled's local API, and how long it may take to answer. The access page reads this
# host's tailnet state from it, and `boxface tailscale` sets the tailscale listener up from
# it; neither changes tailscaled's settings. Leave the table out to name no Tailscale way.
socket = "/var/run/tailscale/tailscaled.sock"
timeout = "2s"
"#;

/// The template, for `owner`.
pub(crate) fn file(owner: &boxface_core::OwnerId) -> String {
    TEMPLATE.replace("{owner}", owner.as_str())
}

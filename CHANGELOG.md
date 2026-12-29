# Changelog

All notable changes to Boxface are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- **The worker checks the host's memory.** A VM or a profile build starts only if its memory and overhead fit beside those of every one running, with `vms.host_reserve_mib` left for the host, and only if that much is available now. A build refused waits, and is tried again.
- **The kernel spares environments.** If the host runs out of memory all the same, it kills a build first, then the host's other programs, and environments, the server and the worker last.
- **The host's memory is shown.** What is kept for the host, promised to running environments and builds, and free for one more: on the host page, with `boxfacectl memory`, and at `GET /v1/memory`, for the admin.
- **An environment says when it ran out of memory.** One whose VM the kernel killed for lack of memory is stopped with the cause `out_of_memory`, not `vm_lost`.
- **Commands and files from the command line.** `boxfacectl exec` runs a command in an environment, with its output, exit code and, with `-i`, its input here. `boxfacectl cp` copies a file either way, goes on after a broken connection, and replaces the destination only once its checksum matches. Neither needs an SSH key.
- **One firewall for IPv4 and IPv6 in the guest.** The guest's kernel takes nftables' `inet` tables, with `fib`, `redirect` and `reject` rules, so a container can limit what it reaches, as Harbor does for benchmarks. It comes with a rebuilt image.
- **What is in use.** `GET /v1/usage` gives the host's environments, vCPUs, memory and disk in use across every owner, counted as its limits count them, and the largest environment the host has the memory to start now.
- **Disks kept from deleted environments are listed.** On the host page, each to purge, and at `GET /v1/disks`. `GET /v1/storage` also says what the data disks may come to take and the largest that could be made now, once the worker is upgraded too.

### Changed

- **The web app says what is left.** Your environments are in a rail beside every page, with what runs in each and "Room for 2 more" in place of the allocation meters. A new environment's size is picked within what is left, and can become the default there. Both say when the host is short of the memory to start one. Stopping says which programs end. A port below 1024 is forwarded to one an ordinary user can listen on, 80 to 8080.
- **Commands in the web app are easier to read and copy.** Each is whole, says what it does, and has its own Copy, with fields for what only you know, the SSH tunnel's too. What runs in an environment and its details come before the ways to connect; SSH, for editors, comes last, in steps.
- **The host page says whether another environment fits.** Its memory and disk are drawn to scale, with what one more needs and what to stop or remove to make room.
- **What doesn't fit is refused at once.** A create, or a start of a stopped environment, that the host hasn't the memory for now is `409 capacity_exceeded`, and makes nothing.
- **Sparse disks count at their full size.** A data disk is made, a build started or an image imported only if it fits once every data disk and build cache is full, so guests can't fill the host's filesystem. An owner's first build also needs room for their cache, 40 GiB as `boxface-worker init` writes it.
- **Breaking:** `worker.toml` needs `vms.host_reserve_mib`, and the worker doesn't start without it. Add it before upgrading ([upgrading](docs/install.md#upgrading)).

## [0.2.0]

Boxface in Rust: persistent development environments in Firecracker microVMs on one KVM host, rebuilt as libraries an app composes, with the server, the worker, the guest agent and `boxfacectl` built from them. Images carry no tools: the profile an owner chooses brings them. Nothing carries over from 0.1.0: a host is installed afresh, its images imported again, and its environments and secrets made again.

### Added

- **Libraries.** In `crates/`: `boxface-core` (environments, operations and their lifecycle, and the store they need), `boxface-store` (SQLite), `boxface-catalog` (images, aliases, templates and profiles, with their builder), `boxface-secrets`, `boxface-worker` (the worker's protocol and client), `boxface-api` and `boxface-api-client`, `boxface-identity` and `boxface-tailscale`, `boxface-proto`, `boxface-guest` and `boxface-client` (the guest protocol), `boxface-manifatura` and `boxface-testing`. `examples/server` composes a server from them alone, and CI builds it.
- **The server.** `boxface serve` reads `boxface.toml`, every key stated, and serves the API on Unix sockets, TCP on loopback, and TLS from certificate files, each with one identity: `local`, or `tailscale`. It runs what was running before, reconciles, builds and prunes on the intervals it states. `boxface init`, `boxface key` and `boxface tailscale` set it up.
- **The worker.** The root process that runs each VM in a systemd unit as an unprivileged user, with a /30, a tap device and an nftables ruleset; makes and removes data disks; imports images; and builds profile drives in a builder VM. It serves gRPC on a Unix socket to the users it names, checked by their socket credentials.
- **The guest agent.** `boxface-guest`, a static binary in every image, serves the guest protocol over vsock: commands, background processes, files, the ports something listens on and forwards to them, terminals that outlive their clients, and credentials kept in memory.
- **Terminals and ports through the API.** `boxfacectl connect` attaches to a terminal in the guest agent, detaching on `terminal.detach`, and forwards ports while attached (`--forward`, `connect.forwards`); several clients may attach at once. `boxfacectl ssh-proxy` and `ssh-config` reach an environment's sshd through the API, with no port open on the host. `GET /v1/environments/{id}/agent` tunnels the guest protocol for any client.
- **Profiles.** The tools and dotfiles an environment's home gets: nixpkgs packages or a Home Manager module, unfree or not, and a public dotfiles repository, saved as numbered revisions. A revision's drive is named by the hash of what it is built from, so revisions that build the same drive share it; a build waits while the worker refuses it, such as for space; drives nothing keeps are pruned. `boxfacectl profile list|show|save|remove`.
- **Secrets.** Each owner's environment variables, such as `GH_TOKEN`, sealed with XChaCha20-Poly1305 and a key file, given to every program or only the commands named, and delivered to running environments when they change. A value is entered in the web app, written and replaced, never read back; `boxfacectl secret list|scope|remove`.
- **The web app.** Embedded in the server and built with Bun: environments with their state, progress and the room left on the host, each environment's page with how to get in, a setup before the first one, profiles, secrets, and the host for an admin. Every route but `GET /health` refuses cross-site requests.
- **Ways in.** Tailscale, through `tailscale serve` and the login it passes on, and an SSH tunnel to the host's socket; the host page says where each stands. `GET /v1/caller` and `GET /v1/access`.
- **An agent in a VM.** `boxface-manifatura`'s `VmEnv` is manifatura's `Env` on a VM, through its guest agent: an agent's file tools and commands work in the VM while the agent and its keys stay outside.
- **Installing and checking a host.** `deploy/install.sh` installs or upgrades the server and the worker under systemd, writing each configuration once. `boxface-acceptance` checks an installed host end to end: lifecycle, network, audit, recovery, terminals, ports, secrets, images and profiles. `docs/` covers installing, operations, security, images and the API.
- **Releases.** The server's archive for linux-amd64 (`bin/` beside `deploy/` and `images/`), `boxfacectl` for linux-amd64, linux-arm64, macos-arm64 and macos-amd64, and `SHA256SUMS`, built by the release workflow on a `v*` tag. `boxface-proto`, `boxface-client` and `boxface-manifatura` are on crates.io, each with a version and a changelog of its own.

### Changed

- **Rewritten in Rust.** The Go API, worker and `boxfacectl` are replaced. `boxfacectl` keeps the Go commands but `login` and `tunnel`, and adds `setup`, `profile`, `secret`, `ssh-proxy` and `ssh-config`; it reads `boxfacectl.toml`, which `boxfacectl init` writes.
- **Images carry no tools.** The base image is Debian, Docker and the guest agent; coding agents and everything else come from profiles, and a profile has only what it lists. `images/profile-images.sh` builds the base image and the builder.
- **SSH keys.** sshd reads `~/.ssh/authorized_keys` only: the keys drive is gone, and the profile drive is `vdc`.

### Removed

- **Logins.** One-time codes, device tokens and per-device SSH keys: a listener's identity says who calls, the host's users on the local socket, or the owner's Tailscale login.
- **Secrets in a KMS.** Secrets are sealed with a key file on the host; the AWS, Google Cloud, Azure, Vault and OpenBao keepers are gone.
- **tmux over SSH, and Let's Encrypt.** Terminals are the guest agent's, and TLS takes certificate files.
- **`boxface-run`.** Images lose it and its shell hook; the guest agent gives programs their credentials.

## [0.1.0]

The first release: persistent development environments in Firecracker microVMs on a single KVM host, for one owner.

### Added

- **Environment lifecycle.** Create, list, inspect, start, stop, delete, and purge environments through the API and `boxfacectl`. Every change runs as a durable operation with step-by-step progress that survives API, worker, and host restarts without duplicate launches, disks, or network devices.
- **Managed baseline.** Each environment boots a read-only Debian root filesystem with rootless Docker, and keeps `/home/dev` and `/workspace` on its own persistent data disk. The baseline is yours to define: `images/` builds the kernel, base image, and builder image, and the build fails when an image breaks the documented image contract or contains host keys, a machine ID, private keys, or `sudo`.
- **Isolation.** Guests reach the internet, but not the host, the API, other guests, the LAN, or the tailnet. Only the host worker performs privileged operations, from validated specifications.
- **Connect.** `boxfacectl connect` reaches an environment's SSH through the API, with the host key pinned at creation, and attaches to a named tmux session that keeps running when the client disconnects. Port forwarding with `--forward`, and automatic forwarding for ChatGPT sign-in callbacks.
- **Access.** Owner login with one-time codes or a bound Tailscale identity, and login rate limiting. Each logged-in device holds its own token and SSH key; revoking the device removes both. The API is reachable through Tailscale Serve, public TLS with Let's Encrypt or your own certificate, or an SSH tunnel.
- **Web UI.** Grouped into Environments (environments, the default template, credentials), Baseline (images, profiles), Access (devices, SSH keys, Tailscale sign-in), and Host (disk usage, build cache, limits, version), with an overview that walks through setup.
- **Templates.** The `default` template sets the base image, profile, and size that `boxfacectl create NAME` uses; flags override it for one environment.
- **Profiles.** Toolsets built from Nix packages or a Home Manager module in an isolated builder VM, attached to environments as a read-only drive and versioned by revision.
- **Dotfiles.** A profile can name a public dotfiles repository, in chezmoi format or plain. chezmoi repositories are rendered once in the builder VM, as the guest user; their templates and config templates are evaluated there, scripts never run, and encrypted files are skipped. Plain repositories have their top-level dotfiles copied. Each new environment's home is seeded from the result on first boot, keeping any file the user already has.
- **Agent credentials.** Tokens and API keys stored once, encrypted with a local key or a KMS (AWS, Google Cloud, Azure, Vault, OpenBao), and delivered at run time to the commands you name. Nothing is written to the environment's disk.
- **Coding agents.** Claude Code, Codex, OpenCode, and Pi, each validated with subscription sign-in inside an environment.
- **Distribution.** Prebuilt `boxface-api`, `boxface-worker`, and `boxfacectl` for Linux x86-64, and `boxfacectl` for Linux arm64 and macOS, with SHA-256 checksums.

[Unreleased]: https://github.com/onatm/boxface/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/onatm/boxface/releases/tag/v0.2.0
[0.1.0]: https://github.com/onatm/boxface/releases/tag/v0.1.0

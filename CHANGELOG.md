# Changelog

All notable changes to Boxface are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- **Secrets.** `boxface-secrets` keeps each owner's secrets by name: a value written and replaced, never read back, sealed by a `Keeper` bound to its owner and name, and the bindings that give it to a command or a `session` as a variable, each owner's binding one secret's. `KeyFile` seals with XChaCha20-Poly1305 and a 32-byte key in a file only its owner may read. `boxface-store` keeps them beside the lifecycle and passes `boxface-testing`'s `SecretChecks`; the API gains `/v1/secrets` and `binding_taken`. Giving secrets to an environment's programs comes later.
- **Profiles.** `boxface-catalog` keeps each owner's profiles as numbered revisions of a spec (packages or a Home Manager module, unfree or not, and dotfiles), with a flake generated from a `FlakeLock` the app reads. A revision's drive is named by the hash of what it is built from, `ProfileDriveId`, so revisions that would build the same drive share it. A `Builder` the app calls builds drives one at a time and prunes the ones nothing keeps, with the grace the app states. Templates and creates name a profile, or `null` for none. The API gains the profile routes, `GET /v1/storage` and `DELETE /v1/storage/build-cache`; the worker's build calls move to `CatalogWorker`, and the worker refuses a drive whose id isn't its inputs' hash.
- **The catalog.** `boxface-catalog` holds the host's images and their aliases, which an admin imports from the worker's imports directory and points, and each owner's templates. An image's id, `ImageId`, is its digest. A create takes what it leaves out from the template it names, then the owner's `default`, with no built-in values. `boxface-store` keeps it beside the lifecycle and passes `boxface-testing`'s `CatalogChecks`; the worker gains `StagedImages`, `ImportImage` and `RemoveImage`, and the API the catalog's routes. `Caller` gains an `Authority`.
- **Tailscale's identity.** `boxface-identity-tailscale`'s `Tailscale`, on the socket `tailscale serve` connects to, lets one user in over the tailnet: the login `tailscale serve` passes on, trusted only from tailscaled's user id.
- **The API.** `boxface-api` serves environments and their operations over HTTP, as routers an app composes, on Unix sockets and TCP with TLS from certificate files, with server-sent events following each operation. Each listener has an `Identity` that says who calls through it; `boxface-identity`'s `Local` recognises every caller on the host. `boxface-api-client` calls it, typed. `boxface-core`'s `Boxface` gains `environments`, `operation` and `watch`.
- **Rust workspace.** `rust/` holds the start of Boxface's rewrite in Rust: the workspace, CI, and its [philosophy](rust/docs/philosophy.md), [guest protocol](rust/docs/guest-protocol.md) and [configuration](rust/docs/configuration.md) as drafts for review. The Go version is unchanged and stays in use.
- **Guest protocol.** `boxface-proto` defines the protocol between the host and each VM's guest agent as gRPC services in protobuf (agent, processes, files and ports), generates their clients and servers, and checks paths, commands, variables, ports and process names as they come off the wire.
- **Guest agent and client.** `boxface-guest` serves the guest protocol as the guest user: commands with output to files, with or without a terminal; programs over pipes; and files. A command never outlives its call. `boxface-client` calls it through a Firecracker VM's vsock socket or a Unix socket, with typed errors.
- **Background processes and ports.** The guest agent keeps named background processes with their output in a log, forwards TCP connections to the guest's ports, and lists the ports something listens on. A forwarded port reads and writes like a socket on the host.
- **Testing against a guest agent.** `boxface-testing`'s `GuestHarness` serves the guest agent on a Unix socket in a temporary directory, so code that talks to it is tested without a VM.
- **Profile builds.** The worker builds profile drives from a Nix flake in a builder VM, one at a time with a Nix store cache per owner, reports each build's outcome, and lists, removes and accounts for drives and caches.
- **The worker runs VMs.** `boxface-worker`'s Firecracker backend gives each environment a /30 and a tap device behind an nftables ruleset, makes its data disk, and runs its VM in a systemd unit as an unprivileged user, waiting for the guest's ready signal. The `boxface-worker` binary serves it, configured by `worker.toml` with every value stated.
- **The worker's protocol.** `boxface-worker` defines the calls Boxface makes of the root process that runs VMs, networks and disks, as gRPC over a Unix socket. `WorkerServer` serves any `Backend` to the users it names, checked by their socket credentials, and `WorkerClient` runs the lifecycle's steps through it.
- **Running operations.** `boxface-core`'s `Boxface` takes create, start, stop and delete requests, checks who may make them, and runs each environment's operations in order from the first step not done, cleaning up a failed start; `reconcile` stops environments whose VMs are gone. `Worker` runs the steps, and `boxface-testing`'s `FakeWorker` stands in for it in tests.
- **A store for environments and operations.** `boxface-core`'s `LifecycleStore` keeps requests as operations in one transaction each, with idempotency, names, limits and the audit log; `boxface-store`'s `SqliteStore` implements it, and `boxface-testing`'s `StoreChecks` checks any backend the same way.
- **Boxface's core types.** `boxface-core` holds environments, their desired and observed states, operations with their steps, idempotency keys and request hashes, `Principal`, `Access` and audit events, as checked values and enums that carry their data.
- **An agent in a VM.** `boxface-manifatura`'s `VmEnv` is manifatura's `Env` on a VM, through its guest agent: an agent's file tools and commands work in the VM while the agent and its keys stay outside. It passes manifatura's `EnvChecks` with every check on, in CI and against a real VM (`env_checks`).
- **Guest agent in images.** `task rust:guest` builds the guest agent as a static Linux binary, and image builds add it, with its systemd unit and `guest.toml`, when `BOXFACE_GUEST` names it. The ready signal then waits for the guest agent too, and the image contract checks its pieces. Images built without it are unchanged.

### Fixed

- **Stopping a VM.** The worker reads Firecracker's answer to its shutdown request: a refusal, a broken answer or none at all is logged with why, where before a refusal looked like success.

## [0.1.0] - 2026-10-12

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

[0.1.0]: https://github.com/onatm/boxface/releases/tag/v0.1.0

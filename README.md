# Boxface

Boxface runs persistent development environments in Firecracker microVMs on a Linux host you control. Each has a fixed, read-only system, the tools its owner's profile lists, and a data disk of its own for the home, repositories and whatever agents keep, so it goes on running when you disconnect. You create one, attach a terminal, forward ports or `ssh` in, and run what you like there, coding agents included, as ordinary programs.

Boxface in Rust is a set of library crates and thin binaries. A server is composed from a store (SQLite or Postgres), a worker, an identity and an access check, so the same crates run Boxface on its own, with no users, one user or many, and inside an app that has users of its own. `boxface-manifatura` lets an agent built with [manifatura](https://github.com/onatm/manifatura) work in a VM, and gives each of its subagents a VM of its own.

## Layout

Libraries are in `crates/`: Boxface's server is built from them, and so is any product built on Boxface. The binaries Boxface ships are in `apps/`, each composing the libraries. [`examples/server`](examples/server) is a server composed only from the libraries, which CI builds. `images/` builds the VM images and the profile builder, and `deploy/` installs a host.

### Libraries

| Crate | What it is | Status |
| --- | --- | --- |
| [`boxface-proto`](crates/boxface-proto) | The [guest protocol](docs/guest-protocol.md): gRPC services over vsock, and checked values | built |
| [`boxface-guest`](crates/boxface-guest) | The [guest agent](docs/guest-agent.md)'s services: running commands, reading and writing files, and relaying ports, served on any stream of connections | built |
| [`boxface-client`](crates/boxface-client) | The host's side of the guest protocol: a typed client | built |
| [`boxface-core`](crates/boxface-core) | Environments, operations and the lifecycle; the store traits; `Principal` and `Access` | built in part: the lifecycle, without the catalog |
| [`boxface-catalog`](crates/boxface-catalog) | The [catalog](docs/catalog.md): images, aliases, profiles and templates, and filling in a create | built |
| [`boxface-store`](crates/boxface-store) | Store backends: SQLite and Postgres | built in part: SQLite |
| [`boxface-identity`](crates/boxface-identity) | Identities built on standards: `Local`; an auth server's tokens and grants later | built in part: `Local` |
| [`boxface-tailscale`](crates/boxface-tailscale) | Tailscale: the identity for the socket `tailscale serve` connects to, and tailscaled's state, read for the access page | built |
| [`boxface-secrets`](crates/boxface-secrets) | Each owner's [secrets](docs/secrets.md), encrypted, each a variable given to every program or only some commands | built: stored, entered in the web app, given to running environments |
| [`boxface-worker`](crates/boxface-worker) | Calling the worker: `WorkerClient`, what the calls carry, and `worker.toml` | built |
| [`boxface-api`](crates/boxface-api) | HTTP routes as routers an app composes, their listeners, and the types on the wire | built in part: environments, operations, the catalog and secrets |
| [`boxface-api-client`](crates/boxface-api-client) | A typed client of the API | built in part: environments, operations, the catalog and secrets |
| [`boxface-manifatura`](crates/boxface-manifatura) | manifatura's `Env` on a VM (`VmEnv`); a VM per session later | built in part |
| [`boxface-testing`](crates/boxface-testing) | Test helpers: the guest agent over a Unix socket (`GuestHarness`), the store, catalog and secret checks (`StoreChecks`, `CatalogChecks`, `SecretChecks`), a fake worker (`FakeWorker`) | built in part |

### Binaries

| Crate | What it is | Status |
| --- | --- | --- |
| [`boxface`](apps/boxface) | The server: reads its [configuration](docs/configuration.md), composes the pieces, and serves the [web app](docs/web.md) | built: SQLite, Unix sockets, TCP and TLS, `Local` and `Tailscale` |
| [`boxface-worker`](apps/boxface-worker) | The worker, as root: Firecracker, networks, disks, builds (package `boxface-worker-daemon`) | built |
| [`boxface-guest`](apps/boxface-guest) | The guest agent as a static binary in each image, serving on vsock (package `boxface-guest-daemon`) | built |
| [`boxfacectl`](apps/boxfacectl) | [The command line](docs/boxfacectl.md): images, environments, and terminals and forwards into them | built |
| [`boxface-acceptance`](apps/boxface-acceptance) | The acceptance suite: an installed host, [checked end to end](docs/install.md#checking-it) as root | built |

## Documentation

- [Philosophy](docs/philosophy.md): what Boxface is, what it leaves to apps, and how to tell where a change belongs
- [Installing](docs/install.md): a host with KVM, the images, `install.sh`, the first environment, and checking it all
- [Running a host](docs/operations.md): where things are, logs, restarts, disks and backups
- [Images](docs/images.md): building them, their drives, the guest, dotfiles, and the contract
- [Security](docs/security.md): who is trusted, the processes, the network, and secrets
- [Guest protocol](docs/guest-protocol.md): how the host talks to the guest agent in each VM
- [Guest agent and client](docs/guest-agent.md): serving the guest agent, connecting to it, commands, background processes, files and ports
- [Environments and operations](docs/lifecycle.md): environments, their states, operations and their steps, idempotency and access
- [The catalog](docs/catalog.md): images, aliases, profiles and templates, and how a create is filled in from them
- [Secrets](docs/secrets.md): each owner's secrets, sealed by a keeper, and who gets each
- [The API](docs/api.md): the routes, errors, identities, listeners and the client
- [The web app](docs/web.md): its pages, how the server serves it, and building it
- [The worker](docs/worker.md): the root process's calls, who may make them, and the client the lifecycle runs steps through
- [An agent in a VM](docs/manifatura.md): manifatura's `Env` on a VM, with `boxface-manifatura`
- [Configuration](docs/configuration.md): every key of the server, the worker and the guest agent
- [boxfacectl](docs/boxfacectl.md): the command line, its configuration, and connecting to a terminal

## Development

```sh
task lint     # rustfmt, clippy and rustdoc, warnings as errors
task test     # tests
task guest    # the guest agent as a static Linux binary, for images
```

Rust 1.94 or newer. CI runs the lints, the tests and the guest agent's build on every pull request.

## Licence

Licensed under the [Apache License 2.0](LICENSE).

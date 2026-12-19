# Crates

Libraries are in `crates/`: Boxface's server is built from them, and so is any product built on Boxface. The binaries Boxface ships are in `apps/`, each composing the libraries. [`examples/server`](../examples/server) is a server composed only from the libraries, which CI builds. `images/` builds the VM images and the profile builder, and `deploy/` installs a host and packs a release.

## Libraries

| Crate | What it is | Status |
| --- | --- | --- |
| [`boxface-proto`](../crates/boxface-proto) | The [guest protocol](guest-protocol.md): gRPC services over vsock, and checked values | built |
| [`boxface-guest`](../crates/boxface-guest) | The [guest agent](guest-agent.md)'s services: running commands, reading and writing files, and relaying ports, served on any stream of connections | built |
| [`boxface-client`](../crates/boxface-client) | The host's side of the guest protocol: a typed client | built |
| [`boxface-core`](../crates/boxface-core) | Environments, operations and the lifecycle; the store traits; `Principal` and `Access` | built in part: the lifecycle, without the catalog |
| [`boxface-catalog`](../crates/boxface-catalog) | The [catalog](catalog.md): images, aliases, profiles and templates, and filling in a create | built |
| [`boxface-store`](../crates/boxface-store) | Store backends: SQLite and Postgres | built in part: SQLite |
| [`boxface-identity`](../crates/boxface-identity) | Identities built on standards: `Local`; an auth server's tokens and grants later | built in part: `Local` |
| [`boxface-tailscale`](../crates/boxface-tailscale) | Tailscale: the identity for the socket `tailscale serve` connects to, and tailscaled's state, read for the host page | built |
| [`boxface-secrets`](../crates/boxface-secrets) | Each owner's [secrets](secrets.md), encrypted, each a variable given to every program or only some commands | built: stored, entered in the web app, given to running environments |
| [`boxface-worker`](../crates/boxface-worker) | Calling the worker: `WorkerClient`, what the calls carry, and `worker.toml` | built |
| [`boxface-api`](../crates/boxface-api) | HTTP routes as routers an app composes, their listeners, and the types on the wire | built in part: environments, operations, the catalog and secrets |
| [`boxface-api-client`](../crates/boxface-api-client) | A typed client of the API | built in part: environments, operations, the catalog and secrets |
| [`boxface-manifatura`](../crates/boxface-manifatura) | manifatura's `Env` on a VM (`VmEnv`); a VM per session later | built in part |
| [`boxface-testing`](../crates/boxface-testing) | Test helpers: the guest agent over a Unix socket (`GuestHarness`), the store, catalog and secret checks (`StoreChecks`, `CatalogChecks`, `SecretChecks`), a fake worker (`FakeWorker`) | built in part |

## Binaries

| Crate | What it is | Status |
| --- | --- | --- |
| [`boxface`](../apps/boxface) | The server: reads its [configuration](configuration.md), composes the pieces, and serves the [web app](web.md) | built: SQLite, Unix sockets, TCP and TLS, `Local` and `Tailscale` |
| [`boxface-worker`](../apps/boxface-worker) | The worker, as root: Firecracker, networks, disks, builds (package `boxface-worker-daemon`) | built |
| [`boxface-guest`](../apps/boxface-guest) | The guest agent as a static binary in each image, serving on vsock (package `boxface-guest-daemon`) | built |
| [`boxfacectl`](../apps/boxfacectl) | [The command line](boxfacectl.md): images, environments, and terminals and forwards into them | built |
| [`boxface-acceptance`](../apps/boxface-acceptance) | The acceptance suite: an installed host, [checked end to end](install.md#checking-it) as root | built |

## Development

```sh
task lint     # rustfmt, clippy and rustdoc, warnings as errors
task test     # tests
task web      # the web app, which the server embeds: needs Bun
task guest    # the guest agent as a static Linux binary, for images
```

Rust 1.94 or newer. CI runs the lints, the tests, the web app's build and the guest agent's build on every pull request.

## Versions

The binaries in `apps/` and the crates that aren't published share the workspace's version, the product's: a `vX.Y.Z` tag, a GitHub release, and the root [`CHANGELOG.md`](../CHANGELOG.md).

The crates on crates.io each have a version of their own, raised only when the crate changes: `boxface-proto`, `boxface-client` and `boxface-manifatura`. Each has its own `CHANGELOG.md` and its own tag, such as `boxface-proto-v0.2.1`, which doesn't start a product release. A dependency on one asks for the version it needs, so a patch or a minor release of a crate needs no change in the crates that use it; in 0.x, a breaking one does. The guest protocol stays compatible within v1, so a published client works with the guest agent of another release.

To release one, from the tag's commit:

```sh
cargo semver-checks -p boxface-client          # patch, minor or breaking
cargo publish -p boxface-client
git tag boxface-client-v0.2.1 && git push origin boxface-client-v0.2.1
```

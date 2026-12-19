# boxface-worker

Boxface's worker: the root process that runs VMs with Firecracker, their networks and their data disks, on a Linux host with KVM. `boxface-worker serve <config>` serves the worker's protocol on its Unix socket to the users the config names; `boxface-worker init <config>` writes a complete config.

Its package is `boxface-worker-daemon`; the [`boxface-worker`](../../crates/boxface-worker) crate is the caller's side.

- [The worker](../../docs/worker.md)
- [Configuration](../../docs/configuration.md#worker-etcboxfaceworkertoml)
- [All the crates](../../docs/crates.md)

## Licence

Licensed under the [Apache License 2.0](../../LICENSE).

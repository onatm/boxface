# boxface-worker

Calling Boxface's worker, the root process that runs VMs, networks and data disks:

- `WorkerClient`: calls a worker, and implements `boxface_core::Worker` and `boxface_catalog::CatalogWorker`, so the lifecycle and the catalog run their steps through it.
- `VmSpec`, `Inventory`, `GuestSocket`: what the calls carry.
- `Config`: `worker.toml`, the worker's configuration.

The worker itself is the `boxface-worker` binary, in [`apps/boxface-worker`](../../apps/boxface-worker).

- [The worker](../../docs/worker.md)
- [All the crates](../../docs/crates.md)

## Licence

Licensed under the [Apache License 2.0](../../LICENSE).

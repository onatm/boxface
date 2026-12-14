# boxface-worker

The process that runs Boxface's VMs, networks and data disks as root, and the protocol Boxface reaches it by:

- `Backend`: what a worker does, one method per call.
- `WorkerServer`: serves a backend over a Unix socket, to the users it names.
- `WorkerClient`: calls a worker, and implements `boxface_core::Worker` so the lifecycle runs its steps through it.

The Firecracker backend and the `boxface-worker` binary come next.

- [The worker](../../docs/worker.md)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).

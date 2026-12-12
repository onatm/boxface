# boxface-client

The host's side of Boxface's [guest protocol](../../docs/guest-protocol.md): a typed client for the guest agent in a VM. `connect` makes a channel through a Firecracker VM's vsock socket or a Unix socket, and `Guest` runs commands and works with files, with errors that say what to act on.

A command never outlives its handle: dropping an `Execution` or a `Spawned` ends the call, and the guest agent kills the command's process group.

- [The guest agent and its client](../../docs/guest-agent.md)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).

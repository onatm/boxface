# boxface-proto

The protocol between Boxface's host and the guest agent in each VM: gRPC services over vsock, defined in protobuf. Shared by the guest agent and the host's client.

The services are in [`proto/boxface/guest/v1/guest.proto`](proto/boxface/guest/v1/guest.proto), and the Rust code is generated from it at build time with `tonic` and `protox`, so no `protoc` is needed. The crate adds values checked as they come off the wire (absolute paths, a non-empty `argv`, variable names, ports, process names), each of which converts to an `INVALID_ARGUMENT` status when it is invalid. A variable's value never appears in `Debug` output.

- [The specification](../../docs/guest-protocol.md)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).

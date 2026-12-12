# boxface-guest

Boxface's guest agent: the program in each VM that runs commands, reads and writes files, and relays ports for the host. It serves the [guest protocol](../../docs/guest-protocol.md) as the user it runs as.

`Guest::serve` serves on any stream of connections: vsock in a VM (`vsock::incoming`, Linux only), a Unix socket in tests or on a machine of your own. The `boxface-guest` binary reads [`guest.toml`](../../docs/configuration.md), serves on vsock and sends the host its ready signal.

- [The guest agent and its client](../../docs/guest-agent.md)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).

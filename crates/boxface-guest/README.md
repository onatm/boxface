# boxface-guest

Boxface's guest agent: the program in each VM that runs commands, reads and writes files, and relays ports for the host. It serves the [guest protocol](../../docs/guest-protocol.md) as the user it runs as.

`Guest::serve` serves on any stream of connections: vsock in a VM (`vsock::incoming`, Linux only), a Unix socket in tests or on a machine of your own. The `boxface-guest` binary, in [`apps/boxface-guest`](../../apps/boxface-guest), serves it in a VM.

- [The guest agent and its client](../../docs/guest-agent.md)
- [All the crates](../../docs/crates.md)

## Licence

Licensed under the [Apache License 2.0](../../LICENSE).

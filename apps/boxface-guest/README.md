# boxface-guest

Boxface's guest agent, as the static binary built into each VM's image: `boxface-guest <config>` reads [`guest.toml`](../../docs/configuration.md), serves the [guest protocol](../../docs/guest-protocol.md) on vsock, and tells systemd it is ready. `task guest` builds it for images.

Its package is `boxface-guest-daemon`; the [`boxface-guest`](../../crates/boxface-guest) crate is the agent's services, to serve anywhere else.

- [The guest agent and its client](../../docs/guest-agent.md)
- [All the crates](../../docs/crates.md)

## Licence

Licensed under the [Apache License 2.0](../../LICENSE).

# boxface-tailscale

Tailscale for Boxface:

- `Tailscale`: the identity for the socket `tailscale serve` connects to. The login it passes on is trusted only from tailscaled's user id; the named login is the owner, and anything else is `401`.
- `Tailscaled`: tailscaled's state, read from its local API: whether this host is on a tailnet, as whom and under what name, whether it has HTTPS certificates, and where `tailscale serve` sends requests. It changes nothing.

Tailscale is another product, not a standard, so it has a crate of its own.

- [The API](../../docs/api.md#identities)
- [Reaching Boxface over Tailscale](../../docs/install.md#over-tailscale)
- [All the crates](../../docs/crates.md)

## Licence

Licensed under the [Apache License 2.0](../../LICENSE).

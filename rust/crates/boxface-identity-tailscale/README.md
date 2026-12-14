# boxface-identity-tailscale

Tailscale's identity for Boxface's API:

- `Tailscale`: for the socket `tailscale serve` connects to. The login it passes on is trusted only from tailscaled's user id; the named login is the owner, and anything else is `401`.

Tailscale is another product, not a standard, so this identity has a crate of its own.

- [The API](../../docs/api.md#identities)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).

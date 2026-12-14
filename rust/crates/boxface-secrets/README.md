# boxface-secrets

Each owner's secrets for Boxface environments:

- `Secrets`: each owner's secrets, each an environment variable such as `GH_TOKEN`. A value is written and replaced, never read back: it is sealed by a `Keeper`, bound to its owner and variable, and only the sealed bytes are stored. Each secret has its `Scope`: every program, or only the commands named.
- `Keeper`: what seals and opens values. `KeyFile` is the one with a 32-byte key in a file only its owner may read, sealing with XChaCha20-Poly1305.
- `SecretStore`: where it keeps them, which `boxface-store` implements on the lifecycle's database.
- `Variable`, `CommandName`, `Commands`, `Scope`, `SecretValue`: the values it checks where they enter.

- [Secrets](../../docs/secrets.md)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).

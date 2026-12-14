# boxface-secrets

Each owner's secrets for Boxface environments:

- `Secrets`: each owner's secrets, by name. A value is written and replaced, never read back: it is sealed by a `Keeper`, bound to its owner and name, and only the sealed bytes are stored. Each secret has its bindings: the command (or `session`) it is given to, as which variable.
- `Keeper`: what seals and opens values. `KeyFile` is the one with a 32-byte key in a file only its owner may read, sealing with XChaCha20-Poly1305.
- `SecretStore`: where it keeps them, which `boxface-store` implements on the lifecycle's database.
- `SecretName`, `Consumer`, `Variable`, `Bindings`, `SecretValue`: the values it checks where they enter.

- [Secrets](../../docs/secrets.md)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).

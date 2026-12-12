# boxface-store

Backends for `boxface-core`'s store traits, one feature each:

- `sqlite`: `SqliteStore`, one file and one connection, for Boxface on its own. `SqliteStore::memory()` is for tests.
- `postgres`: later, on an app's own pool.

Each passes `boxface-testing`'s `StoreChecks`.

- [Environments and operations](../../docs/lifecycle.md)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).

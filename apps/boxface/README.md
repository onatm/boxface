# boxface

Boxface's server. It reads one TOML file, with every value stated, and composes the pieces as an app that embeds Boxface would: the store, the worker's client, the lifecycle, the catalog and its builder, secrets, and the API on its listeners, each with one identity; and the [web app](../../docs/web.md) in `web/`, embedded when it was built first.

- `boxface serve <config>` serves the API, runs what was running before a restart, and reconciles, builds and prunes on the intervals the file states. It tells systemd when it is ready.
- `boxface init <config> <owner>` writes a complete file for `owner` and makes the secrets key it names; it never replaces either.
- `boxface key <path>` makes a secrets key, mode 0600.

- [Configuration](../../docs/configuration.md)
- [All the crates](../../docs/crates.md)

## Licence

Licensed under the [Apache License 2.0](../../LICENSE).

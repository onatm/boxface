# boxface-api

Boxface's HTTP API, as a library an app composes:

- `environments`, `catalog`, `secrets` and `host`: the routers, each asking the request's listener identity who called.
- `serve`: the routers on `Listener`s, each a transport (Unix socket, TCP, or TLS from certificate files) with its own `Identity`.
- `wire`: the request and response types, without the `server` feature for a client.

- [The API](../../docs/api.md)
- [The Rust workspace](../../README.md)

## Licence

Licensed under the [Apache License 2.0](../../../LICENSE).

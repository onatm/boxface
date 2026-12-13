# The API

`boxface-api` serves Boxface over HTTP: JSON under `/v1`, with server-sent events for following an operation. The routes are routers an app composes, the listeners are Unix sockets and TCP with or without TLS, and an `Identity` says who sends each request. `boxface-api-client` calls it, typed.

## Composing it

```rust
let api = Api::new(Local::new(owner));
let app = axum::Router::new()
    .merge(api.environments(boxface.clone()))
    .merge(api.host(limits));
serve(app, listeners, Duration::from_secs(10), shutdown).await?;
```

- **`Api::new`** takes the identity every router asks. Each router is a piece of the API, and an app nests the ones it has, next to its own routes: a product with a catalog of its own leaves Boxface's out.
- **`serve`** takes the app, the listeners, how long a client may take to send a request's headers (a TLS handshake included), and a future that ends it. Shutting down doesn't wait for requests in flight, since a stream of events would hold it up for as long as an operation runs: they are dropped, and a client sends them again.

## Routes

| Route | What it does |
| --- | --- |
| `POST /v1/environments` | creates an environment: `{"name", "image", "profile"?, "vcpus", "memory_mib", "disk_gib"}`. `202` with the operation, and its URL in `Location` |
| `GET /v1/environments`, `GET /v1/environments/{id}` | the caller's environments that aren't deleted; one, deleted or not, with the caller's `role` |
| `POST /v1/environments/{id}/start`, `.../stop` | `202` with the operation |
| `DELETE /v1/environments/{id}?disk=retain\|purge` | `202` with the operation. What happens to the disk is always stated: there is no default |
| `GET /v1/operations/{id}` | an operation: its kind, `state` (`queued`, `running`, `succeeded`, or `failed` with its `error`), and its times |
| `GET /v1/operations/{id}/events` | server-sent events: `step` for each step done, with its number as the event's id, then `finished` with the operation. With `Last-Event-ID: n`, only the steps after the `n`th |
| `GET /v1/capabilities` | the server's version and the host's limits; a limit not set is absent |
| `GET /health` | `ok`, asking no identity and saying nothing else |

- Every route but `/health` asks the identity first; a request it doesn't recognise is `401`.
- A mutation takes an `Idempotency-Key` header: sending the same request with the same key gets the same operation back, and another request with it is `409 idempotency_conflict`.
- A body with a field the route doesn't know is `400`.

## Errors

Every error is `{"error": {"code", "message", "retryable"}}`:

| Code | Status | When |
| --- | --- | --- |
| `invalid_request` | 400 | a body, id, header or query that isn't valid, with why |
| `unauthorized` | 401 | the identity didn't recognise the request |
| `forbidden` | 403 | the caller's role on the environment is too low for this |
| `not_found` | 404 | nothing the caller may see has that id; another owner's environment is not found, not forbidden |
| `name_taken`, `environment_deleted`, `idempotency_conflict`, `capacity_exceeded` | 409 | the store refused the request |
| `worker_failed` | 502 | the worker failed |
| `worker_unavailable` | 503 | the worker didn't answer; `retryable` |
| `internal` | 500 | the store or the identity failed; the server's log says why, the response doesn't |

## Identities

An `Identity` gets each request's headers and its `Peer`, which the listener puts there: `Unix { uid }` with the caller's user id from the socket's credentials, or `Tcp { address }`. A client can't set it. `caller` returns the `Caller`, or `None` for a request it doesn't recognise. Identities compose: `a.or(b)` tries `a`, then `b`.

- **`boxface_identity::Local`:** no users. Every request over a Unix socket, or over TCP from a loopback address, is the one owner's; any other is `401`, so a listener on another address answers nothing even if one is started. Who may open a Unix socket is its permissions, which the app sets.

## Listeners

| Listener | For |
| --- | --- |
| `Listener::Unix` | the host: `boxfacectl` on the host, or `tailscale serve` |
| `Listener::Tcp` | loopback, or behind a proxy that serves TLS |
| `Listener::Tls` | TLS over TCP, with `Tls::from_files(certificate, key)`: a PEM chain and key, offering HTTP/2 and HTTP/1.1 |

Making a Unix socket, its mode and its group, is the app's.

## The client

```rust
let client = ApiClient::builder(Endpoint::Unix(socket), Duration::from_secs(5)).build()?;
let operation = client.create(&request, Some(&key)).await?;
let operation = client.wait(operation.id).await?;
```

`ApiClient::builder` takes where the API is (`Endpoint::Unix` or `Endpoint::Url`) and how long opening a connection may take; `root_certificate` trusts a certificate besides the system's. Each route has a method. `events` follows an operation, and `wait` waits for it to end. An error the API answered with is `ClientError::Api`, with its code; `Transport` is one that didn't reach it.

The request and response types are in `boxface_api::wire`, shared by both sides; the client depends on `boxface-api` without its `server` feature, so it doesn't build the server.

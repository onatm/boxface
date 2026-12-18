# The API

`boxface-api` serves Boxface over HTTP: JSON under `/v1`, with server-sent events for following an operation. The routes are routers an app composes, the listeners are Unix sockets and TCP with or without TLS, and each listener has an `Identity` that says who sends its requests. `boxface-api-client` calls it, typed. The `boxface` server composes it from its [configuration](configuration.md); an app that embeds Boxface writes the same composition itself.

## Composing it

```rust
let app = axum::Router::new()
    .merge(boxface_api::environments(boxface.clone(), catalog.clone()))
    .merge(boxface_api::guests(boxface, Arc::new(guests)))
    .merge(boxface_api::catalog(catalog))
    .merge(boxface_api::secrets(secrets.clone()))
    .merge(boxface_api::secrets_page(secrets))
    .merge(boxface_api::access_page(ways.clone()))
    .merge(boxface_api::access(ways))
    .merge(boxface_api::caller())
    .merge(boxface_api::host(limits));
let listeners = vec![Listener::new(Transport::Unix(socket), Local::new(owner))];
serve(app, listeners, Duration::from_secs(10), shutdown).await?;
```

- **The routers** are pieces of the API, and an app nests the ones it has, next to its own routes. `environments` takes the [catalog](catalog.md) a create is filled in from; a product that makes environments from a catalog of its own leaves out `catalog` and serves a create of its own. `guests` takes a `Guests`, which reaches a running environment's [guest agent](guest-agent.md): Boxface's server asks the worker where it is (`GuestSocket`) and connects there; a test gives a `GuestHarness` of its own.
- **`Listener::new`** pairs a transport with the identity that judges its requests. An app that serves the routers its own way puts a `ListenerIdentity` in each request; a request without one is `401`.
- **`serve`** takes the app, the listeners, how long a client may take to send a request's headers (a TLS handshake included), and a future that ends it. Shutting down doesn't wait for requests in flight, since a stream of events would hold it up for as long as an operation runs: they are dropped, and a client sends them again.

## Routes

| Route | What it does |
| --- | --- |
| `POST /v1/environments` | creates an environment: `{"name", "template"?, "image"?, "profile"?, "vcpus"?, "memory_mib"?, "disk_gib"?}`. What it leaves out comes from the template it names, then the caller's `default`; a field still missing is `400`, naming every one, and saying how to save a `default` if the caller has none; a profile left out everywhere is none. `image` is an id (`sha256:...`) or an alias, and `profile` a profile's name, or `null` for none, whose latest ready drive it gets: both looked up now, and `409 profile_not_ready` if the profile has no ready drive. `202` with the operation, and its URL in `Location` |
| `GET /v1/environments`, `GET /v1/environments/{id}` | the caller's environments that aren't deleted; one, deleted or not, with the caller's `role` |
| `POST /v1/environments/{id}/start`, `.../stop` | `202` with the operation |
| `DELETE /v1/environments/{id}?disk=retain\|purge` | `202` with the operation. What happens to the disk is always stated: there is no default |
| `GET /v1/operations/{id}` | an operation: its kind, `state` (`queued`, `running`, `succeeded`, or `failed` with its `error`), and its times |
| `GET /v1/operations/{id}/events` | server-sent events: `step` for each step done, with its number as the event's id, then `finished` with the operation. With `Last-Event-ID: n`, only the steps after the `n`th |
| `GET /v1/environments/{id}/terminals` | the terminals open in a running environment's guest: each with its `name`, `pid`, `argv`, `started_at`, how many `clients` are attached, and its window (`size`: `rows`, `cols`) |
| `GET /v1/environments/{id}/terminals/{name}` | a WebSocket attached to a [terminal](#terminals), opening it first if asked to |
| `DELETE /v1/environments/{id}/terminals/{name}` | kills a terminal's program; its clients see it exit. `204`, or `404` when it isn't open |
| `GET /v1/environments/{id}/ports` | the TCP ports something listens on in the guest: each with its `port`, `address`, and the `pid` and `program` of the guest user's own. It reads `/proc`, so it needs a Linux guest |
| `GET /v1/environments/{id}/ports/{port}` | a WebSocket connected to `port` on the guest's `127.0.0.1`: bytes both ways as binary messages, until either side closes. `404` when nothing listens there |
| `GET /v1/environments/{id}/agent` | a WebSocket tunnel to the [guest agent](guest-protocol.md): the guest protocol's bytes both ways, as binary messages, for a client of its own, such as `ApiClient::guest` |
| `GET /v1/images` | the host's images, oldest first, each with its `id`, which is its digest (`sha256:` and 64 hex digits), and its `aliases` |
| `POST /v1/images` | imports the image staged in the worker's imports directory: `{"source"}`. `201` with a new image, or one removed before and back; `200` if the host has it. The staged directory is left. Admin |
| `GET /v1/images/staged` | the images staged to import, with their size in `bytes`. Admin |
| `DELETE /v1/images/{id}` | removes an image no alias points to and no environment that isn't deleted uses; `409 image_in_use` names them. Removing it again succeeds. Admin |
| `PUT /v1/image-aliases/{name}`, `DELETE ...` | points an alias to `{"image"}`, made or moved, or removes it. Admin |
| `GET /v1/templates`, `GET /v1/templates/{name}` | the caller's templates, by name; one |
| `PUT /v1/templates/{name}`, `DELETE ...` | saves one of the caller's templates, `{"image"?, "vcpus"?, "memory_mib"?, "disk_gib"?, "profile"?}`, made or replaced; or removes it. Its image and profile must be there now; `"profile": null` is none |
| `GET /v1/profiles` | the caller's profiles, by name, each with its latest revision |
| `GET /v1/profiles/{name}` | one, with its revisions, newest first: each with its `spec`, its `drive`, and its `build`: `{"state": "pending"}`, with `waiting` saying why if the worker refused to start its build, such as for too little free space; `"building"`, `"ready"` (with `closure_mib`, `dotfiles_commit` and `log_tail`), `"failed"` (with `error` and `log_tail`) or `"pruned"` |
| `PUT /v1/profiles/{name}` | saves a spec to one of the caller's profiles, made if it is new: `{"home": {"packages": [...]} or {"module": "..."}, "unfree": "refused" or "allowed", "dotfiles"?: {"repository", "reference"?}}`. `201` with a new revision; `200` if the latest builds the same drive already, which is built again if it failed or was pruned |
| `DELETE /v1/profiles/{name}` | removes one of the caller's profiles and its revisions; `409 profile_in_use` names the templates that name it |
| `GET /v1/storage` | how the worker's storage is used, in bytes: `total`, `free`, `images`, `profile_drives`, `build_caches`, `data_disks`. Admin |
| `DELETE /v1/storage/build-cache` | removes the caller's own build cache, which their next build fills again; `502` while a build runs |
| `GET /v1/secrets` | the caller's [secrets](secrets.md), by variable: each with its `scope` and times, never its value |
| `GET /v1/secrets/{variable}` | one |
| `POST /v1/secrets` | makes a secret: `{"variable", "value", "scope"}`. `201` with it, without its value; `409 secret_exists` if the caller has one of that variable, so a typo never replaces another's value |
| `PUT /v1/secrets/{variable}/value` | replaces a secret's value, `{"value"}`, keeping who gets it |
| `PUT /v1/secrets/{variable}/scope` | replaces who gets a secret, `{"scope": "everywhere"}` or `{"scope": {"only": ["gh", "git"]}}`, keeping its value |
| `DELETE /v1/secrets/{variable}` | removes one of the caller's secrets, with its value |
| `GET /v1/caller` | who the server takes the caller to be: their `owner`, `authority` (`owner` or `admin`), and `via`, how they came: `{"kind": "host"}`, from this host or a tunnel to it, or `{"kind": "network", "network", "login"}` |
| `GET /v1/access` | the ways to reach the API from elsewhere, as the app's `Access` says them: `{"ways": [{"name", "state", "url"?, "steps": [{"text", "command"?}]}]}`; see [the access page](#the-access-page) |
| `GET /v1/capabilities` | the server's version and the host's limits; a limit not set is absent |
| `GET /health` | `ok`, asking no identity and saying nothing else |

- Every route but `/health` asks the listener's identity first; a request it doesn't recognise is `401`.
- A mutation takes an `Idempotency-Key` header: sending the same request with the same key gets the same operation back, and another request with it is `409 idempotency_conflict`. A create is compared as the [catalog](catalog.md#templates) filled it in, so the same body sent again after a template or alias it uses changed is `409` too.
- A body with a field the route doesn't know is `400`.
- "Admin" routes need a caller whose authority is `Admin`; anyone else is `403`.
- The terminal and port routes are for an environment the caller may use, whose VM runs: `409 environment_not_running` otherwise.


## The secrets page

A secret's value is entered in a browser, on the page `secrets_page` serves at `/secrets`; the API's write-only routes take one too, and nothing returns it. The page lists the caller's secrets and has a form to make one (its variable, its value, and who gets it: every program, or only the commands typed, such as `gh git`), to replace a value, to change who gets one, and to remove one, ticking a box first. It is plain HTML, with no JavaScript, and is served at the root of its origin.

- **Who:** each request asks its listener's identity, as the API's routes do. A browser reaches it through `tailscale serve`, or through `ssh -L` to the host's socket or a loopback TCP listener.
- **Values:** a value is sealed as it is saved, and never shown back, on the page or in a form it refuses.
- **CSRF:** cross-site forms are refused, as on every route ([CSRF protection](#csrf-protection)).
- **Every answer** carries `Content-Security-Policy: default-src 'none'; style-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'`, `Cache-Control: no-store` and `Referrer-Policy: no-referrer`.

Its header links to the [access page](#the-access-page).

Making a secret refuses a variable that is saved already, so a typo never replaces another's value; replacing a value keeps who gets it. After a change the page sends the browser back to `/secrets` (`303`), so reloading never sends the form again.
## The access page

`access_page` serves `/access`, for a browser: how the caller came, and the ways to reach the API from elsewhere, each with where it stands and what is left to do. It changes nothing; setting a way up is done on the host. It is plain HTML, protected as the secrets page is, and each request asks its listener's identity.

- **How the caller came** is their `Caller`'s `Via`, which the identity that recognised them says: `Host`, from this host or a tunnel to it, or `Network { network, login }`, such as Tailscale and the login it vouched for.
- **The ways in** come from an `Access` the app gives, whose `ways(caller)` returns each `Way`: its name, its state in a sentence, its URL once it has one, and its `Step`s, each a sentence with the command that does it, if there is one. The page shows them in that order.

Boxface's server names two: Tailscale, from its configuration and tailscaled's state, read with `boxface_tailscale::Tailscaled` (signed in or not, HTTPS certificates, its listener, and whether `tailscale serve` sends requests to it); and an SSH tunnel to the host's socket. See [reaching it from elsewhere](install.md#reaching-it-from-elsewhere).

## Terminals

A terminal is a program on a PTY in the guest that outlives its clients: the [guest agent](guest-protocol.md#terminals) keeps it by name until its program exits or it is closed, and any number of clients attach to it at once, each getting the end of its output that it kept, and each able to type. Its WebSocket carries:

| From | As | What |
| --- | --- | --- |
| the client, first | text | `{"type": "attach", "size": {"rows", "cols"}, "open"?: {"argv", "cwd"?, "env"?: {name: value}, "scrollback"}}`: this client's window, and what to run if the terminal isn't open, keeping `scrollback` bytes (1 to 4 MiB) of its output for clients that attach |
| the server | text | `{"type": "attached", "attachment": "opened" \| "joined", "pid"}`, then what the terminal kept, then its output as it comes |
| the server | binary | what the program writes |
| the client | binary | what is typed |
| the client | text | `{"type": "resize", "size": {"rows", "cols"}}` when its window changes |
| the server, last | text | `{"type": "exited", "code"}` when the program exits or the terminal is closed, then a normal close |

The window takes the size of the client that last attached, typed or resized. Closing the WebSocket detaches; the terminal runs on. Past the handshake, a failure closes the WebSocket with `4000` and the status it would have had (`boxface_api::wire::close`): `4400` for a message or value that isn't valid, `4404` for a terminal that isn't open with no `open`, or a program that isn't there, `4410` for a client the guest agent detached because it read too slowly, which may attach again, and `4502` for a guest agent that failed.

## Errors

Every error is `{"error": {"code", "message", "retryable"}}`:

| Code | Status | When |
| --- | --- | --- |
| `invalid_request` | 400 | a body, id, header or query that isn't valid, with why; a template or image a body names that isn't there |
| `unauthorized` | 401 | the identity didn't recognise the request |
| `forbidden` | 403 | the caller's role on the environment is too low for this, or the route is the admin's |
| `not_found` | 404 | nothing the caller may see has that id or name; another owner's environment or template is not found, not forbidden |
| `name_taken`, `environment_deleted`, `idempotency_conflict`, `capacity_exceeded` | 409 | the store refused the request |
| `image_in_use` | 409 | the image is kept: aliases point to it, or environments use it |
| `profile_in_use` | 409 | the profile is kept: templates name it |
| `profile_not_ready` | 409 | the profile has no revision whose drive is ready yet |
| `environment_not_running` | 409 | the environment's VM isn't running, so its guest can't be reached |
| `secret_exists` | 409 | the caller has a secret of that variable already |
| `worker_failed` | 502 | the worker failed |
| `guest_failed` | 502 | the environment's guest agent couldn't be reached, or failed |
| `worker_unavailable` | 503 | the worker didn't answer; `retryable` |
| `internal` | 500 | the store or the identity failed; the server's log says why, the response doesn't |

## Identities

An `Identity` gets each request's headers and its `Peer`, which the listener puts there: `Unix { uid }` with the caller's user id from the socket's credentials, or `Tcp { address }`. A client can't set it. `caller` returns the `Caller`, or `None` for a request it doesn't recognise, which is `401`.

A `Caller` is a `Principal`, which core sees, and an `Authority`: `Owner`, for their own environments and templates only, or `Admin`, for the host's images and aliases too. `Caller::admin` makes the catalog's `Admin` from one whose authority is `Admin`. Its `Via` says how they came, for a page to tell them, never to decide what they may do: `Local` says `Host`, and `Tailscale` says `Network` with the login. `Local` and `Tailscale` have one user, who is the admin; an auth server's tokens will say it with a claim.

Each listener has exactly one identity, so a request is judged only by the identity of the listener it came on, as PostgreSQL's `pg_hba.conf` picks one rule by how a connection arrives. That matters for a proxy on the host: `tailscale serve` connects as a local process, so the socket it connects to gets the identity that trusts its headers, and no other, while the host's own socket gets `Local`. Nothing decides between identities, so their order can't let a request in.

- **`boxface_tailscale::Tailscale`:** one user over the tailnet, on the socket `tailscale serve` connects to. `tailscale serve` removes any `Tailscale-User-*` headers a client sent and sets `Tailscale-User-Login` for a device a user owns. `Tailscale::new(tailscaled_uid, login, owner)` trusts that header only from a peer with tailscaled's user id: the named login is `owner`'s, and any other login, none (a tagged device), or another peer, is `401`. Tailscale's docs ask for the same: a backend that trusts these headers listens only where nothing but `tailscale serve` reaches it. `Tailscaled`, in the same crate, reads tailscaled's local API, for the access page: `status` (its state, this host's login and name, whether it has HTTPS certificates) and `served` (where `tailscale serve` sends each URL). On Linux any local user may read these; it changes nothing.
- **`boxface_identity::Local`:** no users. Every request over a Unix socket, or over TCP from a loopback address, is the one owner's; any other is `401`, so a listener on another address answers nothing even if one is started. Who may open a Unix socket is its permissions, which the app sets. It doesn't go on a proxy's socket.

## CSRF protection

Every route but `GET /health` refuses (`403`, `forbidden`) a cross-site request, WebSocket handshakes included, before its identity is asked. A request is cross-site when `Sec-Fetch-Site` is neither `same-origin` nor `none`, or, without it, when `Origin` matches neither `Host` nor `X-Forwarded-Host` (`tailscale serve` sends a Unix socket `Host: localhost`). A cross-site `GET` navigation passes. Clients that aren't browsers, such as `boxfacectl`, send neither header and pass. It follows Go's `http.CrossOriginProtection`, for every method.

## Listeners

| Listener | For |
| --- | --- |
| `Transport::Unix` | the host: `boxfacectl` on the host; or, on a socket of its own, `tailscale serve` |
| `Transport::Tcp` | loopback, or behind a proxy that serves TLS |
| `Transport::Tls` | TLS over TCP, with `Tls::from_files(certificate, key)`: a PEM chain and key, offering HTTP/2 and HTTP/1.1 |

Making a Unix socket, its mode and its group, is the app's.

## The client

```rust
let client = ApiClient::builder(Endpoint::Unix(socket), Duration::from_secs(5)).build()?;
let operation = client.create(&request, Some(&key)).await?;
let operation = client.wait(operation.id).await?;
```

`ApiClient::builder` takes where the API is (`Endpoint::Unix` or `Endpoint::Url`) and how long opening a connection may take; `root_certificate` trusts a certificate besides the system's. Each route has a method. `events` follows an operation, and `wait` waits for it to end. An error the API answered with is `ClientError::Api`, with its code; `Transport` is one that didn't reach it; `Closed` is a WebSocket the server closed for a reason, with its code.

`attach` returns a `Terminal`, which types (`stdin`), resizes and reads (`next`, `Output` then `Exited`); `split` gives its input and output to two tasks. `port` returns a `PortStream`, whose `relay` relays a local connection until either side closes: a forward in the same-port form, as `ssh -L` or `kubectl port-forward`, is a local listener that relays each connection it accepts through a `port` of its own.

```rust
let mut terminal = client.attach(environment, "main", TerminalSize { rows: 24, cols: 80 }, Some(open)).await?;
terminal.stdin(b"ls\n").await?;

let listener = tokio::net::TcpListener::bind(("127.0.0.1", 3000)).await?;
loop {
    let (connection, _) = listener.accept().await?;
    let stream = client.port(environment, 3000).await?;
    tokio::spawn(stream.relay(connection));
}
```

Upgrades go over HTTP/1.1, on a client of their own beside the one for every other route.

With the `guest` feature, `ApiClient::guest(environment, &options)` is the environment's [guest agent](guest-agent.md) through the tunnel: a `boxface_client::Guest` on which every call works as on one reached directly, so commands, files, terminals and ports, and `boxface-manifatura`'s `VmEnv` over it, work from wherever the API is reached. It opens a tunnel at once, so a refusal is the API's error, and another each time one breaks.

The request and response types are in `boxface_api::wire`, shared by both sides; the client depends on `boxface-api` without its `server` feature, so it doesn't build the server.

# Philosophy

Boxface runs microVMs on a host you control: you create them, run commands in them, attach terminals and forward ports. It knows nothing about what runs inside, coding agents included. A coding agent is one user of it, through `boxface-manifatura`; someone who never runs an agent gets a complete tool.

The pieces are a core, which records what you asked for and drives the worker until the host matches it, and a few traits where an app or a test plugs in something else: the store, the identity, the access check, the worker, the guest transport. Whatever is neither is not core.

## The host is trusted, the guest is not

Only the worker acts as root on the host, and only from validated, structured specifications. A guest reaches the internet, but not the host, the API, other guests, the LAN or the tailnet. Model keys and other host credentials never enter a guest. Code from a guest is data to the host, never instructions.

## Compose, then configure, never assume

Behaviour comes from putting pieces together: a server is a store, a worker client, an identity and an access check, passed to one constructor. Having no users, one user or many is which identity and access check you pass, not a mode switch. Boxface's own server, in `apps/boxface`, is one such composition; [`examples/server`](../examples/server) is a smaller one, built only from the libraries in `crates/`.

The binaries read a TOML file whose keys map one to one onto that composition. Nothing is decided by convention: no assumed path, listener, address range, limit or timeout. A value the server needs has no default, and `boxface init` writes a complete file so stating everything costs nothing. See [configuration](configuration.md).

## Boxface verifies, it doesn't sign in

Signing in, passwords, passkeys, invites and recovery belong to an auth server that runs separately, in any language. Boxface checks the tokens it issues, or trusts Tailscale's identity on a socket only `tailscale serve` reaches, or, with no users, accepts only local connections. Core never sees a user: every call takes a `Principal`, and an `Access` check answers for resources the principal doesn't own. Grants are Boxface's, so revoking one closes that user's streams at once.

## Stores are contracts you can run

Core reads and writes through store traits it defines, and SQLite and Postgres implement them. Each method is one transaction that says what is done, never how to lock, so a backend can't be used half-way. `StoreChecks` runs every promise against a backend, in this repository or in yours. A promise added to a trait gets a check with it.

## Rust's own shapes

- A state is an enum that carries its data: an operation is queued, running a step, done, or failed with why.
- Absence is an `Option`, never an empty string, a zero or a flag beside the details it would explain.
- An outcome is a `Result` with a typed error for its crate. HTTP status codes and error codes are made at the API's edge, nowhere else.
- Ids and checked values are newtypes, parsed once where they come in.
- Library code doesn't panic: `unwrap`, `expect` and `panic!` are denied outside tests.
- A constructor takes what is required, and builder methods take what is optional.

## Testable without KVM

Everything but the Firecracker backend runs on a laptop and in CI. The guest agent speaks over a Unix socket in tests, the worker's backend has a fake, and both store backends run their checks. What needs KVM runs on a host before each phase ends, and the result is recorded.

## Testing a change against this

1. Does it touch the host as root? Then it goes in the worker, from a validated specification.
2. Is it a decision an app might make differently? Then it is a value in the configuration or a piece the app composes, not something core assumes.
3. Does core or the guest protocol learn about users, logins or coding agents? Then it belongs in an identity, an access check or `boxface-manifatura`. A call in the guest protocol is justified by what any caller needs, not by one framework's API.
4. Does a trait make a new promise? Then its checks get a new check.
5. Does it report an outcome as a string, or as a flag beside an `Option`? Then it gets a type.
6. Can it be tested without KVM? If not, say which host run covers it.

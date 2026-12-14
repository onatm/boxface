# Secrets

An environment's programs often need a credential: a GitHub token for `gh`, a cloud key for `terraform`. `boxface-secrets` keeps each owner's secrets, encrypted, with the variables each is given as, and opens them for whoever gives them to the owner's programs. Boxface's server gives them to each running environment's guest agent.

## Secrets and their values

A `Secret` is its owner's, by `SecretName` (a lowercase letter, then up to 62 lowercase letters, digits and hyphens), and no owner sees another's. Its `SecretValue` is 1 to 8 KiB of text with no NUL. A value is written and replaced, never read back: `Secrets` and the API show a secret's name, bindings and times, and a `SecretValue` prints as `SecretValue(..)` and is cleared from memory when dropped.

Before a value is stored, a `Keeper` seals it, bound to its owner and name: opening it as any other secret's, or any other owner's, fails, so sealed bytes copied to another row are useless. The store holds only what the keeper sealed.

- **`KeyFile`** is the keeper with a 32-byte key in a file. `KeyFile::create` makes a random key, mode 0600, and refuses a path that is there, since replacing a key loses every value it sealed; `KeyFile::open` refuses a file others may read or write, or one that isn't 32 bytes. It seals with XChaCha20-Poly1305, each value with a random 24-byte nonce stored before it.
- A keeper backed by a key management service implements `Keeper` the same way: `seal` and `open`, each with what the value is bound to.

## Bindings

A `Binding` gives a secret to a `Consumer` as a `Variable`:

- the consumer is a command, by `CommandName` (a lowercase letter or digit, then up to 63 lowercase letters, digits, dots, underscores, pluses and hyphens), or `session`, every program in a session;
- the variable is an uppercase letter or underscore, then up to 127 uppercase letters, digits and underscores. Variables a program's environment depends on are never bound: `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `PWD`, `TERM`, `TMPDIR`, `IFS`, `ENV`, `BASH_ENV`, and any starting with `LD_`.

A secret's `Bindings` are each given once; a list with one twice is refused. Each owner's consumer and variable is bound by one secret at most: saving or binding a secret with a binding another has changes nothing and names the other (`SecretsError::BindingTaken`).

## `Secrets`

```rust
let secrets = Secrets::new(store.clone(), KeyFile::open(&key_file)?);
secrets.save(&principal, &name, &value, &bindings).await?;   // Saved::New or Saved::Replaced
secrets.bind(&principal, &name, &other_bindings).await?;     // the value kept
secrets.remove(&principal, &name).await?;
```

- `save` replaces a secret's value and all its bindings; `bind` replaces its bindings and keeps its value, which can't be read back to send again.
- Each change is logged with the owner and the secret's name, never the value.

## Entering them

A value is entered in a browser, on the [secrets page](api.md#the-secrets-page) `boxface_api::secrets_page` serves at `/secrets`, never through the API or `boxfacectl`, so it passes through no shell's history, no script and no terminal. The API and `boxfacectl secret` list secrets, bind and unbind them, and remove them. A binding is typed `CONSUMER=VARIABLE`, such as `gh=GH_TOKEN` or `session=GITHUB_TOKEN`: `Binding` parses it.

## Giving them out

`Secrets::opened(&principal)` opens the principal's bound secrets into an `Opened`: `session`, what every program gets, and `commands`, what each command gets besides, each a `Given` variable and value. A value the keeper can't open fails the whole of it. `Secrets::changes()` is a `tokio::sync::watch` receiver that wakes after any secret is saved, bound or removed through these `Secrets`, so the giver opens them again; changes made by another process aren't seen.

Boxface's server composes the two with the lifecycle. A task gives each running environment its owner's opened secrets through the guest agent's [`Credentials.Deliver`](guest-protocol.md#credentials), a whole replacement:

- when the environment is first seen running, after any operation ends (`Boxface::changes`);
- to every running environment, when secrets change;
- to every running environment every `[secrets] deliver_every`, which also reaches a guest agent that restarted and lost what it held.

An environment whose guest agent can't be reached is tried again at each of these; the failure is logged once, and the next success. Values pass through the server's memory as plain text while they are sent; they are never written to the host's disk unsealed, or to the guest's disk.

## The store

`Secrets` keeps secrets in a `SecretStore`, which `boxface-store`'s `SqliteStore` implements on the lifecycle's database: a `secrets` table with each value only as sealed, and `secret_bindings`, whose key makes each owner's consumer and variable one secret's. `boxface-testing`'s `SecretChecks` checks any backend the same way.

## Compared with Go's Boxface

- **By name.** Go gives each secret an id and its routes take it; here a secret is its owner's by name, as templates and profiles are, and `PUT /v1/secrets/{name}` makes or replaces it.
- **Whole replacements.** Go's update takes a value, bindings, or both; here `PUT /v1/secrets/{name}` takes both and `PUT /v1/secrets/{name}/bindings` the bindings alone, so no field means "keep it".
- **Bound to its secret.** Go's keeper seals a value alone; here it is bound to its owner and name.
- **The key file is made once.** Go makes a missing key file when it starts; here `KeyFile::create` makes one and `KeyFile::open` refuses a missing one, so a wrong path never starts with an empty key.
- **Logged, not audited.** Go writes secret changes to the audit log; here, as with the catalog, they are logged, since the audit log records operations on environments.

## Not yet

- Secrets swapped into a program's requests on the host, so the guest never holds them.
- Keepers backed by a key management service, and moving every value to a new key.

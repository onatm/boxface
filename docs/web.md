# The web app

The server serves a web app for a browser: React and TypeScript in `apps/boxface/web`, built with Bun into `dist/`, which the `boxface` crate embeds when it is built next. It speaks only the [API](api.md), as any client does; the server knows nothing of its pages. Its navigation groups them as the Go version's did.

| Page | What it does |
| --- | --- |
| `/` | until the host is set up, a checklist: a base image with `main` pointing at it, a profile built, and a `default` template, each with how to do it. Afterwards, the environments by state, the host's free space, and the `boxfacectl` commands to make one and reach it |
| `/environments` | the caller's environments, each with its state, its sizes, its image and whether `main` has moved since, its profile's revision and whether a newer one is ready, and `boxfacectl connect` while it runs. Making one from a template, with what it overrides, and starting, stopping and deleting one, asking whether to keep or purge its disk; each follows its operation's steps until it ends |
| `/template` | the `default` template: its image, by alias or id, its profile, and its sizes, with the host's limits |
| `/images` | the host's images and their aliases; for an admin, importing a staged image and pointing `main` at it, pointing an alias, and removing an image nothing uses |
| `/profiles`, `/profiles/{name}` | the caller's profiles with their latest build, and which the `default` template uses. Saving a revision from nixpkgs attributes or a Home Manager module, allowing unfree packages, and a public dotfiles repository; each profile's revisions with their builds, their errors and the end of their logs, followed while one builds; putting it in the template; removing it |
| `/host` | the server's version, the host's storage by kind for an admin, clearing the caller's build cache, and the host's limits |
| `/secrets` | the caller's [secrets](secrets.md): making one (its variable, its value, and who gets it: every program, or only the commands typed, such as `gh git`), replacing a value, changing who gets one, and removing one, ticking a box first |
| `/access` | how the caller came, and the ways to reach the API from elsewhere, each with where it stands and what is left to do. It changes nothing: each way is set up on the host |

The server names two ways: Tailscale, from its configuration and tailscaled's state (signed in or not, HTTPS certificates, its listener, and whether `tailscale serve` sends requests to it), and an SSH tunnel to the host's socket. See [reaching it from elsewhere](install.md#reaching-it-from-elsewhere).

## Secrets

A value is entered here, sent once to `POST /v1/secrets` or `PUT /v1/secrets/{variable}/value`, and never shown again: the API doesn't return it. A form clears its value once it is sent, refused or not. Making a secret refuses a variable that is saved already, so a typo never replaces another value; replacing a value keeps who gets it.

## Serving it

The files are served at every path the API doesn't route: a file of the build by its name, and `index.html` for any other path, which the app routes itself. A path under `/v1` the API doesn't have is `404`, as before, and so is a file the build lacks.

- **Who:** the files are the app's code, the same for everyone, so they are served without asking the listener's identity. What a page shows comes from the API, which asks it; a caller it doesn't recognise sees why.
- **Every file** carries `Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'`, `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff` and `X-Frame-Options: DENY`.
- **Caching:** `index.html` is `no-cache`; every other file is named by its hash, and kept for a year.
- **CSRF:** the app's requests are same-origin; a cross-site one is refused, as on every route ([CSRF protection](api.md#csrf-protection)).

A server built without `dist/` answers every such path with how to build it: cargo never needs Bun.

## Building it

```sh
task web          # bun ci && bun run build, in apps/boxface/web
cargo build --release -p boxface
```

`bun ci` installs what `bun.lock` pins, running no package's install scripts (`trustedDependencies` is empty). `task lint` type-checks the app with `tsc`.

## Working on it

`bun run dev` serves the app at `http://127.0.0.1:3000`, rebuilt as it changes, and passes `/v1` on to a running server: its socket, or its URL.

```sh
BOXFACE_SOCKET=/run/boxface/api.sock bun run dev
BOXFACE_URL=http://localhost:8080 bun run dev    # such as an SSH tunnel's
```

The server judges each request as it would the built app's: the caller is whoever the socket's or the listener's identity says.

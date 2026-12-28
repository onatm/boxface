# The web app

The server serves a web app for a browser: React and TypeScript in `apps/boxface/web`, built with Bun into `dist/`, which the `boxface` crate embeds when it is built next. It speaks only the [API](api.md), as any client does; the server knows nothing of its pages.

Its places follow what you do, not the API's resources: Environments, Profiles, Secrets, and, for an admin, Host. Every page says a state as a sentence with what to do next, names things rather than ids, says what an action changes before it runs, shows what was done or why it failed beside the thing it was done to, follows what moves until it ends, and gives the `boxfacectl` commands that do the same. A refusal is said with its next step, by its code, such as `capacity_exceeded` or `profile_not_ready`.

| Page | What it does |
| --- | --- |
| `/` | the caller's environments, a row each: its state and what to do about it, its sizes, its image and profile revision and whether new environments get newer ones, and starting or stopping it, following the operation's steps in the row. Above them, how much of the host's limits they take; below, what a new environment gets, as one line, and changing those defaults, the `default` template. Making one takes a name, and its profile and sizes only if they differ from the defaults. Before the first environment, until there is a `main` image and a `default` template, the page is the setup instead: a system to boot (an admin imports a staged image as `main` here), the tools in it (a profile picked or built from a few packages, or none), and its sizes, saved as the defaults, then the first environment |
| `/environments/{name}` | one environment: getting in (`boxfacectl connect`, the terminals open in it, closing one, the ports listening in it with `--forward`, and SSH), its sizes, the image and profile revision it was made with, its packages, and what a newer revision adds or removes. Starting, stopping, and deleting it, choosing to keep or purge its disk |
| `/profiles`, `/profiles/{name}` | the caller's profiles, each with its tools, its latest revision's build and what it changed, and who has it. One profile: a build in progress, or why the latest failed with the end of its log; its tools as chips, added by nixpkgs attribute or from those often added, or a Home Manager module, unfree packages and dotfiles, saved as a new revision that builds at once; which revision new environments and each environment have; its revisions with their changes and logs; using it for new environments, and removing it. Clearing the caller's build cache |
| `/secrets` | the caller's [secrets](secrets.md), a row each, with who gets it: making one (its variable, its value, and every program or only the commands named, always chosen), replacing a value, changing who gets one, and removing one |
| `/host` | for an admin: the host's storage by kind; its memory, with what is promised and free; its images, by import date and alias, with what uses each, importing a staged one and making it `main`, pointing an alias, and removing one nothing uses; the ways to reach the API from elsewhere, each with where it stands and what is left to do, changing nothing; the host's limits and the server's version |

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

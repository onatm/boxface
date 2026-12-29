# The web app

The server serves a web app for a browser: React and TypeScript in `apps/boxface/web`, built with Bun into `dist/`, which the `boxface` crate embeds when it is built next. It speaks only the [API](api.md), as any client does; the server knows nothing of its pages.

Its places follow what you do, not the API's resources: your environments, and the room for more, in a rail beside every page; then Profiles, Secrets, and, for an admin, Host. Every page says a state as a sentence, first; then what is happening, what it is made of, and the way in. It says what an action changes before it runs, shows why one failed beside the thing it was done to, and follows what moves until it ends. A refusal is said with its next step, by its code, such as `capacity_exceeded` or `profile_not_ready`. On a phone the rail is the first screen, and each page has a link back to it.

| Where | What it does |
| --- | --- |
| The rail | the caller's environments, each with its state and the program open in it; "Room for N more"; making a new one; the other pages. It is read again as pages change, every 2 seconds while something moves, and every 15 otherwise |
| `/` | opens the first environment; on a phone, the rail. Before the first environment, setup: the `main` image, optional tools, a size and a name, saved as the `default` template |
| `/environments/{name}` | One environment: starting it or stopping it, after saying which programs end; its terminals, to close, and its ports, each with where it opens and its forwarding command, to the same port here or, below 1024, one 8000 higher, SSH's own port left out; its size, image and profile revision, and what newer ones there are; deleting it, always choosing to keep or purge the disk; then connecting with a terminal, running one command, copying a file, and, last, SSH for editors that need it |
| New environment | a dialog: a name; a size, the default, double or custom, within what is left; and the profile and image, to change. Any choice but the defaults can become the `default` template |
| `/profiles`, `/profiles/{name}` | the caller's profiles, each with its tools, its latest revision's build and what it changed, and who has it. One profile: how its latest build stands, with the end of its log if it failed; its tools, picked or named by nixpkgs attribute, or a Home Manager module, unfree packages and dotfiles, saved as a new revision that builds at once; its revisions with their changes, logs and who has each; using it for new environments, and removing it. Clearing the caller's build cache |
| `/secrets` | the caller's [secrets](secrets.md), a row each, with who gets it: making one (its variable, its value, and every program or only the commands named, always chosen), and editing one: replacing its value, changing who gets it, or removing it |
| `/host` | for an admin: whether the host has room to run another environment, and which to stop if not; its memory and its disk drawn to scale, with what one more needs; the disks kept from deleted environments, to purge, and the build cache, to clear; the limits, and which are more than the host has; its images, by import date and alias, with what uses each, importing a staged one and making it `main`, pointing an alias, and removing one nothing uses; the ways to reach the API from elsewhere, each with where it stands and what is left to do, changing nothing; the server's version |

## Commands

A command is never in a sentence. Each is a row: what it does, the whole command, and its own Copy, which copies what is shown. What the page knows is filled in; the rest is a field in the command, quoted for the shell when copied, and Copy waits until it is typed. Rows are numbered only when their order matters.

## The room left

"Room for N more" is how many more environments of the default size the host's limits allow, by the limit that runs out first. It takes `GET /v1/usage` from the limits in `GET /v1/capabilities`: the count a create is checked against, so everyone's environments count, stopped ones too, and so do disks kept from deleted ones. "Why N?" shows each limit. A limit not set isn't shown, and without any there is no such line.

It is not how busy the host is, which `largest_start_mib` in the same answer says: the most memory an environment may have to start now. When that is less than the default size, the rail says so beside the room, and the New environment dialog takes no size above it, since a create starts the environment too.

The host page counts both, for one more at the default size. Memory is what is promised, as the worker counts it: an environment's own and its overhead. Each disk counts at its full size, `data_disks_full`, and what is left is `largest_disk`. A worker too old to say those gets the space taken and free instead, and the page says disks may still grow.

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

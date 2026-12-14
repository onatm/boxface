# boxfacectl

`boxfacectl` is Boxface's command line. It speaks the [API](api.md), over the server's Unix socket on the host or HTTP(S) from anywhere the API is reached, and covers daily use: images, environments, and terminals and forwards into them. Templates, profiles and secrets are managed through the API for now.

## Configuration: `boxfacectl.toml`

`boxfacectl` reads one file: `--config PATH`, else `$BOXFACECTL_CONFIG`, else `~/.config/boxface/boxfacectl.toml` (`$XDG_CONFIG_HOME` in place of `~/.config` when it is set). As every Boxface file, each key is required and an unknown key is an error ([the rules](configuration.md#the-rules)). `boxfacectl init --socket PATH` or `boxfacectl init --url URL` writes it as below, and never replaces one.

```toml
[server]
# The API: `socket`, a Unix socket's path on this host, or `url`, an http:// or https:// URL.
socket = "/run/boxface/api.sock"
# How long opening a connection may take.
connect_timeout = "5s"
# A certificate to trust besides the system's, for a server with one of its own making.
# root_certificate = "/etc/boxface/ca.pem"

[terminal]
# What a terminal runs when `connect` opens it, and how many bytes of its latest output it
# keeps for clients that attach (up to 4194304).
argv = ["bash", "-l"]
scrollback = 1048576
# The keys that detach, leaving the terminal running: one, or a sequence such as
# "ctrl-p,ctrl-q", each a character or ctrl- and a letter or one of @ [ \ ] ^ _.
detach = "ctrl-]"

[connect]
# The terminal `connect` attaches to when it names none.
terminal = "main"
# Ports forwarded from this machine to the same port in the environment on every connect,
# when free here: such as an agent's sign-in callback.
forwards = []
```

| Key | Meaning |
| --- | --- |
| `server.socket` or `server.url` | where the API is; exactly one |
| `server.connect_timeout` | how long opening a connection may take |
| `server.root_certificate` | optional: a PEM certificate to trust besides the system's roots |
| `terminal.argv` | the program a terminal runs when `connect` opens it |
| `terminal.scrollback` | the bytes of its latest output a terminal keeps, which a client that attaches gets first |
| `terminal.detach` | the keys that detach, in Docker's `detachKeys` form |
| `connect.terminal` | the terminal `connect` attaches to without `--terminal` |
| `connect.forwards` | ports forwarded on every connect, local and guest the same; one taken here is left out with a line saying so |

## Commands

Every command takes `--config`, and `--json` to print what it returns as the API's JSON.

| Command | What it does |
| --- | --- |
| `init --socket PATH` \| `--url URL` | writes `boxfacectl.toml` for the API there |
| `setup SOURCE ALIAS [--vcpus N --memory-mib N --disk-gib N] [--profile NAME]` | imports the staged image `SOURCE`, points `ALIAS` at it, and saves a `default` template booting `ALIAS` if there is none: with the amounts given, or asked for on a terminal |
| `image import SOURCE [--alias NAME]` | imports a staged image, and points an alias at it |
| `image list` | the host's images, and the staged directories that can be imported |
| `image delete ID` | removes an image nothing uses |
| `create NAME [--template T] [--image REF] [--profile P \| --no-profile] [--vcpus N] [--memory-mib N] [--disk-gib N]` | makes an environment; what isn't given comes from `T`, then `default` |
| `connect NAME [--terminal T] [--forward PORT[:GUESTPORT]]...` | attaches to a terminal, below |
| `list`, `inspect NAME` | the environments, or one |
| `start NAME`, `stop NAME` | starts or stops one |
| `delete NAME [--purge-data] [--yes]` | deletes one, keeping its data disk unless `--purge-data`; asks to type its name unless `--yes` |
| `operation ID [--follow]` | an operation, or its steps until it ends |
| `secret list` | your secrets, with what each is bound to; never their values |
| `secret bind NAME CONSUMER=VARIABLE...` | replaces a secret's bindings, such as `gh=GH_TOKEN` or `session=GITHUB_TOKEN`, keeping its value |
| `secret unbind NAME` | binds a secret to nothing, keeping its value |
| `secret remove NAME [--yes]` | removes a secret; asks to type its name unless `--yes` |

A secret's value is never sent from here: it is entered on the server's [secrets page](api.md#the-secrets-page), at `/secrets` in a browser.

A name or an environment's id names an environment; of several with one name, the one not deleted. A command that starts an operation follows it, printing each step as it is done, and prints the environment at the end; `--no-wait` returns once the operation is accepted. Ctrl-C stops following, and the operation goes on. Each operation is sent with a new idempotency key.

## Connecting

`boxfacectl connect dev` starts `dev` if it is stopped, then attaches this terminal to the terminal `connect.terminal` in it, opening it with `terminal.argv`, `terminal.scrollback` and this terminal's `TERM` if it isn't open. It runs in raw mode, so every key reaches the program, and the window follows this terminal's size.

- **Detaching** is typing `terminal.detach`. The terminal goes on, and `connect` again joins it with the output it kept. A sequence begun and not finished is passed on.
- **More than one client** may attach to one terminal, from anywhere: each gets the output, any may type, and the window is the latest client's ([terminals](guest-agent.md#terminals)).
- **When its program exits**, `connect` exits with its code.
- **Forwards** listen on `127.0.0.1` here while attached, and relay each connection to `127.0.0.1` in the environment: every port of `connect.forwards`, and each `--forward`, whose port taken here is an error.
- A client that reads too slowly is detached by the guest agent, and `connect` says so; connecting again attaches.

Go's `connect` ran `tmux` over SSH. This one needs neither: the terminal is the guest agent's, so it outlives the connection as a tmux session did, and SSH keys, `known_hosts` and `boxfacectl tunnel` are gone. Signing in (`login`) comes with the auth server, in Phase 4.

# boxfacectl

`boxfacectl` is Boxface's command line. It speaks the [API](api.md), over the server's Unix socket on the host or HTTP(S) from anywhere the API is reached, and covers daily use: images, profiles, environments, secrets' scopes, terminals and forwards into them, and commands and files. Templates are managed through the API for now.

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
| `connect.forwards` | ports forwarded on every connect, local and guest the same; one taken here is left out with a line saying so. Codex, OpenCode and Pi send their ChatGPT sign-in back to `localhost:1455`, so `[1455]` lets them sign in from a browser here |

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
| `exec [-i] [--cwd DIR] [--env NAME=VALUE]... NAME PROGRAM [ARG]...` | runs a command and exits with its code, [below](#commands-and-files) |
| `cp FROM TO` | copies a file to or from an environment, one side being `NAME:PATH`, [below](#commands-and-files) |
| `ssh-config --user USER [NAME]...` | prints a `Host` block per environment, or those named, for `~/.ssh/config` to `Include`; [SSH](#ssh) |
| `ssh-proxy NAME` | relays stdin and stdout to the environment's sshd, starting it if stopped: the `ProxyCommand` of those blocks |
| `list`, `inspect NAME` | the environments, or one |
| `start NAME`, `stop NAME` | starts or stops one |
| `delete NAME [--purge-data] [--yes]` | deletes one, keeping its data disk unless `--purge-data`; asks to type its name unless `--yes` |
| `memory` | the host's memory: what is kept for it, promised to running environments and builds, and free for one more; for the host's admin |
| `operation ID [--follow]` | an operation, or its steps until it ends |
| `secret list` | your secrets, with who gets each; never their values |
| `secret scope VARIABLE --everywhere \| --only COMMAND...` | replaces who gets a secret, such as `secret scope GH_TOKEN --only gh git`, keeping its value |
| `secret remove VARIABLE [--yes]` | removes a secret; asks to type its variable unless `--yes` |
| `profile list`, `profile show NAME` | your profiles with their latest revision's build, or one profile's revisions |
| `profile save NAME --package ATTR... \| --module FILE [--unfree] [--dotfiles URL [--dotfiles-ref REF]] [--no-wait]` | saves a revision and follows its drive's build until it is ready or failed, printing the build's log on a failure; saving what the latest revision has adds none |
| `profile remove NAME` | removes a profile no template names; environments made with it keep their drive |

Images carry no tools: an environment gets those of its [profile](catalog.md#profiles), which you choose. `--package` takes a nixpkgs attribute, once per package; `--unfree` lets nixpkgs build unfree ones, which are otherwise refused. Coding agents, for one:

```sh
boxfacectl profile save agents --package claude-code --package codex --package opencode --unfree
boxfacectl create dev --profile agents
```

A secret's value is never sent from here: it is entered in the server's [web app](web.md#secrets), at `/secrets` in a browser, so it passes through no shell's history.

A name or an environment's id names an environment; a deleted one only by its id, such as to purge the disk its delete kept (`delete ID --purge-data`). A command that starts an operation follows it, printing each step as it is done, and prints the environment at the end; `--no-wait` returns once the operation is accepted. Ctrl-C stops following, and the operation goes on. Each operation is sent with a new idempotency key.

## Connecting

`boxfacectl connect dev` starts `dev` if it is stopped, then attaches this terminal to the terminal `connect.terminal` in it, opening it with `terminal.argv`, `terminal.scrollback` and this terminal's `TERM` if it isn't open. It runs in raw mode, so every key reaches the program, and the window follows this terminal's size.

- **Detaching** is typing `terminal.detach`. The terminal goes on, and `connect` again joins it with the output it kept. A sequence begun and not finished is passed on.
- **More than one client** may attach to one terminal, from anywhere: each gets the output, any may type, and the window is the latest client's ([terminals](guest-agent.md#terminals)).
- **When its program exits**, `connect` exits with its code.
- **Forwards** listen on `127.0.0.1` here while attached, and relay each connection to `127.0.0.1` in the environment: every port of `connect.forwards`, and each `--forward`, whose port taken here is an error.
- A client that reads too slowly is detached by the guest agent, and `connect` says so; connecting again attaches.

`connect` needs neither SSH nor tmux: the terminal is the guest agent's, so it outlives the connection. For what wants SSH itself, such as an editor's remote mode or `rsync`, see [below](#ssh). Signing in (`login`) comes with the auth server.

## Commands and files

`exec` and `cp` are for scripts, and for one thing done without a terminal. They go through the guest agent, so they need no SSH key, and start the environment if it is stopped.

```sh
boxfacectl exec dev -- cargo test
boxfacectl cp ./data.csv dev:work/                                        # work/ in the home
tar -c src | boxfacectl exec -i dev -- tar -x -C /home/dev/work           # a directory
```

- **`exec`** keeps the command's stdout and stderr apart, and exits with its code; when it couldn't run it, it says why after `error:` and exits with 1. The command runs in the home, or in `--cwd`, and gets no stdin without `-i`. No shell runs unless the command is one: `exec dev -- sh -c 'ls | wc -l'`. Ctrl-C interrupts the command. It has no terminal; `connect` gives one.
- **`cp`** copies one file, keeping whether it may be executed; to an environment, all its permissions. A `PATH` that isn't absolute is in the home, and one that is a directory gets the file inside. Its directory must be there.
- **A copy that breaks goes on.** What has arrived is in a hidden `.partial` file beside the destination, and `cp` tries again from there; if it gives up, running it again goes on too. The destination is replaced only once the whole file's SHA-256 matches. The environment needs `dd`, `sha256sum`, `chmod` and `mv`, which Boxface's images have.

## SSH

Each environment runs `sshd` on port 22, which nothing outside it can reach. `boxfacectl ssh-proxy NAME` relays it through the API, as a forward does, so `ssh` uses it as its `ProxyCommand`, the way `gh codespace ssh` and `coder ssh --stdio` work. `ssh-config` writes the blocks:

```sh
boxfacectl ssh-config --user dev > ~/.ssh/boxface      # the image's user
echo 'Include ~/.ssh/boxface' >> ~/.ssh/config         # once; Include goes before any Host
ssh dev.boxface
```

```
Host dev.boxface
  User dev
  ProxyCommand '/usr/local/bin/boxfacectl' --config '/home/you/.config/boxface/boxfacectl.toml' ssh-proxy dev
```

It writes a block for each environment it is given, or each one there is now: run it again after making one. `ssh-config` never edits `~/.ssh/config` itself.

- **Your key** goes in the environment's `~/.ssh/authorized_keys`, which is on its data disk and so outlives stops and starts: add it once from a terminal (`boxfacectl connect dev`), or with dotfiles in its [profile](catalog.md#profiles). `sshd` takes keys only, never passwords.
- **Its host key** is made on the data disk the first time it starts, so `known_hosts` keeps one per environment. A new environment with an old name has a new key, and `ssh` says so.
- **A stopped environment** starts first; its steps are printed on stderr, as `connect` prints them.

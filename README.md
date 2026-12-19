# Boxface

[![CI](https://github.com/onatm/boxface/actions/workflows/ci.yml/badge.svg)](https://github.com/onatm/boxface/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/onatm/boxface)](https://github.com/onatm/boxface/releases)

Boxface runs persistent development environments in Firecracker microVMs on a Linux host you control. Each has a fixed, read-only system, the tools its owner's profile lists, and a data disk of its own for the home, repositories and whatever agents keep, so it goes on running when you disconnect. You create one, attach a terminal, forward ports or `ssh` in, and run what you like there, coding agents included, as ordinary programs.

Boxface knows nothing about what runs inside: images carry no tools, and model keys never enter a guest. It is a set of library crates and thin binaries. A server is composed from a store, a worker, an identity and an access check, so the same crates run Boxface on its own, with no users, one user or many, and inside an app that has users of its own.

```sh
boxfacectl profile save agents --package git --package claude-code --unfree   # builds its drive
boxfacectl create dev --profile agents
boxfacectl connect dev --forward 3000    # a terminal that keeps running when you detach
boxfacectl ssh-config --user dev > ~/.ssh/boxface   # Include it from ~/.ssh/config, then: ssh dev.boxface
```

## What's in it

- **[Environments](docs/lifecycle.md)** that start, stop and keep their disk, each change an operation you can follow step by step.
- **[Profiles](docs/catalog.md#profiles)**: the tools an environment gets, from nixpkgs, built once into a drive; images, aliases and templates fill in the rest.
- **[Terminals, ports and SSH](docs/boxfacectl.md)**: terminals that keep running, forwards to any port, and `ssh` through the API.
- **[Secrets](docs/secrets.md)**, encrypted, each given to every program or only the commands you name.
- **[A web app](docs/web.md)** for environments, profiles, secrets and the host, served by the server.
- **[Ways in](docs/install.md#reaching-it-from-elsewhere)**: a local socket, TCP with TLS, or Tailscale's identity behind `tailscale serve`.
- **[An agent in a VM](docs/manifatura.md)**: `boxface-manifatura` gives an agent built with [manifatura](https://github.com/onatm/manifatura) a VM to work in.

## Install

Boxface needs one Linux x86_64 host with KVM and systemd. Each [release](https://github.com/onatm/boxface/releases) has the server's archive for the host, and `boxfacectl` for Linux and macOS:

```sh
v=0.2.0
curl -fLO https://github.com/onatm/boxface/releases/download/v$v/boxface-$v-linux-amd64.tar.gz
tar xzf boxface-$v-linux-amd64.tar.gz && cd boxface-$v-linux-amd64
sudo deploy/install.sh bin you
```

[Installing](docs/install.md) covers checking the download, the images, the first environment, reaching it from elsewhere, and checking it all with the acceptance suite.

## Documentation

- [Philosophy](docs/philosophy.md): what Boxface is, what it leaves to apps, and how to tell where a change belongs
- Running it: [installing](docs/install.md), [running a host](docs/operations.md), [images](docs/images.md), [configuration](docs/configuration.md), [security](docs/security.md), [boxfacectl](docs/boxfacectl.md), [the web app](docs/web.md)
- How it works: [environments and operations](docs/lifecycle.md), [the catalog](docs/catalog.md), [secrets](docs/secrets.md), [the API](docs/api.md), [the worker](docs/worker.md), [the guest protocol](docs/guest-protocol.md), [the guest agent and client](docs/guest-agent.md), [an agent in a VM](docs/manifatura.md)
- [Crates](docs/crates.md): the libraries and binaries, what each is, and building them

## Status

Boxface is young: 0.x releases may change the API, the configuration and the store, and nothing carries over from the Go 0.1.0. The server stores in SQLite and knows its users through `Local` or Tailscale; Postgres, an auth server's tokens, and a VM per agent session are still to come.

## Licence

Licensed under the [Apache License 2.0](LICENSE).

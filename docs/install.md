# Installing

Boxface runs on one Linux host with KVM: the worker as root, running Firecracker VMs, and the server as its own user, serving the API. `deploy/install.sh` puts both under systemd, the same on any such host. Running it again upgrades the binaries and units, and leaves the configuration as it is.

## What the host needs

- Linux on x86_64, with `/dev/kvm` usable, systemd, iproute2, nftables, and Python 3.11 or later (the install reads the configuration with it).
- Firecracker at `/usr/local/bin/firecracker`: `images/host-setup.sh` installs it and checks KVM.

## Getting it

### From a release

Each [release](https://github.com/onatm/boxface/releases) has the server's archive for the host, `boxface-VERSION-linux-amd64.tar.gz`, `boxfacectl`'s for each computer you use it from (`boxfacectl-VERSION-PLATFORM.tar.gz`: `linux-amd64`, `linux-arm64`, `macos-arm64`, `macos-amd64`), and their `SHA256SUMS`. The server's holds `bin/` (`boxface`, `boxface-worker`, `boxfacectl`, `boxface-acceptance` and the static guest agent, `boxface-guest`), with `deploy/` and `images/` beside it, so the steps below run from it as from a checkout, with `bin` in place of `target/release`:

```sh
v=0.2.0
curl -fLO https://github.com/onatm/boxface/releases/download/v$v/boxface-$v-linux-amd64.tar.gz
curl -fLO https://github.com/onatm/boxface/releases/download/v$v/SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS
tar xzf boxface-$v-linux-amd64.tar.gz && cd boxface-$v-linux-amd64
```

### Building

```sh
task web                       # the web app, which the server embeds: needs Bun
cargo build --release -p boxface -p boxface-worker-daemon -p boxfacectl
task guest                     # the guest agent, static, at bin/linux-amd64/boxface-guest
```

`deploy/package.sh` packs built binaries as a release does; the release workflow, on a `v*` tag, builds and packs them and makes the release, its notes the version's section of `CHANGELOG.md`. Run by hand, or on a pull request that changes `release.yml`, `deploy/package.sh` or `Cargo.toml`, it is a dry run: the same archives and checksums, and no release.

## Images

Images carry the guest agent, which the server talks to, and no tools: those come from [profiles](catalog.md#profiles). Build the base image and the profile builder on the host, as root, after `images/kernel.sh` ([images](images.md) says what they hold):

```sh
BOXFACE_GUEST=$PWD/bin/linux-amd64/boxface-guest images/profile-images.sh   # from a release: $PWD/bin/boxface-guest
```

It gives `vmlinux`, `base.ext4` and `builder.ext4` in `/var/tmp/boxface-images/profiles/out/`.

## Installing

```sh
sudo deploy/install.sh target/release you    # from a release: bin
```

The second argument is the owner of what is made through the local socket, needed the first time only. The install:

1. checks the host: root, KVM, systemd, Python, and the three binaries;
2. makes the `boxface` user (the server's) and `boxface-vm` (each VM's), and `/var/lib/boxface` with `images`, `imports` and `server` (0700, the server's);
3. installs `boxface`, `boxface-worker` and `boxfacectl` in `/usr/local/bin`;
4. writes `/etc/boxface/worker.toml` with `boxface-worker init`, and `/etc/boxface/boxface.toml` with the secrets key with `boxface init`, when they aren't there, and copies `images/profile/flake.lock` to the server's `catalog.flake_lock`. A file that is there is never changed: [every key](configuration.md) is in it, for you to read and edit, and to install with your own, put them there first;
5. checks what the worker's file names: Firecracker at `paths.firecracker`, and a `network.pool` that overlaps no route the host has (the worker's own taps aside). It stops, naming the key, rather than choosing another;
6. installs `boxface-worker.service` and `boxface.service`, enables them and restarts them, and checks the server is running.

## After the install

```sh
sudo usermod -aG boxface you        # the local socket is the boxface group's; sign in again
boxfacectl init --socket /run/boxface/api.sock
```

Then give the worker the builder, which builds profiles, and the base image, staged for import; save a profile with the tools your environments get, and make it the default template's:

```sh
out=/var/tmp/boxface-images/profiles/out
sudo install -D -m 0644 $out/vmlinux /var/lib/boxface/builder/vmlinux
sudo install -D -m 0644 $out/builder.ext4 /var/lib/boxface/builder/rootfs.ext4
sudo install -D -m 0644 $out/vmlinux /var/lib/boxface/imports/base/vmlinux
sudo install -D -m 0644 $out/base.ext4 /var/lib/boxface/imports/base/rootfs.ext4
boxfacectl profile save tools --package git --package tmux   # builds its drive
boxfacectl setup base main --profile tools   # imports it, points `main` at it, saves a `default` template
boxfacectl create dev && boxfacectl connect dev
```

## Reaching it from elsewhere

The [web app](web.md)'s host page, at `/host`, says where each way in stands, with the commands left to run on this host. It changes nothing: each way is set up on the host.

### Over Tailscale

`tailscale serve` puts the API on your tailnet at `https://<host>.<tailnet>.ts.net`, with a certificate Tailscale issues, and passes on the login of the user whose device sent each request. The server lets that one login in, as its owner, and no one else.

1. Install Tailscale on the host, sign it in to your tailnet, and open the link `tailscale up` prints:

   ```sh
   curl -fsSL https://tailscale.com/install.sh | sh && sudo tailscale up
   ```

2. On the admin console's [DNS page](https://login.tailscale.com/admin/dns), turn on MagicDNS and HTTPS certificates.
3. On the host, set Boxface up for it, and restart the server to listen:

   ```sh
   sudo boxface tailscale /etc/boxface/boxface.toml && sudo systemctl restart boxface
   ```

   `boxface tailscale` reads this host's login and name from tailscaled, through `[tailscale]` in `boxface.toml`. Unless there is a Tailscale listener already, it adds one for that login and the owner, on `tailscale.sock` beside the host's socket. Then it runs `tailscale serve --bg unix:/run/boxface/tailscale.sock`. While the host isn't signed in, or has no HTTPS certificates, it refuses and says why.
4. On another device on the tailnet, point `boxfacectl` at it, or open it in a browser:

   ```sh
   boxfacectl init --url https://<host>.<tailnet>.ts.net
   ```

The first request after `tailscale serve` starts can take several seconds, while Tailscale gets the certificate. A request from another login, or from a tagged device, is `401`. To stop serving, run `sudo tailscale serve --https=443 off`.

### Over SSH

From any computer that can SSH to the host as root, or as a user in the `boxface` group, forward a local port to the host's socket:

```sh
ssh -N -L 8080:/run/boxface/api.sock you@host
boxfacectl init --url http://localhost:8080        # or open http://localhost:8080
```

## Checking it

`boxface-acceptance` checks an installed host end to end, as root on it: through the local socket, and by looking at what the worker leaves on the host. It takes where the server and the worker are, and the image to boot:

```sh
cargo build --release -p boxface-acceptance
sudo target/release/boxface-acceptance --socket /run/boxface/api.sock \
  --database /var/lib/boxface/server/boxface.db --worker-config /etc/boxface/worker.toml --image main
```

It prints a `PASS` or `FAIL` line for each check, and exits 0 when every one passed, 1 when one didn't, and 2 when it couldn't run. Every environment it makes is named `acc` and the time it started, and is purged at the end, its disk too. It takes a while, and isn't for a host in use: it fills the host to its limit on environments, kills the server and stops the worker (`boxface.service` and `boxface-worker.service`), and builds a profile.

| Section | What it checks |
| --- | --- |
| L1–L5 | A create and its retry with the same key give one environment, disk, VM and tap; the same key for another request is refused; stopping and starting keeps the disk; a stop right after a start wins; a delete keeps the disk or purges it |
| L6 | A create beyond `limits.environments` is refused, making no disk |
| M1 | An environment as large as the host's memory is refused, making no disk. Checked only if `limits.memory_mib` allows creating one |
| M2 | Of two environments asked for at once that don't fit in the host's memory together, the worker starts one. Checked only if `limits` allow creating them |
| D1 | Of two disks that each fit in the free space and don't fit together, the second isn't made, though the first is empty. Checked only if `limits` allow creating them |
| O1 | A VM's Firecracker, the server and the worker have the `oom_score_adj` the [worker](worker.md#memory) gives |
| O2 | An environment whose VM the kernel killed for lack of memory says so, and starts again. O1 and O2 use D1's first environment |
| S1 | A guest reaches the internet, and not the host, another guest, a LAN address or a tailnet address. These two are stand-ins the suite makes in a network namespace, `10.255.0.0/24` and `100.127.0.0/24`, so they must not be the host's |
| S2 | The audit log has each request once |
| G1–G6 | The guest agent through the API; a terminal, detached from and attached to again with what it wrote; a port forward; sshd through the API; a secret given to one command and one given to every program; an nftables firewall for IPv4 and IPv6 in one table |
| R1, R2, R4, R5 | A create outlives the server; VMs outlive the worker, and a stop waits for it; an imported image that doesn't boot is cleaned up after; a delete outlives the worker |
| P1 | A profile with `hello` builds, and an environment with it has it. The build waits while the worker lacks the room `[builds]` asks for |

## Upgrading

The install leaves the configuration as it is, and a key a new version needs stops its service until it is there. From 0.2.0, add `host_reserve_mib` to `[vms]` in `/etc/boxface/worker.toml` before installing, such as `host_reserve_mib = 1024` ([configuration](configuration.md#worker-etcboxfaceworkertoml)). The 0.2.0 worker doesn't know the key, so don't restart it in between.

The worker also counts sparse disks at their full size now, so a host whose disks are promised more than it has makes no new ones, and builds wait, until there is room ([disk space](worker.md#disk-space)). Environments there keep running and starting. A running VM gets its `OOMScoreAdjust`, and says so if it runs out of memory, from the next time it starts.

Build again and run the install again: the binaries and units are replaced and both services restarted. Running environments keep running, since each VM is a unit of its own.

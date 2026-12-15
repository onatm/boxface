# Installing

Boxface runs on one Linux host with KVM: the worker as root, running Firecracker VMs, and the server as its own user, serving the API. `rust/deploy/install.sh` puts both under systemd, the same on any such host. Running it again upgrades the binaries and units, and leaves the configuration as it is.

## What the host needs

- Linux on x86_64, with `/dev/kvm` usable, systemd, iproute2, nftables, and Python 3.11 or later (the install reads the configuration with it).
- Firecracker at `/usr/local/bin/firecracker`: `images/host-setup.sh` installs it and checks KVM.

## Building

```sh
cd rust
cargo build --release -p boxface -p boxface-worker -p boxfacectl
task rust:guest                     # the guest agent, static, at bin/linux-amd64/boxface-guest
```

Images carry the guest agent, which the server talks to; build them on the host, as root, after `images/kernel.sh` and `images/profile.sh` ([images](images.md) says what they hold). `profile-images.sh` uses the mkosi checkout `image.sh` makes, so run that first, or set `MKOSI`:

- an image with a toolset: `BOXFACE_GUEST=$PWD/bin/linux-amd64/boxface-guest images/image.sh`, giving `vmlinux` and `rootfs.ext4` in `/var/tmp/boxface-images/main/out/`;
- or, for [profiles](catalog.md#profiles), a base image and the builder: `BOXFACE_GUEST=$PWD/bin/linux-amd64/boxface-guest images/profile-images.sh`, giving `vmlinux`, `base.ext4` and `builder.ext4` in `/var/tmp/boxface-images/profiles/out/`.

## Installing

```sh
sudo rust/deploy/install.sh rust/target/release you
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

Then give the worker the builder, if you use profiles, and an image to boot, staged for import:

```sh
out=/var/tmp/boxface-images/profiles/out
sudo install -D -m 0644 $out/vmlinux /var/lib/boxface/builder/vmlinux
sudo install -D -m 0644 $out/builder.ext4 /var/lib/boxface/builder/rootfs.ext4
sudo install -D -m 0644 $out/vmlinux /var/lib/boxface/imports/base/vmlinux
sudo install -D -m 0644 $out/base.ext4 /var/lib/boxface/imports/base/rootfs.ext4
boxfacectl setup base main          # imports it, points `main` at it, saves a `default` template
boxfacectl create dev && boxfacectl connect dev
```

From another machine, either add the Tailscale listener that `boxface.toml` suggests and run `tailscale serve` to it, or forward the socket over SSH.

## Checking it

`boxface-acceptance` checks an installed host end to end, as root on it: through the local socket, and by looking at what the worker leaves on the host. It takes where the server and the worker are, and the image to boot:

```sh
cargo build --release -p boxface-acceptance
sudo rust/target/release/boxface-acceptance --socket /run/boxface/api.sock \
  --database /var/lib/boxface/server/boxface.db --worker-config /etc/boxface/worker.toml --image main
```

It prints a `PASS` or `FAIL` line for each check, and exits 0 when every one passed, 1 when one didn't, and 2 when it couldn't run. Every environment it makes is named `acc` and the time it started, and is purged at the end, its disk too. It takes a while, and isn't for a host in use: it fills the host to its limit on environments, kills the server and stops the worker (`boxface.service` and `boxface-worker.service`), and builds a profile.

| Section | What it checks |
| --- | --- |
| L1–L5 | A create and its retry with the same key give one environment, disk, VM and tap; the same key for another request is refused; stopping and starting keeps the disk; a stop right after a start wins; a delete keeps the disk or purges it |
| L6 | A create beyond `limits.environments` is refused, making no disk |
| S1 | A guest reaches the internet, and not the host, another guest, a LAN address or a tailnet address. These two are stand-ins the suite makes in a network namespace, `10.255.0.0/24` and `100.127.0.0/24`, so they must not be the host's |
| S2 | The audit log has each request once |
| G1–G5 | The guest agent through the API; a terminal, detached from and attached to again with what it wrote; a port forward; sshd through the API; a secret given to one command and one given to every program |
| R1, R2, R4, R5 | A create outlives the server; VMs outlive the worker, and a stop waits for it; an imported image that doesn't boot is cleaned up after; a delete outlives the worker |
| P1 | A profile with `hello` builds, and an environment with it has it. The build waits while the worker lacks the room `[builds]` asks for |

## Upgrading

Build again and run the install again: the binaries and units are replaced and both services restarted. Running environments keep running, since each VM is a unit of its own.

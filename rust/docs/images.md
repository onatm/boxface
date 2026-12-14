# Images

An image is what a VM boots: a directory with a kernel, `vmlinux`, and a root filesystem, `rootfs.ext4`. The scripts in `images/` build them on a Debian or Ubuntu host, as root, and the [catalog](catalog.md#images) imports them. This page says what an image holds and what the worker and the server expect of it.

## Building

| Script | What it builds |
| --- | --- |
| `host-setup.sh` | the host itself: Firecracker v1.17.0, checksum-verified, at `/usr/local/bin/firecracker`, and a KVM check |
| `kernel.sh` | Linux 6.18.55 from Firecracker's guest configuration and `kernel.fragment`; it fails if a kernel option rootless Docker needs is missing |
| `profile.sh` | installs Nix on the host, for the next two |
| `image.sh` | an image with a toolset: the packages of `images/profile/flake.nix` in the root filesystem |
| `profile-images.sh` | for [profiles](catalog.md#profiles): a base image with no toolset, and the builder that builds profile drives |
| `rootfs.sh` | the root filesystem both use, with mkosi v27.1; it clones mkosi the first time, so run `image.sh` once before `profile-images.sh`, or set `MKOSI` |

Every build adds the [guest agent](guest-agent.md), from the static binary `BOXFACE_GUEST` names (`task rust:guest` builds it). The steps are in [installing](install.md#building).

## Drives

The worker gives a VM its drives in this order:

| Drive | Mounted | What |
| --- | --- | --- |
| `vda` | `/`, read-only | the image's root filesystem |
| `vdb` | `/mnt/data` | the environment's data disk, ext4 |
| `vdc`, if the environment has a profile | `/nix`, read-only, by its label `boxface-profile` | the profile drive |

Everything that changes lives on the data disk. At boot, `boxface-data-init` makes `home` (0700, `dev`'s), `workspace` and `boxface/ssh` on it, makes the SSH host key there the first time, and bind-mounts them at `/home/dev`, `/workspace` and `/var/lib/boxface`, before sshd and `dev`'s session start. `/var/log`, `/var/tmp` and `/var/lib/systemd` are tmpfs, and the journal is kept in memory, so a stop loses them.

The kernel's command line gives the guest its address (`ip=<guest>::<host>:255.255.255.252::eth0:off`); systemd-networkd brings `eth0` up, and `/etc/resolv.conf` names `1.1.1.1`, since a guest can't reach the host's resolver.

## The guest

- **One user.** `dev`, uid and gid 1000, home `/home/dev`, with no `sudo`. The root filesystem and `/nix` are read-only, so the system and the toolset can't be changed from inside; what a user installs for themselves, with mise, npm, cargo or Docker, goes on the data disk.
- **Rootless Docker.** Docker runs as a user service of `dev`'s, which lingers, with subordinate ids `100000:65536`, and `DOCKER_HOST=unix:///run/user/1000/docker.sock`. The system's Docker is masked. Images and containers are in the home, on the data disk.
- **The toolset first on `PATH`.** `/opt/boxface/profile/bin` comes first, from `/etc/environment` and `profile.d`; login shells also read Home Manager's `hm-session-vars.sh`. Home Manager's activation never runs.
- **`C.UTF-8`.** sshd doesn't take a client's `LANG` or `LC_*`.
- **SSH.** sshd uses the host key on the data disk, refuses root and passwords, and reads keys only from `~/.ssh/authorized_keys`.
- **Ready.** `boxface-ready.service` tells the worker over vsock once sshd and the guest agent serve; until then the environment isn't running.

A clean stop is Ctrl-Alt-Del, which the guest kernel takes through the i8042 keyboard driver (`kernel.fragment`); without it every stop waits out the worker's `vms.stop_timeout`, then is forced.

## Two kinds of image

- **With a toolset** (`image.sh`): the closure of `images/profile/flake.nix`'s Home Manager `home-path` is in the root filesystem, linked at `/opt/boxface/profile`, with the dotfiles of `images/dotfiles/`.
- **Base** (`profile-images.sh`): no toolset. `/opt/boxface/profile` links to `/nix/profile` and `/usr/share/boxface` to `/nix/boxface`, both on the profile drive, so an environment gets its owner's profile.

## Dotfiles and the home

A profile's dotfiles are rendered in the builder VM only, never on the host or in the guest: as `dev`, with `HOME=/home/dev` and the hostname `boxface`, `chezmoi init --promptDefaults`, then `chezmoi archive` without scripts or encrypted files. `run_` scripts never run; encrypted files are left out and listed in the build's log; a template that reads a password manager fails the build, since secrets reach environments as [secrets](secrets.md). A repository without chezmoi's naming has its top-level dotfiles copied as they are, `.git*` aside.

In the guest:

- **`boxface-personalise`** copies the rendered dotfiles into the home on a data disk's first boot only, and records what it did in `~/.local/state/boxface/`. It never replaces a file that is already there, so an agent's own files stay; it does replace Home Manager's links, so dotfiles win over generated files. A later profile never reaches a home that has been personalised.
- **`boxface-home-files`** links the files Home Manager generated into the home at every boot, renewing its own links and leaving the user's files alone.

An environment keeps its image and profile drive for its life: a new profile means a new environment.

## The contract

`rootfs.sh` refuses an image that has SSH host keys, a machine id, `sudo` or a private key in it, and one that lacks `dev`, its directories, the fstab entries for `/` and `/mnt/data`, the enabled units (`boxface-data`, `boxface-ready`, `boxface-guest`, `systemd-networkd`), sshd, socat, or the guest agent's unit, configuration and shims as the worker and server expect them.

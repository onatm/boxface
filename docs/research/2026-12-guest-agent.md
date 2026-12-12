# Guest Agent: First Boot

**Date:** 2026-12-12

**Result:** Pass on a fresh test droplet, after two fixes found by the run

**Program:** `rust/crates/boxface-client/examples/guest_check.rs`, run as root against the VM's vsock socket

---

## Summary

The Rust guest agent (`boxface-guest`) was built as a static binary on the droplet, added to an image with `BOXFACE_GUEST`, and booted by the Go worker from `deploy/install.sh`. The guest agent ran as `dev` under systemd, signalled readiness itself, and the image's ready signal waited for it: `create` reached `running` in 7.0–7.5 s, as before. Every call of the guest protocol was then made through Firecracker's vsock socket with `boxface-client`. After the fixes below, `guest_check` passed 20 runs out of 20 against a fresh environment, and again after a stop and start.

The run found two bugs that the Unix-socket tests on macOS had not:

- **Lost terminal output.** A command run with a terminal could lose the output it wrote just before exiting: one `guest_check` run in about 15 failed, and a new test that runs `seq 1 2000` 20 times lost output on every attempt, once keeping only the first line. `tokio::io::copy` into a `tokio::fs::File` reads ahead while a write is pending; once the command exits, Linux reports that read as an error, and `copy` returns without writing what it held. The copy now writes each chunk before reading the next. The new test passes 100 commands out of 100 on Linux.
- **Read-only root reported as `INTERNAL`.** The image's root is read-only by design, so a write outside the writable mounts fails with `EROFS`, which the guest agent had no code for. It is now `FAILED_PRECONDITION`, as is `EBUSY` (removing a mount point); `guest_check` expects that for `/etc` and `PERMISSION_DENIED` for `/root`.

## Environment

| Item | Value |
|---|---|
| Host | DigitalOcean Basic droplet, 2 vCPU, 3.8 GiB RAM, nested KVM, Ubuntu 24.04.5 LTS, kernel 6.8, fresh |
| VMM | Firecracker v1.17.0, from `images/host-setup.sh` |
| Image | Linux 6.18.55 guest kernel, read-only Debian 13 root, Home Manager profile (Nix 2.35.2), 6.7 GiB root filesystem, with `boxface-guest` |
| Services | `boxface-api` and `boxface-worker` from this branch, installed with `deploy/install.sh` |
| Guest | 2 vCPUs, 2048 MiB, 20 GiB data disk (the defaults) |
| Guest agent | `boxface-guest` 0.0.0, protocol revision 1, on vsock port 1026, built with Rust 1.100.1 for `x86_64-unknown-linux-musl` (static-pie, 2.9 MB) |
| Client | `guest_check`, built on the droplet, through `<environment>/vsock.sock` |

## Results

| Check | Result |
|---|---|
| Connect, `Info` | Pass: user `dev`, home `/home/dev`, revision 1 |
| Exec: output and exit code | Pass: exit 3 and stderr in the log; guest kernel 6.18.55 |
| Exec: working directory, variables, environment | Pass: `cwd` `/workspace`, a passed variable, `HOME`, `PATH` with `/opt/boxface/profile/bin`, and `DOCKER_HOST` from `/etc/environment` |
| Exec: stdin | Pass |
| Exec: terminal | Pass after the fix: typed input read, resized to 50×160 and seen by `stty size` |
| Exec: signal | Pass: `Interrupt` ends `sleep` with 130 |
| Exec: dropped handle | Pass: dropping the execution kills the command's process group in the guest |
| Spawn | Pass: stdin in, stdout and stderr back, exit code |
| Files: write, read, stat, list, remove | Pass after the fix: `/etc` refused with `FAILED_PRECONDITION`, `/root` with `PERMISSION_DENIED` |
| Files: 8 MiB round trip | Pass: contents identical |
| Background: start, list, stop | Pass: `Terminate` ends it with 143, and the log is readable |
| Ports: listening, forward | Pass: `socat` listening on 7070 is listed with its program, 1 MiB echoed through `Forward`, and 7071 refused with `NOT_FOUND` |
| Stop and start the environment | Pass: the guest agent came back with the VM and every check passed |

## Timings

From the 20 runs against the final image, over vsock in a nested VM:

| Measure | Median | Range |
|---|---|---|
| Connect | 1.0 ms | 0.8–3.5 ms |
| `Info` | 1.1 ms | 0.8–10.3 ms |
| One exec of a short command, start to exit | 2.0 ms | 1.7–4.9 ms (mean of 20 in a row) |
| Spawn, pipes both ways | 2.7 ms | 2.1–6.0 ms |
| Open a forwarded port | 1.7 ms | 0.8–7.3 ms |
| 8 MiB written then read back | 232 ms | 168–518 ms (about 40–120 MiB/s each way) |
| `create` to `running`, including the guest agent | 7.0–7.5 s | 4 creates |

## Build

| Step | Time on 2 vCPU |
|---|---|
| `images/host-setup.sh` | under a minute |
| `images/kernel.sh` | 38 min (2295 s), sharing the CPUs with the Rust and Nix builds |
| `images/profile.sh` | 4 minutes for `nix build` with the binary cache, about 8 with installing Nix; a 4.7 GiB closure |
| `cargo build` of `boxface-guest` for musl, from cold | 8 min 46 s, alongside the kernel; about 1 minute incremental |
| `images/image.sh` with `BOXFACE_GUEST` | 4 minutes, then 54–63 s for mkosi on rebuilds |
| `image import` | 43 s, mostly hashing |

## Notes

- `deploy/install.sh` on a fresh host printed `table owners already exists` from `boxface-api bootstrap`: the API service, started a moment before, was applying the same migration. Running `bootstrap` again worked. This is the Go stack's, not the guest agent's; it is left for the Go installer.
- A fresh DigitalOcean droplet runs `apt-get` from cloud-init for its first minutes; host setup has to wait for the lock.
- The Go worker does not call the guest agent yet: `guest_check` used the socket directly, as root, which is what a Rust worker will do.

# The worker

The worker is the process that changes the host for Boxface: it runs VMs, gives them networks, and makes and removes their data disks. It runs as root, so Boxface itself doesn't have to. Boxface reaches it over a Unix socket, and the worker checks each caller before it does anything.

Boxface ships the worker as the `boxface-worker` binary, built from `apps/boxface-worker`. The `boxface-worker` crate is the caller's side: the client Boxface calls it through (`WorkerClient`), what the calls carry, and the worker's configuration (`Config`).

## Calls

The protocol is gRPC over the Unix socket, defined in `boxface/worker/v1/worker.proto`. Every call is safe to make again, since the lifecycle runs a step again after a restart: creating what exists, or removing what is gone, is done already.

| Call | Step | What it does |
| --- | --- | --- |
| `CreateDisk` | `create_disk` | Creates the environment's data disk, empty and formatted, at its size |
| `CreateNetwork` | `create_network` | Gives the environment its network |
| `StartVm` | `start_vm` | Starts the VM with its image, data disk, profile drive if any, vCPUs and memory; refused if the host hasn't the [memory](#memory) |
| `WaitReady` | `wait_ready` | Waits until the guest says it is ready, or the VM exits |
| `StopVm` | `stop_vm` | Shuts the VM down, and stops it if it doesn't |
| `RemoveNetwork` | `remove_network` | Removes the network and what the worker keeps for the environment; fails while its VM runs |
| `RemoveDisk` | `purge_disk` | Removes the data disk |
| `GuestSocket` | (guest calls) | Where a running VM's guest agent is reached: its vsock Unix socket, which the guest group may connect to, and the guest agent's port, as `boxface_client::connect::firecracker` takes them; fails while the VM isn't running |
| `VmExit` | (reconcile) | How a VM that isn't running ended: the kernel killed it for lack of memory, or another way. Known until `RemoveNetwork` |
| `Memory` | (create, start) | The host's memory and what is [promised](#memory) of it: to running VMs, to a build, and to the host |
| `Inventory` | (reconcile) | The environments with a network, the running VMs, booting or ready, and the data disks |
| `StartBuild` | (catalog) | Starts building a profile drive from a flake; done already if the drive exists or its build runs, refused while another build runs, or if the host hasn't the [memory](#memory). The drive's id must be the hash of what it is built from, as `boxface_catalog::BuildInputs::drive` makes it |
| `BuildStatus` | | `Unknown`, `Running`, `Ready` with what it built, or `Failed` with why; once a build ends, the worker cleans up after it and keeps its outcome |
| `ProfileDrives`, `RemoveProfileDrive` | | The profile drives the worker has, and removing one; refused while a running VM has it attached |
| `RemoveBuildCache` | | Removes an owner's Nix store cache; refused while a build runs |
| `Storage` | | The state directory's filesystem: its size, what is free, and what images, profile drives, build caches and data disks take |
| `StagedImages` | (catalog) | The complete images in the imports directory, with their sizes |
| `ImportImage` | (catalog) | Copies a staged image into the images directory, hashing it, and returns its id, its digest, which names its directory; done already if the directory is there. Each staged file is opened without following a link and must be a regular file with one link; the staged directory is left |
| `RemoveImage` | (catalog) | Removes an image's directory; done already if it is gone |

## Who may call

The worker serves only the users its configuration's `[socket] users` names. Each call reads the caller's credentials from the socket; a caller who isn't named, or whose credentials can't be read, gets `PERMISSION_DENIED` before the backend is asked anything. Nobody is named by default, root included. Who may open the socket at all is set on the socket itself: its group, `[socket] group`, with mode 0660.

## The client

`WorkerClient::new(socket, connect_timeout)` connects when it is first called, and again whenever the connection breaks, so it can be made before the worker is up. It implements `boxface_core::Worker`, mapping each step to its call, and `running` to the VMs in the inventory:

```rust
let worker = WorkerClient::new("/run/boxface/worker.sock", Duration::from_secs(5));
let boxface = Boxface::builder(store, worker, NoSharing)
    .retry_every(Duration::from_secs(2))
    .build();
```

A worker that can't be reached is `WorkerError::Unavailable`, which `retry_every` tries again; a call the worker refused or failed is `WorkerError::Failed`, with the worker's message.

## Firecracker

The worker runs VMs with Firecracker, as root on a Linux host with KVM. At start it sets the host up: it makes the state directories, turns on IPv4 forwarding, applies the nftables ruleset, and listens again for the ready signal of VMs still running from before. Every value is stated; [the worker's configuration](configuration.md#worker-etcboxfaceworkertoml) lists them.

| Part | How |
| --- | --- |
| Networks | Each environment gets the lowest free `/30` of the pool, recorded in its directory, and a tap device named from the tap prefix and its id. The host has the first address, the guest the second, given on the kernel's command line |
| The ruleset | One nftables table, replaced whole at start. VMs reach the internet through the host's address translation, and nothing else: not the host, not each other, not private, link-local or tailnet ranges |
| Data disks | A sparse file of the disk's size, formatted ext4 with the label `boxface-data`, owned by the VM user. It is made under another name and renamed when done, so a disk that exists is whole. Making one fails if it wouldn't leave the configured free space with every disk full ([disk space](#disk-space)) |
| VMs | Firecracker in a transient systemd unit, `boxface-vm-<id>.service`, as the VM user with the `kvm` group, and memory capped at the VM's own plus the overhead. Drives are root (read-only), data, and the profile drive if any, which the image mounts by its label |
| Ready | The guest connects to the host's vsock ready port and says `ready`; Firecracker passes the connection to a socket the worker listens on, and the worker records it. `WaitReady` returns once it is recorded, or fails if the VM exits first, with the last lines of its console, or when the timeout passes |
| The guest agent | Each VM's vsock socket is alone in `guest/` in its directory, which is the guest group's, as the socket is; Firecracker runs with `UMask=0007`. Members of the group, such as Boxface's server, connect to the guest agent there, and are let through the VM's directory without listing it: its API socket and the ready socket stay the VM user's |
| Stopping | Ctrl-Alt-Del through Firecracker's API, then `systemctl stop` if the VM hasn't gone within the stop timeout. If Firecracker refuses the request, can't be reached or doesn't answer within the stop timeout, the worker logs why at `warn` |
| Inventory | Environment directories and `boxface-vm-*` units, each with its tap device and unit state, and the disks in the state directory |

### Memory

A guest takes the host's memory as it touches it, and rarely gives it back, so VMs that all start can still run the host out later, and the kernel then kills one. The worker therefore starts a VM or a build only if both hold:

- **It is promised.** Its memory and overhead, those of every VM and build running, and `vms.host_reserve_mib` fit in the host's total memory. Running ones count at the most they may use, their unit's `MemoryMax`, however little they use now.
- **It is there.** Its memory and overhead are no more than the host has available now, which catches other programs that use more than the reserve.

One check runs at a time and holds until the unit runs, so two starts can't take the same memory. What is promised is read from systemd each time, so it survives a worker's restart.

The server asks the worker for the same figures first, through `Memory`, and refuses a create, or a start of a stopped environment, that they leave no room for, with `capacity_exceeded` and before anything is made. The worker's check is the one that counts: it catches two requests sent at once, and those the server let through because the worker couldn't say. An admin sees the figures on the host page, with `boxfacectl memory` or at `GET /v1/memory`.

An environment the worker refuses is left stopped, with why; stop another and start it again. A build refused waits, and is tried again; its profile says why it waits. One whose memory and overhead don't fit beside the reserve even with nothing else running waits until `builds.memory_mib` in `boxface.toml` or the reserve is lowered: by default they fit on a host with 4 GB. A stopped environment holds no memory, so its next start can be refused. To have every start fit what the worker may promise, keep `limits.memory_mib` in `boxface.toml` at most the host's memory less the reserve, the overhead of each environment and a build's memory and overhead. Set it higher to keep more environments stopped, and accept that not all of them run at once.

The host's other programs can still outgrow the reserve once VMs run: size the reserve for what else the host does. If the host runs out all the same, the kernel kills in this order, by each unit's `OOMScoreAdjust`: a build (500), the host's other programs, environments (-900), and last the worker and the server (-950), which would free little. Programs with a low score of their own, such as sshd, are spared too. An environment the kernel killed, for the host's memory or for going over its unit's `MemoryMax`, is found by reconcile and marked stopped with `StopCause::OutOfMemory`: a unit that failed is kept, with its result, until the environment's network is removed.

### Disk space

Data disks, build caches and a running build's drive are sparse: they take space as guests write to them. If the filesystem fills, every guest writing to it gets I/O errors, and may lose data. So the worker counts them at their full size: it makes a disk, starts a build or imports an image only if, with all of them full, that much and the `min_free_gib` for it would still be free. An owner's first build needs room for their cache too, `builds.cache_gib`; removing a cache gives its room back.

Disks made before this was counted are left as they are, and may already be promised more than there is: nothing new is made until there is room. Files in other places on the same filesystem aren't Boxface's to count, so leave `min_free_gib` for those.

### Profile builds

A profile drive holds a Home Manager configuration's closure, mounted read-only at `/nix` in each VM that uses it. A build runs `nix build` on the profile's flake in a builder VM, one build at a time, with the build tap on the pool's last `/30`:

1. `StartBuild` writes the flake (and the dotfiles repository and reference, if any) to an inputs drive, and gives the builder the owner's Nix store cache, an empty output drive and a result drive. The VM runs in `boxface-build-<hex>.service`, named by the drive's hex digits, which systemd stops at the build's timeout.
2. The builder formats the output as `boxface-profile` and writes a JSON line and its log's tail to the result drive.
3. `BuildStatus`, once the unit has ended, reads the result. If the build succeeded and the output's label is right, the drive becomes root's, read-only, and is published as `profiles/<hex>.img`; otherwise the build failed, with the builder's error, or the console's last lines if it left no result. The outcome is kept, and the build's other files and tap are removed.

Each owner's cache is named by a hash of the owner, so the owner id never becomes a path.

### The binary

`boxface-worker serve <config>` reads [`worker.toml`](configuration.md#worker-etcboxfaceworkertoml), sets up the host, makes the socket (owned by root and the configured group, mode 0660), serves the configured users, and tells systemd it is ready (`Type=notify`). It stops on `SIGTERM` or `SIGINT` at once, without waiting for calls in flight: they end with `UNAVAILABLE`, and since every call is idempotent and the state is on the host, the caller retries them once a worker serves again. VMs and builds keep running in their own units; a worker that starts listens again for the ready signal of VMs still booting, which the guest repeats until it is heard. `boxface-worker init <config>` writes a complete file, and never replaces one.

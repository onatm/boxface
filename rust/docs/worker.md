# The worker

The worker is the process that changes the host for Boxface: it runs VMs, gives them networks, and makes and removes their data disks. It runs as root, so Boxface itself doesn't have to. Boxface reaches it over a Unix socket, and the worker checks each caller before it does anything.

`boxface-worker` holds both sides: what a worker does (`Backend`), the server that serves it (`WorkerServer`), and the client Boxface calls it through (`WorkerClient`).

## Calls

The protocol is gRPC over the Unix socket, defined in `boxface/worker/v1/worker.proto`. Every call is safe to make again, since the lifecycle runs a step again after a restart: creating what exists, or removing what is gone, is done already.

| Call | Step | What it does |
| --- | --- | --- |
| `CreateDisk` | `create_disk` | Creates the environment's data disk, empty and formatted, at its size |
| `CreateNetwork` | `create_network` | Gives the environment its network |
| `StartVm` | `start_vm` | Starts the VM with its image, data disk, profile drive if any, vCPUs and memory |
| `WaitReady` | `wait_ready` | Waits until the guest says it is ready, or the VM exits |
| `StopVm` | `stop_vm` | Shuts the VM down, and stops it if it doesn't |
| `RemoveNetwork` | `remove_network` | Removes the network and what the worker keeps for the environment; fails while its VM runs |
| `RemoveDisk` | `purge_disk` | Removes the data disk |
| `GuestSocket` | (guest calls) | Where a running VM's guest agent is reached: its vsock Unix socket, which the guest group may connect to, and the guest agent's port, as `boxface_client::connect::firecracker` takes them; fails while the VM isn't running |
| `Inventory` | (reconcile) | The environments with a network, the running VMs, booting or ready, and the data disks |
| `StartBuild` | (catalog) | Starts building a profile drive from a flake; done already if the drive exists or its build runs, refused while another build runs. The drive's id must be the hash of what it is built from, as `boxface_catalog::BuildInputs::drive` makes it |
| `BuildStatus` | | `Unknown`, `Running`, `Ready` with what it built, or `Failed` with why; once a build ends, the worker cleans up after it and keeps its outcome |
| `ProfileDrives`, `RemoveProfileDrive` | | The profile drives the worker has, and removing one; refused while a running VM has it attached |
| `RemoveBuildCache` | | Removes an owner's Nix store cache; refused while a build runs |
| `Storage` | | The state directory's filesystem: its size, what is free, and what images, profile drives, build caches and data disks take |
| `StagedImages` | (catalog) | The complete images in the imports directory, with their sizes |
| `ImportImage` | (catalog) | Copies a staged image into the images directory, hashing it, and returns its id, its digest, which names its directory; done already if the directory is there. Each staged file is opened without following a link and must be a regular file with one link; the staged directory is left |
| `RemoveImage` | (catalog) | Removes an image's directory; done already if it is gone |

## Who may call

`WorkerServer::new(backend, Peers::uids([...]))` names the users who may call, by uid. Each call reads the caller's credentials from the socket; a caller who isn't named, or whose credentials can't be read, gets `PERMISSION_DENIED` before the backend is asked anything. Nobody is named by default, root included. Who may open the socket at all is set on the socket itself, by whoever makes it.

## The client

`WorkerClient::new(socket, connect_timeout)` connects when it is first called, and again whenever the connection breaks, so it can be made before the worker is up. It implements `boxface_core::Worker`, mapping each step to its call, and `running` to the VMs in the inventory:

```rust
let worker = WorkerClient::new("/run/boxface/worker.sock", Duration::from_secs(5));
let boxface = Boxface::builder(store, worker, NoSharing)
    .retry_every(Duration::from_secs(2))
    .build();
```

A worker that can't be reached is `WorkerError::Unavailable`, which `retry_every` tries again; a call the worker refused or failed is `WorkerError::Failed`, with the worker's message.

## Backends

A `Backend` is the trait the server serves: one async method per call, each returning `BackendError` with a message the caller reads. Tests serve a fake one over a socket in a temporary directory, on any OS.

### Firecracker

`firecracker::Firecracker` is the backend for KVM hosts, and runs as root on Linux. `Firecracker::start(config)` sets the host up: it makes the state directories, turns on IPv4 forwarding, applies the nftables ruleset, and listens again for the ready signal of VMs still running from before. Every value in `FirecrackerConfig` is stated; [the worker's configuration](configuration.md#worker-etcboxfaceworkertoml) lists them.

| Part | How |
| --- | --- |
| Networks | Each environment gets the lowest free `/30` of the pool, recorded in its directory, and a tap device named from the tap prefix and its id. The host has the first address, the guest the second, given on the kernel's command line |
| The ruleset | One nftables table, replaced whole at start. VMs reach the internet through the host's address translation, and nothing else: not the host, not each other, not private, link-local or tailnet ranges |
| Data disks | A sparse file of the disk's size, formatted ext4 with the label `boxface-data`, owned by the VM user. It is made under another name and renamed when done, so a disk that exists is whole. Making one fails if it would leave less than the configured free space |
| VMs | Firecracker in a transient systemd unit, `boxface-vm-<id>.service`, as the VM user with the `kvm` group, and memory capped at the VM's own plus the overhead. Drives keep the image's order: root (read-only), data, an empty keys drive (the image still mounts one), and the profile drive if any |
| Ready | The guest connects to the host's vsock ready port and says `ready`; Firecracker passes the connection to a socket the worker listens on, and the worker records it. `WaitReady` returns once it is recorded, or fails if the VM exits first, with the last lines of its console, or when the timeout passes |
| The guest agent | Each VM's vsock socket is alone in `guest/` in its directory, which is the guest group's, as the socket is; Firecracker runs with `UMask=0007`. Members of the group, such as Boxface's server, connect to the guest agent there, and are let through the VM's directory without listing it: its API socket and the ready socket stay the VM user's |
| Stopping | Ctrl-Alt-Del through Firecracker's API, then `systemctl stop` if the VM hasn't gone within the stop timeout. If Firecracker refuses the request, can't be reached or doesn't answer within the stop timeout, the worker logs why at `warn` |
| Inventory | Environment directories and `boxface-vm-*` units, each with its tap device and unit state, and the disks in the state directory |

### Profile builds

A profile drive holds a Home Manager configuration's closure, mounted read-only at `/nix` in each VM that uses it. A build runs `nix build` on the profile's flake in a builder VM, one build at a time, with the build tap on the pool's last `/30`:

1. `StartBuild` writes the flake (and the dotfiles repository and reference, if any) to an inputs drive, and gives the builder the owner's Nix store cache, an empty output drive and a result drive. The VM runs in `boxface-build-<hex>.service`, named by the drive's hex digits, which systemd stops at the build's timeout.
2. The builder formats the output as `boxface-profile` and writes a JSON line and its log's tail to the result drive.
3. `BuildStatus`, once the unit has ended, reads the result. If the build succeeded and the output's label is right, the drive becomes root's, read-only, and is published as `profiles/<hex>.img`; otherwise the build failed, with the builder's error, or the console's last lines if it left no result. The outcome is kept, and the build's other files and tap are removed.

Each owner's cache is named by a hash of the owner, so the owner id never becomes a path.

### The binary

`boxface-worker serve <config>` reads [`worker.toml`](configuration.md#worker-etcboxfaceworkertoml), starts the Firecracker backend, makes the socket (owned by root and the configured group, mode 0660), serves the configured users, and tells systemd it is ready (`Type=notify`). It stops on `SIGTERM` or `SIGINT` at once, without waiting for calls in flight: they end with `UNAVAILABLE`, and since every call is idempotent and the state is on the host, the caller retries them once a worker serves again. VMs and builds keep running in their own units; a worker that starts listens again for the ready signal of VMs still booting, which the guest repeats until it is heard. `boxface-worker init <config>` writes a complete file, and never replaces one.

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
| `Inventory` | (reconcile) | The environments with a network, the running VMs, booting or ready, and the data disks |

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

A `Backend` is the trait the server serves: one async method per call, each returning `BackendError` with a message the caller reads. The Firecracker backend for KVM hosts comes next; tests serve a fake one over a socket in a temporary directory, on any OS.

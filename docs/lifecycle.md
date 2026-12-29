# Environments and operations

An environment is a VM with a data disk of its own. Everything that changes one goes through an operation, kept before anything is done and run in steps, so a restart in the middle loses nothing. This guide describes the types in `boxface-core`, the store that keeps them, and `Boxface`, which runs them.

## Environments

An `Environment` belongs to an `OwnerId`, has a name unique among its owner's environments that aren't deleted, boots an `ImageId`, which is the image's digest, with an optional `ProfileDriveId`, and is given `Resources`: `Vcpus` (at least 1), `MemoryMib` (at least 128) and a data disk in `DiskGib` (at least 1).

Owners are opaque. Core never looks one up: with no users there is one, with an auth server's tokens it is the issuer and subject, and in an app it is whatever the app's identity says.

An environment has two states:

| | Values | Set by |
| --- | --- | --- |
| `DesiredState` | `Running`, `Stopped`, `Deleted` | the latest request, when it is sent |
| `ObservedState` | `Pending`, `Starting`, `Running`, `Stopping`, `Stopped { cause }`, `Deleting`, `Deleted`, `Error { message }` | the operations as they run, and reconcile |

`Stopped` says why when it wasn't asked: `StopCause::VmLost` when a running VM was found gone, `OutOfMemory` when the kernel had killed it for lack of memory, or `StartFailed` when creating or starting it failed and what had started was cleaned up. `Error` is for a failure nothing could clean up.

Its `DataDisk` is `Attached` while the environment exists. Deleting the environment keeps it as `Retained` (`DiskDisposal::Retain`), or removes it (`DiskDisposal::Purge`); a retained disk counts against capacity until it is `Purged`.

## Operations

An `Operation` has an `OperationKind`, with what it was given once the request was resolved:

| Kind | Steps | Observed while running | Observed after |
| --- | --- | --- | --- |
| `Create(CreateParams)` | `create_disk`, `create_network`, `start_vm`, `wait_ready` | `Starting` | `Running` |
| `Start` | `create_network`, `start_vm`, `wait_ready` | `Starting` | `Running` |
| `Stop` | `stop_vm`, `remove_network` | `Stopping` | `Stopped` |
| `Delete { disk }` | `stop_vm`, `remove_network`, and `purge_disk` for `DiskDisposal::Purge` | `Deleting` | `Deleted` |

Each step is safe to run again, and is recorded when it finishes. An operation interrupted by a restart stays `Running` and runs again from the first step not recorded. When a step of a create or a start fails, what it started is cleaned up: the VM is stopped and its network removed.

Operations on one environment run one at a time, in the order they came. The latest request sets the desired state, and the ones before it still run.

`OperationState` is `Queued`, `Running`, `Succeeded` or `Failed { error }`, where the error is a step that failed, with what it said, or an internal failure such as the store's.

## Sending a request twice

A request may carry an `IdempotencyKey`, scoped to its owner and the kind of operation and kept as long as the operation is. The operation keeps the `RequestHash` of the request as it was sent, before anything in it was resolved. The same key with the same hash gets the first operation back, whatever happened to it; the same key with another hash is refused.

## Who may do what

A `Principal` is who sent a request, as the app's identity found it: its owner. What an admin may do comes with the catalog, which is what it manages. An owner may do anything with their own environments. For an environment that isn't theirs, the app's `Access` answers with a `Role` (`Use` or `Manage`) or nothing. `NoSharing` answers nothing, for no users or one.

## The audit log

Every request that makes an operation writes an `AuditEvent` with it: who asked, whose environment it is, what was asked, the environment, the operation and when.

## The store

Core keeps all of this through `LifecycleStore`, a trait a backend implements. Each method is one transaction and says what is done, not how; core never opens a transaction or holds a connection.

| Method | What it does |
| --- | --- |
| `submit` | Keeps a request as an operation, all or nothing: the idempotency key, the name and the host's `Limits` for a create, whether the host has the memory, the operation queued, the desired state, the audit event. Returns `Submitted::New` or `Existing`, or `SubmitError::Refused` with why and nothing kept |
| `environment`, `environments`, `operation`, `audit` | Read what an owner has; nothing of another owner's |
| `retained` | The owner's deleted environments whose disks are retained |
| `usage` | What is in use across every owner, as a `Usage`, counted as `submit` checks a create against `Limits` |
| `unfinished` | Every queued or running operation, in the order they came: what the runner picks up, after a restart too |
| `begin`, `complete_step`, `steps_done`, `finish` | Run an operation: running, each step recorded once, and the end, `Ok(())` or `Err(Failure)`, whose effects on the environment `Effects::of` works out in core so every backend does the same |
| `running_idle`, `stop_lost` | Reconcile: environments seen running with nothing to run, and marking one stopped when its VM was found gone, which returns it, or `None` if it was left as it was |

`Limits` has an `Option` for each of environments, vCPUs, memory and disk; `None` is no limit, and nothing is assumed. Environments, vCPUs and memory count environments that aren't deleted; disk counts every disk not purged, retained ones included.

### Backends

`boxface-store` has one feature per backend. `sqlite` gives `SqliteStore`: one file opened with `SqliteStore::open`, in WAL mode with foreign keys on, through a single connection, so each method's transaction runs alone. Its tables are made and brought up to date when it opens.

```rust
use boxface_store::SqliteStore;

let store = SqliteStore::open(Path::new("/var/lib/boxface/server/boxface.db")).await?;
```

### Checking a backend

`boxface-testing`'s `StoreChecks` runs what every store must do against a backend, each check on a fresh store, and reports what failed. A backend of an app's own runs it too:

```rust
StoreChecks::run(|| async { SqliteStore::memory().await.unwrap() })
    .await
    .assert_passed();
```

## Running operations

`Boxface` takes requests and runs their operations in the background:

```rust
let boxface = Boxface::builder(store, worker, NoSharing)
    .limits(Limits { environments: Some(4), vcpus: Some(8), ..Limits::default() })
    .retry_every(Duration::from_secs(2))
    .build();
boxface.kick().await?; // picks up what was running before a restart

let operation = boxface.create(&principal, request).await?;
```

- **`Boxface::builder`** takes what it can't run without: a `LifecycleStore`, a `Worker` and an `Access`. The builder's methods take the rest, and nothing is assumed: without `limits` there are none, and without `retry_every` a step that finds the worker unavailable fails.
- **`create`, `start`, `stop` and `delete`** check who is asking, keep the request through `submit`, and start the operation's environment running. `environment` returns what a principal may see as `Accessible`: the environment and their `Role` on it. The requests return the operation, queued, or the earlier one when an idempotency key is sent again. A refusal is `Error::Refused` with why; a create, or a start of a stopped environment, that the host hasn't the [memory](worker.md#memory) for now is one, `Refusal::NoMemory`, unless the worker can't say; an environment the principal has no role on is `Error::NotFound`, so another owner's environments stay invisible; `Error::NotAllowed` is a role too low for the request (`Use` can start and stop, `Manage` can delete).
- **The runner** runs each environment's operations one at a time, in the order they came, from the first step not recorded as done. When a step of a create or start fails, it stops the VM and removes its network; the environment is left stopped if that worked, and in error if it didn't. When the store fails, the operation isn't failed: it is left unfinished, and its runner ends, handing the failure to the builder's `on_store_failure`, if it has one. What the worker did meanwhile is done again when it next runs, as the worker's steps may be.
- **`kick`** runs every unfinished operation whose environment has no runner. Call it at start, so that what was running before a restart runs again, and from then on as often as the app chooses, so that what a store failure left unfinished runs once the store is back. The `boxface` server calls it every `lifecycle.reconcile_every`. So every operation accepted ends, done or failed, or is visibly unfinished and runs again, with no restart and no other request.
- **`environments`, `operation` and `watch`** read what a principal owns. `watch` follows an operation: `OperationWatch::next` gives each step as it is done, as `Progress::Step` with its number, then `Progress::Finished` with the operation. It reads the store each time the runner changes an operation, so a watch that starts late, or falls behind, gets every step in order; `resume_after(n)` skips the first `n`, for a client that saw them before it reconnected.
- **`reconcile`** compares the environments seen running, with nothing to run, against the VMs the `Worker` says are running. One whose VM is gone has its network removed and is marked stopped, with `StopCause::VmLost`, or `OutOfMemory` if the worker says so; nothing restarts it. It returns the environments it stopped. A request that came while it held an environment runs when it lets go, even if it failed; if it fails, the environments it hadn't reached wait for the next `reconcile`. Boxface has no timer of its own: the app calls `reconcile` and `kick` as often as it chooses.

### The worker

A `Worker` runs one `Step` for an environment and says which VMs are running, how one that isn't ended (`vm_exit`), and what memory the host has (`memory`). Every step must be safe to run again. `boxface-worker`'s `WorkerClient` is the one a host uses ([the worker](worker.md)). `WorkerError::Unavailable` says the worker couldn't be reached, which `retry_every` tries again; `Failed` fails the step.

`boxface-testing`'s `FakeWorker` runs nothing: it records the steps it is asked to run and keeps a set of running VMs. It can fail a step, be unavailable for a number of calls, hold a step until it is released, lose a VM or have it run out of memory, and report the memory a test gives it, which is how the runner's tests cover order, failures, restarts and reconcile without KVM. `FaultyStore` wraps a real store and fails the calls a test names, the next times they are made, which is how they cover what a store failure leaves: a step the worker did that the store didn't record, an operation not begun or not finished, and a reconcile that fails with a request waiting.

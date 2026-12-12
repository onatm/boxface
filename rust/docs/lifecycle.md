# Environments and operations

An environment is a VM with a data disk of its own. Everything that changes one goes through an operation, kept before anything is done and run in steps, so a restart in the middle loses nothing. This guide describes the types in `boxface-core`; the store that keeps them and the runner that runs them come next.

## Environments

An `Environment` belongs to an `OwnerId`, has a name unique among its owner's environments that aren't deleted, boots an `ImageId` with an optional `ProfileRevisionId`, and is given `Resources`: `Vcpus` (at least 1), `MemoryMib` (at least 128) and a data disk in `DiskGib` (at least 1).

Owners are opaque. Core never looks one up: with no users there is one, with an auth server's tokens it is the issuer and subject, and in an app it is whatever the app's identity says.

An environment has two states:

| | Values | Set by |
| --- | --- | --- |
| `DesiredState` | `Running`, `Stopped`, `Deleted` | the latest request, when it is sent |
| `ObservedState` | `Pending`, `Starting`, `Running`, `Stopping`, `Stopped { cause }`, `Deleting`, `Deleted`, `Error { message }` | the operations as they run, and reconcile |

`Stopped` says why when it wasn't asked: `StopCause::VmLost` when a running VM was found gone, or `StartFailed` when creating or starting it failed and what had started was cleaned up. `Error` is for a failure nothing could clean up.

Its `DataDisk` is `Attached` while the environment exists. Deleting the environment keeps it as `Retained`, unless the delete asks to purge it; a retained disk counts against capacity until it is `Purged`.

## Operations

An `Operation` has an `OperationKind`, with what it was given once the request was resolved:

| Kind | Steps | Observed while running | Observed after |
| --- | --- | --- | --- |
| `Create(CreateParams)` | `create_disk`, `create_network`, `start_vm`, `wait_ready` | `Starting` | `Running` |
| `Start` | `create_network`, `start_vm`, `wait_ready` | `Starting` | `Running` |
| `Stop` | `stop_vm`, `remove_network` | `Stopping` | `Stopped` |
| `Delete { purge }` | `stop_vm`, `remove_network`, `purge_disk` | `Deleting` | `Deleted` |

Each step is safe to run again, and is recorded when it finishes. An operation interrupted by a restart stays `Running` and runs again from the first step not recorded. When a step of a create or a start fails, what it started is cleaned up: the VM is stopped and its network removed.

Operations on one environment run one at a time, in the order they came. The latest request sets the desired state, and the ones before it still run.

`OperationState` is `Queued`, `Running`, `Succeeded` or `Failed { error }`, where the error is a step that failed, with what it said, or an internal failure such as the store's.

## Sending a request twice

A request may carry an `IdempotencyKey`, scoped to its owner and the kind of operation and kept as long as the operation is. The operation keeps the `RequestHash` of the request as it was sent, before anything in it was resolved. The same key with the same hash gets the first operation back, whatever happened to it; the same key with another hash is refused.

## Who may do what

A `Principal` is who sent a request, as the app's identity found it: an owner, and whether they are an admin. An owner may do anything with their own environments. For an environment that isn't theirs, the app's `Access` answers with a `Role` (`Use` or `Manage`) or nothing. `NoSharing` answers nothing, for no users or one.

## The audit log

Every request that makes an operation writes an `AuditEvent` with it: who asked, whose environment it is, what was asked, the environment, the operation and when.

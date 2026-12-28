//! Boxface's core: environments, the operations that change them and their steps, who may do
//! what, and the audit log.
//!
//! An environment is a VM with a data disk of its own. A request to change one becomes an
//! [`Operation`], kept before anything is done; it runs as [`Step`]s, each recorded when it
//! finishes, so an operation interrupted by a restart runs again from where it was. Operations
//! on one environment run one at a time, in the order they came, while the latest sets what the
//! environment should be ([`DesiredState`]).
//!
//! Values are checked once, where they enter: an [`EnvironmentName`], an [`OwnerId`] or a
//! [`Vcpus`] can't hold an invalid value. Owners are opaque: core never looks one up, and the
//! app's identity decides who a [`Principal`] is.

mod access;
mod audit;
mod boxface;
mod environment;
mod error;
mod id;
mod memory;
mod operation;
mod resources;
mod store;
mod text;
mod watch;
mod worker;

pub use access::{Access, AccessError, NoSharing, Principal, Role};
pub use async_trait::async_trait;
pub use audit::{AuditAction, AuditEvent};
pub use boxface::{Accessible, Boxface, BoxfaceBuilder, CreateRequest, Error, StoreFailure};
pub use environment::{DataDisk, DesiredState, Environment, ObservedState, Retention, StopCause};
pub use error::InvalidValue;
pub use id::{
    DiskId, EnvironmentId, EnvironmentName, IdempotencyKey, ImageId, OperationId, OwnerId,
    ProfileDriveId, RequestHash,
};
pub use jiff::Timestamp;
pub use memory::{HostMemory, NoMemory};
pub use operation::{
    CreateParams, DiskDisposal, Operation, OperationError, OperationKind, OperationState, Step,
};
pub use resources::{DiskGib, MemoryMib, Resources, Vcpus};
pub use store::{
    Cleanup, DesiredChange, Effects, Failure, LifecycleStore, Limits, Refusal, Resource,
    StoreError, Submission, SubmitError, Submitted, Usage,
};
pub use watch::{OperationWatch, Progress};
pub use worker::{VmExit, Worker, WorkerError};

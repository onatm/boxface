//! The store core keeps environments, operations and the audit log in, as a trait a backend
//! implements. Each method is one transaction and says what is done, not how; core never opens
//! a transaction or holds a connection.

use async_trait::async_trait;
use jiff::Timestamp;

use crate::{
    AuditEvent, DesiredState, DiskDisposal, Environment, EnvironmentId, IdempotencyKey, NoMemory,
    ObservedState, Operation, OperationError, OperationId, OperationKind, OperationState, OwnerId,
    RequestHash, Retention, Step, StopCause,
};

/// Environments, their data disks, operations and their steps, and the audit log.
///
/// Times are kept to the microsecond; a store may drop anything finer.
///
/// `boxface-testing`'s `StoreChecks` runs the same checks against any implementation.
#[async_trait]
pub trait LifecycleStore: Send + Sync {
    /// Keeps a request as an operation, all or nothing:
    /// 1. a key already used by the owner for this kind of operation gets that operation back,
    ///    or a refusal if the request's hash differs;
    /// 2. a create checks its name and the host's limits, and adds the environment and its disk;
    ///    any other kind needs an environment of the owner's that can still take it;
    /// 3. a request the host has no memory for, as `memory` says, is refused;
    /// 4. the operation is added, queued, and the environment's desired state set;
    /// 5. the audit event is written.
    async fn submit(&self, submission: Submission) -> Result<Submitted, SubmitError>;

    /// An environment by its id, whoever's, deleted ones included: for asking `Access` about
    /// one a principal doesn't own.
    async fn find_environment(&self, id: EnvironmentId) -> Result<Option<Environment>, StoreError>;

    /// One of the owner's environments, deleted ones included.
    async fn environment(
        &self,
        owner: &OwnerId,
        id: EnvironmentId,
    ) -> Result<Option<Environment>, StoreError>;

    /// The owner's environments that aren't deleted, oldest first.
    async fn environments(&self, owner: &OwnerId) -> Result<Vec<Environment>, StoreError>;

    /// The owner's deleted environments whose disks are retained, oldest first.
    async fn retained(&self, owner: &OwnerId) -> Result<Vec<Environment>, StoreError>;

    /// What is in use across every owner, counted as `submit` checks a create against [`Limits`].
    async fn usage(&self) -> Result<Usage, StoreError>;

    /// One of the owner's operations.
    async fn operation(
        &self,
        owner: &OwnerId,
        id: OperationId,
    ) -> Result<Option<Operation>, StoreError>;

    /// Every operation not finished, queued or running, whoever's, in the order they came.
    async fn unfinished(&self) -> Result<Vec<Operation>, StoreError>;

    /// Marks a queued or running operation running, and its environment as the operation's
    /// kind has it while it runs.
    async fn begin(&self, id: OperationId, at: Timestamp) -> Result<(), StoreError>;

    /// The steps of an operation recorded as done, in the order they ran.
    async fn steps_done(&self, id: OperationId) -> Result<Vec<Step>, StoreError>;

    /// Records a step as done. Recording one again changes nothing.
    async fn complete_step(
        &self,
        id: OperationId,
        step: Step,
        at: Timestamp,
    ) -> Result<(), StoreError>;

    /// Ends a running operation, done or failed, and changes its environment as
    /// [`Effects::of`] says.
    async fn finish(
        &self,
        id: OperationId,
        outcome: Result<(), Failure>,
        at: Timestamp,
    ) -> Result<(), StoreError>;

    /// Environments seen running with no operation unfinished, whoever's: those reconcile
    /// compares with the VMs that are running.
    async fn running_idle(&self) -> Result<Vec<Environment>, StoreError>;

    /// Marks an environment whose VM was found gone as stopped by `cause`, and asks for it to stay
    /// stopped, if it is still seen running with no operation unfinished. Returns it as it is
    /// now, or `None` if it was left as it was.
    async fn stop_lost(
        &self,
        id: EnvironmentId,
        cause: StopCause,
        at: Timestamp,
    ) -> Result<Option<Environment>, StoreError>;

    /// The audit log of the owner's environments, oldest first.
    async fn audit(&self, owner: &OwnerId) -> Result<Vec<AuditEvent>, StoreError>;
}

/// A request to keep as an operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submission {
    /// Who asked.
    pub actor: OwnerId,
    /// Whose environment it is. For a create, the owner of the new one.
    pub owner: OwnerId,
    /// The environment. For a create, the new environment's id.
    pub target: EnvironmentId,
    /// What to do.
    pub kind: OperationKind,
    /// The key it was sent with, if any.
    pub idempotency_key: Option<IdempotencyKey>,
    /// The hash of the request as it was sent.
    pub request_hash: RequestHash,
    /// The host's limits, which a create must stay within.
    pub limits: Limits,
    /// Whether the host has the memory for what the request starts. A key sent again gets its
    /// operation back either way.
    pub memory: Result<(), NoMemory>,
    /// When it was sent.
    pub at: Timestamp,
}

/// What became of a submission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Submitted {
    /// A new operation, queued.
    New(Operation),
    /// The operation the same key and request made before, as it is now.
    Existing(Operation),
}

impl Submitted {
    /// The operation, new or not.
    pub fn into_operation(self) -> Operation {
        match self {
            Self::New(operation) | Self::Existing(operation) => operation,
        }
    }
}

/// A submission that wasn't kept.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SubmitError {
    /// The store refused it, and kept nothing.
    #[error(transparent)]
    Refused(#[from] Refusal),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Why a submission was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// The key was used before by this owner for this kind of operation, with another request.
    #[error("the idempotency key was used before with another request")]
    KeyConflict,
    /// The owner has an environment of that name that isn't deleted.
    #[error("an environment of that name exists")]
    NameTaken,
    /// The owner has no such environment.
    #[error("no such environment")]
    NotFound,
    /// The environment is deleted, and the request isn't to purge its retained disk, or to
    /// delete it again after a delete that failed.
    #[error("the environment is deleted")]
    Deleted,
    /// A create would go over one of the host's limits.
    #[error("{resource} would be {would_be}, over the limit of {limit}")]
    OverCapacity {
        /// What would go over.
        resource: Resource,
        /// What it would be.
        would_be: u64,
        /// The limit.
        limit: u64,
    },
    /// The host hasn't the memory to start the VM now.
    #[error(transparent)]
    NoMemory(#[from] NoMemory),
}

/// What the host has a limit on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Resource {
    /// Environments that aren't deleted.
    Environments,
    /// vCPUs of environments that aren't deleted.
    Vcpus,
    /// Memory of environments that aren't deleted, in MiB.
    MemoryMib,
    /// Data disks not purged, retained ones included, in GiB.
    DiskGib,
}

impl std::fmt::Display for Resource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Environments => "environments",
            Self::Vcpus => "vcpus",
            Self::MemoryMib => "memory (MiB)",
            Self::DiskGib => "disk (GiB)",
        })
    }
}

/// The host's limits. `None` is no limit; nothing is assumed, so each is stated where Boxface
/// is composed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Limits {
    /// Environments that aren't deleted.
    pub environments: Option<u64>,
    /// Their vCPUs.
    pub vcpus: Option<u64>,
    /// Their memory, in MiB.
    pub memory_mib: Option<u64>,
    /// Data disks not purged, in GiB.
    pub disk_gib: Option<u64>,
}

/// What is in use, counted as [`Limits`] counts it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Usage {
    /// Environments that aren't deleted.
    pub environments: u64,
    /// Their vCPUs.
    pub vcpus: u64,
    /// Their memory, in MiB.
    pub memory_mib: u64,
    /// Data disks not purged, in GiB.
    pub disk_gib: u64,
}

impl Limits {
    /// The first limit that `usage`, with `added` on top, would go over.
    pub fn check(&self, usage: Usage, added: Usage) -> Result<(), Refusal> {
        let checks = [
            (
                Resource::Environments,
                self.environments,
                usage.environments,
                added.environments,
            ),
            (Resource::Vcpus, self.vcpus, usage.vcpus, added.vcpus),
            (
                Resource::MemoryMib,
                self.memory_mib,
                usage.memory_mib,
                added.memory_mib,
            ),
            (
                Resource::DiskGib,
                self.disk_gib,
                usage.disk_gib,
                added.disk_gib,
            ),
        ];
        for (resource, limit, used, added) in checks {
            let would_be = used.saturating_add(added);
            if let Some(limit) = limit.filter(|limit| would_be > *limit) {
                return Err(Refusal::OverCapacity {
                    resource,
                    would_be,
                    limit,
                });
            }
        }
        Ok(())
    }
}

/// Whether what a failed operation had started was cleaned up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cleanup {
    /// The VM was stopped and its network removed.
    Done,
    /// Nothing needed cleaning up, or cleaning up failed.
    NotDone,
}

/// Why an operation failed, and whether what it had started was cleaned up.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{error}")]
pub struct Failure {
    /// What failed.
    pub error: OperationError,
    /// Whether what it had started was cleaned up.
    pub cleanup: Cleanup,
}

/// What finishing an operation changes, worked out here so that every store does the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Effects {
    /// The operation's state.
    pub operation: OperationState,
    /// The environment's observed state.
    pub observed: ObservedState,
    /// The environment's desired state, when it changes: only if it is still `from`.
    pub desired: Option<DesiredChange>,
    /// The disk's retention, when it changes.
    pub retention: Option<Retention>,
}

/// A change of desired state, made only if no later request has changed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesiredChange {
    /// What it must still be.
    pub from: DesiredState,
    /// What it becomes.
    pub to: DesiredState,
}

impl Effects {
    /// What ending an operation of `kind` with `outcome` changes.
    ///
    /// - Success leaves the environment as the kind has it after; a delete retains its disk or
    ///   purges it.
    /// - A failure that was cleaned up leaves it stopped, and a request to run it becomes one to
    ///   stop it, so nothing tries again on its own.
    /// - Any other failure leaves it in error.
    pub fn of(kind: &OperationKind, outcome: &Result<(), Failure>) -> Self {
        let Err(failure) = outcome else {
            return Self {
                operation: OperationState::Succeeded,
                observed: kind.after(),
                desired: None,
                retention: match kind {
                    OperationKind::Delete { disk } => Some(match disk {
                        DiskDisposal::Retain => Retention::Retained,
                        DiskDisposal::Purge => Retention::Purged,
                    }),
                    _ => None,
                },
            };
        };
        let message = failure.error.to_string();
        let (observed, desired) = match failure.cleanup {
            Cleanup::Done => (
                ObservedState::Stopped {
                    cause: Some(StopCause::StartFailed { message }),
                },
                Some(DesiredChange {
                    from: DesiredState::Running,
                    to: DesiredState::Stopped,
                }),
            ),
            Cleanup::NotDone => (ObservedState::Error { message }, None),
        };
        Self {
            operation: OperationState::Failed {
                error: failure.error.clone(),
            },
            observed,
            desired,
            retention: None,
        }
    }
}

/// A store that failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// The operation isn't there, or isn't in a state the call needs.
    #[error("operation {0} is not there, or not in a state for this")]
    NoOperation(OperationId),
    /// What the store holds couldn't be read back as a valid value.
    #[error("the store holds a value that isn't valid: {0}")]
    Corrupt(String),
    /// The backend failed.
    #[error("store: {0}")]
    Backend(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl StoreError {
    /// A backend's error.
    pub fn backend(error: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Backend(Box::new(error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_left_out_is_no_limit() {
        let usage = Usage {
            environments: 3,
            vcpus: 6,
            memory_mib: 6144,
            disk_gib: 60,
        };
        let added = Usage {
            environments: 1,
            vcpus: 2,
            memory_mib: 2048,
            disk_gib: 20,
        };
        assert_eq!(Limits::default().check(usage, added), Ok(()));
        let limits = Limits {
            vcpus: Some(8),
            disk_gib: Some(79),
            ..Limits::default()
        };
        assert_eq!(
            limits.check(usage, added),
            Err(Refusal::OverCapacity {
                resource: Resource::DiskGib,
                would_be: 80,
                limit: 79
            })
        );
    }

    #[test]
    fn a_cleaned_up_failure_stops_the_environment() {
        let failure = Failure {
            error: OperationError::Step {
                step: Step::WaitReady,
                message: "timed out".into(),
            },
            cleanup: Cleanup::Done,
        };
        let effects = Effects::of(&OperationKind::Start, &Err(failure));
        assert_eq!(
            effects.observed,
            ObservedState::Stopped {
                cause: Some(StopCause::StartFailed {
                    message: "wait_ready: timed out".into()
                })
            }
        );
        assert_eq!(
            effects.desired,
            Some(DesiredChange {
                from: DesiredState::Running,
                to: DesiredState::Stopped
            })
        );
    }
}

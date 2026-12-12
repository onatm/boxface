//! Operations: a request to change an environment, kept before anything is done, and run as
//! steps that are each recorded when they finish.

use std::fmt;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    EnvironmentId, EnvironmentName, IdempotencyKey, ImageId, ObservedState, OperationId, OwnerId,
    ProfileRevisionId, RequestHash, Resources,
};

/// A request to change an environment, as the store holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    /// Its id.
    pub id: OperationId,
    /// Whose it is: the owner of its environment.
    pub owner: OwnerId,
    /// The environment it changes.
    pub target: EnvironmentId,
    /// What it does.
    pub kind: OperationKind,
    /// The key it was sent with, if any.
    pub idempotency_key: Option<IdempotencyKey>,
    /// The hash of the request as it was sent.
    pub request_hash: RequestHash,
    /// How far it has got.
    pub state: OperationState,
    /// When it was sent.
    pub created_at: Timestamp,
    /// When it last changed.
    pub updated_at: Timestamp,
}

/// What an operation does, with what it was given once everything in the request was resolved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum OperationKind {
    /// Creates the environment and starts it.
    Create(CreateParams),
    /// Starts it.
    Start,
    /// Stops it, keeping its disk.
    Stop,
    /// Deletes it.
    Delete {
        /// What becomes of its data disk.
        disk: DiskDisposal,
    },
}

/// What a delete does with the environment's data disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskDisposal {
    /// Keeps it, retained, until it is purged.
    Retain,
    /// Removes it.
    Purge,
}

/// What a new environment is made from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateParams {
    /// Its name.
    pub name: EnvironmentName,
    /// The image it boots.
    pub image: ImageId,
    /// The profile revision applied to it, if any.
    pub profile: Option<ProfileRevisionId>,
    /// What it is given.
    pub resources: Resources,
}

impl OperationKind {
    /// Its name, as kept with idempotency keys and audit events: `environment.create`,
    /// `environment.start`, `environment.stop` or `environment.delete`.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Create(_) => "environment.create",
            Self::Start => "environment.start",
            Self::Stop => "environment.stop",
            Self::Delete { .. } => "environment.delete",
        }
    }

    /// Its steps, in the order they run.
    pub fn steps(&self) -> &'static [Step] {
        use Step::*;
        match self {
            Self::Create(_) => &[CreateDisk, CreateNetwork, StartVm, WaitReady],
            Self::Start => &[CreateNetwork, StartVm, WaitReady],
            Self::Stop => &[StopVm, RemoveNetwork],
            Self::Delete {
                disk: DiskDisposal::Retain,
            } => &[StopVm, RemoveNetwork],
            Self::Delete {
                disk: DiskDisposal::Purge,
            } => &[StopVm, RemoveNetwork, PurgeDisk],
        }
    }

    /// What its environment is seen to be while it runs.
    pub fn during(&self) -> ObservedState {
        match self {
            Self::Create(_) | Self::Start => ObservedState::Starting,
            Self::Stop => ObservedState::Stopping,
            Self::Delete { .. } => ObservedState::Deleting,
        }
    }

    /// What its environment is seen to be once it has succeeded.
    pub fn after(&self) -> ObservedState {
        match self {
            Self::Create(_) | Self::Start => ObservedState::Running,
            Self::Stop => ObservedState::stopped(),
            Self::Delete { .. } => ObservedState::Deleted,
        }
    }

    /// Whether what it leaves behind when a step fails is cleaned up: a VM half started is
    /// stopped, and its network removed.
    pub fn cleans_up(&self) -> bool {
        matches!(self, Self::Create(_) | Self::Start)
    }
}

/// One step of an operation. Each is safe to run again, so an operation interrupted by a restart
/// runs again from the first step not recorded as done.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// Creates the data disk.
    CreateDisk,
    /// Creates the VM's network.
    CreateNetwork,
    /// Starts the VM.
    StartVm,
    /// Waits until the VM says it is ready.
    WaitReady,
    /// Stops the VM.
    StopVm,
    /// Removes the VM's network.
    RemoveNetwork,
    /// Removes the data disk: a delete asked to purge it.
    PurgeDisk,
}

impl Step {
    /// Its name, as stored: `create_disk`, `start_vm` and so on.
    pub fn name(self) -> &'static str {
        match self {
            Self::CreateDisk => "create_disk",
            Self::CreateNetwork => "create_network",
            Self::StartVm => "start_vm",
            Self::WaitReady => "wait_ready",
            Self::StopVm => "stop_vm",
            Self::RemoveNetwork => "remove_network",
            Self::PurgeDisk => "purge_disk",
        }
    }

    /// The step a stored name stands for.
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::CreateDisk,
            Self::CreateNetwork,
            Self::StartVm,
            Self::WaitReady,
            Self::StopVm,
            Self::RemoveNetwork,
            Self::PurgeDisk,
        ]
        .into_iter()
        .find(|step| step.name() == name)
    }
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// How far an operation has got. Its steps' progress is kept apart, as the steps done.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum OperationState {
    /// Waiting for the operations before it on the same environment.
    Queued,
    /// Running. One interrupted by a restart stays running, and runs again from where it was.
    Running,
    /// Done.
    Succeeded,
    /// Stopped by a failure.
    Failed {
        /// What failed.
        error: OperationError,
    },
}

impl OperationState {
    /// Whether it has ended, one way or the other.
    pub fn is_finished(&self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed { .. })
    }
}

/// Why an operation failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "failure")]
pub enum OperationError {
    /// A step failed.
    Step {
        /// The step.
        step: Step,
        /// What it said.
        message: String,
    },
    /// Something other than a step failed, such as the store.
    Internal {
        /// What failed.
        message: String,
    },
}

impl fmt::Display for OperationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Step { step, message } => write!(f, "{step}: {message}"),
            Self::Internal { message } => f.write_str(message),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn step_names_read_back() {
        for kind in [
            OperationKind::Start,
            OperationKind::Delete {
                disk: DiskDisposal::Purge,
            },
        ] {
            for step in kind.steps() {
                assert_eq!(Step::from_name(step.name()), Some(*step));
            }
        }
        assert_eq!(Step::from_name("reboot"), None);
    }

    #[test]
    fn a_failure_says_which_step() {
        let error = OperationError::Step {
            step: Step::StartVm,
            message: "no space".into(),
        };
        assert_eq!(error.to_string(), "start_vm: no space");
        let json = serde_json::to_string(&OperationState::Failed { error }).unwrap();
        assert_eq!(
            json,
            r#"{"state":"failed","error":{"failure":"step","step":"start_vm","message":"no space"}}"#
        );
    }
}

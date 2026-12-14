//! What was asked, by whom: written with each operation, in the same transaction.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{EnvironmentId, OperationId, OperationKind, OwnerId};

/// One request, as the audit log keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEvent {
    /// Who asked.
    pub actor: OwnerId,
    /// Whose environment it is: the actor, unless they were given access to another's.
    pub owner: OwnerId,
    /// What they asked.
    pub action: AuditAction,
    /// The environment.
    pub target: EnvironmentId,
    /// The operation it made.
    pub operation: OperationId,
    /// When.
    pub at: Timestamp,
}

/// What was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum AuditAction {
    /// To create an environment.
    #[serde(rename = "environment.create")]
    Create,
    /// To start one.
    #[serde(rename = "environment.start")]
    Start,
    /// To stop one.
    #[serde(rename = "environment.stop")]
    Stop,
    /// To delete one.
    #[serde(rename = "environment.delete")]
    Delete,
}

impl AuditAction {
    /// Its name, as stored: the operation kind's.
    pub fn name(self) -> &'static str {
        match self {
            Self::Create => "environment.create",
            Self::Start => "environment.start",
            Self::Stop => "environment.stop",
            Self::Delete => "environment.delete",
        }
    }
}

impl From<&OperationKind> for AuditAction {
    fn from(kind: &OperationKind) -> Self {
        match kind {
            OperationKind::Create(_) => Self::Create,
            OperationKind::Start => Self::Start,
            OperationKind::Stop => Self::Stop,
            OperationKind::Delete { .. } => Self::Delete,
        }
    }
}

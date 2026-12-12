//! Who is asking, and what they may do with what isn't theirs.

use async_trait::async_trait;

use crate::{Environment, OwnerId};

/// Who sent a request, as an app's identity found it. Core never sees how.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Principal {
    /// Whose resources a create makes, and whose limits apply.
    pub owner: OwnerId,
    /// Whether they may manage what is the host's: images, profiles, templates and limits.
    pub privilege: Privilege,
}

/// Whether a principal may manage what is the host's, beside their own environments.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Privilege {
    /// Their own environments, and those others give them a role on.
    User,
    /// That, and the host's images, profiles, templates and limits.
    Admin,
}

/// What a principal may do with an environment that isn't theirs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Role {
    /// Use it: terminals, commands, files and ports, and starting and stopping it.
    Use,
    /// Everything its owner may do, deleting it included.
    Manage,
}

/// Answers for environments a principal doesn't own. An owner always has [`Role::Manage`] over
/// their own, without asking.
#[async_trait]
pub trait Access: Send + Sync {
    /// What `principal` may do with `environment`, or `None` for nothing.
    async fn environment(
        &self,
        principal: &Principal,
        environment: &Environment,
    ) -> Result<Option<Role>, AccessError>;
}

/// No one has access to what isn't theirs: for no users, or one.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoSharing;

#[async_trait]
impl Access for NoSharing {
    async fn environment(
        &self,
        _principal: &Principal,
        _environment: &Environment,
    ) -> Result<Option<Role>, AccessError> {
        Ok(None)
    }
}

/// An access check that couldn't answer.
#[derive(Debug, thiserror::Error)]
#[error("checking access: {message}")]
pub struct AccessError {
    message: String,
}

impl AccessError {
    /// An error saying what failed.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

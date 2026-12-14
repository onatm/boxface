//! `SecretStore`: where each owner's secrets are kept, sealed, with who gets each.

use async_trait::async_trait;
use boxface_core::{OwnerId, StoreError, Timestamp};

use crate::{Scope, Sealed, Variable};

/// A secret as it is shown: its variable and who gets it, never its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Secret {
    /// The variable it is, which names it.
    pub variable: Variable,
    /// Who gets it.
    pub scope: Scope,
    /// When it was made.
    pub created_at: Timestamp,
    /// When its value or scope last changed.
    pub updated_at: Timestamp,
}

/// A secret as it is opened: its variable, its sealed value and who gets it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedSecret {
    /// The variable it is.
    pub variable: Variable,
    /// Its value, as its keeper sealed it.
    pub sealed: Sealed,
    /// Who gets it.
    pub scope: Scope,
}

/// What saving a secret did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stored {
    /// The secret is new.
    New(Secret),
    /// The secret was there, and its value and scope are replaced.
    Replaced(Secret),
}

/// Where each owner's secrets are kept: each value only as its keeper sealed it, one secret
/// per variable for each owner. No owner sees another's. Each method is one transaction.
#[async_trait]
pub trait SecretStore: Send + Sync {
    /// The owner's secrets, by variable.
    async fn secrets(&self, owner: &OwnerId) -> Result<Vec<Secret>, StoreError>;

    /// The owner's secrets, by variable, each with its sealed value: what is opened to give
    /// them to the owner's programs.
    async fn sealed_secrets(&self, owner: &OwnerId) -> Result<Vec<SealedSecret>, StoreError>;

    /// The owner's secret for this variable, if there is one.
    async fn secret(
        &self,
        owner: &OwnerId,
        variable: &Variable,
    ) -> Result<Option<Secret>, StoreError>;

    /// Saves the owner's secret for this variable, made or replaced, with its sealed value and
    /// its scope.
    async fn save_secret(
        &self,
        owner: &OwnerId,
        variable: &Variable,
        sealed: &Sealed,
        scope: &Scope,
        at: Timestamp,
    ) -> Result<Stored, StoreError>;

    /// Replaces who gets the owner's secret for this variable, keeping its value, and returns
    /// it, if it is there.
    async fn scope_secret(
        &self,
        owner: &OwnerId,
        variable: &Variable,
        scope: &Scope,
        at: Timestamp,
    ) -> Result<Option<Secret>, StoreError>;

    /// Removes the owner's secret for this variable, with its value, and returns it, if it was
    /// there.
    async fn remove_secret(
        &self,
        owner: &OwnerId,
        variable: &Variable,
    ) -> Result<Option<Secret>, StoreError>;
}

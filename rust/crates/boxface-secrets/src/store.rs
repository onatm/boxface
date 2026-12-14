//! `SecretStore`: where each owner's secrets are kept, sealed, with their bindings.

use async_trait::async_trait;
use boxface_core::{OwnerId, StoreError, Timestamp};

use crate::{Binding, Bindings, Sealed, SecretName};

/// A secret as it is shown: its name and bindings, never its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Secret {
    /// Its name.
    pub name: SecretName,
    /// What it is given to.
    pub bindings: Bindings,
    /// When it was made.
    pub created_at: Timestamp,
    /// When its value or bindings last changed.
    pub updated_at: Timestamp,
}

/// A secret as it is opened: its name, its sealed value and its bindings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedSecret {
    /// Its name.
    pub name: SecretName,
    /// Its value, as its keeper sealed it.
    pub sealed: Sealed,
    /// What it is given to.
    pub bindings: Bindings,
}

/// A binding another of the owner's secrets has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Taken {
    /// The binding.
    pub binding: Binding,
    /// The secret that has it.
    pub by: SecretName,
}

/// What saving a secret did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stored {
    /// The secret is new.
    New(Secret),
    /// The secret was there, and its value and bindings are replaced.
    Replaced(Secret),
    /// Nothing changed: another of the owner's secrets has one of the bindings.
    Taken(Taken),
}

/// What binding a secret did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bound {
    /// The secret's bindings are replaced.
    Bound(Secret),
    /// The owner has no secret of the name.
    NotFound,
    /// Nothing changed: another of the owner's secrets has one of the bindings.
    Taken(Taken),
}

/// Where each owner's secrets are kept: each value only as its keeper sealed it, and each
/// owner's bindings unique across their secrets. No owner sees another's. Each method is one
/// transaction.
#[async_trait]
pub trait SecretStore: Send + Sync {
    /// The owner's secrets, by name.
    async fn secrets(&self, owner: &OwnerId) -> Result<Vec<Secret>, StoreError>;

    /// The owner's secrets that are bound to something, by name, each with its sealed value:
    /// what is opened to give them to the owner's programs.
    async fn bound_secrets(&self, owner: &OwnerId) -> Result<Vec<SealedSecret>, StoreError>;

    /// The owner's secret of this name, if there is one.
    async fn secret(
        &self,
        owner: &OwnerId,
        name: &SecretName,
    ) -> Result<Option<Secret>, StoreError>;

    /// Saves the owner's secret of this name, made or replaced, with its sealed value and its
    /// bindings: all of it, or nothing if another secret has one of the bindings.
    async fn save_secret(
        &self,
        owner: &OwnerId,
        name: &SecretName,
        sealed: &Sealed,
        bindings: &Bindings,
        at: Timestamp,
    ) -> Result<Stored, StoreError>;

    /// Replaces the bindings of the owner's secret of this name, keeping its value.
    async fn bind_secret(
        &self,
        owner: &OwnerId,
        name: &SecretName,
        bindings: &Bindings,
        at: Timestamp,
    ) -> Result<Bound, StoreError>;

    /// Removes the owner's secret of this name, with its value and bindings, and returns it,
    /// if it was there.
    async fn remove_secret(
        &self,
        owner: &OwnerId,
        name: &SecretName,
    ) -> Result<Option<Secret>, StoreError>;
}

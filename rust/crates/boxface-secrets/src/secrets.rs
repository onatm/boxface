//! `Secrets`: each owner's secrets, sealed by a keeper before a store keeps them.

use std::fmt;
use std::sync::Arc;

use boxface_core::{OwnerId, Principal, StoreError, Timestamp};

use crate::{
    Bindings, Bound, Keeper, KeeperError, Secret, SecretName, SecretStore, SecretValue, Stored,
    Taken,
};

/// Each owner's secrets: values sealed by a [`Keeper`] and kept by a [`SecretStore`], never
/// shown again, each with the variables it is given as.
///
/// ```no_run
/// # use boxface_secrets::{Bindings, KeyFile, SecretStore, Secrets};
/// # async fn save(
/// #     store: impl SecretStore + 'static,
/// #     principal: boxface_core::Principal,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// let secrets = Secrets::new(store, KeyFile::open("/var/lib/boxface/secrets.key".as_ref())?);
/// let bindings: Bindings =
///     serde_json::from_str(r#"[{"consumer": "gh", "variable": "GH_TOKEN"}]"#)?;
/// secrets
///     .save(&principal, &"github".try_into()?, &"ghp_...".try_into()?, &bindings)
///     .await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Secrets {
    store: Arc<dyn SecretStore>,
    keeper: Arc<dyn Keeper>,
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Secrets").finish_non_exhaustive()
    }
}

/// What saving a secret did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saved {
    /// The secret is new.
    New(Secret),
    /// The secret was there, and its value and bindings are replaced.
    Replaced(Secret),
}

/// Why a secrets request failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SecretsError {
    /// The owner has no secret of the name.
    #[error("no secret is named {0}")]
    NoSuchSecret(SecretName),
    /// Another of the owner's secrets has one of the bindings.
    #[error("{} is bound by secret {}; unbind it there first", .0.binding, .0.by)]
    BindingTaken(Taken),
    /// The keeper didn't seal the value.
    #[error(transparent)]
    Keeper(#[from] KeeperError),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl Secrets {
    /// Secrets kept in `store`, sealed by `keeper`.
    pub fn new(store: impl SecretStore + 'static, keeper: impl Keeper + 'static) -> Self {
        Self {
            store: Arc::new(store),
            keeper: Arc::new(keeper),
        }
    }

    /// The principal's secrets, by name.
    pub async fn secrets(&self, principal: &Principal) -> Result<Vec<Secret>, SecretsError> {
        Ok(self.store.secrets(&principal.owner).await?)
    }

    /// One of the principal's secrets.
    pub async fn secret(
        &self,
        principal: &Principal,
        name: &SecretName,
    ) -> Result<Secret, SecretsError> {
        self.store
            .secret(&principal.owner, name)
            .await?
            .ok_or_else(|| SecretsError::NoSuchSecret(name.clone()))
    }

    /// Saves one of the principal's secrets, made or replaced: its value, sealed bound to the
    /// owner and the name, and its bindings.
    pub async fn save(
        &self,
        principal: &Principal,
        name: &SecretName,
        value: &SecretValue,
        bindings: &Bindings,
    ) -> Result<Saved, SecretsError> {
        let owner = &principal.owner;
        let sealed = self
            .keeper
            .seal(value.expose().as_bytes(), &bound_to(owner, name))
            .await?;
        let stored = self
            .store
            .save_secret(owner, name, &sealed, bindings, Timestamp::now())
            .await?;
        let saved = match stored {
            Stored::New(secret) => Saved::New(secret),
            Stored::Replaced(secret) => Saved::Replaced(secret),
            Stored::Taken(taken) => return Err(SecretsError::BindingTaken(taken)),
        };
        tracing::info!(%owner, secret = %name, bindings = bindings.len(), "a secret was saved");
        Ok(saved)
    }

    /// Replaces the bindings of one of the principal's secrets, keeping its value.
    pub async fn bind(
        &self,
        principal: &Principal,
        name: &SecretName,
        bindings: &Bindings,
    ) -> Result<Secret, SecretsError> {
        let owner = &principal.owner;
        match self
            .store
            .bind_secret(owner, name, bindings, Timestamp::now())
            .await?
        {
            Bound::Bound(secret) => {
                tracing::info!(%owner, secret = %name, bindings = bindings.len(), "a secret was bound");
                Ok(secret)
            }
            Bound::NotFound => Err(SecretsError::NoSuchSecret(name.clone())),
            Bound::Taken(taken) => Err(SecretsError::BindingTaken(taken)),
        }
    }

    /// Removes one of the principal's secrets, with its value and bindings.
    pub async fn remove(
        &self,
        principal: &Principal,
        name: &SecretName,
    ) -> Result<(), SecretsError> {
        let owner = &principal.owner;
        match self.store.remove_secret(owner, name).await? {
            Some(_) => {
                tracing::info!(%owner, secret = %name, "a secret was removed");
                Ok(())
            }
            None => Err(SecretsError::NoSuchSecret(name.clone())),
        }
    }
}

/// What a value is sealed bound to: its owner and its secret's name, each with its length, so
/// no two pairs run together the same.
pub(crate) fn bound_to(owner: &OwnerId, name: &SecretName) -> Vec<u8> {
    let mut bytes = b"boxface secret".to_vec();
    for part in [owner.as_str(), name.as_str()] {
        bytes.extend_from_slice(&(part.len() as u64).to_be_bytes());
        bytes.extend_from_slice(part.as_bytes());
    }
    bytes
}

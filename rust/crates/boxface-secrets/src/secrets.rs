//! `Secrets`: each owner's secrets, sealed by a keeper before a store keeps them.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use boxface_core::{OwnerId, Principal, StoreError, Timestamp};
use tokio::sync::watch;

use crate::{
    CommandName, Keeper, KeeperError, Scope, Secret, SecretStore, SecretValue, Stored, Variable,
};

/// Each owner's secrets: values sealed by a [`Keeper`] and kept by a [`SecretStore`], never
/// shown again, each a variable with who gets it.
///
/// ```no_run
/// # use boxface_secrets::{KeyFile, Scope, SecretStore, Secrets};
/// # async fn save(
/// #     store: impl SecretStore + 'static,
/// #     principal: boxface_core::Principal,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// let secrets = Secrets::new(store, KeyFile::open("/var/lib/boxface/secrets.key".as_ref())?);
/// let only_gh = Scope::Only("gh".parse()?);
/// secrets
///     .save(&principal, &"GH_TOKEN".try_into()?, &"ghp_...".try_into()?, &only_gh)
///     .await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Secrets {
    store: Arc<dyn SecretStore>,
    keeper: Arc<dyn Keeper>,
    /// Bumped each time a secret is saved, scoped or removed, for [`Secrets::changes`].
    changes: Arc<watch::Sender<u64>>,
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
    /// The secret was there, and its value and scope are replaced.
    Replaced(Secret),
}

/// An owner's secrets opened, as their programs get them: those every program gets, and
/// those each command gets besides.
#[derive(Debug, Default)]
pub struct Opened {
    /// What every program gets.
    pub everywhere: Vec<Given>,
    /// What each command gets besides, by name.
    pub commands: BTreeMap<CommandName, Vec<Given>>,
}

/// A secret's variable and its value.
#[derive(Debug)]
pub struct Given {
    /// The variable.
    pub variable: Variable,
    /// The value, zeroed when dropped.
    pub value: SecretValue,
}

/// Why a secrets request failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SecretsError {
    /// The owner has no secret for the variable.
    #[error("no secret is {0}")]
    NoSuchSecret(Variable),
    /// The keeper didn't seal or open the value.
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
            changes: Arc::new(watch::Sender::new(0)),
        }
    }

    /// Changes as they come: the receiver wakes after any owner's secret is saved, scoped or
    /// removed through these `Secrets`, so whoever gives them out opens them again. Changes
    /// made by another process aren't seen.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// The principal's secrets, opened: what their programs get. A value the keeper can't
    /// open fails the whole of it.
    pub async fn opened(&self, principal: &Principal) -> Result<Opened, SecretsError> {
        let owner = &principal.owner;
        let mut opened = Opened::default();
        for secret in self.store.sealed_secrets(owner).await? {
            let bytes = self
                .keeper
                .open(&secret.sealed, &bound_to(owner, &secret.variable))
                .await?;
            let value = std::str::from_utf8(&bytes)
                .ok()
                .and_then(|text| SecretValue::try_from(text.to_owned()).ok())
                .ok_or_else(|| {
                    StoreError::Corrupt(format!("secret {}'s value isn't one", secret.variable))
                })?;
            match &secret.scope {
                Scope::Everywhere => opened.everywhere.push(Given {
                    variable: secret.variable,
                    value,
                }),
                Scope::Only(commands) => {
                    for command in commands {
                        opened
                            .commands
                            .entry(command.clone())
                            .or_default()
                            .push(Given {
                                variable: secret.variable.clone(),
                                value: value.clone(),
                            });
                    }
                }
            }
        }
        Ok(opened)
    }

    fn changed(&self) {
        self.changes
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }

    /// The principal's secrets, by variable.
    pub async fn secrets(&self, principal: &Principal) -> Result<Vec<Secret>, SecretsError> {
        Ok(self.store.secrets(&principal.owner).await?)
    }

    /// One of the principal's secrets.
    pub async fn secret(
        &self,
        principal: &Principal,
        variable: &Variable,
    ) -> Result<Secret, SecretsError> {
        self.store
            .secret(&principal.owner, variable)
            .await?
            .ok_or_else(|| SecretsError::NoSuchSecret(variable.clone()))
    }

    /// Saves one of the principal's secrets, made or replaced: its value, sealed bound to the
    /// owner and the variable, and who gets it.
    pub async fn save(
        &self,
        principal: &Principal,
        variable: &Variable,
        value: &SecretValue,
        scope: &Scope,
    ) -> Result<Saved, SecretsError> {
        let owner = &principal.owner;
        let sealed = self
            .keeper
            .seal(value.expose().as_bytes(), &bound_to(owner, variable))
            .await?;
        let stored = self
            .store
            .save_secret(owner, variable, &sealed, scope, Timestamp::now())
            .await?;
        tracing::info!(%owner, secret = %variable, %scope, "a secret was saved");
        self.changed();
        Ok(match stored {
            Stored::New(secret) => Saved::New(secret),
            Stored::Replaced(secret) => Saved::Replaced(secret),
        })
    }

    /// Replaces who gets one of the principal's secrets, keeping its value.
    pub async fn scope(
        &self,
        principal: &Principal,
        variable: &Variable,
        scope: &Scope,
    ) -> Result<Secret, SecretsError> {
        let owner = &principal.owner;
        let secret = self
            .store
            .scope_secret(owner, variable, scope, Timestamp::now())
            .await?
            .ok_or_else(|| SecretsError::NoSuchSecret(variable.clone()))?;
        tracing::info!(%owner, secret = %variable, %scope, "a secret's scope was changed");
        self.changed();
        Ok(secret)
    }

    /// Removes one of the principal's secrets, with its value.
    pub async fn remove(
        &self,
        principal: &Principal,
        variable: &Variable,
    ) -> Result<(), SecretsError> {
        let owner = &principal.owner;
        match self.store.remove_secret(owner, variable).await? {
            Some(_) => {
                tracing::info!(%owner, secret = %variable, "a secret was removed");
                self.changed();
                Ok(())
            }
            None => Err(SecretsError::NoSuchSecret(variable.clone())),
        }
    }
}

/// What a value is sealed bound to: its owner and its secret's variable, each with its
/// length, so no two pairs run together the same.
pub(crate) fn bound_to(owner: &OwnerId, variable: &Variable) -> Vec<u8> {
    let mut bytes = b"boxface secret".to_vec();
    for part in [owner.as_str(), variable.as_str()] {
        bytes.extend_from_slice(&(part.len() as u64).to_be_bytes());
        bytes.extend_from_slice(part.as_bytes());
    }
    bytes
}

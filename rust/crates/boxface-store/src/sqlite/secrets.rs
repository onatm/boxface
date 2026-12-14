//! `SecretStore` for `SqliteStore`, on the same database as the lifecycle.

use boxface_core::{OwnerId, StoreError, Timestamp, async_trait};
use boxface_secrets::{
    Binding, Bindings, Bound, Sealed, SealedSecret, Secret, SecretName, SecretStore, Stored, Taken,
};
use sqlx::{Sqlite, Transaction};

use super::{SqliteStore, parse, timestamp};

#[async_trait]
impl SecretStore for SqliteStore {
    async fn secrets(&self, owner: &OwnerId) -> Result<Vec<Secret>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let names: Vec<SecretName> =
            sqlx::query("SELECT name FROM secrets WHERE owner = ? ORDER BY name")
                .bind(owner.as_str())
                .fetch_all(&mut *tx)
                .await
                .map_err(StoreError::backend)?
                .iter()
                .map(|row| parse(row, "name"))
                .collect::<Result<_, _>>()?;
        let mut secrets = Vec::with_capacity(names.len());
        for name in &names {
            if let Some(secret) = secret(&mut tx, owner, name).await? {
                secrets.push(secret);
            }
        }
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(secrets)
    }

    async fn bound_secrets(&self, owner: &OwnerId) -> Result<Vec<SealedSecret>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let rows = sqlx::query(
            "SELECT name, sealed FROM secrets WHERE owner = ? AND EXISTS \
             (SELECT 1 FROM secret_bindings b WHERE b.owner = secrets.owner \
             AND b.secret = secrets.name) ORDER BY name",
        )
        .bind(owner.as_str())
        .fetch_all(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        let mut bound = Vec::with_capacity(rows.len());
        for row in &rows {
            let name: SecretName = parse(row, "name")?;
            let sealed: Vec<u8> = sqlx::Row::try_get(row, "sealed").map_err(StoreError::backend)?;
            let Some(secret) = secret(&mut tx, owner, &name).await? else {
                continue;
            };
            bound.push(SealedSecret {
                name,
                sealed: Sealed::from_bytes(sealed),
                bindings: secret.bindings,
            });
        }
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(bound)
    }

    async fn secret(
        &self,
        owner: &OwnerId,
        name: &SecretName,
    ) -> Result<Option<Secret>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let secret = secret(&mut tx, owner, name).await?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(secret)
    }

    async fn save_secret(
        &self,
        owner: &OwnerId,
        name: &SecretName,
        sealed: &Sealed,
        bindings: &Bindings,
        at: Timestamp,
    ) -> Result<Stored, StoreError> {
        let mut tx = self.begin_tx().await?;
        if let Some(taken) = taken(&mut tx, owner, name, bindings).await? {
            return Ok(Stored::Taken(taken));
        }
        let existed = secret(&mut tx, owner, name).await?.is_some();
        sqlx::query(
            "INSERT INTO secrets (owner, name, sealed, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT (owner, name) DO UPDATE SET sealed = excluded.sealed, \
             updated_at = excluded.updated_at",
        )
        .bind(owner.as_str())
        .bind(name.as_str())
        .bind(sealed.as_bytes())
        .bind(at.as_microsecond())
        .bind(at.as_microsecond())
        .execute(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        bind(&mut tx, owner, name, bindings).await?;
        let saved = secret(&mut tx, owner, name).await?.ok_or_else(|| {
            StoreError::Corrupt(format!("secret {name} vanished as it was saved"))
        })?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(if existed {
            Stored::Replaced(saved)
        } else {
            Stored::New(saved)
        })
    }

    async fn bind_secret(
        &self,
        owner: &OwnerId,
        name: &SecretName,
        bindings: &Bindings,
        at: Timestamp,
    ) -> Result<Bound, StoreError> {
        let mut tx = self.begin_tx().await?;
        let updated = sqlx::query("UPDATE secrets SET updated_at = ? WHERE owner = ? AND name = ?")
            .bind(at.as_microsecond())
            .bind(owner.as_str())
            .bind(name.as_str())
            .execute(&mut *tx)
            .await
            .map_err(StoreError::backend)?;
        if updated.rows_affected() == 0 {
            return Ok(Bound::NotFound);
        }
        if let Some(taken) = taken(&mut tx, owner, name, bindings).await? {
            return Ok(Bound::Taken(taken));
        }
        bind(&mut tx, owner, name, bindings).await?;
        let bound = secret(&mut tx, owner, name).await?.ok_or_else(|| {
            StoreError::Corrupt(format!("secret {name} vanished as it was bound"))
        })?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(Bound::Bound(bound))
    }

    async fn remove_secret(
        &self,
        owner: &OwnerId,
        name: &SecretName,
    ) -> Result<Option<Secret>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let Some(removed) = secret(&mut tx, owner, name).await? else {
            return Ok(None);
        };
        sqlx::query("DELETE FROM secrets WHERE owner = ? AND name = ?")
            .bind(owner.as_str())
            .bind(name.as_str())
            .execute(&mut *tx)
            .await
            .map_err(StoreError::backend)?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(Some(removed))
    }
}

/// The owner's secret of this name, with its bindings.
async fn secret(
    tx: &mut Transaction<'_, Sqlite>,
    owner: &OwnerId,
    name: &SecretName,
) -> Result<Option<Secret>, StoreError> {
    let Some(row) =
        sqlx::query("SELECT created_at, updated_at FROM secrets WHERE owner = ? AND name = ?")
            .bind(owner.as_str())
            .bind(name.as_str())
            .fetch_optional(&mut **tx)
            .await
            .map_err(StoreError::backend)?
    else {
        return Ok(None);
    };
    let bindings: Vec<Binding> = sqlx::query(
        "SELECT consumer, variable FROM secret_bindings WHERE owner = ? AND secret = ? \
         ORDER BY consumer, variable",
    )
    .bind(owner.as_str())
    .bind(name.as_str())
    .fetch_all(&mut **tx)
    .await
    .map_err(StoreError::backend)?
    .iter()
    .map(|row| {
        Ok(Binding {
            consumer: parse(row, "consumer")?,
            variable: parse(row, "variable")?,
        })
    })
    .collect::<Result<_, StoreError>>()?;
    let bindings = Bindings::try_from(bindings)
        .map_err(|e| StoreError::Corrupt(format!("secret {name}'s bindings: {e}")))?;
    Ok(Some(Secret {
        name: name.clone(),
        bindings,
        created_at: timestamp(&row, "created_at")?,
        updated_at: timestamp(&row, "updated_at")?,
    }))
}

/// The first of `bindings` that another of the owner's secrets has.
async fn taken(
    tx: &mut Transaction<'_, Sqlite>,
    owner: &OwnerId,
    name: &SecretName,
    bindings: &Bindings,
) -> Result<Option<Taken>, StoreError> {
    for binding in bindings {
        let by: Option<String> = sqlx::query_scalar(
            "SELECT secret FROM secret_bindings \
             WHERE owner = ? AND consumer = ? AND variable = ? AND secret != ?",
        )
        .bind(owner.as_str())
        .bind(binding.consumer.to_string())
        .bind(binding.variable.as_str())
        .bind(name.as_str())
        .fetch_optional(&mut **tx)
        .await
        .map_err(StoreError::backend)?;
        if let Some(by) = by {
            let by = SecretName::try_from(by.as_str())
                .map_err(|_| StoreError::Corrupt(format!("secret_bindings.secret: {by:?}")))?;
            return Ok(Some(Taken {
                binding: binding.clone(),
                by,
            }));
        }
    }
    Ok(None)
}

/// Replaces the secret's bindings with `bindings`, which no other secret has.
async fn bind(
    tx: &mut Transaction<'_, Sqlite>,
    owner: &OwnerId,
    name: &SecretName,
    bindings: &Bindings,
) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM secret_bindings WHERE owner = ? AND secret = ?")
        .bind(owner.as_str())
        .bind(name.as_str())
        .execute(&mut **tx)
        .await
        .map_err(StoreError::backend)?;
    for binding in bindings {
        sqlx::query(
            "INSERT INTO secret_bindings (owner, secret, consumer, variable) VALUES (?, ?, ?, ?)",
        )
        .bind(owner.as_str())
        .bind(name.as_str())
        .bind(binding.consumer.to_string())
        .bind(binding.variable.as_str())
        .execute(&mut **tx)
        .await
        .map_err(StoreError::backend)?;
    }
    Ok(())
}

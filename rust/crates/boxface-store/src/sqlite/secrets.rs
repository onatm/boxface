//! `SecretStore` for `SqliteStore`, on the same database as the lifecycle.

use boxface_core::{OwnerId, StoreError, Timestamp, async_trait};
use boxface_secrets::{Scope, Sealed, SealedSecret, Secret, SecretStore, Stored, Variable};
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, Sqlite, Transaction};

use super::{SqliteStore, from_json, json, parse, timestamp};

#[async_trait]
impl SecretStore for SqliteStore {
    async fn secrets(&self, owner: &OwnerId) -> Result<Vec<Secret>, StoreError> {
        let rows = sqlx::query(
            "SELECT variable, scope, created_at, updated_at FROM secrets WHERE owner = ? \
             ORDER BY variable",
        )
        .bind(owner.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::backend)?;
        rows.iter().map(secret).collect()
    }

    async fn sealed_secrets(&self, owner: &OwnerId) -> Result<Vec<SealedSecret>, StoreError> {
        let rows = sqlx::query(
            "SELECT variable, sealed, scope FROM secrets WHERE owner = ? ORDER BY variable",
        )
        .bind(owner.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::backend)?;
        rows.iter()
            .map(|row| {
                let sealed: Vec<u8> = row.try_get("sealed").map_err(StoreError::backend)?;
                Ok(SealedSecret {
                    variable: parse(row, "variable")?,
                    sealed: Sealed::from_bytes(sealed),
                    scope: from_json(row, "scope")?,
                })
            })
            .collect()
    }

    async fn secret(
        &self,
        owner: &OwnerId,
        variable: &Variable,
    ) -> Result<Option<Secret>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let found = find(&mut tx, owner, variable).await?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(found)
    }

    async fn save_secret(
        &self,
        owner: &OwnerId,
        variable: &Variable,
        sealed: &Sealed,
        scope: &Scope,
        at: Timestamp,
    ) -> Result<Stored, StoreError> {
        let mut tx = self.begin_tx().await?;
        let existed = find(&mut tx, owner, variable).await?.is_some();
        sqlx::query(
            "INSERT INTO secrets (owner, variable, sealed, scope, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT (owner, variable) DO UPDATE SET sealed = excluded.sealed, \
             scope = excluded.scope, updated_at = excluded.updated_at",
        )
        .bind(owner.as_str())
        .bind(variable.as_str())
        .bind(sealed.as_bytes())
        .bind(json(scope)?)
        .bind(at.as_microsecond())
        .bind(at.as_microsecond())
        .execute(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        let saved = find(&mut tx, owner, variable).await?.ok_or_else(|| {
            StoreError::Corrupt(format!("secret {variable} vanished as it was saved"))
        })?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(if existed {
            Stored::Replaced(saved)
        } else {
            Stored::New(saved)
        })
    }

    async fn scope_secret(
        &self,
        owner: &OwnerId,
        variable: &Variable,
        scope: &Scope,
        at: Timestamp,
    ) -> Result<Option<Secret>, StoreError> {
        let mut tx = self.begin_tx().await?;
        sqlx::query(
            "UPDATE secrets SET scope = ?, updated_at = ? WHERE owner = ? AND variable = ?",
        )
        .bind(json(scope)?)
        .bind(at.as_microsecond())
        .bind(owner.as_str())
        .bind(variable.as_str())
        .execute(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        let scoped = find(&mut tx, owner, variable).await?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(scoped)
    }

    async fn remove_secret(
        &self,
        owner: &OwnerId,
        variable: &Variable,
    ) -> Result<Option<Secret>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let Some(removed) = find(&mut tx, owner, variable).await? else {
            return Ok(None);
        };
        sqlx::query("DELETE FROM secrets WHERE owner = ? AND variable = ?")
            .bind(owner.as_str())
            .bind(variable.as_str())
            .execute(&mut *tx)
            .await
            .map_err(StoreError::backend)?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(Some(removed))
    }
}

/// The owner's secret for this variable.
async fn find(
    tx: &mut Transaction<'_, Sqlite>,
    owner: &OwnerId,
    variable: &Variable,
) -> Result<Option<Secret>, StoreError> {
    sqlx::query(
        "SELECT variable, scope, created_at, updated_at FROM secrets \
         WHERE owner = ? AND variable = ?",
    )
    .bind(owner.as_str())
    .bind(variable.as_str())
    .fetch_optional(&mut **tx)
    .await
    .map_err(StoreError::backend)?
    .as_ref()
    .map(secret)
    .transpose()
}

fn secret(row: &SqliteRow) -> Result<Secret, StoreError> {
    Ok(Secret {
        variable: parse(row, "variable")?,
        scope: from_json(row, "scope")?,
        created_at: timestamp(row, "created_at")?,
        updated_at: timestamp(row, "updated_at")?,
    })
}

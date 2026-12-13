//! `CatalogStore` for `SqliteStore`, on the same database as the lifecycle.

use boxface_catalog::{
    Added, CatalogStore, Image, ImageAlias, ImageDigest, NamedTemplate, Pointed, Removal, Template,
    TemplateName,
};
use boxface_core::{EnvironmentName, ImageId, OwnerId, StoreError, Timestamp, async_trait};
use sqlx::sqlite::SqliteRow;
use sqlx::{Sqlite, Transaction};

use super::{SqliteStore, corrupt, get, parse, timestamp};

#[async_trait]
impl CatalogStore for SqliteStore {
    async fn images(&self) -> Result<Vec<Image>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let rows = sqlx::query(
            "SELECT id, digest, created_at FROM images WHERE removed_at IS NULL \
             ORDER BY created_at, id",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        let mut images = Vec::with_capacity(rows.len());
        for row in rows {
            images.push(image(&mut tx, &row).await?);
        }
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(images)
    }

    async fn image(&self, id: ImageId) -> Result<Option<Image>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let row = sqlx::query(
            "SELECT id, digest, created_at FROM images WHERE id = ? AND removed_at IS NULL",
        )
        .bind(id.to_string())
        .fetch_optional(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        let found = match row {
            Some(row) => Some(image(&mut tx, &row).await?),
            None => None,
        };
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(found)
    }

    async fn add_image(
        &self,
        id: ImageId,
        digest: &ImageDigest,
        at: Timestamp,
    ) -> Result<Added, StoreError> {
        let mut tx = self.begin_tx().await?;
        let existing = sqlx::query(
            "SELECT id, digest, created_at FROM images WHERE digest = ? AND removed_at IS NULL",
        )
        .bind(digest.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        let added = match existing {
            Some(row) => Added::Existing(image(&mut tx, &row).await?),
            None => {
                // What is kept, to the microsecond.
                let micros = at.as_microsecond();
                sqlx::query("INSERT INTO images (id, digest, created_at) VALUES (?, ?, ?)")
                    .bind(id.to_string())
                    .bind(digest.as_str())
                    .bind(micros)
                    .execute(&mut *tx)
                    .await
                    .map_err(StoreError::backend)?;
                Added::New(Image {
                    id,
                    digest: digest.clone(),
                    created_at: Timestamp::from_microsecond(micros)
                        .map_err(|_| corrupt("created_at", &micros.to_string()))?,
                    aliases: Vec::new(),
                })
            }
        };
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(added)
    }

    async fn remove_image(&self, id: ImageId, at: Timestamp) -> Result<Removal, StoreError> {
        let mut tx = self.begin_tx().await?;
        let removed: Option<Option<i64>> =
            sqlx::query_scalar("SELECT removed_at FROM images WHERE id = ?")
                .bind(id.to_string())
                .fetch_optional(&mut *tx)
                .await
                .map_err(StoreError::backend)?;
        let removal = match removed {
            None => Removal::NotFound,
            Some(Some(_)) => Removal::Removed,
            Some(None) => {
                let aliases = aliases(&mut tx, id).await?;
                let environments = sqlx::query(
                    "SELECT name FROM environments WHERE image = ? \
                     AND observed_state <> 'deleted' ORDER BY name",
                )
                .bind(id.to_string())
                .fetch_all(&mut *tx)
                .await
                .map_err(StoreError::backend)?
                .iter()
                .map(|row| {
                    let name: String = get(row, "name")?;
                    EnvironmentName::try_from(name.as_str()).map_err(|_| corrupt("name", &name))
                })
                .collect::<Result<Vec<_>, _>>()?;
                if aliases.is_empty() && environments.is_empty() {
                    sqlx::query("UPDATE images SET removed_at = ? WHERE id = ?")
                        .bind(at.as_microsecond())
                        .bind(id.to_string())
                        .execute(&mut *tx)
                        .await
                        .map_err(StoreError::backend)?;
                    Removal::Removed
                } else {
                    Removal::InUse {
                        aliases,
                        environments,
                    }
                }
            }
        };
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(removal)
    }

    async fn point_alias(
        &self,
        alias: &ImageAlias,
        image: ImageId,
        at: Timestamp,
    ) -> Result<Pointed, StoreError> {
        let mut tx = self.begin_tx().await?;
        let pointed = sqlx::query(
            "INSERT INTO image_aliases (name, image, updated_at) \
             SELECT ?, id, ? FROM images WHERE id = ? AND removed_at IS NULL \
             ON CONFLICT (name) DO UPDATE SET image = excluded.image, \
             updated_at = excluded.updated_at",
        )
        .bind(alias.as_str())
        .bind(at.as_microsecond())
        .bind(image.to_string())
        .execute(&mut *tx)
        .await
        .map_err(StoreError::backend)?
        .rows_affected();
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(match pointed {
            0 => Pointed::NoSuchImage,
            _ => Pointed::Pointed,
        })
    }

    async fn remove_alias(&self, alias: &ImageAlias) -> Result<Option<ImageId>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let image: Option<String> =
            sqlx::query_scalar("DELETE FROM image_aliases WHERE name = ? RETURNING image")
                .bind(alias.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(StoreError::backend)?;
        tx.commit().await.map_err(StoreError::backend)?;
        image
            .map(|text| text.parse().map_err(|_| corrupt("image", &text)))
            .transpose()
    }

    async fn alias(&self, alias: &ImageAlias) -> Result<Option<ImageId>, StoreError> {
        let image: Option<String> =
            sqlx::query_scalar("SELECT image FROM image_aliases WHERE name = ?")
                .bind(alias.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(StoreError::backend)?;
        image
            .map(|text| text.parse().map_err(|_| corrupt("image", &text)))
            .transpose()
    }

    async fn templates(&self, owner: &OwnerId) -> Result<Vec<NamedTemplate>, StoreError> {
        sqlx::query(
            "SELECT name, image, vcpus, memory_mib, disk_gib FROM templates \
             WHERE owner = ? ORDER BY name",
        )
        .bind(owner.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::backend)?
        .iter()
        .map(|row| {
            Ok(NamedTemplate {
                name: parse(row, "name")?,
                template: template(row)?,
            })
        })
        .collect()
    }

    async fn template(
        &self,
        owner: &OwnerId,
        name: &TemplateName,
    ) -> Result<Option<Template>, StoreError> {
        sqlx::query(
            "SELECT image, vcpus, memory_mib, disk_gib FROM templates \
             WHERE owner = ? AND name = ?",
        )
        .bind(owner.as_str())
        .bind(name.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(StoreError::backend)?
        .as_ref()
        .map(template)
        .transpose()
    }

    async fn save_template(
        &self,
        owner: &OwnerId,
        named: &NamedTemplate,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        let template = &named.template;
        sqlx::query(
            "INSERT INTO templates (owner, name, image, vcpus, memory_mib, disk_gib, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (owner, name) DO UPDATE SET image = excluded.image, \
             vcpus = excluded.vcpus, memory_mib = excluded.memory_mib, \
             disk_gib = excluded.disk_gib, updated_at = excluded.updated_at",
        )
        .bind(owner.as_str())
        .bind(named.name.as_str())
        .bind(template.image.as_ref().map(ToString::to_string))
        .bind(template.vcpus.map(|n| i64::from(n.get())))
        .bind(template.memory_mib.map(|n| i64::from(n.get())))
        .bind(template.disk_gib.map(|n| i64::from(n.get())))
        .bind(at.as_microsecond())
        .execute(&self.pool)
        .await
        .map_err(StoreError::backend)?;
        Ok(())
    }

    async fn remove_template(
        &self,
        owner: &OwnerId,
        name: &TemplateName,
    ) -> Result<Option<Template>, StoreError> {
        sqlx::query(
            "DELETE FROM templates WHERE owner = ? AND name = ? \
             RETURNING image, vcpus, memory_mib, disk_gib",
        )
        .bind(owner.as_str())
        .bind(name.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(StoreError::backend)?
        .as_ref()
        .map(template)
        .transpose()
    }
}

/// The image in `row`, with its aliases.
async fn image(tx: &mut Transaction<'_, Sqlite>, row: &SqliteRow) -> Result<Image, StoreError> {
    let id: ImageId = parse(row, "id")?;
    Ok(Image {
        id,
        digest: parse(row, "digest")?,
        created_at: timestamp(row, "created_at")?,
        aliases: aliases(tx, id).await?,
    })
}

async fn aliases(
    tx: &mut Transaction<'_, Sqlite>,
    image: ImageId,
) -> Result<Vec<ImageAlias>, StoreError> {
    sqlx::query("SELECT name FROM image_aliases WHERE image = ? ORDER BY name")
        .bind(image.to_string())
        .fetch_all(&mut **tx)
        .await
        .map_err(StoreError::backend)?
        .iter()
        .map(|row| parse(row, "name"))
        .collect()
}

fn template(row: &SqliteRow) -> Result<Template, StoreError> {
    let image: Option<String> = get(row, "image")?;
    Ok(Template {
        image: image
            .map(|text| text.parse().map_err(|_| corrupt("image", &text)))
            .transpose()?,
        vcpus: optional_amount(row, "vcpus")?,
        memory_mib: optional_amount(row, "memory_mib")?,
        disk_gib: optional_amount(row, "disk_gib")?,
    })
}

fn optional_amount<T: TryFrom<u32>>(
    row: &SqliteRow,
    column: &str,
) -> Result<Option<T>, StoreError> {
    let n: Option<i64> = get(row, column)?;
    n.map(|n| {
        u32::try_from(n)
            .ok()
            .and_then(|n| T::try_from(n).ok())
            .ok_or_else(|| corrupt(column, &n.to_string()))
    })
    .transpose()
}

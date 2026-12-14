//! `CatalogStore` for `SqliteStore`, on the same database as the lifecycle.

use std::collections::BTreeSet;
use std::num::NonZeroU32;

use boxface_catalog::{
    Added, BuildInputs, CatalogStore, Dotfiles, Drive, DriveState, Flake, Image, ImageAlias,
    NamedTemplate, PendingBuild, Pointed, Profile, ProfileChoice, ProfileName, ProfileRemoval,
    ProfileSpec, Removal, Revision, RevisionNumber, Saved, Template, TemplateName,
};
use boxface_core::{
    EnvironmentName, ImageId, OwnerId, ProfileDriveId, StoreError, Timestamp, async_trait,
};
use sqlx::sqlite::SqliteRow;
use sqlx::{Sqlite, Transaction};

use super::{SqliteStore, corrupt, from_json, get, json, parse, parse_owner, timestamp};

/// Revisions, with their drives' columns: literal SQL, which sqlx asks for.
macro_rules! revisions {
    () => {
        "SELECT r.number, r.spec, r.created_at, d.id AS drive, d.state, d.report, \
         d.updated_at FROM profile_revisions r JOIN profile_drives d ON d.id = r.drive"
    };
}

/// An owner's profiles, each with its latest revision, its name and when it was made.
macro_rules! latest {
    () => {
        "SELECT p.name, p.created_at AS made_at, r.number, r.spec, r.created_at, \
         d.id AS drive, d.state, d.report, d.updated_at FROM profiles p \
         JOIN profile_revisions r ON r.owner = p.owner AND r.profile = p.name \
         JOIN profile_drives d ON d.id = r.drive \
         WHERE r.number = (SELECT max(number) FROM profile_revisions \
         WHERE owner = p.owner AND profile = p.name) AND p.owner = ?"
    };
}

#[async_trait]
impl CatalogStore for SqliteStore {
    async fn images(&self) -> Result<Vec<Image>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let rows = sqlx::query(
            "SELECT id, created_at FROM images WHERE removed_at IS NULL \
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

    async fn image(&self, id: &ImageId) -> Result<Option<Image>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let row =
            sqlx::query("SELECT id, created_at FROM images WHERE id = ? AND removed_at IS NULL")
                .bind(id.as_str())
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

    async fn add_image(&self, id: &ImageId, at: Timestamp) -> Result<Added, StoreError> {
        let mut tx = self.begin_tx().await?;
        let removed: Option<Option<i64>> =
            sqlx::query_scalar("SELECT removed_at FROM images WHERE id = ?")
                .bind(id.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(StoreError::backend)?;
        // What is kept, to the microsecond.
        let micros = at.as_microsecond();
        let query = match removed {
            Some(None) => None,
            Some(Some(_)) => {
                Some("UPDATE images SET created_at = ?, removed_at = NULL WHERE id = ?")
            }
            None => Some("INSERT INTO images (created_at, id) VALUES (?, ?)"),
        };
        if let Some(query) = query {
            sqlx::query(query)
                .bind(micros)
                .bind(id.as_str())
                .execute(&mut *tx)
                .await
                .map_err(StoreError::backend)?;
        }
        let row = sqlx::query("SELECT id, created_at FROM images WHERE id = ?")
            .bind(id.as_str())
            .fetch_one(&mut *tx)
            .await
            .map_err(StoreError::backend)?;
        let image = image(&mut tx, &row).await?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(match query {
            Some(_) => Added::New(image),
            None => Added::Existing(image),
        })
    }

    async fn remove_image(&self, id: &ImageId, at: Timestamp) -> Result<Removal, StoreError> {
        let mut tx = self.begin_tx().await?;
        let removed: Option<Option<i64>> =
            sqlx::query_scalar("SELECT removed_at FROM images WHERE id = ?")
                .bind(id.as_str())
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
                .bind(id.as_str())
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
                        .bind(id.as_str())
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
        image: &ImageId,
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
        .bind(image.as_str())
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
            "SELECT name, image, vcpus, memory_mib, disk_gib, profile FROM templates \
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
            "SELECT image, vcpus, memory_mib, disk_gib, profile FROM templates \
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
            "INSERT INTO templates (owner, name, image, vcpus, memory_mib, disk_gib, profile, \
             updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (owner, name) DO UPDATE SET image = excluded.image, \
             vcpus = excluded.vcpus, memory_mib = excluded.memory_mib, \
             disk_gib = excluded.disk_gib, profile = excluded.profile, \
             updated_at = excluded.updated_at",
        )
        .bind(owner.as_str())
        .bind(named.name.as_str())
        .bind(template.image.as_ref().map(ToString::to_string))
        .bind(template.vcpus.map(|n| i64::from(n.get())))
        .bind(template.memory_mib.map(|n| i64::from(n.get())))
        .bind(template.disk_gib.map(|n| i64::from(n.get())))
        .bind(template.profile.as_ref().map(|choice| match choice {
            ProfileChoice::Named(name) => name.as_str(),
            ProfileChoice::Without => "",
        }))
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
             RETURNING image, vcpus, memory_mib, disk_gib, profile",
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

    async fn profiles(&self, owner: &OwnerId) -> Result<Vec<Profile>, StoreError> {
        sqlx::query(concat!(latest!(), " ORDER BY p.name"))
            .bind(owner.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(StoreError::backend)?
            .iter()
            .map(profile)
            .collect()
    }

    async fn profile(
        &self,
        owner: &OwnerId,
        name: &ProfileName,
    ) -> Result<Option<Profile>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let found = latest(&mut tx, owner, name).await?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(found)
    }

    async fn revisions(
        &self,
        owner: &OwnerId,
        name: &ProfileName,
    ) -> Result<Option<Vec<Revision>>, StoreError> {
        let mut tx = self.begin_tx().await?;
        if !profile_exists(&mut tx, owner, name).await? {
            return Ok(None);
        }
        let revisions = sqlx::query(concat!(
            revisions!(),
            " WHERE r.owner = ? AND r.profile = ? ORDER BY r.number DESC"
        ))
        .bind(owner.as_str())
        .bind(name.as_str())
        .fetch_all(&mut *tx)
        .await
        .map_err(StoreError::backend)?
        .iter()
        .map(revision)
        .collect::<Result<Vec<_>, _>>()?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(Some(revisions))
    }

    async fn save_profile(
        &self,
        owner: &OwnerId,
        name: &ProfileName,
        spec: &ProfileSpec,
        inputs: &BuildInputs,
        at: Timestamp,
    ) -> Result<Saved, StoreError> {
        let drive = inputs.drive();
        let at_micros = at.as_microsecond();
        let mut tx = self.begin_tx().await?;
        sqlx::query(
            "INSERT INTO profiles (owner, name, created_at) VALUES (?, ?, ?) \
             ON CONFLICT (owner, name) DO NOTHING",
        )
        .bind(owner.as_str())
        .bind(name.as_str())
        .bind(at_micros)
        .execute(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        // A drive that failed or was pruned is built again; one pending, building or ready is
        // as it is. Either way it was saved now, which a prune's grace counts.
        sqlx::query(
            "INSERT INTO profile_drives (id, owner, flake_nix, flake_lock, user_nix, \
             dotfiles_repository, dotfiles_reference, state, report, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, 'pending', NULL, ?) \
             ON CONFLICT (id) DO UPDATE SET \
             state = CASE WHEN state IN ('failed', 'pruned') THEN 'pending' ELSE state END, \
             report = CASE WHEN state IN ('failed', 'pruned') THEN NULL ELSE report END, \
             updated_at = excluded.updated_at",
        )
        .bind(drive.as_str())
        .bind(inputs.owner.as_str())
        .bind(&inputs.flake.nix)
        .bind(&inputs.flake.lock)
        .bind(inputs.flake.user.as_deref())
        .bind(inputs.dotfiles.as_ref().map(|d| d.repository.as_str()))
        .bind(
            inputs
                .dotfiles
                .as_ref()
                .and_then(|d| d.reference.as_ref())
                .map(|r| r.as_str()),
        )
        .bind(at_micros)
        .execute(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        let last: Option<(i64, String)> = sqlx::query_as(
            "SELECT number, drive FROM profile_revisions WHERE owner = ? AND profile = ? \
             ORDER BY number DESC LIMIT 1",
        )
        .bind(owner.as_str())
        .bind(name.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        let unchanged = last
            .as_ref()
            .is_some_and(|(_, last)| last == drive.as_str());
        if !unchanged {
            let number = last.map_or(1, |(number, _)| number + 1);
            sqlx::query(
                "INSERT INTO profile_revisions (owner, profile, number, spec, drive, created_at) \
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(owner.as_str())
            .bind(name.as_str())
            .bind(number)
            .bind(json(spec)?)
            .bind(drive.as_str())
            .bind(at_micros)
            .execute(&mut *tx)
            .await
            .map_err(StoreError::backend)?;
        }
        let saved = latest(&mut tx, owner, name).await?.ok_or_else(|| {
            StoreError::Corrupt(format!("profile {name} vanished as it was saved"))
        })?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(if unchanged {
            Saved::Unchanged(saved)
        } else {
            Saved::New(saved)
        })
    }

    async fn remove_profile(
        &self,
        owner: &OwnerId,
        name: &ProfileName,
    ) -> Result<ProfileRemoval, StoreError> {
        let mut tx = self.begin_tx().await?;
        if !profile_exists(&mut tx, owner, name).await? {
            return Ok(ProfileRemoval::NotFound);
        }
        let templates =
            sqlx::query("SELECT name FROM templates WHERE owner = ? AND profile = ? ORDER BY name")
                .bind(owner.as_str())
                .bind(name.as_str())
                .fetch_all(&mut *tx)
                .await
                .map_err(StoreError::backend)?
                .iter()
                .map(|row| parse(row, "name"))
                .collect::<Result<Vec<TemplateName>, _>>()?;
        if !templates.is_empty() {
            return Ok(ProfileRemoval::InUse { templates });
        }
        sqlx::query("DELETE FROM profiles WHERE owner = ? AND name = ?")
            .bind(owner.as_str())
            .bind(name.as_str())
            .execute(&mut *tx)
            .await
            .map_err(StoreError::backend)?;
        // Drives no revision builds now, and that have no file on the worker, are forgotten;
        // a building or ready one stays until a prune removes it.
        sqlx::query(
            "DELETE FROM profile_drives \
             WHERE state IN ('pending', 'waiting', 'failed', 'pruned') \
             AND id NOT IN (SELECT drive FROM profile_revisions)",
        )
        .execute(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(ProfileRemoval::Removed)
    }

    async fn building(&self) -> Result<Vec<ProfileDriveId>, StoreError> {
        sqlx::query(
            "SELECT id FROM profile_drives WHERE state = 'building' ORDER BY updated_at, id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::backend)?
        .iter()
        .map(|row| parse(row, "id"))
        .collect()
    }

    async fn next_pending(&self) -> Result<Option<PendingBuild>, StoreError> {
        sqlx::query(
            "SELECT d.id, d.owner, d.flake_nix, d.flake_lock, d.user_nix, \
             d.dotfiles_repository, d.dotfiles_reference, d.state, d.report \
             FROM profile_drives d WHERE d.state IN ('pending', 'waiting') \
             AND EXISTS (SELECT 1 FROM profile_revisions r WHERE r.drive = d.id) \
             ORDER BY d.updated_at, d.id LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(StoreError::backend)?
        .as_ref()
        .map(pending)
        .transpose()
    }

    async fn set_drive_state(
        &self,
        drive: &ProfileDriveId,
        state: &DriveState,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        let (name, report) = state_columns(state)?;
        sqlx::query("UPDATE profile_drives SET state = ?, report = ?, updated_at = ? WHERE id = ?")
            .bind(name)
            .bind(report)
            .bind(at.as_microsecond())
            .bind(drive.as_str())
            .execute(&self.pool)
            .await
            .map_err(StoreError::backend)?;
        Ok(())
    }

    async fn kept_drives(&self, since: Timestamp) -> Result<BTreeSet<ProfileDriveId>, StoreError> {
        sqlx::query(
            "SELECT r.drive AS id FROM profile_revisions r \
             JOIN profile_drives d ON d.id = r.drive WHERE d.state = 'ready' \
             AND r.number = (SELECT max(r2.number) FROM profile_revisions r2 \
             JOIN profile_drives d2 ON d2.id = r2.drive \
             WHERE r2.owner = r.owner AND r2.profile = r.profile AND d2.state = 'ready') \
             UNION SELECT profile FROM environments \
             WHERE profile IS NOT NULL AND observed_state <> 'deleted' \
             UNION SELECT id FROM profile_drives \
             WHERE state IN ('pending', 'waiting', 'building') OR updated_at > ?",
        )
        .bind(since.as_microsecond())
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::backend)?
        .iter()
        .map(|row| parse(row, "id"))
        .collect()
    }

    async fn drive_pruned(&self, drive: &ProfileDriveId, at: Timestamp) -> Result<(), StoreError> {
        let mut tx = self.begin_tx().await?;
        sqlx::query(
            "UPDATE profile_drives SET state = 'pruned', report = NULL, updated_at = ? \
             WHERE id = ? AND EXISTS (SELECT 1 FROM profile_revisions WHERE drive = id)",
        )
        .bind(at.as_microsecond())
        .bind(drive.as_str())
        .execute(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        sqlx::query(
            "DELETE FROM profile_drives WHERE id = ? \
             AND NOT EXISTS (SELECT 1 FROM profile_revisions WHERE drive = id)",
        )
        .bind(drive.as_str())
        .execute(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(())
    }
}

/// The image in `row`, with its aliases.
async fn image(tx: &mut Transaction<'_, Sqlite>, row: &SqliteRow) -> Result<Image, StoreError> {
    let id: ImageId = parse(row, "id")?;
    let aliases = aliases(tx, &id).await?;
    Ok(Image {
        id,
        created_at: timestamp(row, "created_at")?,
        aliases,
    })
}

async fn aliases(
    tx: &mut Transaction<'_, Sqlite>,
    image: &ImageId,
) -> Result<Vec<ImageAlias>, StoreError> {
    sqlx::query("SELECT name FROM image_aliases WHERE image = ? ORDER BY name")
        .bind(image.as_str())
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
        profile: {
            let profile: Option<String> = get(row, "profile")?;
            profile
                .map(|text| match text.as_str() {
                    "" => Ok(ProfileChoice::Without),
                    name => name
                        .parse()
                        .map(ProfileChoice::Named)
                        .map_err(|_| corrupt("profile", name)),
                })
                .transpose()?
        },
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

async fn profile_exists(
    tx: &mut Transaction<'_, Sqlite>,
    owner: &OwnerId,
    name: &ProfileName,
) -> Result<bool, StoreError> {
    let found: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM profiles WHERE owner = ? AND name = ?")
            .bind(owner.as_str())
            .bind(name.as_str())
            .fetch_optional(&mut **tx)
            .await
            .map_err(StoreError::backend)?;
    Ok(found.is_some())
}

async fn latest(
    tx: &mut Transaction<'_, Sqlite>,
    owner: &OwnerId,
    name: &ProfileName,
) -> Result<Option<Profile>, StoreError> {
    sqlx::query(concat!(latest!(), " AND p.name = ?"))
        .bind(owner.as_str())
        .bind(name.as_str())
        .fetch_optional(&mut **tx)
        .await
        .map_err(StoreError::backend)?
        .as_ref()
        .map(profile)
        .transpose()
}

/// A profile and its latest revision, from a row of `latest!`.
fn profile(row: &SqliteRow) -> Result<Profile, StoreError> {
    Ok(Profile {
        name: parse(row, "name")?,
        created_at: timestamp(row, "made_at")?,
        latest: revision(row)?,
    })
}

fn revision(row: &SqliteRow) -> Result<Revision, StoreError> {
    let number: i64 = get(row, "number")?;
    let number = u32::try_from(number)
        .ok()
        .and_then(NonZeroU32::new)
        .map(RevisionNumber::new)
        .ok_or_else(|| corrupt("number", &number.to_string()))?;
    Ok(Revision {
        number,
        spec: from_json(row, "spec")?,
        drive: Drive {
            id: parse(row, "drive")?,
            state: drive_state(row)?,
            updated_at: timestamp(row, "updated_at")?,
        },
        created_at: timestamp(row, "created_at")?,
    })
}

fn drive_state(row: &SqliteRow) -> Result<DriveState, StoreError> {
    let state: String = get(row, "state")?;
    Ok(match state.as_str() {
        "pending" => DriveState::Pending,
        "waiting" => DriveState::Waiting(from_json(row, "report")?),
        "building" => DriveState::Building,
        "ready" => DriveState::Ready(from_json(row, "report")?),
        "failed" => DriveState::Failed(from_json(row, "report")?),
        "pruned" => DriveState::Pruned,
        other => return Err(corrupt("state", other)),
    })
}

/// A drive state's name, and its report as JSON.
fn state_columns(state: &DriveState) -> Result<(&'static str, Option<String>), StoreError> {
    Ok(match state {
        DriveState::Pending => ("pending", None),
        DriveState::Waiting(reason) => ("waiting", Some(json(reason)?)),
        DriveState::Building => ("building", None),
        DriveState::Ready(report) => ("ready", Some(json(report)?)),
        DriveState::Failed(failure) => ("failed", Some(json(failure)?)),
        DriveState::Pruned => ("pruned", None),
    })
}

fn pending(row: &SqliteRow) -> Result<PendingBuild, StoreError> {
    let repository: Option<String> = get(row, "dotfiles_repository")?;
    let reference: Option<String> = get(row, "dotfiles_reference")?;
    let dotfiles = repository
        .map(|repository| {
            Ok::<_, StoreError>(Dotfiles {
                repository: repository
                    .parse()
                    .map_err(|_| corrupt("dotfiles_repository", &repository))?,
                reference: reference
                    .map(|r| r.parse().map_err(|_| corrupt("dotfiles_reference", &r)))
                    .transpose()?,
            })
        })
        .transpose()?;
    Ok(PendingBuild {
        drive: parse(row, "id")?,
        inputs: BuildInputs {
            owner: parse_owner(row, "owner")?,
            flake: Flake {
                nix: get(row, "flake_nix")?,
                lock: get(row, "flake_lock")?,
                user: get(row, "user_nix")?,
            },
            dotfiles,
        },
        refused: match drive_state(row)? {
            DriveState::Waiting(reason) => Some(reason),
            _ => None,
        },
    })
}

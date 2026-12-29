//! `SqliteStore`: one file and one connection, for Boxface on its own.

use std::path::Path;
use std::str::FromStr;

use boxface_core::{
    AuditAction, AuditEvent, DataDisk, DesiredState, DiskDisposal, Effects, Environment,
    EnvironmentId, Failure, IdempotencyKey, LifecycleStore, ObservedState, Operation, OperationId,
    OperationKind, OperationState, OwnerId, Refusal, RequestHash, Resources, Retention, Step,
    StopCause, StoreError, Submission, SubmitError, Submitted, Timestamp, Usage, async_trait,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

mod catalog;
mod secrets;

static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("migrations/sqlite");

/// The store in a SQLite database, through one connection, so that each method's transaction
/// runs alone. For Boxface on its own, with no database server to run.
#[derive(Clone, Debug)]
pub struct SqliteStore {
    pool: SqlitePool,
}

impl SqliteStore {
    /// Opens the database at `path`, creating it if it isn't there, and brings its tables up to
    /// date.
    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true);
        Self::connect(options).await
    }

    /// A database in memory, gone when the store is dropped: for tests.
    pub async fn memory() -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")
            .map_err(StoreError::backend)?
            .foreign_keys(true);
        Self::connect(options).await
    }

    async fn connect(options: SqliteConnectOptions) -> Result<Self, StoreError> {
        // One connection: a transaction never waits on another, and an in-memory database
        // lives as long as it does.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .min_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await
            .map_err(StoreError::backend)?;
        MIGRATIONS.run(&pool).await.map_err(StoreError::backend)?;
        Ok(Self { pool })
    }

    async fn begin_tx(&self) -> Result<Transaction<'_, Sqlite>, StoreError> {
        self.pool.begin().await.map_err(StoreError::backend)
    }
}

// Query parts, as macros so that each query is one literal.
macro_rules! environment_select {
    () => {
        "SELECT e.id, e.owner, e.name, e.image, e.profile, e.vcpus, \
     e.memory_mib, e.desired, e.observed, e.created_at, e.updated_at, d.id AS disk, \
     d.size_gib, d.retention FROM environments e JOIN disks d ON d.environment = e.id"
    };
}

macro_rules! operation_select {
    () => {
        "SELECT id, owner, target, params, idempotency_key, request_hash, state, \
         created_at, updated_at FROM operations"
    };
}

macro_rules! unfinished {
    () => {
        "state_name IN ('queued', 'running')"
    };
}

#[async_trait]
impl LifecycleStore for SqliteStore {
    async fn submit(&self, submission: Submission) -> Result<Submitted, SubmitError> {
        let mut tx = self.begin_tx().await?;
        // A refusal returns here, and dropping the transaction rolls it back.
        let submitted = submit(&mut tx, submission).await?;
        match submitted {
            Submitted::New(_) => tx.commit().await,
            Submitted::Existing(_) => tx.rollback().await,
        }
        .map_err(StoreError::backend)?;
        Ok(submitted)
    }

    async fn find_environment(&self, id: EnvironmentId) -> Result<Option<Environment>, StoreError> {
        sqlx::query(concat!(environment_select!(), " WHERE e.id = ?"))
            .bind(id.to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(StoreError::backend)?
            .as_ref()
            .map(read_environment)
            .transpose()
    }

    async fn environment(
        &self,
        owner: &OwnerId,
        id: EnvironmentId,
    ) -> Result<Option<Environment>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let environment = environment(&mut tx, owner, id).await?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(environment)
    }

    async fn environments(&self, owner: &OwnerId) -> Result<Vec<Environment>, StoreError> {
        sqlx::query(concat!(
            environment_select!(),
            " WHERE e.owner = ? AND e.observed_state <> 'deleted' \
             ORDER BY e.created_at, e.id"
        ))
        .bind(owner.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::backend)?
        .iter()
        .map(read_environment)
        .collect()
    }

    async fn retained(&self, owner: &OwnerId) -> Result<Vec<Environment>, StoreError> {
        sqlx::query(concat!(
            environment_select!(),
            " WHERE e.owner = ? AND e.observed_state = 'deleted' AND d.retention = 'retained' \
             ORDER BY e.created_at, e.id"
        ))
        .bind(owner.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::backend)?
        .iter()
        .map(read_environment)
        .collect()
    }

    async fn usage(&self) -> Result<Usage, StoreError> {
        let mut tx = self.begin_tx().await?;
        let usage = usage(&mut tx).await?;
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(usage)
    }

    async fn operation(
        &self,
        owner: &OwnerId,
        id: OperationId,
    ) -> Result<Option<Operation>, StoreError> {
        sqlx::query(concat!(operation_select!(), " WHERE owner = ? AND id = ?"))
            .bind(owner.as_str())
            .bind(id.to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(StoreError::backend)?
            .as_ref()
            .map(read_operation)
            .transpose()
    }

    async fn unfinished(&self) -> Result<Vec<Operation>, StoreError> {
        sqlx::query(concat!(
            operation_select!(),
            " WHERE ",
            unfinished!(),
            " ORDER BY seq"
        ))
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::backend)?
        .iter()
        .map(read_operation)
        .collect()
    }

    async fn begin(&self, id: OperationId, at: Timestamp) -> Result<(), StoreError> {
        let mut tx = self.begin_tx().await?;
        let (target, kind) = target_and_kind(&mut tx, id, Needs::Unfinished).await?;
        sqlx::query(
            "UPDATE operations SET state_name = 'running', state = ?, updated_at = ? WHERE id = ?",
        )
        .bind(json(&OperationState::Running)?)
        .bind(at.as_microsecond())
        .bind(id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        set_observed(&mut tx, target, &kind.during(), at).await?;
        tx.commit().await.map_err(StoreError::backend)
    }

    async fn steps_done(&self, id: OperationId) -> Result<Vec<Step>, StoreError> {
        sqlx::query("SELECT step FROM operation_steps WHERE operation = ? ORDER BY rowid")
            .bind(id.to_string())
            .fetch_all(&self.pool)
            .await
            .map_err(StoreError::backend)?
            .iter()
            .map(|row| {
                let name: String = get(row, "step")?;
                Step::from_name(&name).ok_or_else(|| corrupt("step", &name))
            })
            .collect()
    }

    async fn complete_step(
        &self,
        id: OperationId,
        step: Step,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO operation_steps (operation, step, completed_at) VALUES (?, ?, ?) \
             ON CONFLICT (operation, step) DO NOTHING",
        )
        .bind(id.to_string())
        .bind(step.name())
        .bind(at.as_microsecond())
        .execute(&self.pool)
        .await
        .map_err(StoreError::backend)?;
        Ok(())
    }

    async fn finish(
        &self,
        id: OperationId,
        outcome: Result<(), Failure>,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        let mut tx = self.begin_tx().await?;
        let (target, kind) = target_and_kind(&mut tx, id, Needs::Running).await?;
        let effects = Effects::of(&kind, &outcome);
        sqlx::query("UPDATE operations SET state_name = ?, state = ?, updated_at = ? WHERE id = ?")
            .bind(name(&effects.operation)?)
            .bind(json(&effects.operation)?)
            .bind(at.as_microsecond())
            .bind(id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(StoreError::backend)?;
        set_observed(&mut tx, target, &effects.observed, at).await?;
        if let Some(change) = effects.desired {
            sqlx::query("UPDATE environments SET desired = ? WHERE id = ? AND desired = ?")
                .bind(name(&change.to)?)
                .bind(target.to_string())
                .bind(name(&change.from)?)
                .execute(&mut *tx)
                .await
                .map_err(StoreError::backend)?;
        }
        if let Some(retention) = effects.retention {
            sqlx::query("UPDATE disks SET retention = ? WHERE environment = ?")
                .bind(name(&retention)?)
                .bind(target.to_string())
                .execute(&mut *tx)
                .await
                .map_err(StoreError::backend)?;
        }
        tx.commit().await.map_err(StoreError::backend)
    }

    async fn running_idle(&self) -> Result<Vec<Environment>, StoreError> {
        sqlx::query(concat!(
            environment_select!(),
            " WHERE e.observed_state = 'running' AND NOT EXISTS \
             (SELECT 1 FROM operations o WHERE o.target = e.id AND o.",
            unfinished!(),
            ") \
             ORDER BY e.created_at, e.id"
        ))
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::backend)?
        .iter()
        .map(read_environment)
        .collect()
    }

    async fn stop_lost(
        &self,
        id: EnvironmentId,
        cause: StopCause,
        at: Timestamp,
    ) -> Result<Option<Environment>, StoreError> {
        let mut tx = self.begin_tx().await?;
        let observed = ObservedState::Stopped { cause: Some(cause) };
        let done = sqlx::query(concat!(
            "UPDATE environments SET observed_state = 'stopped', observed = ?, \
             desired = 'stopped', updated_at = ? \
             WHERE id = ? AND observed_state = 'running' AND NOT EXISTS \
             (SELECT 1 FROM operations o WHERE o.target = environments.id AND o.",
            unfinished!(),
            ")"
        ))
        .bind(json(&observed)?)
        .bind(at.as_microsecond())
        .bind(id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(StoreError::backend)?;
        let stopped = if done.rows_affected() == 0 {
            None
        } else {
            sqlx::query(concat!(environment_select!(), " WHERE e.id = ?"))
                .bind(id.to_string())
                .fetch_optional(&mut *tx)
                .await
                .map_err(StoreError::backend)?
                .as_ref()
                .map(read_environment)
                .transpose()?
        };
        tx.commit().await.map_err(StoreError::backend)?;
        Ok(stopped)
    }

    async fn audit(&self, owner: &OwnerId) -> Result<Vec<AuditEvent>, StoreError> {
        sqlx::query(
            "SELECT actor, owner, action, target, operation, at FROM audit_events \
             WHERE owner = ? ORDER BY seq",
        )
        .bind(owner.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(StoreError::backend)?
        .iter()
        .map(|row| {
            Ok(AuditEvent {
                actor: parse_owner(row, "actor")?,
                owner: parse_owner(row, "owner")?,
                action: from_name::<AuditAction>(&get::<String>(row, "action")?)?,
                target: parse(row, "target")?,
                operation: parse(row, "operation")?,
                at: timestamp(row, "at")?,
            })
        })
        .collect()
    }
}

async fn submit(tx: &mut Transaction<'_, Sqlite>, s: Submission) -> Result<Submitted, SubmitError> {
    if let Some(key) = &s.idempotency_key {
        let earlier = sqlx::query(concat!(
            operation_select!(),
            " WHERE owner = ? AND kind = ? AND idempotency_key = ?"
        ))
        .bind(s.owner.as_str())
        .bind(s.kind.name())
        .bind(key.as_str())
        .fetch_optional(&mut **tx)
        .await
        .map_err(StoreError::backend)?;
        if let Some(row) = earlier {
            let earlier = read_operation(&row)?;
            return if earlier.request_hash == s.request_hash {
                Ok(Submitted::Existing(earlier))
            } else {
                Err(Refusal::KeyConflict.into())
            };
        }
    }

    let at = s.at.as_microsecond();
    match &s.kind {
        OperationKind::Create(params) => {
            let taken = sqlx::query(
                "SELECT 1 FROM environments WHERE owner = ? AND name = ? \
                 AND observed_state <> 'deleted'",
            )
            .bind(s.owner.as_str())
            .bind(params.name.as_str())
            .fetch_optional(&mut **tx)
            .await
            .map_err(StoreError::backend)?;
            if taken.is_some() {
                return Err(Refusal::NameTaken.into());
            }
            let added = Usage {
                environments: 1,
                vcpus: params.resources.vcpus.get().into(),
                memory_mib: params.resources.memory.get().into(),
                disk_gib: params.resources.disk.get().into(),
            };
            if let Err(refusal) = s.limits.check(usage(tx).await?, added) {
                return Err(refusal.into());
            }
            s.memory.map_err(Refusal::from)?;
            sqlx::query(
                "INSERT INTO environments (id, owner, name, image, profile, vcpus, memory_mib, \
                 desired, observed_state, observed, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, 'running', 'pending', ?, ?, ?)",
            )
            .bind(s.target.to_string())
            .bind(s.owner.as_str())
            .bind(params.name.as_str())
            .bind(params.image.to_string())
            .bind(params.profile.as_ref().map(ToString::to_string))
            .bind(params.resources.vcpus.get())
            .bind(params.resources.memory.get())
            .bind(json(&ObservedState::Pending)?)
            .bind(at)
            .bind(at)
            .execute(&mut **tx)
            .await
            .map_err(StoreError::backend)?;
            sqlx::query(
                "INSERT INTO disks (id, environment, size_gib, retention) \
                 VALUES (?, ?, ?, 'attached')",
            )
            .bind(boxface_core::DiskId::new().to_string())
            .bind(s.target.to_string())
            .bind(params.resources.disk.get())
            .execute(&mut **tx)
            .await
            .map_err(StoreError::backend)?;
        }
        kind => {
            let Some(environment) = environment(tx, &s.owner, s.target).await? else {
                return Err(Refusal::NotFound.into());
            };
            let purging_retained = matches!(
                kind,
                OperationKind::Delete {
                    disk: DiskDisposal::Purge
                }
            ) && environment.disk.retention == Retention::Retained;
            // A delete that failed leaves the environment in error: it may be asked again.
            let deleting_again = matches!(kind, OperationKind::Delete { .. })
                && matches!(environment.observed, ObservedState::Error { .. });
            if environment.desired == DesiredState::Deleted && !purging_retained && !deleting_again
            {
                return Err(Refusal::Deleted.into());
            }
            s.memory.map_err(Refusal::from)?;
            let desired = match kind {
                OperationKind::Stop => DesiredState::Stopped,
                OperationKind::Delete { .. } => DesiredState::Deleted,
                OperationKind::Create(_) | OperationKind::Start => DesiredState::Running,
            };
            sqlx::query("UPDATE environments SET desired = ?, updated_at = ? WHERE id = ?")
                .bind(name(&desired)?)
                .bind(at)
                .bind(s.target.to_string())
                .execute(&mut **tx)
                .await
                .map_err(StoreError::backend)?;
        }
    }

    let operation = Operation {
        id: OperationId::new(),
        owner: s.owner.clone(),
        target: s.target,
        kind: s.kind.clone(),
        idempotency_key: s.idempotency_key.clone(),
        request_hash: s.request_hash,
        state: OperationState::Queued,
        created_at: s.at,
        updated_at: s.at,
    };
    sqlx::query(
        "INSERT INTO operations (id, owner, target, kind, params, idempotency_key, \
         request_hash, state_name, state, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, 'queued', ?, ?, ?)",
    )
    .bind(operation.id.to_string())
    .bind(operation.owner.as_str())
    .bind(operation.target.to_string())
    .bind(operation.kind.name())
    .bind(json(&operation.kind)?)
    .bind(
        operation
            .idempotency_key
            .as_ref()
            .map(IdempotencyKey::as_str),
    )
    .bind(operation.request_hash.to_string())
    .bind(json(&operation.state)?)
    .bind(at)
    .bind(at)
    .execute(&mut **tx)
    .await
    .map_err(StoreError::backend)?;
    sqlx::query(
        "INSERT INTO audit_events (actor, owner, action, target, operation, at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(s.actor.as_str())
    .bind(s.owner.as_str())
    .bind(AuditAction::from(&operation.kind).name())
    .bind(operation.target.to_string())
    .bind(operation.id.to_string())
    .bind(at)
    .execute(&mut **tx)
    .await
    .map_err(StoreError::backend)?;
    Ok(Submitted::New(operation))
}

/// What is in use, counted as `Limits` counts it.
async fn usage(tx: &mut Transaction<'_, Sqlite>) -> Result<Usage, StoreError> {
    let row = sqlx::query(
        "SELECT COUNT(*) AS environments, COALESCE(SUM(vcpus), 0) AS vcpus, \
         COALESCE(SUM(memory_mib), 0) AS memory_mib, \
         (SELECT COALESCE(SUM(size_gib), 0) FROM disks WHERE retention <> 'purged') AS disk_gib \
         FROM environments WHERE observed_state <> 'deleted'",
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(StoreError::backend)?;
    let count = |column: &str| -> Result<u64, StoreError> {
        let n: i64 = get(&row, column)?;
        u64::try_from(n).map_err(|_| corrupt(column, &n.to_string()))
    };
    Ok(Usage {
        environments: count("environments")?,
        vcpus: count("vcpus")?,
        memory_mib: count("memory_mib")?,
        disk_gib: count("disk_gib")?,
    })
}

async fn environment(
    tx: &mut Transaction<'_, Sqlite>,
    owner: &OwnerId,
    id: EnvironmentId,
) -> Result<Option<Environment>, StoreError> {
    sqlx::query(concat!(
        environment_select!(),
        " WHERE e.owner = ? AND e.id = ?"
    ))
    .bind(owner.as_str())
    .bind(id.to_string())
    .fetch_optional(&mut **tx)
    .await
    .map_err(StoreError::backend)?
    .as_ref()
    .map(read_environment)
    .transpose()
}

/// What state an operation must be in for a call.
#[derive(Clone, Copy)]
enum Needs {
    Unfinished,
    Running,
}

/// The environment and kind of an operation in the state a call needs.
async fn target_and_kind(
    tx: &mut Transaction<'_, Sqlite>,
    id: OperationId,
    needs: Needs,
) -> Result<(EnvironmentId, OperationKind), StoreError> {
    let query = match needs {
        Needs::Unfinished => sqlx::query(concat!(
            "SELECT target, params FROM operations WHERE id = ? AND ",
            unfinished!()
        )),
        Needs::Running => sqlx::query(
            "SELECT target, params FROM operations WHERE id = ? AND state_name = 'running'",
        ),
    };
    let row = query
        .bind(id.to_string())
        .fetch_optional(&mut **tx)
        .await
        .map_err(StoreError::backend)?
        .ok_or(StoreError::NoOperation(id))?;
    Ok((parse(&row, "target")?, from_json(&row, "params")?))
}

async fn set_observed(
    tx: &mut Transaction<'_, Sqlite>,
    id: EnvironmentId,
    observed: &ObservedState,
    at: Timestamp,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE environments SET observed_state = ?, observed = ?, updated_at = ? WHERE id = ?",
    )
    .bind(observed_name(observed))
    .bind(json(observed)?)
    .bind(at.as_microsecond())
    .bind(id.to_string())
    .execute(&mut **tx)
    .await
    .map_err(StoreError::backend)?;
    Ok(())
}

fn read_environment(row: &SqliteRow) -> Result<Environment, StoreError> {
    let profile: Option<String> = get(row, "profile")?;
    Ok(Environment {
        id: parse(row, "id")?,
        owner: parse_owner(row, "owner")?,
        name: get::<String>(row, "name")?
            .try_into()
            .map_err(|e: boxface_core::InvalidValue| corrupt("name", &e.to_string()))?,
        image: parse(row, "image")?,
        profile: profile
            .map(|p| p.parse().map_err(|_| corrupt("profile", &p)))
            .transpose()?,
        resources: Resources {
            vcpus: amount(row, "vcpus")?,
            memory: amount(row, "memory_mib")?,
            disk: amount(row, "size_gib")?,
        },
        disk: DataDisk {
            id: parse(row, "disk")?,
            size: amount(row, "size_gib")?,
            retention: from_name(&get::<String>(row, "retention")?)?,
        },
        desired: from_name(&get::<String>(row, "desired")?)?,
        observed: from_json(row, "observed")?,
        created_at: timestamp(row, "created_at")?,
        updated_at: timestamp(row, "updated_at")?,
    })
}

fn read_operation(row: &SqliteRow) -> Result<Operation, StoreError> {
    let key: Option<String> = get(row, "idempotency_key")?;
    let hash: String = get(row, "request_hash")?;
    Ok(Operation {
        id: parse(row, "id")?,
        owner: parse_owner(row, "owner")?,
        target: parse(row, "target")?,
        kind: from_json(row, "params")?,
        idempotency_key: key
            .map(|k| IdempotencyKey::try_from(k.as_str()).map_err(|_| corrupt("key", &k)))
            .transpose()?,
        request_hash: RequestHash::from_str(&hash).map_err(|_| corrupt("request hash", &hash))?,
        state: from_json(row, "state")?,
        created_at: timestamp(row, "created_at")?,
        updated_at: timestamp(row, "updated_at")?,
    })
}

fn observed_name(observed: &ObservedState) -> &'static str {
    match observed {
        ObservedState::Pending => "pending",
        ObservedState::Starting => "starting",
        ObservedState::Running => "running",
        ObservedState::Stopping => "stopping",
        ObservedState::Stopped { .. } => "stopped",
        ObservedState::Deleting => "deleting",
        ObservedState::Deleted => "deleted",
        ObservedState::Error { .. } => "error",
    }
}

fn get<'r, T>(row: &'r SqliteRow, column: &str) -> Result<T, StoreError>
where
    T: sqlx::Decode<'r, Sqlite> + sqlx::Type<Sqlite>,
{
    row.try_get(column).map_err(StoreError::backend)
}

fn parse<T: FromStr>(row: &SqliteRow, column: &str) -> Result<T, StoreError> {
    let text: String = get(row, column)?;
    text.parse().map_err(|_| corrupt(column, &text))
}

fn parse_owner(row: &SqliteRow, column: &str) -> Result<OwnerId, StoreError> {
    let text: String = get(row, column)?;
    OwnerId::try_from(text.as_str()).map_err(|_| corrupt(column, &text))
}

fn amount<T: TryFrom<u32>>(row: &SqliteRow, column: &str) -> Result<T, StoreError> {
    let n: i64 = get(row, column)?;
    u32::try_from(n)
        .ok()
        .and_then(|n| T::try_from(n).ok())
        .ok_or_else(|| corrupt(column, &n.to_string()))
}

fn timestamp(row: &SqliteRow, column: &str) -> Result<Timestamp, StoreError> {
    let micros: i64 = get(row, column)?;
    Timestamp::from_microsecond(micros).map_err(|_| corrupt(column, &micros.to_string()))
}

fn from_json<T: DeserializeOwned>(row: &SqliteRow, column: &str) -> Result<T, StoreError> {
    let text: String = get(row, column)?;
    serde_json::from_str(&text).map_err(|_| corrupt(column, &text))
}

fn json<T: Serialize>(value: &T) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(StoreError::backend)
}

/// The name a unit enum variant, or a tagged one's tag, is serialized as.
fn name<T: Serialize>(value: &T) -> Result<String, StoreError> {
    match serde_json::to_value(value).map_err(StoreError::backend)? {
        serde_json::Value::String(name) => Ok(name),
        serde_json::Value::Object(fields) => fields
            .get("state")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .ok_or_else(|| StoreError::Corrupt("a state without a name".into())),
        other => Err(StoreError::Corrupt(format!("{other} has no name"))),
    }
}

fn from_name<T: DeserializeOwned>(name: &str) -> Result<T, StoreError> {
    serde_json::from_value(serde_json::Value::String(name.to_owned()))
        .map_err(|_| corrupt("name", name))
}

fn corrupt(what: &str, value: &str) -> StoreError {
    StoreError::Corrupt(format!("{what}: {value:?}"))
}

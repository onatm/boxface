//! A `LifecycleStore` that fails the calls a test chooses, and passes the rest to a real one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use boxface_core::{
    AuditEvent, Environment, EnvironmentId, Failure, LifecycleStore, Operation, OperationId,
    OwnerId, Step, StopCause, StoreError, Submission, SubmitError, Submitted, Timestamp, Usage,
    async_trait,
};

/// A call of the runner's or reconcile's that [`FaultyStore`] can fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Call {
    /// `unfinished`.
    Unfinished,
    /// `begin`.
    Begin,
    /// `steps_done`.
    StepsDone,
    /// `complete_step`.
    CompleteStep,
    /// `finish`.
    Finish,
    /// `running_idle`.
    RunningIdle,
    /// `stop_lost`.
    StopLost,
}

/// A store over another that fails a chosen call the next times it is made, as a store whose
/// disk is full or whose database is briefly unreachable does, then works again. What it passes
/// on keeps the real store's transactions. Clones share their faults, so a test keeps one to
/// fail calls of the store it gave `Boxface`.
#[derive(Clone)]
pub struct FaultyStore<S> {
    store: Arc<S>,
    faults: Arc<Mutex<HashMap<Call, u32>>>,
}

impl<S> std::fmt::Debug for FaultyStore<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FaultyStore")
            .field("faults", &self.faults)
            .finish_non_exhaustive()
    }
}

impl<S: LifecycleStore> FaultyStore<S> {
    /// `store`, failing nothing yet.
    pub fn new(store: S) -> Self {
        Self {
            store: Arc::new(store),
            faults: Arc::default(),
        }
    }

    /// Fails the next `times` calls of `call`, besides any still to fail.
    pub fn fail(&self, call: Call, times: u32) {
        *self
            .faults
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(call)
            .or_default() += times;
    }

    /// How many calls of `call` are still to fail.
    pub fn pending(&self, call: Call) -> u32 {
        self.faults
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&call)
            .copied()
            .unwrap_or(0)
    }

    fn check(&self, call: Call) -> Result<(), StoreError> {
        let mut faults = self.faults.lock().unwrap_or_else(PoisonError::into_inner);
        match faults.get_mut(&call) {
            Some(left) if *left > 0 => {
                *left -= 1;
                Err(StoreError::backend(Injected(call)))
            }
            _ => Ok(()),
        }
    }
}

/// The error a failed call returns.
#[derive(Debug, thiserror::Error)]
#[error("{0:?} failed, as the test asked")]
struct Injected(Call);

#[async_trait]
impl<S: LifecycleStore> LifecycleStore for FaultyStore<S> {
    async fn submit(&self, submission: Submission) -> Result<Submitted, SubmitError> {
        self.store.submit(submission).await
    }

    async fn find_environment(&self, id: EnvironmentId) -> Result<Option<Environment>, StoreError> {
        self.store.find_environment(id).await
    }

    async fn environment(
        &self,
        owner: &OwnerId,
        id: EnvironmentId,
    ) -> Result<Option<Environment>, StoreError> {
        self.store.environment(owner, id).await
    }

    async fn environments(&self, owner: &OwnerId) -> Result<Vec<Environment>, StoreError> {
        self.store.environments(owner).await
    }

    async fn retained(&self, owner: &OwnerId) -> Result<Vec<Environment>, StoreError> {
        self.store.retained(owner).await
    }

    async fn usage(&self) -> Result<Usage, StoreError> {
        self.store.usage().await
    }

    async fn operation(
        &self,
        owner: &OwnerId,
        id: OperationId,
    ) -> Result<Option<Operation>, StoreError> {
        self.store.operation(owner, id).await
    }

    async fn unfinished(&self) -> Result<Vec<Operation>, StoreError> {
        self.check(Call::Unfinished)?;
        self.store.unfinished().await
    }

    async fn begin(&self, id: OperationId, at: Timestamp) -> Result<(), StoreError> {
        self.check(Call::Begin)?;
        self.store.begin(id, at).await
    }

    async fn steps_done(&self, id: OperationId) -> Result<Vec<Step>, StoreError> {
        self.check(Call::StepsDone)?;
        self.store.steps_done(id).await
    }

    async fn complete_step(
        &self,
        id: OperationId,
        step: Step,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        self.check(Call::CompleteStep)?;
        self.store.complete_step(id, step, at).await
    }

    async fn finish(
        &self,
        id: OperationId,
        outcome: Result<(), Failure>,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        self.check(Call::Finish)?;
        self.store.finish(id, outcome, at).await
    }

    async fn running_idle(&self) -> Result<Vec<Environment>, StoreError> {
        self.check(Call::RunningIdle)?;
        self.store.running_idle().await
    }

    async fn stop_lost(
        &self,
        id: EnvironmentId,
        cause: StopCause,
        at: Timestamp,
    ) -> Result<Option<Environment>, StoreError> {
        self.check(Call::StopLost)?;
        self.store.stop_lost(id, cause, at).await
    }

    async fn audit(&self, owner: &OwnerId) -> Result<Vec<AuditEvent>, StoreError> {
        self.store.audit(owner).await
    }
}

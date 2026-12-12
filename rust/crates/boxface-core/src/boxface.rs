//! `Boxface`: takes requests, runs their operations, and reconciles what the store says with the
//! VMs that are running.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use serde::Serialize;
use tokio::sync::Mutex;

use crate::{
    Access, AccessError, Cleanup, CreateParams, DiskDisposal, Environment, EnvironmentId, Finish,
    IdempotencyKey, LifecycleStore, Limits, Operation, OperationError, OperationKind, Principal,
    Reconciled, Refusal, RequestHash, Role, Step, StoreError, Submission, Submitted, Worker,
    WorkerError,
};

/// Boxface's lifecycle: requests become operations, kept in the store before anything is done,
/// and run in the background, one at a time per environment, in the order they came.
///
/// ```no_run
/// # use boxface_core::*;
/// # async fn run(store: impl LifecycleStore + 'static, worker: impl Worker + 'static) {
/// let boxface = Boxface::new(store, worker, NoSharing).limits(Limits {
///     environments: Some(4),
///     ..Limits::default()
/// });
/// // Picks up what was running before a restart.
/// boxface.kick().await;
/// # }
/// ```
pub struct Boxface {
    inner: Arc<Inner>,
}

struct Inner {
    store: Arc<dyn LifecycleStore>,
    worker: Arc<dyn Worker>,
    access: Arc<dyn Access>,
    limits: Limits,
    retry_every: Option<Duration>,
    /// Environments with a task running their operations, or being reconciled.
    busy: Mutex<HashSet<EnvironmentId>>,
}

impl std::fmt::Debug for Boxface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Boxface")
            .field("limits", &self.inner.limits)
            .field("retry_every", &self.inner.retry_every)
            .finish_non_exhaustive()
    }
}

impl Clone for Boxface {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

/// A request to create an environment, with everything in it resolved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CreateRequest {
    /// What the environment is made from.
    #[serde(flatten)]
    pub params: CreateParams,
    /// A key so that sending the request again doesn't create a second one.
    #[serde(skip)]
    pub idempotency_key: Option<IdempotencyKey>,
}

impl Boxface {
    /// Boxface over `store` and `worker`, with `access` answering for environments a principal
    /// doesn't own. There are no limits until [`limits`](Self::limits) sets them, and a step
    /// that finds the worker unavailable fails unless [`retry_every`](Self::retry_every) says
    /// how often to try it again.
    pub fn new(
        store: impl LifecycleStore + 'static,
        worker: impl Worker + 'static,
        access: impl Access + 'static,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                store: Arc::new(store),
                worker: Arc::new(worker),
                access: Arc::new(access),
                limits: Limits::default(),
                retry_every: None,
                busy: Mutex::new(HashSet::new()),
            }),
        }
    }

    /// The host's limits, which a create must stay within.
    pub fn limits(self, limits: Limits) -> Self {
        self.with(|inner| inner.limits = limits)
    }

    /// How long to wait before trying a step again when the worker is unavailable. A step keeps
    /// being tried until the worker answers.
    pub fn retry_every(self, every: Duration) -> Self {
        self.with(|inner| inner.retry_every = Some(every))
    }

    fn with(self, change: impl FnOnce(&mut Inner)) -> Self {
        let mut inner = Arc::try_unwrap(self.inner).unwrap_or_else(|shared| Inner {
            store: Arc::clone(&shared.store),
            worker: Arc::clone(&shared.worker),
            access: Arc::clone(&shared.access),
            limits: shared.limits,
            retry_every: shared.retry_every,
            busy: Mutex::new(HashSet::new()),
        });
        change(&mut inner);
        Self {
            inner: Arc::new(inner),
        }
    }

    /// The store, for reading environments, operations and the audit log.
    pub fn store(&self) -> &dyn LifecycleStore {
        self.inner.store.as_ref()
    }

    /// Creates an environment for `principal`, and starts running the operation.
    pub async fn create(
        &self,
        principal: &Principal,
        request: CreateRequest,
    ) -> Result<Operation, Error> {
        let hash = hash(
            OperationKind::Create(request.params.clone()).name(),
            &request,
        );
        let submission = Submission {
            actor: principal.owner.clone(),
            owner: principal.owner.clone(),
            target: EnvironmentId::new(),
            kind: OperationKind::Create(request.params),
            idempotency_key: request.idempotency_key,
            request_hash: hash,
            limits: self.inner.limits,
            at: Timestamp::now(),
        };
        self.submit(submission).await
    }

    /// Starts an environment.
    pub async fn start(
        &self,
        principal: &Principal,
        id: EnvironmentId,
        key: Option<IdempotencyKey>,
    ) -> Result<Operation, Error> {
        self.change(principal, id, OperationKind::Start, key).await
    }

    /// Stops an environment, keeping its disk.
    pub async fn stop(
        &self,
        principal: &Principal,
        id: EnvironmentId,
        key: Option<IdempotencyKey>,
    ) -> Result<Operation, Error> {
        self.change(principal, id, OperationKind::Stop, key).await
    }

    /// Deletes an environment, and retains or purges its disk. A deleted environment's retained
    /// disk can be purged later.
    pub async fn delete(
        &self,
        principal: &Principal,
        id: EnvironmentId,
        disk: DiskDisposal,
        key: Option<IdempotencyKey>,
    ) -> Result<Operation, Error> {
        self.change(principal, id, OperationKind::Delete { disk }, key)
            .await
    }

    /// An environment `principal` may see: their own, or one `Access` gives them a role on.
    pub async fn environment(
        &self,
        principal: &Principal,
        id: EnvironmentId,
    ) -> Result<(Environment, Role), Error> {
        let environment = self
            .inner
            .store
            .find_environment(id)
            .await?
            .ok_or(Error::NotFound)?;
        if environment.owner == principal.owner {
            return Ok((environment, Role::Manage));
        }
        // Without a role, another owner's environment isn't there.
        let role = self
            .inner
            .access
            .environment(principal, &environment)
            .await?
            .ok_or(Error::NotFound)?;
        Ok((environment, role))
    }

    async fn change(
        &self,
        principal: &Principal,
        id: EnvironmentId,
        kind: OperationKind,
        key: Option<IdempotencyKey>,
    ) -> Result<Operation, Error> {
        let (environment, role) = self.environment(principal, id).await?;
        let needs = match kind {
            OperationKind::Delete { .. } => Role::Manage,
            _ => Role::Use,
        };
        if role < needs {
            return Err(Error::NotAllowed);
        }
        #[derive(Serialize)]
        struct Request {
            environment: EnvironmentId,
            #[serde(skip_serializing_if = "Option::is_none")]
            disk: Option<DiskDisposal>,
        }
        let disk = match kind {
            OperationKind::Delete { disk } => Some(disk),
            _ => None,
        };
        let hash = hash(
            kind.name(),
            &Request {
                environment: id,
                disk,
            },
        );
        let submission = Submission {
            actor: principal.owner.clone(),
            owner: environment.owner,
            target: id,
            kind,
            idempotency_key: key,
            request_hash: hash,
            limits: self.inner.limits,
            at: Timestamp::now(),
        };
        self.submit(submission).await
    }

    async fn submit(&self, submission: Submission) -> Result<Operation, Error> {
        let operation = match self.inner.store.submit(submission).await? {
            Submitted::New(operation) | Submitted::Existing(operation) => operation,
            Submitted::Refused(refusal) => return Err(Error::Refused(refusal)),
        };
        if !operation.state.is_finished() {
            self.run_environment(operation.target).await;
        }
        Ok(operation)
    }

    /// Runs every unfinished operation: at start, to pick up what was running before a restart,
    /// and whenever an operation may have been left waiting.
    pub async fn kick(&self) {
        let Ok(unfinished) = self.inner.store.unfinished().await else {
            return;
        };
        let mut targets: Vec<EnvironmentId> = Vec::new();
        for operation in unfinished {
            if !targets.contains(&operation.target) {
                targets.push(operation.target);
            }
        }
        for target in targets {
            self.run_environment(target).await;
        }
    }

    /// Starts a task running `target`'s operations in order, unless one is.
    async fn run_environment(&self, target: EnvironmentId) {
        if !self.inner.busy.lock().await.insert(target) {
            return;
        }
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move { inner.run_environment(target).await });
    }

    /// Compares the environments the store has running, with nothing to run, against the VMs
    /// the worker has running. One whose VM is gone has its network removed and is marked
    /// stopped, and stays stopped: nothing restarts it on its own. Returns the ones stopped.
    ///
    /// Boxface doesn't call it on a schedule: the app does, as often as it chooses.
    pub async fn reconcile(&self) -> Result<Vec<EnvironmentId>, Error> {
        let running = self.inner.worker.running().await?;
        let mut stopped = Vec::new();
        for environment in self.inner.store.running_idle().await? {
            if running.contains(&environment.id) {
                continue;
            }
            // Hold the environment, so that no operation starts on it meanwhile.
            if !self.inner.busy.lock().await.insert(environment.id) {
                continue;
            }
            let result = self.inner.stop_lost(&environment).await;
            self.inner.busy.lock().await.remove(&environment.id);
            if result? == Reconciled::Stopped {
                stopped.push(environment.id);
            }
            // A request may have come while it was held.
            self.run_environment(environment.id).await;
        }
        Ok(stopped)
    }
}

impl Inner {
    async fn run_environment(self: Arc<Self>, target: EnvironmentId) {
        loop {
            let next = match self.store.unfinished().await {
                Ok(unfinished) => unfinished.into_iter().find(|o| o.target == target),
                Err(_) => None,
            };
            let Some(operation) = next else {
                // Leave only if nothing came meanwhile: a request that came after the store
                // was read found the environment busy, and is run here.
                let mut busy = self.busy.lock().await;
                let more = self
                    .store
                    .unfinished()
                    .await
                    .map(|unfinished| unfinished.iter().any(|o| o.target == target))
                    .unwrap_or(false);
                if !more {
                    busy.remove(&target);
                    return;
                }
                continue;
            };
            if self.run(&operation).await.is_err() {
                // The store failed: leave the operation for the next kick.
                self.busy.lock().await.remove(&target);
                return;
            }
        }
    }

    /// Runs an operation from its first step not done, and finishes it.
    async fn run(&self, operation: &Operation) -> Result<(), StoreError> {
        self.store.begin(operation.id, Timestamp::now()).await?;
        let done = self.store.steps_done(operation.id).await?;
        let Some(environment) = self.store.find_environment(operation.target).await? else {
            let error = OperationError::Internal {
                message: "its environment is not in the store".into(),
            };
            return self.finish(operation, error, Cleanup::NotDone).await;
        };
        for step in operation.kind.steps() {
            if done.contains(step) {
                continue;
            }
            if let Err(message) = self.step(*step, &environment).await {
                let error = OperationError::Step {
                    step: *step,
                    message,
                };
                let cleanup = if operation.kind.cleans_up() {
                    self.clean_up(&environment).await
                } else {
                    Cleanup::NotDone
                };
                return self.finish(operation, error, cleanup).await;
            }
            self.store
                .complete_step(operation.id, *step, Timestamp::now())
                .await?;
        }
        self.store
            .finish(operation.id, Finish::Succeeded, Timestamp::now())
            .await
    }

    async fn finish(
        &self,
        operation: &Operation,
        error: OperationError,
        cleanup: Cleanup,
    ) -> Result<(), StoreError> {
        let finish = Finish::Failed { error, cleanup };
        self.store
            .finish(operation.id, finish, Timestamp::now())
            .await
    }

    /// Runs a step, trying again while the worker is unavailable if Boxface was told how often.
    async fn step(&self, step: Step, environment: &Environment) -> Result<(), String> {
        loop {
            match self.worker.run(step, environment).await {
                Ok(()) => return Ok(()),
                Err(WorkerError::Unavailable(message)) => match self.retry_every {
                    Some(every) => tokio::time::sleep(every).await,
                    None => return Err(WorkerError::Unavailable(message).to_string()),
                },
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    /// Stops what a failed create or start left running: done only if both steps worked.
    async fn clean_up(&self, environment: &Environment) -> Cleanup {
        let stopped = self.step(Step::StopVm, environment).await;
        let removed = self.step(Step::RemoveNetwork, environment).await;
        match (stopped, removed) {
            (Ok(()), Ok(())) => Cleanup::Done,
            _ => Cleanup::NotDone,
        }
    }

    async fn stop_lost(&self, environment: &Environment) -> Result<Reconciled, Error> {
        self.worker.run(Step::RemoveNetwork, environment).await?;
        Ok(self
            .store
            .stop_lost(environment.id, Timestamp::now())
            .await?)
    }
}

/// The hash of a request: its kind's name, then its JSON.
fn hash(kind: &str, request: &impl Serialize) -> RequestHash {
    let mut bytes = kind.as_bytes().to_vec();
    bytes.push(0);
    // Core's types always serialize; a failure would leave only the kind, which still hashes.
    if let Ok(json) = serde_json::to_vec(request) {
        bytes.extend(json);
    }
    RequestHash::of(&bytes)
}

/// A request Boxface didn't take.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The store refused it.
    #[error(transparent)]
    Refused(Refusal),
    /// No environment the principal may see has that id.
    #[error("no such environment")]
    NotFound,
    /// The principal may see the environment, but not do this to it.
    #[error("not allowed")]
    NotAllowed,
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The access check failed.
    #[error(transparent)]
    Access(#[from] AccessError),
    /// The worker failed.
    #[error(transparent)]
    Worker(#[from] WorkerError),
}

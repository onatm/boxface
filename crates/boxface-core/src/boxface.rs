//! `Boxface`: takes requests, runs their operations, and reconciles what the store says with the
//! VMs that are running.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use serde::Serialize;
use tokio::sync::Mutex;

use crate::{
    Access, AccessError, Cleanup, CreateParams, DiskDisposal, Environment, EnvironmentId, Failure,
    HostMemory, IdempotencyKey, LifecycleStore, Limits, MemoryMib, NoMemory, ObservedState,
    Operation, OperationError, OperationId, OperationKind, OperationWatch, Principal, Refusal,
    RequestHash, Role, Step, StopCause, StoreError, Submission, SubmitError, Usage, VmExit, Worker,
    WorkerError,
};

/// Boxface's lifecycle: requests become operations, kept in the store before anything is done,
/// and run in the background, one at a time per environment, in the order they came.
///
/// ```no_run
/// # use boxface_core::*;
/// # async fn run(
/// #     store: impl LifecycleStore + 'static,
/// #     worker: impl Worker + 'static,
/// # ) -> Result<(), Error> {
/// let boxface = Boxface::builder(store, worker, NoSharing)
///     .limits(Limits {
///         environments: Some(4),
///         ..Limits::default()
///     })
///     .build();
/// // Picks up what was running before a restart.
/// boxface.kick().await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Boxface {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) store: Arc<dyn LifecycleStore>,
    worker: Arc<dyn Worker>,
    access: Arc<dyn Access>,
    limits: Limits,
    retry_every: Option<Duration>,
    on_store_failure: Option<OnStoreFailure>,
    /// Environments with a task running their operations, or being reconciled.
    busy: Mutex<HashSet<EnvironmentId>>,
    /// Bumped each time the runner changes an operation, for [`OperationWatch`]es.
    pub(crate) changes: tokio::sync::watch::Sender<u64>,
}

impl std::fmt::Debug for Boxface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Boxface")
            .field("limits", &self.inner.limits)
            .field("retry_every", &self.inner.retry_every)
            .finish_non_exhaustive()
    }
}

/// Puts a [`Boxface`] together: what it can't run without, then what is optional.
pub struct BoxfaceBuilder {
    store: Arc<dyn LifecycleStore>,
    worker: Arc<dyn Worker>,
    access: Arc<dyn Access>,
    limits: Limits,
    retry_every: Option<Duration>,
    on_store_failure: Option<OnStoreFailure>,
}

type OnStoreFailure = Arc<dyn Fn(&StoreFailure) + Send + Sync>;

/// A store failure that ended the background run of an environment's operations. Its
/// operation stays unfinished until the next [`Boxface::kick`].
#[derive(Debug)]
#[non_exhaustive]
pub struct StoreFailure {
    /// The environment whose operations were running.
    pub environment: EnvironmentId,
    /// The operation it was running, if it had one yet.
    pub operation: Option<OperationId>,
    /// What the store said.
    pub error: StoreError,
}

impl std::fmt::Debug for BoxfaceBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoxfaceBuilder")
            .field("limits", &self.limits)
            .field("retry_every", &self.retry_every)
            .finish_non_exhaustive()
    }
}

impl BoxfaceBuilder {
    /// The host's limits, which a create must stay within. Without them there are none.
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// How long to wait before trying a step again when the worker is unavailable; a step is
    /// then tried until the worker answers. Without it, the step fails.
    pub fn retry_every(mut self, every: Duration) -> Self {
        self.retry_every = Some(every);
        self
    }

    /// Called with each store failure that ends the background run of an environment's
    /// operations, which no caller is waiting on. Without it, nothing learns of them but the
    /// next [`Boxface::kick`], which runs the operation again.
    pub fn on_store_failure(mut self, f: impl Fn(&StoreFailure) + Send + Sync + 'static) -> Self {
        self.on_store_failure = Some(Arc::new(f));
        self
    }

    /// The `Boxface`.
    pub fn build(self) -> Boxface {
        Boxface {
            inner: Arc::new(Inner {
                store: self.store,
                worker: self.worker,
                access: self.access,
                limits: self.limits,
                retry_every: self.retry_every,
                on_store_failure: self.on_store_failure,
                busy: Mutex::new(HashSet::new()),
                changes: tokio::sync::watch::Sender::new(0),
            }),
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

/// An environment a principal may see, and what they may do with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Accessible {
    /// The environment.
    pub environment: Environment,
    /// What they may do: [`Role::Manage`] for their own.
    pub role: Role,
}

impl Boxface {
    /// A builder over `store` and `worker`, with `access` answering for environments a principal
    /// doesn't own.
    pub fn builder(
        store: impl LifecycleStore + 'static,
        worker: impl Worker + 'static,
        access: impl Access + 'static,
    ) -> BoxfaceBuilder {
        BoxfaceBuilder {
            store: Arc::new(store),
            worker: Arc::new(worker),
            access: Arc::new(access),
            limits: Limits::default(),
            retry_every: None,
            on_store_failure: None,
        }
    }

    /// The store, for reading environments, operations and the audit log.
    pub fn store(&self) -> &dyn LifecycleStore {
        self.inner.store.as_ref()
    }

    /// The host's memory, and what is promised of it, whoever's: for the host's admin.
    pub async fn memory(&self) -> Result<HostMemory, Error> {
        Ok(self.inner.worker.memory().await?)
    }

    /// Creates an environment for `principal`, and starts running the operation. Refused if the
    /// host hasn't the memory to start it now.
    pub async fn create(
        &self,
        principal: &Principal,
        request: CreateRequest,
    ) -> Result<Operation, Error> {
        let kind = OperationKind::Create(request.params.clone());
        let submission = Submission {
            actor: principal.owner.clone(),
            owner: principal.owner.clone(),
            target: EnvironmentId::new(),
            request_hash: hash(kind.name(), &request)?,
            kind,
            idempotency_key: request.idempotency_key,
            limits: self.inner.limits,
            memory: self.inner.has_memory(request.params.resources.memory).await,
            at: Timestamp::now(),
        };
        self.submit(submission).await
    }

    /// Starts an environment. Refused if it is stopped and the host hasn't the memory to start it
    /// now.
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
    /// Without a role, another owner's environment is [`Error::NotFound`].
    pub async fn environment(
        &self,
        principal: &Principal,
        id: EnvironmentId,
    ) -> Result<Accessible, Error> {
        let environment = self
            .inner
            .store
            .find_environment(id)
            .await?
            .ok_or(Error::NotFound)?;
        let role = if environment.owner == principal.owner {
            Role::Manage
        } else {
            self.inner
                .access
                .environment(principal, &environment)
                .await?
                .ok_or(Error::NotFound)?
        };
        Ok(Accessible { environment, role })
    }

    /// The principal's environments that aren't deleted, oldest first.
    pub async fn environments(&self, principal: &Principal) -> Result<Vec<Environment>, Error> {
        Ok(self.inner.store.environments(&principal.owner).await?)
    }

    /// The principal's deleted environments whose disks are retained, oldest first. Deleting one
    /// again, purging, gives its disk's space back.
    pub async fn retained(&self, principal: &Principal) -> Result<Vec<Environment>, Error> {
        Ok(self.inner.store.retained(&principal.owner).await?)
    }

    /// What is in use across every owner, counted as the host's [`Limits`] count it. Totals only,
    /// so any caller may see them.
    pub async fn usage(&self) -> Result<Usage, Error> {
        Ok(self.inner.store.usage().await?)
    }

    /// One of the principal's operations.
    pub async fn operation(
        &self,
        principal: &Principal,
        id: OperationId,
    ) -> Result<Operation, Error> {
        self.inner
            .store
            .operation(&principal.owner, id)
            .await?
            .ok_or(Error::NotFound)
    }

    /// Follows one of the principal's operations: each step as it is done, from the first,
    /// then the operation once it ends.
    pub async fn watch(
        &self,
        principal: &Principal,
        id: OperationId,
    ) -> Result<OperationWatch, Error> {
        self.operation(principal, id).await?;
        Ok(OperationWatch::new(
            Arc::clone(&self.inner),
            principal.owner.clone(),
            id,
        ))
    }

    async fn change(
        &self,
        principal: &Principal,
        id: EnvironmentId,
        kind: OperationKind,
        key: Option<IdempotencyKey>,
    ) -> Result<Operation, Error> {
        let Accessible { environment, role } = self.environment(principal, id).await?;
        let needs = match kind {
            OperationKind::Delete { .. } => Role::Manage,
            OperationKind::Create(_) | OperationKind::Start | OperationKind::Stop => Role::Use,
        };
        if role < needs {
            return Err(Error::NotAllowed);
        }
        /// What a start, stop or delete was asked, as hashed.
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
        let request_hash = hash(
            kind.name(),
            &Request {
                environment: id,
                disk,
            },
        )?;
        // Only a stopped one is known to need memory it doesn't hold: in any other state its VM
        // may be running.
        let memory = match (&kind, &environment.observed) {
            (OperationKind::Start, ObservedState::Stopped { .. }) => {
                self.inner.has_memory(environment.resources.memory).await
            }
            _ => Ok(()),
        };
        let submission = Submission {
            actor: principal.owner.clone(),
            owner: environment.owner,
            target: id,
            kind,
            idempotency_key: key,
            request_hash,
            limits: self.inner.limits,
            memory,
            at: Timestamp::now(),
        };
        self.submit(submission).await
    }

    async fn submit(&self, submission: Submission) -> Result<Operation, Error> {
        let operation = self.inner.store.submit(submission).await?.into_operation();
        if !operation.state.is_finished() {
            self.run_environment(operation.target).await;
        }
        Ok(operation)
    }

    /// Changes as they come: the receiver wakes when any operation begins or ends, so whoever
    /// follows environments, such as one that gives running ones what they need, reads the
    /// store again.
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.changes.subscribe()
    }

    /// Runs every unfinished operation that isn't running: at start, to pick up what was running
    /// before a restart, and from then on as often as the app chooses, since an operation whose
    /// runner the store failed waits for it. One already running is left to its runner.
    pub async fn kick(&self) -> Result<(), Error> {
        let mut targets: Vec<EnvironmentId> = Vec::new();
        for operation in self.inner.store.unfinished().await? {
            if !targets.contains(&operation.target) {
                targets.push(operation.target);
            }
        }
        for target in targets {
            self.run_environment(target).await;
        }
        Ok(())
    }

    /// Starts a task running `target`'s operations in order, unless one is.
    async fn run_environment(&self, target: EnvironmentId) {
        if self.inner.busy.lock().await.insert(target) {
            let inner = Arc::clone(&self.inner);
            tokio::spawn(async move { inner.run_environment(target).await });
        }
    }

    /// Compares the environments the store has running, with nothing to run, against the VMs
    /// the worker has running. One whose VM is gone has its network removed and is marked
    /// stopped, and stays stopped: nothing restarts it on its own. Returns the ones stopped. A
    /// request that came while it held an environment runs when it lets go, even on an error;
    /// the environments not reached after an error wait for the next call.
    ///
    /// Boxface doesn't call it on a schedule: the app does, as often as it chooses.
    pub async fn reconcile(&self) -> Result<Vec<Environment>, Error> {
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
            // A request may have come while it was held, and runs even if this failed.
            self.run_environment(environment.id).await;
            stopped.extend(result?);
        }
        Ok(stopped)
    }
}

impl Inner {
    /// Runs `target`'s operations until none is left. If the store fails, the task ends and the
    /// operation stays unfinished, for the next [`Boxface::kick`], which the app calls again.
    async fn run_environment(self: Arc<Self>, target: EnvironmentId) {
        let failure = loop {
            match self.next(target).await {
                Ok(Some(operation)) => {
                    if let Err(error) = self.run(&operation).await {
                        break (Some(operation.id), error);
                    }
                }
                // `next` released it.
                Ok(None) => return,
                Err(error) => break (None, error),
            }
        };
        self.busy.lock().await.remove(&target);
        if let Some(on_store_failure) = &self.on_store_failure {
            let (operation, error) = failure;
            on_store_failure(&StoreFailure {
                environment: target,
                operation,
                error,
            });
        }
    }

    /// The next operation to run on `target`. `None` releases it, with the busy set held, so a
    /// request that came after the store was read is run either here or by its own task.
    async fn next(&self, target: EnvironmentId) -> Result<Option<Operation>, StoreError> {
        let unfinished = self.store.unfinished().await?;
        if let Some(operation) = unfinished.into_iter().find(|o| o.target == target) {
            return Ok(Some(operation));
        }
        let mut busy = self.busy.lock().await;
        let next = self
            .store
            .unfinished()
            .await?
            .into_iter()
            .find(|o| o.target == target);
        if next.is_none() {
            busy.remove(&target);
        }
        Ok(next)
    }

    /// Runs an operation from its first step not done, and finishes it. If the store fails, the
    /// operation is left unfinished, not failed: what the worker did is done again when it next
    /// runs, as its steps may be.
    async fn run(&self, operation: &Operation) -> Result<(), StoreError> {
        self.store.begin(operation.id, Timestamp::now()).await?;
        self.changed();
        let outcome = self.steps(operation).await?;
        self.store
            .finish(operation.id, outcome, Timestamp::now())
            .await?;
        self.changed();
        Ok(())
    }

    /// Wakes the watchers, which read the store again.
    fn changed(&self) {
        self.changes
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }

    /// Runs the steps not done yet. The outer `Result` is the store's; the inner one is the
    /// operation's outcome.
    async fn steps(&self, operation: &Operation) -> Result<Result<(), Failure>, StoreError> {
        let done = self.store.steps_done(operation.id).await?;
        let Some(environment) = self.store.find_environment(operation.target).await? else {
            return Ok(Err(Failure {
                error: OperationError::Internal {
                    message: "its environment is not in the store".into(),
                },
                cleanup: Cleanup::NotDone,
            }));
        };
        for &step in operation.kind.steps() {
            if done.contains(&step) {
                continue;
            }
            if let Err(error) = self.step(step, &environment).await {
                let cleanup = if operation.kind.cleans_up() {
                    self.clean_up(&environment).await
                } else {
                    Cleanup::NotDone
                };
                let error = OperationError::Step {
                    step,
                    message: error.to_string(),
                };
                return Ok(Err(Failure { error, cleanup }));
            }
            self.store
                .complete_step(operation.id, step, Timestamp::now())
                .await?;
            self.changed();
        }
        Ok(Ok(()))
    }

    /// Runs a step, trying again while the worker is unavailable if Boxface was told how often.
    async fn step(&self, step: Step, environment: &Environment) -> Result<(), WorkerError> {
        loop {
            match (self.worker.run(step, environment).await, self.retry_every) {
                (Err(WorkerError::Unavailable(_)), Some(every)) => tokio::time::sleep(every).await,
                (result, _) => return result,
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

    /// Whether the host has the memory for a guest with `memory`, so that a request it hasn't
    /// is refused before anything is made. The worker checks again as it starts the VM, and has
    /// the last word: if it can't say now, the request goes on to it.
    async fn has_memory(&self, memory: MemoryMib) -> Result<(), NoMemory> {
        match self.worker.memory().await {
            Ok(host) => host.check(memory),
            Err(_) => Ok(()),
        }
    }

    async fn stop_lost(&self, environment: &Environment) -> Result<Option<Environment>, Error> {
        // Asked first: removing the network forgets it.
        let cause = match self.worker.vm_exit(environment.id).await? {
            VmExit::OutOfMemory => StopCause::OutOfMemory,
            VmExit::Other => StopCause::VmLost,
        };
        self.worker.run(Step::RemoveNetwork, environment).await?;
        Ok(self
            .store
            .stop_lost(environment.id, cause, Timestamp::now())
            .await?)
    }
}

/// The hash of a request: its kind's name, a zero byte, then its JSON.
fn hash(kind: &str, request: &impl Serialize) -> Result<RequestHash, Error> {
    let mut bytes = kind.as_bytes().to_vec();
    bytes.push(0);
    serde_json::to_writer(&mut bytes, request).map_err(|e| Error::Encode(e.to_string()))?;
    Ok(RequestHash::of(&bytes))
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
    /// The request couldn't be encoded to hash it.
    #[error("encoding the request: {0}")]
    Encode(String),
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

impl From<SubmitError> for Error {
    fn from(error: SubmitError) -> Self {
        match error {
            SubmitError::Refused(refusal) => Self::Refused(refusal),
            SubmitError::Store(error) => Self::Store(error),
        }
    }
}

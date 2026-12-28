//! `FakeWorker`: a `Worker` and a `CatalogWorker` that run nothing, for testing what drives them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use boxface_catalog::{BuildSpec, BuildState, CatalogWorker, ImportSource, StagedImage, Storage};
use boxface_core::{
    Environment, EnvironmentId, HostMemory, ImageId, OwnerId, ProfileDriveId, Step, VmExit, Worker,
    WorkerError, async_trait,
};
use tokio::sync::Semaphore;

/// A worker that records the steps it is asked to run and keeps a set of running VMs: `start_vm`
/// adds one and `stop_vm` removes it. It can fail a step, be unavailable for a number of calls,
/// hold a step until it is released, and lose a VM.
///
/// As a `CatalogWorker`, it keeps the images a test stages, each with the id the test gives it,
/// as if its files hashed to it, and copies them in as they are imported. A build it is asked
/// for runs until the test [finishes](FakeWorker::finish_build) it, one at a time.
#[derive(Clone, Debug, Default)]
pub struct FakeWorker {
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Default)]
struct State {
    calls: Vec<(Step, EnvironmentId)>,
    running: BTreeSet<EnvironmentId>,
    out_of_memory: BTreeSet<EnvironmentId>,
    memory: Option<HostMemory>,
    failing: HashMap<Step, String>,
    refusing_builds: Option<String>,
    refusing_removals: Option<String>,
    unavailable: u32,
    held: HashMap<Step, Arc<Semaphore>>,
    staged: BTreeMap<ImportSource, ImageId>,
    images: BTreeSet<ImageId>,
    started: Vec<BuildSpec>,
    builds: BTreeMap<ProfileDriveId, BuildState>,
    drives: BTreeSet<ProfileDriveId>,
    caches_removed: Vec<OwnerId>,
    storage: Storage,
}

impl FakeWorker {
    /// A worker with nothing running.
    pub fn new() -> Self {
        Self::default()
    }

    /// Stages an image at `source` whose files hash to `image`.
    pub fn stage(&self, source: ImportSource, image: ImageId) {
        self.state().staged.insert(source, image);
    }

    /// The images copied in.
    pub fn images(&self) -> BTreeSet<ImageId> {
        self.state().images.clone()
    }

    /// The builds started, in order.
    pub fn builds_started(&self) -> Vec<BuildSpec> {
        self.state().started.clone()
    }

    /// Ends a running build as `state`; a ready one leaves its drive.
    pub fn finish_build(&self, drive: &ProfileDriveId, state: BuildState) {
        let mut fake = self.state();
        if matches!(state, BuildState::Ready(_)) {
            fake.drives.insert(drive.clone());
        }
        fake.builds.insert(drive.clone(), state);
    }

    /// Forgets the builds it knows of, as a worker that restarted does, keeping its drives.
    pub fn forget_builds(&self) {
        self.state().builds.clear();
    }

    /// The profile drives it has.
    pub fn drives(&self) -> BTreeSet<ProfileDriveId> {
        self.state().drives.clone()
    }

    /// Refuses to start builds, saying `reason`, until [`accept_builds`](Self::accept_builds).
    pub fn refuse_builds(&self, reason: &str) {
        self.state().refusing_builds = Some(reason.to_owned());
    }

    /// Starts builds again.
    pub fn accept_builds(&self) {
        self.state().refusing_builds = None;
    }

    /// Fails to remove profile drives, saying `reason`, until
    /// [`accept_removals`](Self::accept_removals).
    pub fn refuse_removals(&self, reason: &str) {
        self.state().refusing_removals = Some(reason.to_owned());
    }

    /// Removes profile drives again.
    pub fn accept_removals(&self) {
        self.state().refusing_removals = None;
    }

    /// The owners whose build caches were removed, in order.
    pub fn caches_removed(&self) -> Vec<OwnerId> {
        self.state().caches_removed.clone()
    }

    /// Reports `storage` from now on.
    pub fn set_storage(&self, storage: Storage) {
        self.state().storage = storage;
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Fails every later run of `step` with `message`.
    pub fn fail(&self, step: Step, message: &str) {
        self.state().failing.insert(step, message.to_owned());
    }

    /// Stops failing `step`.
    pub fn heal(&self, step: Step) {
        self.state().failing.remove(&step);
    }

    /// Answers the next `calls` runs, or builds started, as unavailable.
    pub fn unavailable(&self, calls: u32) {
        self.state().unavailable = calls;
    }

    /// Makes later runs of `step` wait until [`release`](Self::release) lets one through.
    pub fn hold(&self, step: Step) {
        self.state().held.insert(step, Arc::new(Semaphore::new(0)));
    }

    /// Lets `runs` waiting or later runs of a held `step` through.
    pub fn release(&self, step: Step, runs: usize) {
        if let Some(gate) = self.state().held.get(&step) {
            gate.add_permits(runs);
        }
    }

    /// Forgets a running VM, as if it had died.
    pub fn lose(&self, id: EnvironmentId) {
        self.state().running.remove(&id);
    }

    /// Forgets a running VM, as if the kernel had killed it for lack of memory.
    pub fn run_out_of_memory(&self, id: EnvironmentId) {
        let mut state = self.state();
        state.running.remove(&id);
        state.out_of_memory.insert(id);
    }

    /// Reports `memory` from now on. Until then, it can't say what the host has.
    pub fn set_memory(&self, memory: HostMemory) {
        self.state().memory = Some(memory);
    }

    /// The steps started so far, with their environments, in order. A run still held, answered
    /// as unavailable or failed is listed too.
    pub fn calls(&self) -> Vec<(Step, EnvironmentId)> {
        self.state().calls.clone()
    }

    /// The steps run so far for one environment.
    pub fn steps(&self, id: EnvironmentId) -> Vec<Step> {
        self.calls()
            .into_iter()
            .filter(|(_, environment)| *environment == id)
            .map(|(step, _)| step)
            .collect()
    }
}

#[async_trait]
impl Worker for FakeWorker {
    async fn run(&self, step: Step, environment: &Environment) -> Result<(), WorkerError> {
        let gate = {
            let mut state = self.state();
            state.calls.push((step, environment.id));
            state.held.get(&step).cloned()
        };
        if let Some(gate) = gate {
            // A permit is used up: each release lets one run through.
            gate.acquire()
                .await
                .map_err(|_| WorkerError::Unavailable("the fake was dropped".into()))?
                .forget();
        }
        let mut state = self.state();
        if state.unavailable > 0 {
            state.unavailable -= 1;
            return Err(WorkerError::Unavailable("the fake is unavailable".into()));
        }
        if let Some(message) = state.failing.get(&step) {
            return Err(WorkerError::Failed(message.clone()));
        }
        match step {
            Step::StartVm => {
                state.running.insert(environment.id);
            }
            Step::StopVm => {
                state.running.remove(&environment.id);
            }
            Step::RemoveNetwork => {
                state.out_of_memory.remove(&environment.id);
            }
            _ => {}
        }
        Ok(())
    }

    async fn running(&self) -> Result<BTreeSet<EnvironmentId>, WorkerError> {
        Ok(self.state().running.clone())
    }

    async fn vm_exit(&self, environment: EnvironmentId) -> Result<VmExit, WorkerError> {
        Ok(if self.state().out_of_memory.contains(&environment) {
            VmExit::OutOfMemory
        } else {
            VmExit::Other
        })
    }

    async fn memory(&self) -> Result<HostMemory, WorkerError> {
        self.state()
            .memory
            .ok_or_else(|| WorkerError::Failed("the fake was given no memory".into()))
    }
}

#[async_trait]
impl CatalogWorker for FakeWorker {
    async fn staged_images(&self) -> Result<Vec<StagedImage>, WorkerError> {
        Ok(self
            .state()
            .staged
            .keys()
            .map(|source| StagedImage {
                source: source.clone(),
                bytes: 0,
            })
            .collect())
    }

    async fn import_image(&self, source: &ImportSource) -> Result<ImageId, WorkerError> {
        let mut state = self.state();
        let image = state
            .staged
            .get(source)
            .cloned()
            .ok_or_else(|| WorkerError::Failed(format!("nothing is staged at {source}")))?;
        state.images.insert(image.clone());
        Ok(image)
    }

    async fn remove_image(&self, image: &ImageId) -> Result<(), WorkerError> {
        self.state().images.remove(image);
        Ok(())
    }

    async fn start_build(&self, build: &BuildSpec) -> Result<(), WorkerError> {
        let mut state = self.state();
        if state.unavailable > 0 {
            state.unavailable -= 1;
            return Err(WorkerError::Unavailable("the fake is unavailable".into()));
        }
        let drive = &build.drive;
        if state.drives.contains(drive)
            || matches!(state.builds.get(drive), Some(BuildState::Running))
        {
            return Ok(());
        }
        if let Some(reason) = &state.refusing_builds {
            return Err(WorkerError::Failed(reason.clone()));
        }
        if state
            .builds
            .values()
            .any(|build| matches!(build, BuildState::Running))
        {
            return Err(WorkerError::Failed("another build is running".into()));
        }
        state.started.push(build.clone());
        state.builds.insert(drive.clone(), BuildState::Running);
        Ok(())
    }

    async fn build_status(&self, drive: &ProfileDriveId) -> Result<BuildState, WorkerError> {
        Ok(self
            .state()
            .builds
            .get(drive)
            .cloned()
            .unwrap_or(BuildState::Unknown))
    }

    async fn profile_drives(&self) -> Result<BTreeSet<ProfileDriveId>, WorkerError> {
        Ok(self.state().drives.clone())
    }

    async fn remove_profile_drive(&self, drive: &ProfileDriveId) -> Result<(), WorkerError> {
        let mut state = self.state();
        if let Some(reason) = &state.refusing_removals {
            return Err(WorkerError::Failed(reason.clone()));
        }
        state.drives.remove(drive);
        state.builds.remove(drive);
        Ok(())
    }

    async fn remove_build_cache(&self, owner: &OwnerId) -> Result<(), WorkerError> {
        let mut state = self.state();
        if state
            .builds
            .values()
            .any(|build| matches!(build, BuildState::Running))
        {
            return Err(WorkerError::Failed("a build is running".into()));
        }
        state.caches_removed.push(owner.clone());
        Ok(())
    }

    async fn storage(&self) -> Result<Storage, WorkerError> {
        Ok(self.state().storage)
    }
}

//! `FakeWorker`: a `Worker` and an `ImageWorker` that run nothing, for testing what drives them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use boxface_catalog::{ImageDigest, ImageWorker, ImportSource, StagedImage};
use boxface_core::{Environment, EnvironmentId, ImageId, Step, Worker, WorkerError, async_trait};
use tokio::sync::Semaphore;

/// A worker that records the steps it is asked to run and keeps a set of running VMs: `start_vm`
/// adds one and `stop_vm` removes it. It can fail a step, be unavailable for a number of calls,
/// hold a step until it is released, and lose a VM.
///
/// As an `ImageWorker`, it keeps the images a test stages, each with the digest the test gives
/// it, and moves them in as they are imported.
#[derive(Clone, Debug, Default)]
pub struct FakeWorker {
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Default)]
struct State {
    calls: Vec<(Step, EnvironmentId)>,
    running: BTreeSet<EnvironmentId>,
    failing: HashMap<Step, String>,
    unavailable: u32,
    held: HashMap<Step, Arc<Semaphore>>,
    staged: BTreeMap<ImportSource, ImageDigest>,
    images: BTreeMap<ImageId, ImageDigest>,
}

impl FakeWorker {
    /// A worker with nothing running.
    pub fn new() -> Self {
        Self::default()
    }

    /// Stages an image at `source` whose files hash to `digest`.
    pub fn stage(&self, source: ImportSource, digest: ImageDigest) {
        self.state().staged.insert(source, digest);
    }

    /// The images moved in, by id.
    pub fn images(&self) -> BTreeMap<ImageId, ImageDigest> {
        self.state().images.clone()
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

    /// Answers the next `calls` runs as unavailable.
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
            _ => {}
        }
        Ok(())
    }

    async fn running(&self) -> Result<BTreeSet<EnvironmentId>, WorkerError> {
        Ok(self.state().running.clone())
    }
}

#[async_trait]
impl ImageWorker for FakeWorker {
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

    async fn import_image(
        &self,
        source: &ImportSource,
        image: ImageId,
    ) -> Result<ImageDigest, WorkerError> {
        let mut state = self.state();
        match state.staged.remove(source) {
            Some(digest) => {
                state.images.insert(image, digest.clone());
                Ok(digest)
            }
            None => state
                .images
                .get(&image)
                .cloned()
                .ok_or_else(|| WorkerError::Failed(format!("nothing is staged at {source}"))),
        }
    }

    async fn remove_image(&self, image: ImageId) -> Result<(), WorkerError> {
        self.state().images.remove(&image);
        Ok(())
    }
}

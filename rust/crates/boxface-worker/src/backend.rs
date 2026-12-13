//! What a worker does, and what its calls carry.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use async_trait::async_trait;
use boxface_catalog::{ImageDigest, ImportSource, StagedImage};
use boxface_core::{
    DiskGib, DiskId, Environment, EnvironmentId, ImageId, MemoryMib, OwnerId, ProfileRevisionId,
    Vcpus,
};

/// What a worker does: one method per call of its protocol.
///
/// Every method must be safe to call again, since the lifecycle runs a step again after a
/// restart: creating what exists, or removing what is gone, is done already.
#[async_trait]
pub trait Backend: Send + Sync + 'static {
    /// Creates a data disk of `size`, empty and formatted.
    async fn create_disk(&self, disk: DiskId, size: DiskGib) -> Result<(), BackendError>;

    /// Removes a data disk.
    async fn remove_disk(&self, disk: DiskId) -> Result<(), BackendError>;

    /// Gives an environment its network.
    async fn create_network(&self, environment: EnvironmentId) -> Result<(), BackendError>;

    /// Removes an environment's network, and what the worker keeps for it. Fails while its VM
    /// runs.
    async fn remove_network(&self, environment: EnvironmentId) -> Result<(), BackendError>;

    /// Starts an environment's VM.
    async fn start_vm(&self, vm: &VmSpec) -> Result<(), BackendError>;

    /// Waits until the guest in an environment's VM says it is ready, or the VM exits.
    async fn wait_ready(&self, environment: EnvironmentId) -> Result<(), BackendError>;

    /// Shuts an environment's VM down, and stops it if it doesn't.
    async fn stop_vm(&self, environment: EnvironmentId) -> Result<(), BackendError>;

    /// What the worker has.
    async fn inventory(&self) -> Result<Inventory, BackendError>;

    /// Starts building a profile drive. Done already if the drive exists or its build is
    /// running; fails if another build is running.
    async fn start_build(&self, build: &BuildSpec) -> Result<(), BackendError>;

    /// How a profile's build is going.
    async fn build_status(&self, profile: ProfileRevisionId) -> Result<BuildState, BackendError>;

    /// The profile drives the worker has.
    async fn profile_drives(&self) -> Result<BTreeSet<ProfileRevisionId>, BackendError>;

    /// Removes a profile drive and its build's record. Fails while a running VM has it.
    async fn remove_profile_drive(&self, profile: ProfileRevisionId) -> Result<(), BackendError>;

    /// Removes an owner's build cache. Fails while a build is running.
    async fn remove_build_cache(&self, owner: &OwnerId) -> Result<(), BackendError>;

    /// How the state directory's filesystem is used.
    async fn storage(&self) -> Result<Storage, BackendError>;

    /// The complete images in the imports directory.
    async fn staged_images(&self) -> Result<Vec<StagedImage>, BackendError>;

    /// Copies the image staged at `source` into the images directory as `image`, hashing it,
    /// and removes the staged directory. Done already, with the same digest, if `image` is
    /// there and `source` isn't.
    async fn import_image(
        &self,
        source: &ImportSource,
        image: ImageId,
    ) -> Result<ImageDigest, BackendError>;

    /// Removes an image from the images directory. Done already if it is gone.
    async fn remove_image(&self, image: ImageId) -> Result<(), BackendError>;
}

/// A call the backend didn't do, with why, as the caller will read it.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct BackendError(String);

impl BackendError {
    /// A failure, with why.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// A VM to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VmSpec {
    /// The environment it is for.
    pub environment: EnvironmentId,
    /// Its data disk.
    pub disk: DiskId,
    /// The image it boots.
    pub image: ImageId,
    /// The profile drive it mounts, if any.
    pub profile: Option<ProfileRevisionId>,
    /// Its vCPUs.
    pub vcpus: Vcpus,
    /// Its memory.
    pub memory: MemoryMib,
}

impl From<&Environment> for VmSpec {
    fn from(environment: &Environment) -> Self {
        Self {
            environment: environment.id,
            disk: environment.disk.id,
            image: environment.image,
            profile: environment.profile,
            vcpus: environment.resources.vcpus,
            memory: environment.resources.memory,
        }
    }
}

/// What a worker has.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inventory {
    /// Environments with a network.
    pub networks: BTreeSet<EnvironmentId>,
    /// Running VMs, by environment.
    pub vms: BTreeMap<EnvironmentId, VmState>,
    /// Data disks.
    pub disks: BTreeSet<DiskId>,
}

/// How far a running VM is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VmState {
    /// The guest hasn't said it is ready yet.
    Booting,
    /// The guest said it is ready.
    Ready,
}

/// A profile drive to build: a Nix flake whose Home Manager configuration goes on the drive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildSpec {
    /// The profile revision the drive is for.
    pub profile: ProfileRevisionId,
    /// Whose build cache to use: builds of one owner share their Nix store.
    pub owner: OwnerId,
    /// The flake.
    pub flake: Flake,
    /// Dotfiles to put in the home, if any.
    pub dotfiles: Option<Dotfiles>,
    /// The builder VM's vCPUs.
    pub vcpus: Vcpus,
    /// The builder VM's memory.
    pub memory: MemoryMib,
    /// How long the build may run before it is stopped.
    pub timeout: Duration,
}

/// The files of a profile's flake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flake {
    /// `flake.nix`.
    pub nix: String,
    /// `flake.lock`.
    pub lock: String,
    /// `user.nix`, the user's own Home Manager module, if any.
    pub user: Option<String>,
}

/// A dotfiles repository to put in the home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dotfiles {
    /// Where to clone it from.
    pub repository: String,
    /// The branch, tag or commit.
    pub reference: String,
}

/// How a profile's build is going.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildState {
    /// The worker knows nothing of it.
    Unknown,
    /// It is running.
    Running,
    /// It built the drive.
    Ready(BuildReport),
    /// It failed, and left no drive.
    Failed(BuildFailure),
}

/// What a build that succeeded made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildReport {
    /// Home Manager's generation in the drive.
    pub home_path: String,
    /// The size of what the drive holds, in MiB.
    pub closure_mib: u64,
    /// The dotfiles commit it used, if it had dotfiles.
    pub dotfiles_commit: Option<String>,
    /// The end of its log.
    pub log_tail: String,
}

/// Why a build failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildFailure {
    /// What went wrong.
    pub error: String,
    /// The end of its log, or of the builder VM's console.
    pub log_tail: String,
    /// The dotfiles commit it used, if it got that far.
    pub dotfiles_commit: Option<String>,
}

/// How the state directory's filesystem is used, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Storage {
    /// The filesystem's size.
    pub total: u64,
    /// What is free on it.
    pub free: u64,
    /// Taken by images.
    pub images: u64,
    /// Taken by profile drives.
    pub profile_drives: u64,
    /// Taken by build caches.
    pub build_caches: u64,
    /// Taken by data disks.
    pub data_disks: u64,
}

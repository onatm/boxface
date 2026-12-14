//! What a worker does, and what its calls carry.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use boxface_catalog::{BuildSpec, BuildState, ImportSource, StagedImage, Storage};
use boxface_core::{
    DiskGib, DiskId, Environment, EnvironmentId, ImageId, MemoryMib, OwnerId, ProfileDriveId, Vcpus,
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

    /// Where the guest agent of an environment's running VM is reached. Fails while its VM
    /// isn't running.
    async fn guest_socket(&self, environment: EnvironmentId) -> Result<GuestSocket, BackendError>;

    /// Shuts an environment's VM down, and stops it if it doesn't.
    async fn stop_vm(&self, environment: EnvironmentId) -> Result<(), BackendError>;

    /// What the worker has.
    async fn inventory(&self) -> Result<Inventory, BackendError>;

    /// Starts building a profile drive. Done already if the drive exists or its build is
    /// running; fails if another build is running.
    async fn start_build(&self, build: &BuildSpec) -> Result<(), BackendError>;

    /// How a drive's build is going.
    async fn build_status(&self, drive: &ProfileDriveId) -> Result<BuildState, BackendError>;

    /// The profile drives the worker has.
    async fn profile_drives(&self) -> Result<BTreeSet<ProfileDriveId>, BackendError>;

    /// Removes a profile drive and its build's record. Fails while a running VM has it.
    async fn remove_profile_drive(&self, drive: &ProfileDriveId) -> Result<(), BackendError>;

    /// Removes an owner's build cache. Fails while a build is running.
    async fn remove_build_cache(&self, owner: &OwnerId) -> Result<(), BackendError>;

    /// How the state directory's filesystem is used.
    async fn storage(&self) -> Result<Storage, BackendError>;

    /// The complete images in the imports directory.
    async fn staged_images(&self) -> Result<Vec<StagedImage>, BackendError>;

    /// Copies the image staged at `source` into the images directory, hashing it, and returns
    /// its id, its digest. Done already if the images directory has it. The staged directory
    /// is left as it was.
    async fn import_image(&self, source: &ImportSource) -> Result<ImageId, BackendError>;

    /// Removes an image from the images directory. Done already if it is gone.
    async fn remove_image(&self, image: &ImageId) -> Result<(), BackendError>;
}

/// Where a VM's guest agent is reached: through Firecracker's vsock Unix socket, with its
/// `CONNECT` handshake, to the guest agent's port, as `boxface_client::connect::firecracker`
/// connects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestSocket {
    /// The vsock Unix socket.
    pub path: std::path::PathBuf,
    /// The guest agent's vsock port.
    pub port: u32,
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
    pub profile: Option<ProfileDriveId>,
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
            image: environment.image.clone(),
            profile: environment.profile.clone(),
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

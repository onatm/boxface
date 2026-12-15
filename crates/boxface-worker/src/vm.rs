//! What the worker's calls carry: VMs to start, where their guest agents are, and what a
//! worker has.

use std::collections::{BTreeMap, BTreeSet};

use boxface_core::{DiskId, Environment, EnvironmentId, ImageId, MemoryMib, ProfileDriveId, Vcpus};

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

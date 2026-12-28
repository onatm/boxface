//! Environments, their data disks, and their states.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    DiskGib, DiskId, EnvironmentId, EnvironmentName, ImageId, OwnerId, ProfileDriveId, Resources,
};

/// A VM with a data disk of its own, as the store holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Environment {
    /// Its id.
    pub id: EnvironmentId,
    /// Whose it is.
    pub owner: OwnerId,
    /// Its name, unique among its owner's environments that aren't deleted.
    pub name: EnvironmentName,
    /// The image it boots, resolved from an alias when it was created.
    pub image: ImageId,
    /// The profile revision applied to it, if any.
    pub profile: Option<ProfileDriveId>,
    /// What it is given.
    pub resources: Resources,
    /// Its data disk.
    pub disk: DataDisk,
    /// What the last request asked for.
    pub desired: DesiredState,
    /// What it was last seen to be.
    pub observed: ObservedState,
    /// When it was created.
    pub created_at: Timestamp,
    /// When it last changed.
    pub updated_at: Timestamp,
}

/// An environment's data disk: what survives the VM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataDisk {
    /// Its id.
    pub id: DiskId,
    /// Its size.
    pub size: DiskGib,
    /// Whether it is still kept.
    pub retention: Retention,
}

/// Whether a data disk is kept. A retained disk still counts against capacity until it is
/// purged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Retention {
    /// In use by its environment.
    Attached,
    /// Kept after its environment was deleted.
    Retained,
    /// Removed.
    Purged,
}

/// What the last request asked an environment to be. The latest request sets it, while the
/// operations sent before it still run, one at a time, in the order they came.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesiredState {
    /// Running.
    Running,
    /// Stopped, with its disk kept.
    Stopped,
    /// Deleted. Nothing more can be asked of it, except to purge a retained disk.
    Deleted,
}

/// What an environment was last seen to be.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum ObservedState {
    /// Created, before anything ran.
    Pending,
    /// Its VM is starting.
    Starting,
    /// Its VM is running and ready.
    Running,
    /// Its VM is stopping.
    Stopping,
    /// Its VM is stopped, and, if it stopped without being asked, why.
    Stopped {
        /// Why it stopped without being asked, if it did.
        cause: Option<StopCause>,
    },
    /// It is being deleted.
    Deleting,
    /// It is deleted.
    Deleted,
    /// Something failed that left it in a state nothing could clean up.
    Error {
        /// What failed.
        message: String,
    },
}

/// Why an environment stopped without being asked to.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "cause")]
pub enum StopCause {
    /// It was running, and then its VM was found gone.
    VmLost,
    /// It was running, and the kernel killed its VM because the host, or the VM's own limit, ran
    /// out of memory.
    OutOfMemory,
    /// Creating or starting it failed, and what had started was cleaned up.
    StartFailed {
        /// What failed.
        message: String,
    },
}

impl ObservedState {
    /// Stopped, as asked.
    pub fn stopped() -> Self {
        Self::Stopped { cause: None }
    }
}

//! What a profile build is asked for and what it reports, and how the host's storage is used.

use std::time::Duration;

use boxface_core::{MemoryMib, ProfileDriveId, Vcpus};
use serde::{Deserialize, Serialize};

use crate::BuildInputs;

/// A profile drive to build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildSpec {
    /// The drive, which is its inputs' [`drive`](BuildInputs::drive).
    pub drive: ProfileDriveId,
    /// What it is built from.
    pub inputs: BuildInputs,
    /// What the builder VM may use.
    pub limits: BuildLimits,
}

/// What a builder VM may use: the app states each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildLimits {
    /// Its vCPUs.
    pub vcpus: Vcpus,
    /// Its memory.
    pub memory: MemoryMib,
    /// How long a build may run before it is stopped.
    pub timeout: Duration,
}

/// How a drive's build is going, as the worker knows it.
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildFailure {
    /// What went wrong.
    pub error: String,
    /// The end of its log, or of the builder VM's console.
    pub log_tail: String,
    /// The dotfiles commit it used, if it got that far.
    pub dotfiles_commit: Option<String>,
}

/// How the worker's state directory's filesystem is used, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    /// What the data disks may come to take, each full. `None` from a worker that doesn't say.
    pub data_disks_full: Option<u64>,
    /// The largest data disk that could be made now, with every sparse file made full and the
    /// space the worker keeps free. `None` from a worker that doesn't say.
    pub largest_disk: Option<u64>,
}

//! `CatalogWorker`: what the catalog asks of the worker, which owns the images directory,
//! profile drives and build caches.

use std::collections::BTreeSet;

use async_trait::async_trait;
use boxface_core::{ImageId, OwnerId, ProfileDriveId, WorkerError};

use crate::{BuildSpec, BuildState, ImportSource, Storage};

/// An image staged in the worker's imports directory, ready to import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedImage {
    /// Its directory there.
    pub source: ImportSource,
    /// The size of its files, in bytes.
    pub bytes: u64,
}

/// What the catalog asks of the worker, which runs as root and owns images, profile drives and
/// build caches. `boxface_worker::WorkerClient` implements it; `boxface_testing::FakeWorker`
/// fakes it.
#[async_trait]
pub trait CatalogWorker: Send + Sync {
    /// The complete images in the imports directory: directories with a `vmlinux` and a
    /// `rootfs.ext4`, both regular files.
    async fn staged_images(&self) -> Result<Vec<StagedImage>, WorkerError>;

    /// Copies the image staged at `source` into the images directory, hashing it, and returns
    /// its id, its digest. Done already if the images directory has it. The staged directory
    /// is left as it was.
    async fn import_image(&self, source: &ImportSource) -> Result<ImageId, WorkerError>;

    /// Removes an image from the images directory. Done already if it is gone.
    async fn remove_image(&self, image: &ImageId) -> Result<(), WorkerError>;

    /// Starts building a profile drive. Done already if the drive exists or its build is
    /// running; fails if another build is running.
    async fn start_build(&self, build: &BuildSpec) -> Result<(), WorkerError>;

    /// How a drive's build is going.
    async fn build_status(&self, drive: &ProfileDriveId) -> Result<BuildState, WorkerError>;

    /// The profile drives the worker has.
    async fn profile_drives(&self) -> Result<BTreeSet<ProfileDriveId>, WorkerError>;

    /// Removes a profile drive and its build's record. Fails while a running VM has it.
    async fn remove_profile_drive(&self, drive: &ProfileDriveId) -> Result<(), WorkerError>;

    /// Removes an owner's build cache. Fails while a build is running.
    async fn remove_build_cache(&self, owner: &OwnerId) -> Result<(), WorkerError>;

    /// How the worker's state directory's filesystem is used.
    async fn storage(&self) -> Result<Storage, WorkerError>;
}

//! `ImageWorker`: what the catalog asks of the worker, which owns the images directory.

use async_trait::async_trait;
use boxface_core::{ImageId, WorkerError};

use crate::{ImageDigest, ImportSource};

/// An image staged in the worker's imports directory, ready to import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedImage {
    /// Its directory there.
    pub source: ImportSource,
    /// The size of its files, in bytes.
    pub bytes: u64,
}

/// Moves images into the worker's images directory and out of it. The worker runs as root and
/// owns that directory, so the catalog, which doesn't, asks it. `boxface_worker::WorkerClient`
/// implements it; `boxface_testing::FakeWorker` fakes it.
#[async_trait]
pub trait ImageWorker: Send + Sync {
    /// The complete images in the imports directory: directories with a `vmlinux` and a
    /// `rootfs.ext4`, both regular files.
    async fn staged_images(&self) -> Result<Vec<StagedImage>, WorkerError>;

    /// Hashes the image staged at `source`, moves it into the images directory as `image`, and
    /// returns its digest. Done already, with the same digest, if `image` is there and `source`
    /// isn't.
    async fn import_image(
        &self,
        source: &ImportSource,
        image: ImageId,
    ) -> Result<ImageDigest, WorkerError>;

    /// Removes an image from the images directory. Done already if it is gone.
    async fn remove_image(&self, image: ImageId) -> Result<(), WorkerError>;
}

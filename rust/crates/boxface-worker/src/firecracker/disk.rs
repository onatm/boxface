//! Data disks: sparse ext4 files, one per environment, owned by the VM user.

use std::os::unix::fs::chown;

use boxface_core::{DiskGib, DiskId};

use super::{Firecracker, command, exists, io, remove_file};
use crate::BackendError;

impl Firecracker {
    pub(super) async fn create_disk(
        &self,
        disk: DiskId,
        size: DiskGib,
    ) -> Result<(), BackendError> {
        let path = self.disk_path(disk);
        if exists(&path).await? {
            return Ok(());
        }
        self.require_free(
            "a data disk",
            u64::from(size.get()),
            self.config.min_free_gib,
        )?;
        // Made under another name and renamed when done, so a disk that exists is whole.
        let partial = path.with_extension("ext4.partial");
        remove_file(&partial).await?;
        let file = tokio::fs::File::create_new(&partial)
            .await
            .map_err(|e| io(&partial, e))?;
        file.set_len(u64::from(size.get()) << 30)
            .await
            .map_err(|e| io(&partial, e))?;
        drop(file);
        let made = async {
            command::run(
                "mkfs.ext4",
                [
                    "-q".as_ref(),
                    "-L".as_ref(),
                    "boxface-data".as_ref(),
                    partial.as_os_str(),
                ],
            )
            .await?;
            chown(&partial, Some(self.vm_uid), Some(self.vm_gid)).map_err(|e| io(&partial, e))?;
            tokio::fs::rename(&partial, &path)
                .await
                .map_err(|e| io(&path, e))
        }
        .await;
        if made.is_err() {
            remove_file(&partial).await?;
        }
        made
    }

    pub(super) async fn remove_disk(&self, disk: DiskId) -> Result<(), BackendError> {
        let path = self.disk_path(disk);
        remove_file(&path.with_extension("ext4.partial")).await?;
        remove_file(&path).await
    }

    /// The filesystem of the state directory: its size, and what is free, in bytes.
    pub(super) fn filesystem(&self) -> Result<(u64, u64), BackendError> {
        let stat = nix::sys::statvfs::statvfs(&self.config.state)
            .map_err(|e| BackendError::new(format!("{}: {e}", self.config.state.display())))?;
        // The block counts are u64 on Linux and narrower elsewhere.
        #[allow(clippy::useless_conversion)]
        let (total, free) = (
            u64::from(stat.blocks()) * stat.fragment_size(),
            u64::from(stat.blocks_available()) * stat.fragment_size(),
        );
        Ok((total, free))
    }

    /// Fails unless `gib` more for `what` would leave `min_free_gib` free.
    pub(super) fn require_free(
        &self,
        what: &str,
        gib: u64,
        min_free_gib: u64,
    ) -> Result<(), BackendError> {
        let (_, free) = self.filesystem()?;
        if free < (gib + min_free_gib) << 30 {
            return Err(BackendError::new(format!(
                "not enough free space for {what} of {gib} GiB: {} GiB free, and {min_free_gib} GiB must stay free",
                free >> 30
            )));
        }
        Ok(())
    }
}

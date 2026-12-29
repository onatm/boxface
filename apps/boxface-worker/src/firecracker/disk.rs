//! Data disks: sparse ext4 files, one per environment, owned by the VM user.

use std::io::ErrorKind;
use std::os::unix::fs::{MetadataExt, chown};
use std::path::Path;

use boxface_core::{DiskGib, DiskId};

use super::{Firecracker, command, exists, io, remove_file};
use crate::BackendError;

const GIB: u64 = 1 << 30;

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
        let bytes = u64::from(size.get()) * GIB;
        let _one_at_a_time = self.allocating_space.lock().await;
        self.require_space(
            "a data disk",
            &self.config.state,
            bytes,
            self.config.min_free_gib,
        )?;
        // Made under another name and renamed when done, so a disk that exists is whole.
        let partial = path.with_extension("ext4.partial");
        remove_file(&partial).await?;
        let file = tokio::fs::File::create_new(&partial)
            .await
            .map_err(|e| io(&partial, e))?;
        file.set_len(bytes).await.map_err(|e| io(&partial, e))?;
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

    /// The largest data disk [`require_space`](Self::require_space) would let through now.
    pub(super) fn largest_disk(&self) -> Result<u64, BackendError> {
        let (_, free) = filesystem(&self.config.state)?;
        Ok(free
            .saturating_sub(self.promised_space()?)
            .saturating_sub(self.config.min_free_gib.saturating_mul(GIB)))
    }

    /// How much more the sparse files made may take.
    fn promised_space(&self) -> Result<u64, BackendError> {
        // Nothing writes to a profile drive once it is published.
        Ok(growth(&self.disks_dir(), "")?
            .saturating_add(growth(&self.caches_dir(), "")?)
            .saturating_add(growth(&self.profiles_dir(), ".partial")?))
    }

    /// Fails unless `bytes` more for `what`, on the filesystem `at` is on, would leave
    /// `min_free_gib` free there once every sparse file made has grown to its size. The caller
    /// holds `allocating_space` until its files are made, so that the next one counts them.
    pub(super) fn require_space(
        &self,
        what: &str,
        at: &Path,
        bytes: u64,
        min_free_gib: u64,
    ) -> Result<(), BackendError> {
        let device = |path: &Path| {
            std::fs::metadata(path)
                .map(|meta| meta.dev())
                .map_err(|e| io(path, e))
        };
        // The sparse files are all in the state directory.
        let promised = if device(at)? == device(&self.config.state)? {
            self.promised_space()?
        } else {
            0
        };
        let (_, free) = filesystem(at)?;
        let left = free.saturating_sub(promised);
        if left < bytes.saturating_add(min_free_gib.saturating_mul(GIB)) {
            // What is left stays the same while guests write to their disks, and so does this.
            return Err(BackendError::new(format!(
                "not enough free space for {what} of {} GiB: {} GiB would be free with the disks \
                 and build caches already made full, and {min_free_gib} GiB must stay free",
                bytes.div_ceil(GIB),
                left / GIB
            )));
        }
        Ok(())
    }
}

/// The filesystem `path` is on: its size, and what is free, in bytes.
pub(super) fn filesystem(path: &Path) -> Result<(u64, u64), BackendError> {
    let stat = nix::sys::statvfs::statvfs(path)
        .map_err(|e| BackendError::new(format!("{}: {e}", path.display())))?;
    // The block counts are u64 on Linux and narrower elsewhere.
    #[allow(clippy::useless_conversion)]
    let (total, free) = (
        u64::from(stat.blocks()) * stat.fragment_size(),
        u64::from(stat.blocks_available()) * stat.fragment_size(),
    );
    Ok((total, free))
}

/// How much more the files in `dir` whose names end in `suffix` may take, sparse as they are:
/// their sizes less what they take now.
pub(super) fn growth(dir: &Path, suffix: &str) -> Result<u64, BackendError> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0),
        entries => entries.map_err(|e| io(dir, e))?,
    };
    let mut growth = 0u64;
    for entry in entries {
        let entry = entry.map_err(|e| io(dir, e))?;
        if !entry.file_name().to_string_lossy().ends_with(suffix) {
            continue;
        }
        let meta = match entry.metadata() {
            // Removed since the directory was read.
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            meta => meta.map_err(|e| io(&entry.path(), e))?,
        };
        if meta.is_file() {
            growth = growth.saturating_add(meta.len().saturating_sub(meta.blocks() * 512));
        }
    }
    Ok(growth)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_sparse_file_can_grow_to_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let sparse = std::fs::File::create(dir.path().join("a.ext4")).unwrap();
        sparse.set_len(GIB).unwrap();
        std::fs::write(dir.path().join("full.img"), vec![1; 1 << 20]).unwrap();
        std::fs::create_dir(dir.path().join("directory")).unwrap();
        assert_eq!(growth(dir.path(), "").unwrap(), GIB);

        let partial = std::fs::File::create(dir.path().join("b.img.partial")).unwrap();
        partial.set_len(2 * GIB).unwrap();
        assert_eq!(growth(dir.path(), ".partial").unwrap(), 2 * GIB);
        assert_eq!(growth(dir.path(), "").unwrap(), 3 * GIB);
    }

    #[test]
    fn a_directory_not_made_yet_has_nothing_to_grow() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(growth(&dir.path().join("cache"), "").unwrap(), 0);
    }

    #[test]
    fn space_promised_to_a_disk_is_not_given_out_again() {
        let state = tempfile::tempdir().unwrap();
        let worker = crate::firecracker::vm::tests::backend_at(state.path());
        std::fs::create_dir(worker.disks_dir()).unwrap();
        let (_, free) = filesystem(state.path()).unwrap();
        let most = free / 10 * 6;
        let ask = || worker.require_space("a data disk", state.path(), most, 0);
        ask().unwrap();
        // It takes nothing yet, and the same again no longer fits.
        let disk = std::fs::File::create(worker.disks_dir().join("a.ext4")).unwrap();
        disk.set_len(most).unwrap();
        let refused = ask().unwrap_err().to_string();
        assert!(
            refused.starts_with("not enough free space for a data disk"),
            "{refused}"
        );
    }

    #[test]
    fn the_largest_disk_leaves_what_is_promised_and_kept_free() {
        let state = tempfile::tempdir().unwrap();
        let worker = crate::firecracker::vm::tests::backend_at(state.path());
        std::fs::create_dir(worker.disks_dir()).unwrap();
        let before = worker.largest_disk().unwrap();
        let (_, free) = filesystem(state.path()).unwrap();
        // Others write to this filesystem while the test runs.
        let near = |a: u64, b: u64| a.abs_diff(b) < GIB;
        let kept = worker.config.min_free_gib * GIB;
        assert!(
            near(before, free.saturating_sub(kept)),
            "{before} of {free}"
        );

        let disk = std::fs::File::create(worker.disks_dir().join("a.ext4")).unwrap();
        disk.set_len(before / 2).unwrap();
        let after = worker.largest_disk().unwrap();
        assert!(near(after, before - before / 2), "{after} of {before}");
    }
}

//! Images: imported from the imports directory into the images directory, and removed.
//!
//! The worker runs as root and an admin stages images as another user, so an import never
//! trusts the staged files' paths or owners. Each file is opened without following a link,
//! must be a regular file with one link, and is hashed as it is copied into a directory root
//! makes; that directory is renamed into place once complete. Whoever staged the files can't
//! change the image afterwards, and a link can't point the worker at another file.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use boxface_catalog::{ImageDigest, ImportSource, StagedImage};
use boxface_core::ImageId;
use nix::fcntl::{OFlag, openat};
use nix::sys::stat::Mode;
use sha2::{Digest, Sha256};

use super::Firecracker;
use crate::BackendError;

/// An image's files, in the order they are hashed.
const FILES: [&str; 2] = ["vmlinux", "rootfs.ext4"];

impl Firecracker {
    pub(super) async fn staged_images(&self) -> Result<Vec<StagedImage>, BackendError> {
        let imports = self.config.imports.clone();
        blocking(move || staged(&imports)).await
    }

    pub(super) async fn import_image(
        &self,
        source: &ImportSource,
        image: ImageId,
    ) -> Result<ImageDigest, BackendError> {
        let (imports, images, min_free_gib) = (
            self.config.imports.clone(),
            self.config.images.clone(),
            self.config.import_min_free_gib,
        );
        let source = source.clone();
        blocking(move || import(&imports.join(source.as_str()), &images, image, min_free_gib)).await
    }

    pub(super) async fn remove_image(&self, image: ImageId) -> Result<(), BackendError> {
        let dir = self.config.images.join(image.to_string());
        blocking(move || match fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(failed(&dir, e)),
            _ => Ok(()),
        })
        .await
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, BackendError> + Send + 'static,
) -> Result<T, BackendError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| BackendError::new(format!("the image task failed: {e}")))?
}

fn failed(path: &Path, error: impl std::fmt::Display) -> BackendError {
    BackendError::new(format!("{}: {error}", path.display()))
}

fn staged(imports: &Path) -> Result<Vec<StagedImage>, BackendError> {
    let mut staged = Vec::new();
    for entry in fs::read_dir(imports).map_err(|e| failed(imports, e))? {
        let entry = entry.map_err(|e| failed(imports, e))?;
        let Some(source) = entry
            .file_name()
            .to_str()
            .and_then(|name| ImportSource::try_from(name).ok())
        else {
            continue;
        };
        // Complete images only, as an import would take them.
        if let Ok(files) = open_staged(&entry.path()) {
            let bytes = files.iter().map(|(_, size)| size).sum();
            staged.push(StagedImage { source, bytes });
        }
    }
    staged.sort_by(|a, b| a.source.cmp(&b.source));
    Ok(staged)
}

/// The staged image's files, opened, with their sizes.
fn open_staged(source: &Path) -> Result<Vec<(File, u64)>, BackendError> {
    let dir: OwnedFd = nix::fcntl::open(
        source,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| failed(source, format!("not a directory: {e}")))?;
    FILES
        .iter()
        .map(|name| {
            let path = source.join(name);
            let fd = openat(
                &dir,
                *name,
                OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| failed(&path, e))?;
            let file = File::from(fd);
            let meta = file.metadata().map_err(|e| failed(&path, e))?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(failed(&path, "must be a regular file with one link"));
            }
            Ok((file, meta.len()))
        })
        .collect()
}

fn import(
    source: &Path,
    images: &Path,
    image: ImageId,
    min_free_gib: u64,
) -> Result<ImageDigest, BackendError> {
    let dest = images.join(image.to_string());
    if dest.exists() && !source.exists() {
        // Imported already: a call sent again.
        return digest_of(&dest);
    }
    let files = open_staged(source)?;
    let bytes: u64 = files.iter().map(|(_, size)| size).sum();
    require_free(images, bytes, min_free_gib)?;

    let partial = images.join(format!(".{image}.partial"));
    if partial.exists() {
        fs::remove_dir_all(&partial).map_err(|e| failed(&partial, e))?;
    }
    fs::create_dir(&partial).map_err(|e| failed(&partial, e))?;
    fs::set_permissions(&partial, fs::Permissions::from_mode(0o755))
        .map_err(|e| failed(&partial, e))?;
    let mut hasher = Sha256::new();
    for (name, (mut file, _)) in FILES.iter().zip(files) {
        let path = partial.join(name);
        let mut copy = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&path)
            .map_err(|e| failed(&path, e))?;
        hasher.update(format!("{name}\n").as_bytes());
        copy_hashing(&mut file, &mut copy, &mut hasher).map_err(|e| failed(&path, e))?;
        copy.sync_all().map_err(|e| failed(&path, e))?;
    }
    fs::rename(&partial, &dest).map_err(|e| failed(&dest, e))?;
    fs::remove_dir_all(source).map_err(|e| failed(source, e))?;
    hex_digest(hasher)
}

/// The digest of an image already in the images directory.
fn digest_of(dir: &Path) -> Result<ImageDigest, BackendError> {
    let mut hasher = Sha256::new();
    for name in FILES {
        let path: PathBuf = dir.join(name);
        let mut file = File::open(&path).map_err(|e| failed(&path, e))?;
        hasher.update(format!("{name}\n").as_bytes());
        copy_hashing(&mut file, &mut io::sink(), &mut hasher).map_err(|e| failed(&path, e))?;
    }
    hex_digest(hasher)
}

fn copy_hashing(from: &mut impl Read, to: &mut impl Write, hasher: &mut Sha256) -> io::Result<()> {
    let mut buffer = vec![0; 1 << 20];
    loop {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            return Ok(());
        }
        let chunk = buffer.get(..n).unwrap_or_default();
        hasher.update(chunk);
        to.write_all(chunk)?;
    }
}

fn hex_digest(hasher: Sha256) -> Result<ImageDigest, BackendError> {
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    ImageDigest::try_from(format!("sha256:{hex}")).map_err(|e| BackendError::new(e.to_string()))
}

/// Fails unless copying `bytes` into `images` would leave `min_free_gib` free there.
fn require_free(images: &Path, bytes: u64, min_free_gib: u64) -> Result<(), BackendError> {
    let stat = nix::sys::statvfs::statvfs(images).map_err(|e| failed(images, e))?;
    // The block counts are u64 on Linux and narrower elsewhere.
    #[allow(clippy::useless_conversion)]
    let free = u64::from(stat.blocks_available()) * stat.fragment_size();
    if free < bytes + (min_free_gib << 30) {
        return Err(BackendError::new(format!(
            "not enough free space to import an image of {} MiB: {} GiB free, and {min_free_gib} GiB must stay free",
            bytes >> 20,
            free >> 30
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn stage(imports: &Path, name: &str) -> PathBuf {
        let source = imports.join(name);
        fs::create_dir(&source).unwrap();
        fs::write(source.join("vmlinux"), b"kernel").unwrap();
        fs::write(source.join("rootfs.ext4"), b"root").unwrap();
        source
    }

    #[test]
    fn an_import_copies_hashes_and_takes_the_staged_files_away() {
        let (imports, images) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let source = stage(imports.path(), "base");
        let image = ImageId::new();
        let digest = import(&source, images.path(), image, 0).unwrap();
        // Go's digest: each file's name and a newline, then its contents.
        let mut hasher = Sha256::new();
        hasher.update(b"vmlinux\nkernelrootfs.ext4\nroot");
        assert_eq!(digest, hex_digest(hasher).unwrap());
        let dest = images.path().join(image.to_string());
        assert_eq!(fs::read(dest.join("rootfs.ext4")).unwrap(), b"root");
        let mode = fs::metadata(dest.join("vmlinux"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o644);
        assert!(!source.exists());
        // Sent again, it is done already.
        assert_eq!(import(&source, images.path(), image, 0).unwrap(), digest);
    }

    #[test]
    fn a_link_in_the_staged_image_is_refused() {
        let (imports, images) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let elsewhere = tempfile::tempdir().unwrap();
        fs::write(elsewhere.path().join("secret"), b"secret").unwrap();

        let symlinked = stage(imports.path(), "symlinked");
        fs::remove_file(symlinked.join("rootfs.ext4")).unwrap();
        std::os::unix::fs::symlink(
            elsewhere.path().join("secret"),
            symlinked.join("rootfs.ext4"),
        )
        .unwrap();
        let hard = stage(imports.path(), "hard");
        fs::remove_file(hard.join("rootfs.ext4")).unwrap();
        fs::hard_link(elsewhere.path().join("secret"), hard.join("rootfs.ext4")).unwrap();
        let linked_dir = imports.path().join("linked-dir");
        std::os::unix::fs::symlink(stage(elsewhere.path(), "real"), &linked_dir).unwrap();

        for source in [symlinked, hard, linked_dir] {
            let error = import(&source, images.path(), ImageId::new(), 0).unwrap_err();
            assert!(source.exists(), "{error}");
        }
        assert_eq!(fs::read_dir(images.path()).unwrap().count(), 0);
        let listed: Vec<String> = staged(imports.path())
            .unwrap()
            .into_iter()
            .map(|image| image.source.to_string())
            .collect();
        assert!(listed.is_empty(), "{listed:?}");
    }

    #[test]
    fn staged_lists_complete_images_by_name() {
        let imports = tempfile::tempdir().unwrap();
        stage(imports.path(), "b");
        stage(imports.path(), "a");
        fs::create_dir(imports.path().join("incomplete")).unwrap();
        stage(imports.path(), "Not-A-Source");
        let listed: Vec<(String, u64)> = staged(imports.path())
            .unwrap()
            .into_iter()
            .map(|image| (image.source.to_string(), image.bytes))
            .collect();
        assert_eq!(listed, vec![("a".into(), 10), ("b".into(), 10)]);
    }
}

//! `Keeper`: what seals a secret's value before it is stored, and opens it again; and
//! `KeyFile`, the keeper with a key in a file.

use std::fmt;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chacha20poly1305::aead::{Aead, Generate, Key, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use zeroize::Zeroizing;

/// A value as a [`Keeper`] sealed it: what is stored, never the value itself.
#[derive(Clone, PartialEq, Eq)]
pub struct Sealed(Vec<u8>);

impl Sealed {
    /// Bytes a keeper sealed, as a store read them back.
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// The bytes, as a store keeps them.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Sealed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sealed({} bytes)", self.0.len())
    }
}

/// Why a keeper didn't seal or open a value.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct KeeperError(String);

impl KeeperError {
    /// An error that says `why`.
    pub fn new(why: impl Into<String>) -> Self {
        Self(why.into())
    }
}

/// Seals values with a key the store never holds, and opens them again. A value is sealed
/// *bound to* what it belongs to: opening it with anything else fails, so a sealed value can't
/// be moved to another secret or owner. [`KeyFile`] is the keeper with a key in a file; one
/// with a key management service implements this the same way.
#[async_trait]
pub trait Keeper: Send + Sync {
    /// Seals `value`, bound to `bound_to`.
    async fn seal(&self, value: &[u8], bound_to: &[u8]) -> Result<Sealed, KeeperError>;

    /// Opens `sealed`, which must have been sealed by this keeper's key, bound to `bound_to`.
    async fn open(
        &self,
        sealed: &Sealed,
        bound_to: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, KeeperError>;
}

/// Why a key file couldn't be read or made.
#[derive(Debug, thiserror::Error)]
pub enum KeyFileError {
    /// Reading or writing it failed.
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    /// It holds a number of bytes that isn't a key's.
    #[error("{0}: holds {1} bytes, where a key is {KEY_BYTES}")]
    Length(PathBuf, usize),
    /// Others than its owner may read or write it.
    #[error("{0}: its mode is {1:o}; only its owner may read it (0600 or 0400)")]
    Open(PathBuf, u32),
}

/// The bytes a key file holds.
pub const KEY_BYTES: usize = 32;

/// The size of the random nonce at the start of each sealed value.
const NONCE_BYTES: usize = 24;

/// A keeper with a 32-byte key in a file only its owner may read. It seals with
/// XChaCha20-Poly1305: each value with a random 24-byte nonce, which is stored before it.
#[derive(Clone)]
pub struct KeyFile {
    cipher: XChaCha20Poly1305,
}

impl fmt::Debug for KeyFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyFile").finish_non_exhaustive()
    }
}

impl KeyFile {
    /// Reads the key at `path`, which only its owner may read or write.
    pub fn open(path: &Path) -> Result<Self, KeyFileError> {
        let io = |e| KeyFileError::Io(path.to_owned(), e);
        let mode = std::fs::metadata(path).map_err(io)?.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(KeyFileError::Open(path.to_owned(), mode));
        }
        let key = Zeroizing::new(std::fs::read(path).map_err(io)?);
        let cipher = XChaCha20Poly1305::new_from_slice(&key)
            .map_err(|_| KeyFileError::Length(path.to_owned(), key.len()))?;
        Ok(Self { cipher })
    }

    /// Makes a new random key at `path`, mode 0600, and returns its keeper. Refuses a path
    /// that is there already, so a key is never replaced: the values it sealed would be lost.
    pub fn create(path: &Path) -> Result<Self, KeyFileError> {
        let io = |e| KeyFileError::Io(path.to_owned(), e);
        let key = Key::<XChaCha20Poly1305>::generate();
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(io)?;
        file.write_all(&key).map_err(io)?;
        file.sync_all().map_err(io)?;
        Ok(Self {
            cipher: XChaCha20Poly1305::new(&key),
        })
    }
}

#[async_trait]
impl Keeper for KeyFile {
    async fn seal(&self, value: &[u8], bound_to: &[u8]) -> Result<Sealed, KeeperError> {
        let nonce = XNonce::generate();
        let sealed = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: value,
                    aad: bound_to,
                },
            )
            .map_err(|_| KeeperError::new("sealing the value failed"))?;
        let mut bytes = Vec::with_capacity(NONCE_BYTES + sealed.len());
        bytes.extend_from_slice(&nonce);
        bytes.extend_from_slice(&sealed);
        Ok(Sealed(bytes))
    }

    async fn open(
        &self,
        sealed: &Sealed,
        bound_to: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, KeeperError> {
        let refused = || {
            KeeperError::new(
                "the key doesn't open the value: it was sealed with another key, for another \
                 secret, or changed",
            )
        };
        let (nonce, sealed) = sealed.0.split_at_checked(NONCE_BYTES).ok_or_else(refused)?;
        let nonce = XNonce::try_from(nonce).map_err(|_| refused())?;
        self.cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: sealed,
                    aad: bound_to,
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| refused())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn key(dir: &tempfile::TempDir) -> (PathBuf, KeyFile) {
        let path = dir.path().join("secrets.key");
        let keeper = KeyFile::create(&path).unwrap();
        (path, keeper)
    }

    #[tokio::test]
    async fn a_sealed_value_opens_only_with_its_key_and_what_it_is_bound_to() {
        let dir = tempfile::tempdir().unwrap();
        let (path, keeper) = key(&dir);
        let sealed = keeper.seal(b"hunter2", b"alice/gh").await.unwrap();
        assert!(!sealed.as_bytes().windows(7).any(|w| w == b"hunter2"));

        let again = KeyFile::open(&path).unwrap();
        assert_eq!(
            &*again.open(&sealed, b"alice/gh").await.unwrap(),
            b"hunter2"
        );
        assert!(again.open(&sealed, b"bob/gh").await.is_err());

        let (_, other) = key(&tempfile::tempdir().unwrap());
        assert!(other.open(&sealed, b"alice/gh").await.is_err());

        let mut changed = sealed.as_bytes().to_vec();
        let last = changed.len() - 1;
        changed[last] ^= 1;
        let changed = Sealed::from_bytes(changed);
        assert!(keeper.open(&changed, b"alice/gh").await.is_err());
        assert!(
            keeper
                .open(&Sealed::from_bytes(vec![1, 2]), b"alice/gh")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn the_same_value_seals_differently_each_time() {
        let (_, keeper) = key(&tempfile::tempdir().unwrap());
        let first = keeper.seal(b"hunter2", b"a").await.unwrap();
        let second = keeper.seal(b"hunter2", b"a").await.unwrap();
        assert_ne!(first, second);
    }

    #[test]
    fn a_key_file_is_made_once_and_only_its_owner_may_read_it() {
        let dir = tempfile::tempdir().unwrap();
        let (path, _) = key(&dir);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(matches!(KeyFile::create(&path), Err(KeyFileError::Io(..))));

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(matches!(
            KeyFile::open(&path),
            Err(KeyFileError::Open(_, 0o640))
        ));
    }

    #[test]
    fn a_key_file_of_the_wrong_length_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.key");
        std::fs::write(&path, [0u8; 16]).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(
            KeyFile::open(&path),
            Err(KeyFileError::Length(_, 16))
        ));
    }
}

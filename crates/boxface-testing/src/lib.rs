//! Test helpers for Boxface.
//!
//! [`StoreChecks`] runs the checks every `LifecycleStore` must pass against a backend, each on
//! a fresh store; [`CatalogChecks`] those every `CatalogStore` must, and [`SecretChecks`]
//! those every `SecretStore` must. [`FakeWorker`] is a `Worker` and a `CatalogWorker` that
//! runs nothing, for testing what drives one, and [`FaultyStore`] a `LifecycleStore` over
//! another that fails the calls a test chooses, for testing what a store failure leaves.
//!
//! [`GuestHarness`] serves the guest agent on a Unix socket in a temporary directory and
//! connects a [`Guest`] to it, so code that talks to a guest agent is tested on any machine,
//! without a VM. The guest agent runs as the user running the tests.
//!
//! ```no_run
//! use boxface_testing::GuestHarness;
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let harness = GuestHarness::start().await?;
//! let file = harness.path("notes.txt")?;
//! harness.guest().write(&file, b"hello").await?;
//! # Ok(())
//! # }
//! ```

mod catalog;
mod faulty;
mod secrets;
mod store;
mod worker;

pub use catalog::CatalogChecks;
pub use faulty::{Call, FaultyStore};
pub use secrets::SecretChecks;

/// A `flake.lock` that pins nixpkgs and Home Manager to made-up commits: enough to generate a
/// profile's flake, not to build it.
pub fn flake_lock() -> boxface_catalog::FlakeLock {
    let pin = |owner: &str, repo: &str, rev: &str| {
        format!(
            r#"{{"locked": {{"owner": "{owner}", "repo": "{repo}", "rev": "{rev}", "type": "github"}}}}"#
        )
    };
    let text = format!(
        r#"{{"nodes": {{"nixpkgs": {}, "home-manager": {}}}, "root": "root", "version": 7}}"#,
        pin("NixOS", "nixpkgs", &"a".repeat(40)),
        pin("nix-community", "home-manager", &"b".repeat(40)),
    );
    boxface_catalog::FlakeLock::parse(text).unwrap_or_else(|_| unreachable!("a valid lock"))
}

/// The `n`th of 256 image ids, for a test that needs images that differ: `sha256:` and `n` in
/// hex, 32 times.
pub fn image_id(n: u8) -> boxface_core::ImageId {
    boxface_core::ImageId::try_from(format!("sha256:{}", format!("{n:02x}").repeat(32)))
        .unwrap_or_else(|_| unreachable!("64 lowercase hex digits"))
}
pub use store::{Report, StoreChecks};
pub use worker::FakeWorker;

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use boxface_client::{Guest, connect};
use boxface_proto::{GuestPath, InvalidValue};
use tempfile::TempDir;
use tokio::net::UnixListener;
use tokio::task::JoinHandle;
use tokio_stream::wrappers::UnixListenerStream;

/// How long the harness's client waits to connect, and how often it checks the connection.
/// The guest agent is on the same machine, so both are generous.
const OPTIONS: connect::Options = connect::Options {
    connect_timeout: Duration::from_secs(5),
    keepalive: Duration::from_secs(30),
};

/// Why a [`GuestHarness`] couldn't start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HarnessError {
    /// The temporary directory or the socket couldn't be made.
    #[error("{0}")]
    Io(#[from] io::Error),
    /// The temporary directory's path isn't UTF-8, so the guest protocol can't name it.
    #[error("{}: not UTF-8", .0.display())]
    NotUtf8(PathBuf),
    /// The temporary directory's path isn't one the guest protocol takes.
    #[error(transparent)]
    Path(#[from] InvalidValue),
    /// The guest agent couldn't start.
    #[error(transparent)]
    Guest(#[from] boxface_guest::Error),
    /// The client couldn't connect.
    #[error(transparent)]
    Connect(#[from] boxface_client::Error),
}

/// The guest agent served on a Unix socket in a temporary directory, with a client connected
/// to it. Dropping it stops the guest agent and removes the directory.
#[derive(Debug)]
pub struct GuestHarness {
    guest: Guest,
    root: GuestPath,
    socket: PathBuf,
    server: JoinHandle<Result<(), boxface_guest::Error>>,
    // Dropped last: the socket and the files are in it.
    _dir: TempDir,
}

impl GuestHarness {
    /// Starts the guest agent and connects to it.
    pub async fn start() -> Result<Self, HarnessError> {
        let dir = TempDir::new()?;
        // macOS's temporary directory is behind a symbolic link; the guest agent sees real
        // paths, so the harness gives those.
        let real = dir.path().canonicalize()?;
        let root = GuestPath::try_from(
            real.to_str()
                .ok_or_else(|| HarnessError::NotUtf8(real.clone()))?,
        )?;
        let socket = real.join("guest.sock");
        let listener = UnixListener::bind(&socket)?;
        let server =
            tokio::spawn(boxface_guest::Guest::new()?.serve(UnixListenerStream::new(listener)));
        let guest = Guest::new(connect::unix(&socket, &OPTIONS).await?);
        Ok(Self {
            guest,
            root,
            socket,
            server,
            _dir: dir,
        })
    }

    /// The client, connected to the guest agent.
    pub fn guest(&self) -> &Guest {
        &self.guest
    }

    /// The temporary directory, as the guest agent sees it: a place for the test's files.
    pub fn root(&self) -> &GuestPath {
        &self.root
    }

    /// `name` in the temporary directory.
    pub fn path(&self, name: &str) -> Result<GuestPath, InvalidValue> {
        GuestPath::try_from(format!("{}/{name}", String::from(self.root.clone())))
    }

    /// The socket the guest agent serves on, for a test that connects a client of its own.
    pub fn socket(&self) -> &Path {
        &self.socket
    }
}

impl Drop for GuestHarness {
    fn drop(&mut self) {
        self.server.abort();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may fail by panicking.

    use super::*;

    #[tokio::test]
    async fn the_guest_agent_answers_and_writes_in_the_directory() {
        let harness = GuestHarness::start().await.unwrap();
        let info = harness.guest().info().await.unwrap();
        assert_eq!(info.revision, boxface_proto::REVISION);

        let file = harness.path("notes.txt").unwrap();
        harness.guest().write(&file, b"hello").await.unwrap();
        assert!(file.as_path().starts_with(harness.root().as_path()));
        assert_eq!(std::fs::read(file.as_path()).unwrap(), b"hello");
    }
}

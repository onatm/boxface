//! Boxface's worker: the process that runs VMs, their networks and their data disks, as root,
//! and the protocol Boxface reaches it by.
//!
//! The worker is split so that each half runs with only what it needs. Boxface runs unprivileged
//! and calls the worker over a Unix socket; the worker, which may change the host, checks who
//! is calling and does one thing per call.
//!
//! | Item | What it is |
//! | --- | --- |
//! | [`Backend`] | What a worker does, one method per call. A Firecracker backend runs on KVM hosts; tests serve a fake |
//! | [`WorkerServer`] | Serves a backend over a Unix socket, to the peers it is given |
//! | [`WorkerClient`] | Calls a worker. It implements `boxface_core::Worker`, so the lifecycle runs its steps through it, and `boxface_catalog::CatalogWorker`, so the catalog imports images and builds profile drives through it |
//! | [`VmSpec`], [`Inventory`], and the catalog's `BuildSpec`, `BuildState` and `Storage` | What the calls carry |
//!
//! ```no_run
//! # use std::time::Duration;
//! # use boxface_worker::{Backend, Peers, WorkerClient, WorkerServer};
//! # async fn run(backend: impl Backend) -> Result<(), Box<dyn std::error::Error>> {
//! // The worker, as root: serve the backend to the user Boxface runs as.
//! let listener = tokio::net::UnixListener::bind("/run/boxface/worker.sock")?;
//! let server = WorkerServer::new(backend, Peers::uids([990]));
//! server.serve(listener, std::future::pending()).await?;
//!
//! // Boxface: a client, passed to `Boxface::builder` as its worker.
//! let worker = WorkerClient::new("/run/boxface/worker.sock", Duration::from_secs(5));
//! # Ok(())
//! # }
//! ```

mod backend;
mod client;
mod config;
pub mod firecracker;
mod server;

pub use backend::{Backend, BackendError, GuestSocket, Inventory, VmSpec, VmState};
pub use client::WorkerClient;
pub use config::{Config, ConfigError, SocketConfig};
pub use server::{Peers, ServeError, WorkerServer};

/// The generated code for `boxface.worker.v1`.
#[allow(
    missing_docs,
    missing_debug_implementations,
    clippy::all,
    clippy::pedantic
)]
mod v1 {
    tonic::include_proto!("boxface.worker.v1");
}

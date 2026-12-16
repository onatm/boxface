//! Boxface's worker, from the side that calls it: the protocol, a client, and the worker's
//! configuration.
//!
//! The worker is the root process that runs VMs, their networks and their data disks; Boxface
//! ships it as the `boxface-worker` binary. Boxface runs unprivileged and calls the worker over a
//! Unix socket; the worker checks who is calling and does one thing per call.
//!
//! | Item | What it is |
//! | --- | --- |
//! | [`WorkerClient`] | Calls a worker. It implements `boxface_core::Worker`, so the lifecycle runs its steps through it, and `boxface_catalog::CatalogWorker`, so the catalog imports images and builds profile drives through it |
//! | [`VmSpec`], [`Inventory`], [`GuestSocket`], and the catalog's `BuildSpec`, `BuildState` and `Storage` | What the calls carry |
//! | [`Config`] | `worker.toml`, the worker's configuration: where it keeps things and how it names them |
//!
//! ```no_run
//! # use std::time::Duration;
//! # use boxface_worker::WorkerClient;
//! // A client, passed to `Boxface::builder` as its worker.
//! let worker = WorkerClient::new("/run/boxface/worker.sock", Duration::from_secs(5));
//! ```

mod client;
mod config;
mod network;
mod vm;

pub use client::WorkerClient;
pub use config::{BuildsConfig, Config, ConfigError, FirecrackerConfig, SocketConfig};
pub use network::{NftTable, Pool, TapPrefix};
pub use vm::{GuestSocket, Inventory, VmSpec, VmState};

/// The generated code for `boxface.worker.v1`, a client's side.
#[allow(
    missing_docs,
    missing_debug_implementations,
    clippy::all,
    clippy::pedantic
)]
mod v1 {
    tonic::include_proto!("boxface.worker.v1");
}

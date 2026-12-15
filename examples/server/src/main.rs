//! A server composed only from Boxface's libraries, as a product built on Boxface would start:
//! environments and the catalog, for one owner, on a Unix socket, with SQLite and the worker.
//!
//! Boxface's own server, `apps/boxface`, composes the same pieces from its configuration, and
//! adds guests, secrets, profile builds, other identities and the web UI. A product picks what it
//! needs, and serves its own routes beside these.
//!
//! `boxface-example-server <database> <worker socket> <flake.lock> <api socket> <owner>`

use std::path::Path;
use std::time::Duration;

use boxface_api::{Listener, Transport};
use boxface_catalog::{Catalog, FlakeLock};
use boxface_core::{Boxface, Limits, NoSharing, OwnerId};
use boxface_identity::Local;
use boxface_store::SqliteStore;
use boxface_worker::WorkerClient;

const USAGE: &str =
    "usage: boxface-example-server <database> <worker socket> <flake.lock> <api socket> <owner>";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [database, worker, lock, socket, owner] = args.as_slice() else {
        return Err(USAGE.into());
    };

    let store = SqliteStore::open(Path::new(database)).await?;
    let worker = WorkerClient::new(worker, Duration::from_secs(5));
    let catalog = Catalog::new(
        store.clone(),
        worker.clone(),
        FlakeLock::parse(std::fs::read_to_string(lock)?)?,
    );
    let limits = Limits {
        environments: Some(10),
        vcpus: Some(16),
        memory_mib: Some(32 << 10),
        disk_gib: Some(500),
    };
    let boxface = Boxface::builder(store, worker, NoSharing)
        .limits(limits)
        .retry_every(Duration::from_secs(2))
        .build();

    let app = axum::Router::new()
        .merge(boxface_api::environments(boxface.clone(), catalog.clone()))
        .merge(boxface_api::catalog(catalog))
        .merge(boxface_api::host(limits));
    let listener = Listener::new(
        Transport::Unix(tokio::net::UnixListener::bind(socket)?),
        Local::new(OwnerId::try_from(owner.as_str())?),
    );

    // What was running before a restart runs on; the lifecycle runs each operation's steps.
    boxface.kick().await?;
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    boxface_api::serve(app, vec![listener], Duration::from_secs(10), shutdown).await?;
    Ok(())
}

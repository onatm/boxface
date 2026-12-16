//! `boxface-worker`: Boxface's worker.
//!
//! - `boxface-worker serve <config>` serves the Firecracker backend on the worker's Unix
//!   socket, as root, to the users the config names. Once it listens, it tells systemd
//!   (`Type=notify`).
//! - `boxface-worker init <config>` writes a complete configuration file, refusing to replace
//!   one.

// The worker runs on Linux; elsewhere it is built for its tests.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

mod backend;
mod firecracker;
#[cfg(test)]
mod protocol;
mod server;

use std::io::IsTerminal;
use std::process::ExitCode;

use backend::{Backend, BackendError};
use boxface_worker::{GuestSocket, Inventory, VmSpec, VmState};

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_target(false)
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["serve", config] => run(std::path::Path::new(config)).await,
        ["init", config] => init(std::path::Path::new(config)),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

const USAGE: &str = "usage: boxface-worker serve <config> | boxface-worker init <config>";

/// Writes the template to `path`, refusing to replace a file that is there.
fn init(path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                format!(
                    "{} is there already; init never replaces it",
                    path.display()
                )
            }
            _ => format!("writing {}: {e}", path.display()),
        })?;
    file.write_all(boxface_worker::Config::TEMPLATE.as_bytes())?;
    tracing::info!(path = %path.display(), "wrote the worker's configuration");
    Ok(())
}

#[cfg(target_os = "linux")]
async fn run(path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::{PermissionsExt, chown};

    use boxface_worker::Config;

    use crate::firecracker::Firecracker;
    use crate::server::{Peers, WorkerServer};
    use nix::unistd::{Group, User};
    use tokio::signal::unix::{SignalKind, signal};

    let config = Config::load(path)?;

    let mut uids = Vec::new();
    for name in &config.socket.users {
        let user = User::from_name(name)?.ok_or_else(|| format!("socket.users: no user {name}"))?;
        uids.push(user.uid.as_raw());
    }
    let group = Group::from_name(&config.socket.group)?
        .ok_or_else(|| format!("socket.group: no group {}", config.socket.group))?;

    let backend = Firecracker::start(config.firecracker).await?;

    let socket = &config.socket.path;
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::remove_file(socket) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let listener = tokio::net::UnixListener::bind(socket)?;
    chown(socket, Some(0), Some(group.gid.as_raw()))?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o660))?;

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let shutdown = async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    };
    systemd::notify_ready()?;
    tracing::info!(socket = %socket.display(), ?uids, "serving");
    WorkerServer::new(backend, Peers::uids(uids))
        .serve(listener, shutdown)
        .await?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
async fn run(_: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    Err("boxface-worker runs Firecracker VMs, which needs Linux and KVM".into())
}

#[cfg(target_os = "linux")]
mod systemd {
    use std::io;
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    /// Tells systemd the service is ready, when systemd started it with `Type=notify`; does
    /// nothing otherwise.
    pub(crate) fn notify_ready() -> io::Result<()> {
        let Some(path) = std::env::var_os("NOTIFY_SOCKET") else {
            return Ok(());
        };
        let address = match path.as_bytes().strip_prefix(b"@") {
            Some(name) => SocketAddr::from_abstract_name(name)?,
            None => SocketAddr::from_pathname(&path)?,
        };
        UnixDatagram::unbound()?.send_to_addr(b"READY=1", &address)?;
        Ok(())
    }
}

/// The generated code for `boxface.worker.v1`, the server's side.
#[allow(
    missing_docs,
    missing_debug_implementations,
    clippy::all,
    clippy::pedantic
)]
mod v1 {
    tonic::include_proto!("boxface.worker.v1");
}

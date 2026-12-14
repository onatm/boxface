//! `boxface-worker <config>`: serves the Firecracker backend on the worker's Unix socket, as
//! root, to the users the config names. Once it listens, it tells systemd (`Type=notify`).

use std::io::IsTerminal;
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_target(false)
        .init();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "linux")]
async fn run() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::{PermissionsExt, chown};

    use boxface_worker::firecracker::Firecracker;
    use boxface_worker::{Config, Peers, WorkerServer};
    use nix::unistd::{Group, User};
    use tokio::signal::unix::{SignalKind, signal};

    let path = std::env::args_os()
        .nth(1)
        .ok_or("usage: boxface-worker <config>")?;
    let config = Config::load(std::path::Path::new(&path))?;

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
async fn run() -> Result<(), Box<dyn std::error::Error>> {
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

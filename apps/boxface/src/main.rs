//! `boxface`: Boxface's server. It reads its configuration and composes the pieces, as an app
//! that embeds Boxface would.
//!
//! - `boxface serve <config>` serves the API on the listeners the file names, runs the
//!   lifecycle, reconciles, builds and prunes profile drives, and gives running environments
//!   their owner's secrets, on the intervals it states.
//! - `boxface init <config> <owner>` writes a complete configuration file for `owner`, and the
//!   secrets key it names; it refuses to replace either.
//! - `boxface key <path>` makes a secrets key, mode 0600, refusing to replace one.
//! - `boxface tailscale <config>`, as root, adds a listener for this host's Tailscale login to
//!   the configuration, unless there is one, and points `tailscale serve` at it.

mod access;
mod config;
mod deliver;
mod guests;
mod init;
mod setup;

use std::io::IsTerminal;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use boxface_api::{Listener, Tls, Transport};
use boxface_catalog::{BuildStep, Builder, Catalog, FlakeLock};
use boxface_core::{Boxface, NoSharing, OwnerId};
use boxface_identity::Local;
use boxface_secrets::{KeyFile, Secrets};
use boxface_store::SqliteStore;
use boxface_tailscale::Tailscale;
use boxface_worker::WorkerClient;
use config::{Config, Database, IdentityConfig, ListenerConfig, TransportConfig};

type Failure = Box<dyn std::error::Error>;

const USAGE: &str = "usage: boxface serve <config> | boxface init <config> <owner> | \
                     boxface key <path> | boxface tailscale <config>";

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_target(false)
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["serve", config] => serve(Path::new(config)).await,
        ["init", config, owner] => init(Path::new(config), owner),
        ["key", path] => key(Path::new(path)),
        ["tailscale", config] => setup::tailscale(Path::new(config)).await,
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

fn key(path: &Path) -> Result<(), Failure> {
    KeyFile::create(path)?;
    tracing::info!(path = %path.display(), "made a secrets key");
    Ok(())
}

fn init(path: &Path, owner: &str) -> Result<(), Failure> {
    let owner = OwnerId::try_from(owner)?;
    let text = init::file(&owner);
    let config: Config = text.parse()?;
    if path.exists() {
        return Err(format!(
            "{} is there already; init never replaces it",
            path.display()
        )
        .into());
    }
    KeyFile::create(&config.secrets.key_file)?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    std::io::Write::write_all(&mut file, text.as_bytes())?;
    tracing::info!(
        config = %path.display(),
        key = %config.secrets.key_file.display(),
        "wrote the configuration and made the secrets key; put the flake lock at {}, then \
         `boxface serve {}`",
        config.flake_lock.display(),
        path.display(),
    );
    Ok(())
}

async fn serve(path: &Path) -> Result<(), Failure> {
    let config = Config::load(path)?;
    let store = match &config.database {
        Database::Sqlite(path) => SqliteStore::open(path).await?,
    };
    let worker = WorkerClient::new(&config.worker.socket, config.worker.connect_timeout);
    let lock = std::fs::read_to_string(&config.flake_lock)
        .map_err(|e| format!("{}: {e}", config.flake_lock.display()))?;
    let lock =
        FlakeLock::parse(lock).map_err(|e| format!("{}: {e}", config.flake_lock.display()))?;
    let catalog = Catalog::new(store.clone(), worker.clone(), lock);
    let builder = catalog.builder(config.builds.limits);
    let secrets = Secrets::new(store.clone(), KeyFile::open(&config.secrets.key_file)?);
    let guests: std::sync::Arc<dyn boxface_api::Guests> =
        std::sync::Arc::new(guests::WorkerGuests::new(worker.clone(), config.guest));
    let boxface = Boxface::builder(store, worker, NoSharing)
        .limits(config.limits)
        .retry_every(config.lifecycle.retry_every)
        .on_store_failure(|failure| {
            tracing::warn!(
                environment = %failure.environment,
                operation = ?failure.operation.map(|id| id.to_string()),
                error = %failure.error,
                "the store failed; the operation runs again at the next reconcile",
            );
        })
        .build();

    let ways: std::sync::Arc<dyn boxface_api::Access> =
        std::sync::Arc::new(access::Ways::new(path, &config));
    let app = axum::Router::new()
        .merge(boxface_api::environments(boxface.clone(), catalog.clone()))
        .merge(boxface_api::guests(boxface.clone(), guests.clone()))
        .merge(boxface_api::catalog(catalog))
        .merge(boxface_api::secrets(secrets.clone()))
        .merge(boxface_api::secrets_page(secrets.clone()))
        .merge(boxface_api::access_page(ways.clone()))
        .merge(boxface_api::access(ways))
        .merge(boxface_api::caller())
        .merge(boxface_api::host(config.limits));
    let mut listeners = Vec::new();
    for listener in &config.listeners {
        listeners.push(bind(listener)?);
    }

    // What was running before a restart runs on.
    boxface.kick().await?;
    let background = [
        tokio::spawn(deliver::deliver(
            boxface.clone(),
            secrets,
            guests,
            config.secrets.deliver_every,
        )),
        tokio::spawn(reconcile(boxface, config.lifecycle.reconcile_every)),
        tokio::spawn(build(builder.clone(), config.builds.check_every)),
        tokio::spawn(prune(
            builder,
            config.builds.prune_every,
            config.builds.prune_grace,
        )),
    ];

    let shutdown = shutdown()?;
    systemd::notify_ready()?;
    tracing::info!(listeners = config.listeners.len(), "serving");
    let served = boxface_api::serve(app, listeners, config.header_timeout, shutdown).await;
    for task in background {
        task.abort();
    }
    served?;
    Ok(())
}

/// A listener for `config`: a Unix socket made with its mode and group, replacing one there
/// from before; or a TCP address, with TLS if it is stated.
fn bind(config: &ListenerConfig) -> Result<Listener, Failure> {
    let transport = match &config.transport {
        TransportConfig::Unix { path, mode, group } => {
            let gid = nix::unistd::Group::from_name(group)?
                .ok_or_else(|| format!("{}: no group {group}", path.display()))?
                .gid;
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("{}: {e}", path.display()).into());
                }
                _ => {}
            }
            let listener = tokio::net::UnixListener::bind(path)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            nix::unistd::chown(path, None, Some(gid))
                .map_err(|e| format!("{}: {e}", path.display()))?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(*mode))?;
            Transport::Unix(listener)
        }
        TransportConfig::Tcp { address } => Transport::Tcp(std_tcp(address)?),
        TransportConfig::Tls {
            address,
            certificate,
            key,
        } => Transport::Tls(std_tcp(address)?, Tls::from_files(certificate, key)?),
    };
    Ok(match &config.identity {
        IdentityConfig::Local { owner } => Listener::new(transport, Local::new(owner.clone())),
        IdentityConfig::Tailscale {
            tailscaled_uid,
            login,
            owner,
        } => Listener::new(
            transport,
            Tailscale::new(*tailscaled_uid, login.clone(), owner.clone()),
        ),
    })
}

fn std_tcp(address: &std::net::SocketAddr) -> Result<tokio::net::TcpListener, Failure> {
    let listener = std::net::TcpListener::bind(address).map_err(|e| format!("{address}: {e}"))?;
    listener.set_nonblocking(true)?;
    Ok(tokio::net::TcpListener::from_std(listener)?)
}

/// Every `every`, from now: environments whose VMs are gone are stopped, and operations a store
/// failure left unfinished run again.
async fn reconcile(boxface: Boxface, every: Duration) {
    let mut ticks = ticks(every);
    loop {
        ticks.tick().await;
        match boxface.reconcile().await {
            Ok(stopped) => {
                for environment in stopped {
                    tracing::warn!(environment = %environment.id, "its VM was gone; it is stopped");
                }
            }
            Err(error) => tracing::warn!(%error, "reconciling failed"),
        }
        if let Err(error) = boxface.kick().await {
            tracing::warn!(%error, "running unfinished operations again failed");
        }
    }
}

/// Every `every`: the builder follows the build running, and starts the next when it ends.
/// The builder logs what it does; a drive the worker refuses is logged once per reason.
async fn build(builder: Builder, every: Duration) {
    let mut ticks = ticks(every);
    loop {
        ticks.tick().await;
        loop {
            match builder.step().await {
                // A build ended, or was lost: the next may start now.
                Ok(BuildStep::Finished(_) | BuildStep::Requeued(_)) => {}
                Ok(
                    BuildStep::Idle
                    | BuildStep::Running(_)
                    | BuildStep::Started(_)
                    | BuildStep::Waiting(..)
                    | BuildStep::StillWaiting(_),
                ) => break,
                Err(error) => {
                    tracing::warn!(%error, "a build step failed");
                    break;
                }
            }
        }
    }
}

/// Every `every`: drives nothing keeps, unchanged for `grace`, are removed.
async fn prune(builder: Builder, every: Duration, grace: Duration) {
    let mut ticks = ticks(every);
    loop {
        ticks.tick().await;
        match builder.prune(grace).await {
            Ok(removed) if removed.is_empty() => {}
            Ok(removed) => tracing::info!(drives = removed.len(), "pruned profile drives"),
            Err(error) => tracing::warn!(%error, "pruning failed"),
        }
    }
}

fn ticks(every: Duration) -> tokio::time::Interval {
    let mut ticks = tokio::time::interval(every);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticks
}

/// Ends at SIGTERM or SIGINT.
fn shutdown() -> Result<impl Future<Output = ()>, Failure> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}

mod systemd {
    /// Tells systemd the service is ready, when systemd started it with `Type=notify`; does
    /// nothing otherwise.
    #[cfg(target_os = "linux")]
    pub(crate) fn notify_ready() -> std::io::Result<()> {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::net::{SocketAddr, UnixDatagram};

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

    /// systemd is Linux's: elsewhere there is nothing to tell.
    #[cfg(not(target_os = "linux"))]
    pub(crate) fn notify_ready() -> std::io::Result<()> {
        Ok(())
    }
}

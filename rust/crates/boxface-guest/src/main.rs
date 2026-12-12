//! `boxface-guest <config>`: serves the guest protocol on vsock, as the user it runs as. Once
//! it listens, it tells systemd (`Type=notify`), so units ordered after it, such as the one
//! that tells the host the VM is ready, start only when the guest agent can be reached.

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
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
    use boxface_guest::{Config, Guest, vsock};

    let path = std::env::args_os()
        .nth(1)
        .ok_or("usage: boxface-guest <config>")?;
    let config = Config::load(std::path::Path::new(&path))?;
    let guest = Guest::new()?;
    let incoming = vsock::incoming(config.port)?;
    systemd::notify_ready()?;
    tracing::info!(port = config.port, "serving");
    guest.serve(incoming).await?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
async fn run() -> Result<(), Box<dyn std::error::Error>> {
    Err("boxface-guest serves on vsock, which needs Linux; embed boxface_guest::Guest to serve elsewhere".into())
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

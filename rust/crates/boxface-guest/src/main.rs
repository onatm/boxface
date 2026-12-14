//! `boxface-guest <config>`: serves the guest protocol on vsock, as the user it runs as. Once
//! it listens, it tells systemd (`Type=notify`), so units ordered after it, such as the one
//! that tells the host the VM is ready, start only when the guest agent can be reached.
//!
//! `boxface-guest run <shims> <command> <args>…` is what a shim runs: the command, with the
//! credentials delivered for it.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.get(1).is_some_and(|a| a == "run") {
        return shim(&args[2..]);
    }
    serve()
}

/// `run <shims> <command> <args>…`: replaces this process with the command, or says why not.
fn shim(args: &[std::ffi::OsString]) -> ExitCode {
    let [dir, command, rest @ ..] = args else {
        eprintln!("usage: boxface-guest run <shims> <command> <args>…");
        return ExitCode::from(2);
    };
    let Some(command) = command.to_str() else {
        eprintln!("boxface: {command:?} is not a command name");
        return ExitCode::from(2);
    };
    match boxface_guest::run(std::path::Path::new(dir), command, rest) {
        Ok(never) => match never {},
        Err(e) => {
            eprintln!("boxface: {e}; {command} was not run");
            ExitCode::from(127)
        }
    }
}

#[tokio::main]
async fn serve() -> ExitCode {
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
    use boxface_guest::{Config, Guest, Shims, vsock};

    let path = std::env::args_os()
        .nth(1)
        .ok_or("usage: boxface-guest <config>")?;
    let config = Config::load(std::path::Path::new(&path))?;
    // Shims are made before the host is told the guest agent serves, so a failure stops it.
    let shims = Shims::prepare(&config.shims, std::env::current_exe()?)
        .map_err(|e| format!("shims in {}: {e}", config.shims.display()))?;
    let guest = Guest::new()?.shims(shims);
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

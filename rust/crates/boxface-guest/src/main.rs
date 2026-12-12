//! `boxface-guest <config>`: serves the guest protocol on vsock, as the user it runs as.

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
    tracing::info!(port = config.port, "serving");
    tokio::spawn(vsock::announce_ready(config.ready_port, config.ready_retry));
    guest.serve(incoming).await?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
async fn run() -> Result<(), Box<dyn std::error::Error>> {
    Err("boxface-guest serves on vsock, which needs Linux; embed boxface_guest::Guest to serve elsewhere".into())
}

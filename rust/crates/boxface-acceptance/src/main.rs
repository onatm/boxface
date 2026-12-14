//! Boxface's acceptance suite. It runs as root on a host installed with `rust/deploy/install.sh`,
//! drives the server through its local socket, and looks at what the worker leaves on the host:
//! VM units, taps, disks and directories. It restarts the server and the worker on the way.
//! Every environment it makes is named `acc<run>-…`, and every one is purged at the end.

mod features;
mod guest;
mod host;
mod lifecycle;
mod network;
mod profile;
mod recovery;
mod report;
mod suite;

use std::path::PathBuf;
use std::process::ExitCode;

use boxface_catalog::ImageRef;
use clap::Parser;

use crate::report::failure;
use crate::suite::Suite;

/// What may fail on the way, ending a section.
pub type Fallible<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Checks a Boxface host end to end. Run it as root on the host.
#[derive(Debug, Parser)]
#[command(name = "boxface-acceptance", version)]
struct Cli {
    /// The server's local socket.
    #[arg(long)]
    socket: PathBuf,
    /// The server's SQLite database, for its audit log.
    #[arg(long)]
    database: PathBuf,
    /// The worker's configuration, for where it keeps disks and images, and its taps' names.
    #[arg(long)]
    worker_config: PathBuf,
    /// The image environments boot: an alias or an id.
    #[arg(long)]
    image: ImageRef,
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("boxface-acceptance: {error}");
            ExitCode::from(2)
        }
    }
}

/// Runs every section; whether every check passed.
async fn run(cli: Cli) -> Fallible<bool> {
    if !host::is_root().await? {
        return Err(failure("run it as root on the Boxface host"));
    }
    let mut s = Suite::new(cli.socket, cli.database, &cli.worker_config, cli.image).await?;

    let guests = lifecycle::run(&mut s).await;
    if let Some(guests) = s.report.settle("lifecycle", guests) {
        let outcome = network::run(&mut s, &guests).await;
        s.report.settle("network", outcome);
        let outcome = features::run(&mut s, &guests).await;
        s.report.settle("guests", outcome);
    }
    // Recovery needs room under the host's limits: what the sections above made goes first.
    s.purge().await;
    let outcome = recovery::run(&mut s).await;
    s.report.settle("recovery", outcome);
    s.purge().await;
    let outcome = profile::run(&mut s).await;
    s.report.settle("profile", outcome);
    s.purge().await;
    s.left_behind().await;
    Ok(s.report.passed())
}

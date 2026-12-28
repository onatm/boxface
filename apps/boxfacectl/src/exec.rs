//! `exec`: a command run in an environment, with its output, input and exit code here.

use boxface_api_client::ApiClient;
use boxface_client::{Control, Event, Guest, Signal, Spawn};
use boxface_proto::{Argv, GuestPath, Variable};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::signal::unix::{SignalKind, signal};

use crate::config::Config;
use crate::{Failure, Outcome, running};

/// How often the connection to a guest agent is pinged, and how long an answer may take.
const KEEPALIVE: std::time::Duration = std::time::Duration::from_secs(30);

/// What to run, and how.
pub struct Run {
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub env: Vec<Variable>,
    pub stdin: bool,
}

/// The guest agent of an environment, started first if it is stopped; `None` when Ctrl-C
/// stopped following the start.
pub async fn guest(
    client: &ApiClient,
    config: &Config,
    name: &str,
) -> Result<Option<Guest>, Failure> {
    let Some(environment) = running(client, name).await? else {
        return Ok(None);
    };
    let options = boxface_client::connect::Options {
        connect_timeout: config.connect_timeout,
        keepalive: KEEPALIVE,
    };
    Ok(Some(client.guest(environment.id, &options).await?))
}

/// A path in the guest: one that isn't absolute is in the guest user's home.
pub async fn guest_path(guest: &Guest, path: &str) -> Result<GuestPath, Failure> {
    if path.starts_with('/') {
        return Ok(path.parse()?);
    }
    let home = guest.info().await?.home;
    Ok(format!("{}/{path}", home.trim_end_matches('/')).parse()?)
}

/// Runs a command to its end. Ctrl-C interrupts it, and it decides what follows; if this
/// program dies, the guest agent kills it.
pub async fn run(
    client: &ApiClient,
    config: &Config,
    name: &str,
    run: Run,
) -> Result<Outcome, Failure> {
    let argv = Argv::try_from(run.argv)?;
    let Some(guest) = guest(client, config, name).await? else {
        return Ok(Outcome::Interrupted);
    };
    let mut command = run.env.into_iter().fold(Spawn::new(argv), Spawn::env);
    if let Some(cwd) = run.cwd {
        command = command.cwd(guest_path(&guest, &cwd).await?);
    }
    let mut spawned = guest.spawn(command).await?;
    let control = spawned.control();
    if run.stdin {
        tokio::spawn(relay_stdin(control.clone()));
    } else {
        control.close_stdin().await.or_else(ended)?;
    }
    // One for the whole run: a new one each time round would miss a Ctrl-C between two.
    let mut interrupts = signal(SignalKind::interrupt())?;
    let mut stdout = tokio::io::stdout();
    let mut stderr = tokio::io::stderr();
    loop {
        let event = tokio::select! {
            event = spawned.next() => event?,
            Some(()) = interrupts.recv() => {
                control.signal(Signal::Interrupt).await.or_else(ended)?;
                continue;
            }
        };
        match event {
            Some(Event::Stdout(bytes)) => {
                stdout.write_all(&bytes).await?;
                stdout.flush().await?;
            }
            Some(Event::Stderr(bytes)) => {
                stderr.write_all(&bytes).await?;
                stderr.flush().await?;
            }
            Some(Event::Exited(code)) => return Ok(Outcome::Exited(code)),
            None => return Err("the connection ended before the command did".into()),
        }
    }
}

/// A command that has ended takes no input, which its exit says better.
fn ended(e: boxface_client::Error) -> Result<(), boxface_client::Error> {
    match e.kind() {
        boxface_client::ErrorKind::Ended => Ok(()),
        _ => Err(e),
    }
}

async fn relay_stdin(control: Control) {
    let mut stdin = tokio::io::stdin();
    let mut buffer = vec![0; 64 * 1024];
    while let Ok(read @ 1..) = stdin.read(&mut buffer).await {
        if control.stdin(&buffer[..read]).await.is_err() {
            return;
        }
    }
    let _ = control.close_stdin().await;
}

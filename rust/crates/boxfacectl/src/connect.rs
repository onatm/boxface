//! `boxfacectl connect`: a terminal in an environment, attached in raw mode, with ports
//! forwarded beside it.

use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::num::NonZeroU16;

use boxface_api::wire::{Attachment, TerminalOpen, TerminalSize, close};
use boxface_api_client::{ApiClient, ClientError, TerminalEvent};
use boxface_core::EnvironmentId;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::JoinSet;

use crate::Failure;
use crate::config::Terminal;
use crate::detach::{Typed, Watch};

/// A port on this machine relayed to a port in the environment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Forward {
    /// The port here, on `127.0.0.1`.
    pub local: NonZeroU16,
    /// The port on the environment's `127.0.0.1`.
    pub guest: NonZeroU16,
}

impl std::str::FromStr for Forward {
    type Err = String;

    /// `PORT`, the same port both sides, or `PORT:GUESTPORT`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let port = |p: &str| {
            p.parse::<NonZeroU16>()
                .map_err(|_| format!("{p:?} is not a port from 1 to 65535"))
        };
        match text.split_once(':') {
            Some((local, guest)) => Ok(Self {
                local: port(local)?,
                guest: port(guest)?,
            }),
            None => {
                let both = port(text)?;
                Ok(Self {
                    local: both,
                    guest: both,
                })
            }
        }
    }
}

/// How an attach ended.
pub enum Ended {
    /// The detach keys were typed; the terminal keeps running.
    Detached,
    /// The terminal's program exited with this code.
    Exited(i32),
}

/// Listens on each forward's local port, and relays every connection to its guest port.
/// `optional` forwards whose port is taken here are left out, with a line saying so; a
/// taken port among `asked` is an error.
pub async fn forward(
    client: &ApiClient,
    environment: EnvironmentId,
    asked: &[Forward],
    optional: &[NonZeroU16],
) -> Result<JoinSet<()>, Failure> {
    let mut listeners = Vec::new();
    for forward in asked {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, forward.local.get()));
        let listener = TcpListener::bind(address)
            .await
            .map_err(|e| format!("--forward {}: {address}: {e}", forward.local))?;
        listeners.push((listener, *forward));
    }
    for &port in optional {
        if asked.iter().any(|f| f.local == port) {
            continue;
        }
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port.get()));
        match TcpListener::bind(address).await {
            Ok(listener) => listeners.push((
                listener,
                Forward {
                    local: port,
                    guest: port,
                },
            )),
            Err(e) => eprintln!("not forwarding {address}, from connect.forwards: {e}"),
        }
    }
    let mut tasks = JoinSet::new();
    for (listener, forward) in listeners {
        let client = client.clone();
        tasks.spawn(async move {
            loop {
                let Ok((local, _)) = listener.accept().await else {
                    continue;
                };
                let client = client.clone();
                tokio::spawn(async move {
                    let relayed = match client.port(environment, forward.guest.get()).await {
                        Ok(port) => port.relay(local).await,
                        Err(e) => Err(e),
                    };
                    if let Err(e) = relayed {
                        // In raw mode a line needs its carriage return.
                        eprint!("forward {}: {e}\r\n", forward.local);
                    }
                });
            }
        });
    }
    Ok(tasks)
}

/// Leaves raw mode when dropped, however the attach ends.
struct RawMode;

impl RawMode {
    fn enter() -> Result<Self, Failure> {
        crossterm::terminal::enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

fn window() -> Result<TerminalSize, Failure> {
    let (cols, rows) = crossterm::terminal::size()?;
    if rows == 0 || cols == 0 {
        return Err(format!(
            "this terminal says its window is {cols}x{rows}; a terminal needs one with rows \
             and columns, such as from `stty rows 24 cols 80`"
        )
        .into());
    }
    Ok(TerminalSize { rows, cols })
}

/// Attaches to the terminal `name`, opening it with `terminal`'s program when it isn't open,
/// and relays this terminal to it until the detach keys are typed or its program exits.
pub async fn attach(
    client: &ApiClient,
    environment: EnvironmentId,
    name: &str,
    terminal: &Terminal,
) -> Result<Ended, Failure> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err("connect attaches a terminal: run it in one".into());
    }
    let mut env = BTreeMap::new();
    if let Ok(term) = std::env::var("TERM") {
        env.insert("TERM".to_owned(), term);
    }
    let open = TerminalOpen {
        argv: terminal.argv.clone(),
        cwd: None,
        env,
        scrollback: terminal.scrollback,
    };
    let mut resized = signal(SignalKind::window_change())?;
    let attached = client
        .attach(environment, name, window()?, Some(open))
        .await?;
    let how = match attached.attachment() {
        Attachment::Opened => "opened",
        Attachment::Joined => "joined",
    };
    eprintln!("{how} terminal {name}; {} detaches", terminal.detach);
    let (mut input, mut output) = attached.split();
    let mut watch = Watch::new(&terminal.detach);
    let mut stdin = tokio::io::stdin();
    let mut stdout = std::io::stdout();
    let mut typed = vec![0; 4096];
    let _raw = RawMode::enter()?;
    loop {
        tokio::select! {
            read = stdin.read(&mut typed) => {
                let n = read?;
                if n == 0 {
                    input.detach().await?;
                    return Ok(Ended::Detached);
                }
                match watch.typed(&typed[..n]) {
                    Typed::Pass(bytes) => {
                        if !bytes.is_empty() {
                            input.stdin(&bytes).await?;
                        }
                    }
                    Typed::Detach(bytes) => {
                        if !bytes.is_empty() {
                            input.stdin(&bytes).await?;
                        }
                        input.detach().await?;
                        return Ok(Ended::Detached);
                    }
                }
            }
            event = output.next() => match event {
                Ok(Some(TerminalEvent::Output(bytes))) => {
                    stdout.write_all(&bytes)?;
                    stdout.flush()?;
                }
                Ok(Some(TerminalEvent::Exited(code))) => return Ok(Ended::Exited(code)),
                Ok(None) => return Err("the terminal's stream ended".into()),
                Err(ClientError::Closed { code: close::DETACHED, .. }) => {
                    return Err(
                        "the guest agent detached this client, which read its output too \
                         slowly; connect again to attach"
                            .into(),
                    );
                }
                Err(e) => return Err(e.into()),
            },
            _ = resized.recv() => input.resize(window()?).await?,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn forwards_are_one_port_or_two() {
        let same: Forward = "8080".parse().unwrap();
        assert_eq!((same.local.get(), same.guest.get()), (8080, 8080));
        let two: Forward = "9000:3000".parse().unwrap();
        assert_eq!((two.local.get(), two.guest.get()), (9000, 3000));
        for bad in ["0", "65536", "a", "1:", ":1", "1:2:3"] {
            assert!(bad.parse::<Forward>().is_err(), "{bad:?}");
        }
    }
}

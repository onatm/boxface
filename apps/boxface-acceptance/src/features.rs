//! What Rust added over Go: the guest agent through the API, terminals, port forwards, and
//! secrets given to programs. And what the guest's kernel offers programs.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use boxface_api::wire::{Attachment, TerminalOpen, TerminalSize};
use boxface_api_client::{Terminal, TerminalEvent};
use boxface_client::{Background, Signal};
use boxface_core::EnvironmentId;
use boxface_proto::{Argv, GuestPath, ProcessName};
use boxface_secrets::Variable;
use tokio::io::{AsyncBufReadExt, AsyncReadExt};

use crate::Fallible;
use crate::guest::sh;
use crate::lifecycle::Guests;
use crate::report::failure;
use crate::suite::Suite;

const SIZE: TerminalSize = TerminalSize { rows: 24, cols: 80 };
const TERMINAL: &str = "acceptance";
const PORT: u16 = 7000;
/// How long a secret may take to reach programs: the server gives them out on a timer.
const SECRET_WAIT: Duration = Duration::from_secs(120);
/// Loads a firewall for IPv4 and IPv6 at once, in a network namespace of its own: the kinds of
/// rule a container's egress filter uses.
const FIREWALL: &str = "\
unshare --user --map-root-user --net /usr/sbin/nft --file - <<'EOF'
table inet acceptance {
  chain nat {
    type nat hook output priority dstnat; policy accept;
    fib daddr type local return
    meta l4proto tcp redirect to :1
  }
  chain filter {
    type filter hook output priority filter; policy accept;
    ct state established accept
    meta l4proto udp reject
  }
}
EOF";

/// Runs G1 to G6 on the first guest.
pub async fn run(s: &mut Suite, guests: &Guests) -> Fallible<()> {
    let id = guests.first;
    s.report.section("G1: the guest agent, through the API");
    let info = s.guest(id).await?.info().await?;
    s.report.check("it answers", !info.agent.is_empty());
    s.report.note(format!(
        "{} revision {}, as {}",
        info.agent, info.revision, info.user
    ));
    terminal(s, id).await?;
    port(s, id).await?;
    sshd(s, id).await?;
    secrets(s, id).await?;
    firewall(s, id).await
}

async fn terminal(s: &mut Suite, id: EnvironmentId) -> Fallible<()> {
    s.report
        .section("G2: a terminal, detached from and attached to again");
    let open = TerminalOpen {
        argv: vec!["bash".to_owned(), "-l".to_owned()],
        cwd: None,
        env: BTreeMap::new(),
        scrollback: 65536,
    };
    let mut first = s.client.attach(id, TERMINAL, SIZE, Some(open)).await?;
    s.report.check(
        "the attach opens it",
        first.attachment() == Attachment::Opened,
    );
    first.stdin(b"echo acceptance-$((40+2))\r").await?;
    s.report.check(
        "it runs what is typed",
        until(&mut first, "acceptance-42").await?,
    );
    let (input, _) = first.split();
    input.detach().await?;
    let listed = s.client.terminals(id).await?;
    s.report.check(
        "it runs on, detached",
        listed.iter().any(|t| t.name == TERMINAL),
    );
    let mut again = s.client.attach(id, TERMINAL, SIZE, None).await?;
    s.report.check(
        "attaching again joins it",
        again.attachment() == Attachment::Joined,
    );
    s.report.check(
        "with what it wrote before",
        until(&mut again, "acceptance-42").await?,
    );
    s.client.close_terminal(id, TERMINAL).await?;
    let exited = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match again.next().await {
                Ok(Some(TerminalEvent::Exited(_))) | Ok(None) | Err(_) => break,
                Ok(Some(TerminalEvent::Output(_))) => {}
            }
        }
    })
    .await;
    s.report.check("closing it ends it", exited.is_ok());
    Ok(())
}

/// Reads a terminal until it has written `text`, for up to 20 seconds.
async fn until(terminal: &mut Terminal, text: &str) -> Fallible<bool> {
    let mut seen = String::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !seen.contains(text) {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, terminal.next()).await {
            Ok(Ok(Some(TerminalEvent::Output(bytes)))) => {
                seen.push_str(&String::from_utf8_lossy(&bytes));
            }
            Ok(Ok(_)) | Err(_) => return Ok(false),
            Ok(Err(error)) => return Err(error.into()),
        }
    }
    Ok(true)
}

async fn port(s: &mut Suite, id: EnvironmentId) -> Fallible<()> {
    s.report.section("G3: a port forward");
    let guest = s.guest(id).await?;
    let name = ProcessName::try_from("acceptance-port".to_owned())?;
    let argv = Argv::try_from(vec![
        "socat".to_owned(),
        format!("TCP-LISTEN:{PORT},bind=127.0.0.1,fork,reuseaddr"),
        "SYSTEM:echo acceptance-port".to_owned(),
    ])?;
    let log = GuestPath::try_from("/tmp/acceptance-port.log")?;
    guest
        .start(Background::new(name.clone(), argv, log))
        .await?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut listed = false;
    while !listed && Instant::now() < deadline {
        listed = s.client.listening(id).await?.iter().any(|p| p.port == PORT);
        if !listed {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    s.report
        .check("the port is listed once listened on", listed);
    let stream = s.client.port(id, PORT).await?;
    let (mut ours, theirs) = tokio::io::duplex(64 * 1024);
    let relay = tokio::spawn(stream.relay(theirs));
    let mut answer = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(10), ours.read_to_end(&mut answer)).await;
    relay.abort();
    s.report.check(
        "a connection reaches it",
        matches!(read, Ok(Ok(_))) && String::from_utf8_lossy(&answer).contains("acceptance-port"),
    );
    guest.stop(&name, Signal::Terminate).await?;
    Ok(())
}

/// What `boxfacectl ssh-proxy` relays to: the image's sshd, through a port stream.
async fn sshd(s: &mut Suite, id: EnvironmentId) -> Fallible<()> {
    s.report.section("G5: sshd, through the API");
    let stream = s.client.port(id, 22).await?;
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let relay = tokio::spawn(stream.relay(theirs));
    let mut banner = String::new();
    let read = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::io::BufReader::new(ours).read_line(&mut banner),
    )
    .await;
    relay.abort();
    s.report.check(
        "it answers with its banner",
        matches!(read, Ok(Ok(_))) && banner.starts_with("SSH-2.0-"),
    );
    Ok(())
}

/// What a container that limits its own network needs of the guest's kernel.
async fn firewall(s: &mut Suite, id: EnvironmentId) -> Fallible<()> {
    s.report.section("G6: a firewall in the guest");
    let loaded = sh(&s.guest(id).await?, FIREWALL).await?;
    s.report.check(
        "nftables takes one table for IPv4 and IPv6",
        loaded.code == 0,
    );
    if loaded.code != 0 {
        s.report.note(loaded.text.trim());
    }
    Ok(())
}

async fn secrets(s: &mut Suite, id: EnvironmentId) -> Fallible<()> {
    s.report
        .section("G4: secrets, for one command and for every program");
    let only = Variable::try_from("ACCEPTANCE_ONLY".to_owned())?;
    let everywhere = Variable::try_from("ACCEPTANCE_EVERYWHERE".to_owned())?;
    let only_value = format!("{}only", s.run);
    let everywhere_value = format!("{}everywhere", s.run);
    // A value goes in as the web app sends it: the client sends none.
    let web = reqwest::Client::builder()
        .unix_socket(s.socket.clone())
        .build()?;
    for (variable, value, scope) in [
        (
            &only,
            &only_value,
            serde_json::json!({"only": ["acceptance-probe"]}),
        ),
        (
            &everywhere,
            &everywhere_value,
            serde_json::json!("everywhere"),
        ),
    ] {
        let entered = web
            .post("http://boxface/v1/secrets")
            .json(
                &serde_json::json!({"variable": variable.as_str(), "value": value, "scope": scope}),
            )
            .send()
            .await?;
        s.report.check(
            &format!("{variable} entered as the web app enters it"),
            entered.status() == reqwest::StatusCode::CREATED,
        );
    }
    let outcome = given(s, id, &only_value, &everywhere_value).await;
    s.client.remove_secret(&only).await?;
    s.client.remove_secret(&everywhere).await?;
    outcome
}

async fn given(s: &mut Suite, id: EnvironmentId, only: &str, everywhere: &str) -> Fallible<()> {
    let guest = s.guest(id).await?;
    let probe = sh(
        &guest,
        "mkdir -p ~/acceptance-bin && printf '#!/bin/sh\\necho \"probe only=$ACCEPTANCE_ONLY all=$ACCEPTANCE_EVERYWHERE\"\\n' > ~/acceptance-bin/acceptance-probe && chmod +x ~/acceptance-bin/acceptance-probe",
    )
    .await?;
    if probe.code != 0 {
        return Err(failure(format!("writing the probe: {}", probe.text)));
    }
    let command = format!("probe only={only} all={everywhere}");
    let shell = format!("shell only= all={everywhere}");
    let deadline = Instant::now() + SECRET_WAIT;
    let started = Instant::now();
    let seen = loop {
        let seen = sh(
            &guest,
            "PATH=$PATH:$HOME/acceptance-bin; acceptance-probe; echo \"shell only=$ACCEPTANCE_ONLY all=$ACCEPTANCE_EVERYWHERE\"",
        )
        .await?
        .text;
        if (seen.contains(&command) && seen.contains(&shell)) || Instant::now() > deadline {
            break seen;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    s.report.note(format!("after {:?}", started.elapsed()));
    s.report
        .check("the command gets both", seen.contains(&command));
    s.report.check(
        "other programs get only the one for every program",
        seen.contains(&shell),
    );
    Ok(())
}

//! Terminals against a real guest agent, served on a Unix socket in a temporary directory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::time::Duration;

use boxface_client::{
    Attach, Attachment, ErrorKind, Guest, Terminal, TerminalEvent, TerminalInfo, TerminalProgram,
    TtySize,
};
use boxface_proto::{Argv, Scrollback, TerminalName};
use boxface_testing::GuestHarness;

const SIZE: TtySize = TtySize { rows: 24, cols: 80 };

fn sh(script: &str) -> Argv {
    Argv::try_from(vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()]).unwrap()
}

fn name(name: &str) -> TerminalName {
    TerminalName::try_from(name).unwrap()
}

fn program(script: &str, scrollback: u32) -> TerminalProgram {
    TerminalProgram::new(sh(script), Scrollback::try_from(scrollback).unwrap())
}

/// Reads a terminal's output until it holds `needle`, and returns all of it.
async fn until_output(terminal: &mut Terminal, needle: &str) -> String {
    let mut seen = String::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !seen.contains(needle) {
            match terminal.next().await.unwrap() {
                Some(TerminalEvent::Output(bytes)) => {
                    seen.push_str(&String::from_utf8_lossy(&bytes))
                }
                other => panic!("expected output holding {needle:?}, got {other:?} after {seen:?}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {needle:?} in {seen:?}"));
    seen
}

/// Reads a terminal's events until it exits, and returns its code.
async fn until_exited(terminal: &mut Terminal) -> i32 {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match terminal.next().await.unwrap() {
                Some(TerminalEvent::Output(_)) => {}
                Some(TerminalEvent::Exited(code)) => return code,
                None => panic!("ended without exited"),
            }
        }
    })
    .await
    .expect("it didn't exit")
}

/// Lists the terminals until `name`'s entry passes `check`.
async fn until_listed(guest: &Guest, name: &str, check: impl Fn(&TerminalInfo) -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let listed = guest.terminals().await.unwrap();
            if listed.iter().any(|t| t.name.as_str() == name && check(t)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{name} never listed as expected"));
}

#[tokio::test]
async fn a_second_client_joins_with_what_was_kept_and_both_see_what_either_types() {
    let harness = GuestHarness::start().await.unwrap();
    let guest = harness.guest();
    let open = Attach::new(name("main"), SIZE).or_open(program("echo ready; exec cat", 4096));
    let mut first = guest.attach(open.clone()).await.unwrap();
    assert_eq!(first.attachment(), Attachment::Opened);
    until_output(&mut first, "ready").await;

    // The same attach again joins it: its program isn't run twice.
    let mut second = guest.attach(open).await.unwrap();
    assert_eq!(second.attachment(), Attachment::Joined);
    assert_eq!(second.pid(), first.pid());
    until_output(&mut second, "ready").await;

    second.control().stdin(b"hello\n").await.unwrap();
    until_output(&mut first, "hello").await;
    until_output(&mut second, "hello").await;
}

#[tokio::test]
async fn a_terminal_outlives_its_clients() {
    let harness = GuestHarness::start().await.unwrap();
    let guest = harness.guest();
    let open = Attach::new(name("main"), SIZE).or_open(program("echo ready; exec cat", 4096));
    let mut client = guest.attach(open).await.unwrap();
    until_output(&mut client, "ready").await;
    client.control().stdin(b"typed\n").await.unwrap();
    until_output(&mut client, "typed").await;
    drop(client);

    until_listed(guest, "main", |t| t.clients == 0).await;
    let mut again = guest.attach(Attach::new(name("main"), SIZE)).await.unwrap();
    assert_eq!(again.attachment(), Attachment::Joined);
    let kept = until_output(&mut again, "typed").await;
    assert!(kept.contains("ready"), "{kept:?}");
}

#[tokio::test]
async fn a_terminal_keeps_only_the_end_of_its_output() {
    let harness = GuestHarness::start().await.unwrap();
    let guest = harness.guest();
    let open = Attach::new(name("main"), SIZE).or_open(program("printf abcdefghij; exec cat", 4));
    let mut first = guest.attach(open).await.unwrap();
    until_output(&mut first, "j").await;

    let mut second = guest.attach(Attach::new(name("main"), SIZE)).await.unwrap();
    assert_eq!(
        second.next().await.unwrap(),
        Some(TerminalEvent::Output(b"ghij".to_vec()))
    );
}

#[tokio::test]
async fn the_window_follows_the_client_that_last_attached_typed_or_resized() {
    let harness = GuestHarness::start().await.unwrap();
    let guest = harness.guest();
    let open = Attach::new(name("main"), SIZE).or_open(program("exec cat", 4096));
    let first = guest.attach(open).await.unwrap();
    until_listed(guest, "main", |t| t.size == SIZE).await;

    let wide = TtySize {
        rows: 30,
        cols: 120,
    };
    let second = guest.attach(Attach::new(name("main"), wide)).await.unwrap();
    until_listed(guest, "main", |t| t.size == wide && t.clients == 2).await;

    first.control().stdin(b"x").await.unwrap();
    until_listed(guest, "main", |t| t.size == SIZE).await;

    let tall = TtySize {
        rows: 50,
        cols: 120,
    };
    second.control().resize(tall).await.unwrap();
    until_listed(guest, "main", |t| t.size == tall).await;
}

#[tokio::test]
async fn every_client_is_told_when_its_program_exits() {
    let harness = GuestHarness::start().await.unwrap();
    let guest = harness.guest();
    let open =
        Attach::new(name("main"), SIZE).or_open(program("echo ready; read line; exit 3", 4096));
    let mut first = guest.attach(open).await.unwrap();
    until_output(&mut first, "ready").await;
    let mut second = guest.attach(Attach::new(name("main"), SIZE)).await.unwrap();

    first.control().stdin(b"go\n").await.unwrap();
    assert_eq!(until_exited(&mut first).await, 3);
    assert_eq!(until_exited(&mut second).await, 3);
    assert_eq!(first.next().await.unwrap(), None);
    assert!(guest.terminals().await.unwrap().is_empty());
}

#[tokio::test]
async fn closing_a_terminal_kills_it() {
    let harness = GuestHarness::start().await.unwrap();
    let guest = harness.guest();
    let open = Attach::new(name("main"), SIZE).or_open(program("echo ready; exec sleep 600", 4096));
    let mut client = guest.attach(open).await.unwrap();
    until_output(&mut client, "ready").await;

    guest.close_terminal(&name("main")).await.unwrap();
    assert_eq!(until_exited(&mut client).await, 128 + 9);
    assert!(guest.terminals().await.unwrap().is_empty());
    let error = guest.close_terminal(&name("main")).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn attach_failures() {
    let harness = GuestHarness::start().await.unwrap();
    let guest = harness.guest();

    let missing = guest
        .attach(Attach::new(name("main"), SIZE))
        .await
        .unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::NotFound);

    let none = TtySize { rows: 0, cols: 80 };
    let open = Attach::new(name("main"), none).or_open(program("exec cat", 4096));
    let error = guest.attach(open).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    assert!(guest.terminals().await.unwrap().is_empty());

    let nowhere = Argv::try_from(vec!["/nonexistent/program".to_owned()]).unwrap();
    let open = Attach::new(name("main"), SIZE).or_open(TerminalProgram::new(
        nowhere,
        Scrollback::try_from(4096).unwrap(),
    ));
    let error = guest.attach(open).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);

    assert!(Scrollback::try_from(0).is_err());
    assert!(Scrollback::try_from(u32::MAX).is_err());
}

#[tokio::test]
async fn a_client_that_stops_reading_is_detached_and_may_attach_again() {
    let harness = GuestHarness::start().await.unwrap();
    let guest = harness.guest();
    let open = Attach::new(name("main"), SIZE).or_open(program("exec yes", 4096));
    let mut slow = guest.attach(open).await.unwrap();
    // It reads nothing while `yes` writes, until the guest agent gives up on it.
    until_listed(guest, "main", |t| t.clients == 0).await;
    let error = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match slow.next().await {
                Ok(Some(TerminalEvent::Output(_))) => {}
                Ok(other) => panic!("expected to be detached, got {other:?}"),
                Err(error) => return error,
            }
        }
    })
    .await
    .expect("never detached");
    assert_eq!(error.kind(), ErrorKind::Ended);

    let mut again = guest.attach(Attach::new(name("main"), SIZE)).await.unwrap();
    until_output(&mut again, "y\r\ny").await;
    guest.close_terminal(&name("main")).await.unwrap();
}

//! `Tailscale` on the socket `tailscale serve` connects to, and `Local` on the host's: this
//! test's process stands in for tailscaled, so the header is trusted from it, and from no one
//! once another uid is named.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::Duration;

use boxface_api::{Listener, Transport, serve};
use boxface_core::{Limits, OwnerId};
use boxface_identity::Local;
use boxface_identity_tailscale::{LOGIN_HEADER, Login, Tailscale};

/// A server with the Tailscale socket and the host's, and their paths.
async fn serve_both(tailscaled_uid: u32) -> (PathBuf, PathBuf, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (tailnet, host) = (
        dir.path().join("tailscale.sock"),
        dir.path().join("host.sock"),
    );
    let tailscale = Tailscale::new(
        tailscaled_uid,
        Login::try_from("alice@example.com").unwrap(),
        OwnerId::try_from("alice").unwrap(),
    );
    let listeners = vec![
        Listener::new(
            Transport::Unix(tokio::net::UnixListener::bind(&tailnet).unwrap()),
            tailscale,
        ),
        Listener::new(
            Transport::Unix(tokio::net::UnixListener::bind(&host).unwrap()),
            Local::new(OwnerId::try_from("alice").unwrap()),
        ),
    ];
    tokio::spawn(serve(
        boxface_api::host(Limits::default()),
        listeners,
        Duration::from_secs(5),
        std::future::pending(),
    ));
    (tailnet, host, dir)
}

fn own_uid() -> u32 {
    let probe = tempfile::tempdir().unwrap();
    std::fs::metadata(probe.path()).unwrap().uid()
}

async fn status(socket: &std::path::Path, login: Option<&str>) -> u16 {
    let client = reqwest::Client::builder()
        .unix_socket(socket.to_owned())
        .build()
        .unwrap();
    let mut request = client.get("http://boxface/v1/capabilities");
    if let Some(login) = login {
        request = request.header(LOGIN_HEADER, login);
    }
    request.send().await.unwrap().status().as_u16()
}

#[tokio::test]
async fn on_tailscales_socket_only_the_named_login_gets_in() {
    let (tailnet, host, _dir) = serve_both(own_uid()).await;
    assert_eq!(status(&tailnet, Some("alice@example.com")).await, 200);
    assert_eq!(status(&tailnet, Some("mallory@example.com")).await, 401);
    assert_eq!(status(&tailnet, None).await, 401);
    // The host's socket is `Local`'s, whatever the header says.
    assert_eq!(status(&host, None).await, 200);
}

#[tokio::test]
async fn from_another_uid_the_header_is_ignored() {
    let (tailnet, _host, _dir) = serve_both(own_uid().wrapping_add(1)).await;
    assert_eq!(status(&tailnet, Some("alice@example.com")).await, 401);
}

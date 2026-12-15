//! `Tailscaled` against a stand-in on a Unix socket, which answers as tailscaled does: only
//! to the host `local-tailscaled.sock`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::path::{Path, PathBuf};
use std::time::Duration;

use boxface_tailscale::{State, Tailscaled, TailscaledError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

const STATUS: &str = r#"{"BackendState":"Running",
    "Self":{"DNSName":"box.example.ts.net.","UserID":7},
    "User":{"7":{"LoginName":"alice@github"}},"CertDomains":["box.example.ts.net"]}"#;
const SERVE: &str = r#"{"Web":{"box.example.ts.net:443":{"Handlers":{
    "/":{"Proxy":"unix:/run/boxface/tailscale.sock"}}}}}"#;

/// A stand-in tailscaled on a socket in `dir`. With `answer` false it accepts and says
/// nothing.
fn stand_in(dir: &Path, answer: bool) -> PathBuf {
    let path = dir.join("tailscaled.sock");
    let listener = UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut buffer).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    request.extend_from_slice(&buffer[..n]);
                }
                if !answer {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    return;
                }
                let request = String::from_utf8(request).unwrap().to_lowercase();
                let (status, body) = if !request.contains("\r\nhost: local-tailscaled.sock\r\n") {
                    ("403 Forbidden", "invalid localapi request")
                } else if request.starts_with("get /localapi/v0/status ") {
                    ("200 OK", STATUS)
                } else if request.starts_with("get /localapi/v0/serve-config ") {
                    ("200 OK", SERVE)
                } else {
                    ("404 Not Found", "not found")
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            });
        }
    });
    path
}

#[tokio::test]
async fn reads_the_hosts_status_and_what_is_served() {
    let dir = tempfile::tempdir().unwrap();
    let tailscaled = Tailscaled::new(stand_in(dir.path(), true), Duration::from_secs(5));
    let status = tailscaled.status().await.unwrap();
    assert_eq!(status.state, State::Running);
    assert_eq!(status.login.unwrap().as_str(), "alice@github");
    assert_eq!(status.name.as_deref(), Some("box.example.ts.net"));
    let served = tailscaled.served().await.unwrap();
    assert_eq!(served.len(), 1);
    assert_eq!(served[0].url, "https://box.example.ts.net");
    assert_eq!(served[0].proxy, "unix:/run/boxface/tailscale.sock");
}

#[tokio::test]
async fn no_tailscaled_and_a_silent_one_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let absent = Tailscaled::new(dir.path().join("none.sock"), Duration::from_secs(5));
    assert!(matches!(
        absent.status().await,
        Err(TailscaledError::Unreachable(_))
    ));
    let silent = Tailscaled::new(stand_in(dir.path(), false), Duration::from_millis(200));
    assert!(matches!(
        silent.status().await,
        Err(TailscaledError::Timeout(_))
    ));
}

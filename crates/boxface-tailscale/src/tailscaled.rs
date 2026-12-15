//! tailscaled's state, read from its local API: whether this host is signed in to a tailnet,
//! as whom and under what name, and where `tailscale serve` sends requests. Nothing here
//! changes tailscaled; on Linux, any local user may read what it reads.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use tokio::net::UnixStream;

use crate::Login;

/// The host tailscaled's local API answers to; it refuses any other.
const HOST: &str = "local-tailscaled.sock";

/// tailscaled's local API, on its socket: `/var/run/tailscale/tailscaled.sock` where it is
/// installed as a system service on Linux.
#[derive(Clone, Debug)]
pub struct Tailscaled {
    socket: PathBuf,
    timeout: Duration,
}

impl Tailscaled {
    /// The API on `socket`, each call given `timeout` to answer.
    pub fn new(socket: impl Into<PathBuf>, timeout: Duration) -> Self {
        Self {
            socket: socket.into(),
            timeout,
        }
    }

    /// Where this host stands on its tailnet.
    pub async fn status(&self) -> Result<Status, TailscaledError> {
        let body = self.get("/localapi/v0/status").await?;
        let raw: RawStatus = serde_json::from_slice(&body)?;
        Ok(raw.into())
    }

    /// Where `tailscale serve` sends requests: one entry for each path of each name it serves.
    pub async fn served(&self) -> Result<Vec<Served>, TailscaledError> {
        let body = self.get("/localapi/v0/serve-config").await?;
        let raw: RawServeConfig = serde_json::from_slice(&body)?;
        Ok(raw.served())
    }

    async fn get(&self, path: &str) -> Result<Bytes, TailscaledError> {
        let request = async {
            let stream = UnixStream::connect(&self.socket).await?;
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
            let connection = tokio::spawn(connection);
            // The path alone, as a client sends it to a server it is connected to.
            let request = http::Request::get(path)
                .header(http::header::HOST, HOST)
                .body(Empty::<Bytes>::new())?;
            let response = sender.send_request(request).await?;
            let status = response.status();
            let body = response.into_body().collect().await?.to_bytes();
            connection.abort();
            if !status.is_success() {
                return Err(TailscaledError::Refused {
                    status: status.as_u16(),
                    message: String::from_utf8_lossy(&body).trim().to_owned(),
                });
            }
            Ok(body)
        };
        tokio::time::timeout(self.timeout, request)
            .await
            .map_err(|_| TailscaledError::Timeout(self.timeout))?
    }
}

/// Where this host stands on its tailnet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// tailscaled's state.
    pub state: State,
    /// The login of the user this host is signed in as, if it is.
    pub login: Option<Login>,
    /// This host's name on the tailnet, such as `box.example.ts.net`, if it has one.
    pub name: Option<String>,
    /// Whether the tailnet issues this host HTTPS certificates, which `tailscale serve` needs.
    pub https: bool,
}

/// tailscaled's state.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum State {
    /// Connected to the tailnet.
    Running,
    /// Not signed in: `tailscale up` signs it in.
    NeedsLogin,
    /// Signed in, waiting for an admin to approve the device.
    NeedsMachineAuth,
    /// Signed in, and turned off with `tailscale down`.
    Stopped,
    /// Connecting.
    Starting,
    /// Another state, as tailscaled names it.
    Other(String),
}

impl std::fmt::Display for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Running => "Running",
            Self::NeedsLogin => "NeedsLogin",
            Self::NeedsMachineAuth => "NeedsMachineAuth",
            Self::Stopped => "Stopped",
            Self::Starting => "Starting",
            Self::Other(state) => state,
        })
    }
}

/// One path `tailscale serve` serves, and where it sends requests for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Served {
    /// The URL it is reached at, such as `https://box.example.ts.net`.
    pub url: String,
    /// Where requests go, as `tailscale serve` names it: `unix:/run/boxface/tailscale.sock`,
    /// or `http://127.0.0.1:8080`.
    pub proxy: String,
}

/// Why tailscaled's state couldn't be read.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TailscaledError {
    /// Its socket couldn't be reached: tailscaled isn't running, or isn't installed.
    #[error("reaching tailscaled: {0}")]
    Unreachable(#[from] std::io::Error),
    /// The request failed on the way.
    #[error("asking tailscaled: {0}")]
    Http(String),
    /// tailscaled refused it.
    #[error("tailscaled answered {status}: {message}")]
    Refused {
        /// The status.
        status: u16,
        /// What it said.
        message: String,
    },
    /// Its answer wasn't what was expected.
    #[error("reading tailscaled's answer: {0}")]
    Parse(#[from] serde_json::Error),
    /// It took longer than allowed.
    #[error("tailscaled didn't answer within {0:?}")]
    Timeout(Duration),
}

impl From<hyper::Error> for TailscaledError {
    fn from(error: hyper::Error) -> Self {
        Self::Http(error.to_string())
    }
}

impl From<http::Error> for TailscaledError {
    fn from(error: http::Error) -> Self {
        Self::Http(error.to_string())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawStatus {
    backend_state: String,
    #[serde(rename = "Self")]
    this: Option<RawNode>,
    #[serde(default)]
    user: Option<HashMap<String, RawUser>>,
    #[serde(default)]
    cert_domains: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawNode {
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "UserID", default)]
    user_id: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawUser {
    login_name: String,
}

impl From<RawStatus> for Status {
    fn from(raw: RawStatus) -> Self {
        let state = match raw.backend_state.as_str() {
            "Running" => State::Running,
            "NeedsLogin" => State::NeedsLogin,
            "NeedsMachineAuth" => State::NeedsMachineAuth,
            "Stopped" => State::Stopped,
            "Starting" => State::Starting,
            other => State::Other(other.to_owned()),
        };
        // The user map holds the peers' users too: this host's is the one its node names.
        let login = raw.this.as_ref().and_then(|node| {
            let users = raw.user.as_ref()?;
            let user = users.get(&node.user_id.to_string())?;
            Login::try_from(user.login_name.as_str()).ok()
        });
        let name = raw
            .this
            .map(|node| node.dns_name.trim_end_matches('.').to_owned())
            .filter(|name| !name.is_empty());
        Self {
            state,
            login,
            name,
            https: raw.cert_domains.is_some_and(|domains| !domains.is_empty()),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawServeConfig {
    #[serde(default)]
    web: Option<HashMap<String, RawWeb>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawWeb {
    #[serde(default)]
    handlers: Option<HashMap<String, RawHandler>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawHandler {
    #[serde(default)]
    proxy: Option<String>,
}

impl RawServeConfig {
    fn served(self) -> Vec<Served> {
        let mut served = Vec::new();
        for (address, web) in self.web.unwrap_or_default() {
            // Keyed by `name:port`.
            let origin = match address.rsplit_once(':') {
                Some((name, "443")) => format!("https://{name}"),
                _ => format!("https://{address}"),
            };
            for (path, handler) in web.handlers.unwrap_or_default() {
                if let Some(proxy) = handler.proxy {
                    let url = match path.as_str() {
                        "/" => origin.clone(),
                        path => format!("{origin}{path}"),
                    };
                    served.push(Served { url, proxy });
                }
            }
        }
        served.sort_by(|a, b| a.url.cmp(&b.url));
        served
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn status(json: &str) -> Status {
        serde_json::from_str::<RawStatus>(json).unwrap().into()
    }

    #[test]
    fn the_hosts_login_is_its_own_users_not_a_peers() {
        let status = status(
            r#"{"BackendState":"Running",
                "Self":{"DNSName":"box.example.ts.net.","UserID":2},
                "User":{"1":{"LoginName":"bob@example.com"},"2":{"LoginName":"alice@github"}},
                "CertDomains":["box.example.ts.net"]}"#,
        );
        assert_eq!(status.state, State::Running);
        assert_eq!(status.login.unwrap().as_str(), "alice@github");
        assert_eq!(status.name.as_deref(), Some("box.example.ts.net"));
        assert!(status.https);
    }

    #[test]
    fn a_host_not_signed_in_has_no_login_name_or_certificates() {
        let status = status(
            r#"{"BackendState":"NeedsLogin","Self":{"DNSName":"","UserID":0},"User":null,
                "CertDomains":null}"#,
        );
        assert_eq!(status.state, State::NeedsLogin);
        assert_eq!(
            (status.login, status.name, status.https),
            (None, None, false)
        );
        assert_eq!(
            self::status(r#"{"BackendState":"Weird"}"#).state,
            State::Other("Weird".into())
        );
    }

    #[test]
    fn served_paths_are_urls_with_where_they_go() {
        let raw: RawServeConfig = serde_json::from_str(
            r#"{"TCP":{"443":{"HTTPS":true}},
                "Web":{"box.example.ts.net:443":{"Handlers":{
                    "/":{"Proxy":"unix:/run/boxface/tailscale.sock"},
                    "/files":{"Path":"/srv"}}},
                       "box.example.ts.net:8443":{"Handlers":{
                    "/app":{"Proxy":"http://127.0.0.1:3000"}}}}}"#,
        )
        .unwrap();
        assert_eq!(
            raw.served(),
            vec![
                Served {
                    url: "https://box.example.ts.net".into(),
                    proxy: "unix:/run/boxface/tailscale.sock".into(),
                },
                Served {
                    url: "https://box.example.ts.net:8443/app".into(),
                    proxy: "http://127.0.0.1:3000".into(),
                },
            ]
        );
        let none: RawServeConfig = serde_json::from_str("{}").unwrap();
        assert!(none.served().is_empty());
    }
}

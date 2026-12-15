//! `boxfacectl.toml`: where the API is, and how terminals and connects behave. Every key is
//! stated, and an unknown key is an error.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use std::num::NonZeroU16;

use crate::detach::DetachKeys;

/// The file `boxfacectl init` writes, with `{server}` for the `[server]` line it is given.
const TEMPLATE: &str = r#"# boxfacectl. Every key is required, and an unknown key is an error: see docs/boxfacectl.md.

[server]
# The API: `socket`, a Unix socket's path on this host, or `url`, an http:// or https:// URL.
{server}
# How long opening a connection may take.
connect_timeout = "5s"
# A certificate to trust besides the system's, for a server with one of its own making.
# root_certificate = "/etc/boxface/ca.pem"

[terminal]
# What a terminal runs when `connect` opens it, and how many bytes of its latest output it
# keeps for clients that attach (up to 4194304).
argv = ["bash", "-l"]
scrollback = 1048576
# The keys that detach, leaving the terminal running: one, or a sequence such as
# "ctrl-p,ctrl-q", each a character or ctrl- and a letter or one of @ [ \ ] ^ _.
detach = "ctrl-]"

[connect]
# The terminal `connect` attaches to when it names none.
terminal = "main"
# Ports forwarded from this machine to the same port in the environment on every connect,
# when free here: such as an agent's sign-in callback.
forwards = []
"#;

/// Where the API is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Server {
    /// A Unix socket on this host.
    Socket(PathBuf),
    /// An `http://` or `https://` URL.
    Url(String),
}

/// `boxfacectl.toml`.
#[derive(Clone, Debug)]
pub struct Config {
    /// Where the API is.
    pub server: Server,
    /// How long opening a connection may take.
    pub connect_timeout: Duration,
    /// A certificate to trust besides the system's.
    pub root_certificate: Option<PathBuf>,
    /// What `connect` opens a terminal with.
    pub terminal: Terminal,
    /// What `connect` does besides.
    pub connect: Connect,
}

/// What a terminal runs, and how it is left.
#[derive(Clone, Debug)]
pub struct Terminal {
    /// Program and arguments.
    pub argv: Vec<String>,
    /// How many bytes of its output it keeps for clients that attach.
    pub scrollback: u32,
    /// The keys that detach.
    pub detach: DetachKeys,
}

/// What `connect` does besides attaching.
#[derive(Clone, Debug)]
pub struct Connect {
    /// The terminal it attaches to when it names none.
    pub terminal: String,
    /// Ports forwarded to the same port on every connect, when free here.
    pub forwards: Vec<NonZeroU16>,
}

/// Why a configuration couldn't be read.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file couldn't be read.
    #[error("{path}: {reason}; `boxfacectl init` writes one")]
    Read {
        /// The file.
        path: PathBuf,
        /// Why.
        reason: String,
    },
    /// The file isn't valid TOML, or holds an unknown key or a value of the wrong type.
    #[error(transparent)]
    Parse(#[from] toml::de::Error),
    /// Keys are missing; every one is named.
    #[error("missing keys: {}", .0.join(", "))]
    Missing(Vec<&'static str>),
    /// A key's value isn't valid.
    #[error("{key}: {reason}")]
    Invalid {
        /// The key.
        key: &'static str,
        /// Why.
        reason: String,
    },
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    server: RawServer,
    #[serde(default)]
    terminal: RawTerminal,
    #[serde(default)]
    connect: RawConnect,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawServer {
    socket: Option<PathBuf>,
    url: Option<String>,
    connect_timeout: Option<String>,
    root_certificate: Option<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTerminal {
    argv: Option<Vec<String>>,
    scrollback: Option<u32>,
    detach: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConnect {
    terminal: Option<String>,
    forwards: Option<Vec<u16>>,
}

fn invalid(key: &'static str, reason: impl std::fmt::Display) -> ConfigError {
    ConfigError::Invalid {
        key,
        reason: reason.to_string(),
    }
}

impl Config {
    /// Reads `boxfacectl.toml` at `path`.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|e| ConfigError::Read {
            path: path.to_owned(),
            reason: e.to_string(),
        })?;
        text.parse()
    }
}

impl std::str::FromStr for Config {
    type Err = ConfigError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let file: File = toml::from_str(text)?;
        let mut missing = Vec::new();
        let mut take = |key: &'static str, present: bool| {
            if !present {
                missing.push(key);
            }
        };
        let server = match (file.server.socket, file.server.url) {
            (Some(socket), None) => Some(Server::Socket(socket)),
            (None, Some(url)) => Some(Server::Url(url)),
            (Some(_), Some(_)) => {
                return Err(invalid("server", "give socket or url, not both"));
            }
            (None, None) => None,
        };
        take("server.socket or server.url", server.is_some());
        let connect_timeout = file
            .server
            .connect_timeout
            .map(|text| duration(&text).map_err(|e| invalid("server.connect_timeout", e)))
            .transpose()?;
        take("server.connect_timeout", connect_timeout.is_some());
        take("terminal.argv", file.terminal.argv.is_some());
        take("terminal.scrollback", file.terminal.scrollback.is_some());
        let detach = file
            .terminal
            .detach
            .map(|text| {
                text.parse::<DetachKeys>()
                    .map_err(|e| invalid("terminal.detach", e))
            })
            .transpose()?;
        take("terminal.detach", detach.is_some());
        take("connect.terminal", file.connect.terminal.is_some());
        let forwards = file
            .connect
            .forwards
            .map(|ports| {
                ports
                    .into_iter()
                    .map(|port| {
                        NonZeroU16::new(port)
                            .ok_or_else(|| invalid("connect.forwards", "a port is from 1 to 65535"))
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        take("connect.forwards", forwards.is_some());

        match (
            server,
            connect_timeout,
            file.terminal.argv,
            file.terminal.scrollback,
            detach,
            file.connect.terminal,
            forwards,
        ) {
            (
                Some(server),
                Some(connect_timeout),
                Some(argv),
                Some(scrollback),
                Some(detach),
                Some(terminal),
                Some(forwards),
            ) => {
                if argv.is_empty() {
                    return Err(invalid("terminal.argv", "it needs a program"));
                }
                Ok(Self {
                    server,
                    connect_timeout,
                    root_certificate: file.server.root_certificate,
                    terminal: Terminal {
                        argv,
                        scrollback,
                        detach,
                    },
                    connect: Connect { terminal, forwards },
                })
            }
            _ => Err(ConfigError::Missing(missing)),
        }
    }
}

/// The file `boxfacectl init` writes for `server`.
pub fn file(server: &Server) -> String {
    let line = match server {
        Server::Socket(path) => format!("socket = {:?}", path.display().to_string()),
        Server::Url(url) => format!("url = {url:?}"),
    };
    TEMPLATE.replace("{server}", &line)
}

fn duration(text: &str) -> Result<Duration, String> {
    let invalid = || format!("{text:?} is not a duration such as 250ms, 30s, 2m or 1h");
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .ok_or_else(invalid)?;
    let (number, unit) = text.split_at(split);
    let number: u64 = number.parse().map_err(|_| invalid())?;
    match unit {
        "ms" => Ok(Duration::from_millis(number)),
        "s" => Ok(Duration::from_secs(number)),
        "m" => Ok(Duration::from_secs(number * 60)),
        "h" => Ok(Duration::from_secs(number * 3600)),
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_file_init_writes_is_complete() {
        let config: Config = file(&Server::Socket("/run/boxface/api.sock".into()))
            .parse()
            .unwrap();
        assert_eq!(
            config.server,
            Server::Socket("/run/boxface/api.sock".into())
        );
        assert_eq!(config.terminal.detach.to_string(), "ctrl-]");
        assert_eq!(config.connect.terminal, "main");
        assert!(config.connect.forwards.is_empty());
        let config: Config = file(&Server::Url("https://boxface.example".into()))
            .parse()
            .unwrap();
        assert_eq!(config.server, Server::Url("https://boxface.example".into()));
    }

    #[test]
    fn every_missing_key_is_named() {
        let error = "".parse::<Config>().unwrap_err();
        assert_eq!(
            error.to_string(),
            "missing keys: server.socket or server.url, server.connect_timeout, terminal.argv, \
             terminal.scrollback, terminal.detach, connect.terminal, connect.forwards"
        );
    }

    #[test]
    fn bad_values_and_unknown_keys_are_refused() {
        let good = file(&Server::Socket("/run/a.sock".into()));
        let both = good.replace("[server]\n", "[server]\nurl = \"https://x\"\n");
        assert!(both.parse::<Config>().is_err());
        let detach = good.replace("\"ctrl-]\"", "\"enter\"");
        assert!(matches!(
            detach.parse::<Config>(),
            Err(ConfigError::Invalid {
                key: "terminal.detach",
                ..
            })
        ));
        let forwards = good.replace("forwards = []", "forwards = [0]");
        assert!(matches!(
            forwards.parse::<Config>(),
            Err(ConfigError::Invalid {
                key: "connect.forwards",
                ..
            })
        ));
        let unknown = good.replace("[connect]", "[connect]\nsession = \"main\"");
        assert!(matches!(
            unknown.parse::<Config>(),
            Err(ConfigError::Parse(_))
        ));
    }
}

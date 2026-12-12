//! The guest agent's configuration file, `guest.toml`.

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

/// The guest agent's configuration. Every key is required, and an unknown key is an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The vsock port the guest agent serves gRPC on.
    pub port: u32,
    /// The host's vsock port the guest agent sends its ready signal to.
    pub ready_port: u32,
    /// How long to wait before sending the ready signal again when the host isn't listening.
    pub ready_retry: Duration,
}

/// Why a configuration couldn't be read.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file couldn't be read.
    #[error("{path}: {source}")]
    Read {
        /// The file.
        path: String,
        /// Why.
        source: std::io::Error,
    },
    /// The file isn't valid TOML, or holds an unknown key or a value of the wrong type.
    #[error("{0}")]
    Parse(#[from] toml::de::Error),
    /// Keys are missing; every one is listed.
    #[error("missing keys: {}", .0.join(", "))]
    Missing(Vec<&'static str>),
    /// A duration isn't a number followed by `ms`, `s`, `m` or `h`.
    #[error("{key}: {value:?} is not a duration such as \"1s\"")]
    Duration {
        /// The key.
        key: &'static str,
        /// The value it held.
        value: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    port: Option<u32>,
    ready_port: Option<u32>,
    ready_retry: Option<String>,
}

impl Config {
    /// Reads a configuration file.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.display().to_string(),
            source,
        })?;
        text.parse()
    }
}

impl std::str::FromStr for Config {
    type Err = ConfigError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let file: File = toml::from_str(text)?;
        let missing: Vec<_> = [
            ("port", file.port.is_none()),
            ("ready_port", file.ready_port.is_none()),
            ("ready_retry", file.ready_retry.is_none()),
        ]
        .into_iter()
        .filter_map(|(key, missing)| missing.then_some(key))
        .collect();
        match (file.port, file.ready_port, file.ready_retry) {
            (Some(port), Some(ready_port), Some(ready_retry)) => Ok(Self {
                port,
                ready_port,
                ready_retry: duration("ready_retry", &ready_retry)?,
            }),
            _ => Err(ConfigError::Missing(missing)),
        }
    }
}

/// Parses a duration such as `"500ms"`, `"1s"`, `"2m"` or `"1h"`.
fn duration(key: &'static str, value: &str) -> Result<Duration, ConfigError> {
    let invalid = || ConfigError::Duration {
        key,
        value: value.to_owned(),
    };
    let split = value
        .find(|c: char| !c.is_ascii_digit())
        .ok_or_else(invalid)?;
    let (number, unit) = value.split_at(split);
    let number: u64 = number.parse().map_err(|_| invalid())?;
    let seconds = |factor: u64| number.checked_mul(factor).map(Duration::from_secs);
    match unit {
        "ms" => Some(Duration::from_millis(number)),
        "s" => seconds(1),
        "m" => seconds(60),
        "h" => seconds(3600),
        _ => None,
    }
    .ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_complete_file() {
        let config: Config = "port = 1026\nready_port = 1024\nready_retry = \"500ms\"\n"
            .parse()
            .unwrap();
        assert_eq!(
            config,
            Config {
                port: 1026,
                ready_port: 1024,
                ready_retry: Duration::from_millis(500),
            }
        );
    }

    #[test]
    fn every_missing_key_is_listed() {
        let err = "port = 1026\n".parse::<Config>().unwrap_err();
        assert_eq!(err.to_string(), "missing keys: ready_port, ready_retry");
    }

    #[test]
    fn unknown_keys_and_bad_durations_are_refused() {
        assert!(matches!(
            "user = \"dev\"\n".parse::<Config>(),
            Err(ConfigError::Parse(_))
        ));
        for bad in ["1", "s", "1d", "-1s", "1.5s"] {
            let text = format!("port = 1\nready_port = 2\nready_retry = \"{bad}\"\n");
            assert!(
                matches!(text.parse::<Config>(), Err(ConfigError::Duration { .. })),
                "{bad}"
            );
        }
    }
}

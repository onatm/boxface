//! The guest agent's configuration file, `guest.toml`.

use std::path::Path;

use serde::Deserialize;

/// The guest agent's configuration. Every key is required, and an unknown key is an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The vsock port the guest agent serves gRPC on.
    pub port: u32,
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
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    port: Option<u32>,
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
        match file.port {
            Some(port) => Ok(Self { port }),
            None => Err(ConfigError::Missing(vec!["port"])),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_complete_file() {
        let config: Config = "port = 1026\n".parse().unwrap();
        assert_eq!(config, Config { port: 1026 });
    }

    #[test]
    fn missing_and_unknown_keys_are_refused() {
        let err = "".parse::<Config>().unwrap_err();
        assert_eq!(err.to_string(), "missing keys: port");
        for unknown in [
            "port = 1026\nuser = \"dev\"\n",
            "port = 1026\nready_port = 1024\n",
        ] {
            assert!(matches!(
                unknown.parse::<Config>(),
                Err(ConfigError::Parse(_))
            ));
        }
    }
}

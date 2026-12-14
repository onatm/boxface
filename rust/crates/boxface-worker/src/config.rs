//! The worker's configuration file, `worker.toml`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::firecracker::{BuildsConfig, FirecrackerConfig};

/// The worker's configuration: its socket, and its Firecracker backend. Every key is
/// required, and an unknown key is an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Where the worker serves, and to whom.
    pub socket: SocketConfig,
    /// The backend.
    pub firecracker: FirecrackerConfig,
}

/// The worker's socket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocketConfig {
    /// Its path.
    pub path: PathBuf,
    /// The group that owns it; the socket's mode is 0660, so only its members and root can
    /// open it.
    pub group: String,
    /// The users who may call, checked by the credentials of each connection.
    pub users: Vec<String>,
}

/// Why a configuration couldn't be read.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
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
    /// A key's value isn't valid.
    #[error("{key}: {reason}")]
    Invalid {
        /// The key.
        key: &'static str,
        /// Why.
        reason: String,
    },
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

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    socket: Socket,
    #[serde(default)]
    paths: Paths,
    #[serde(default)]
    vms: Vms,
    #[serde(default)]
    disks: Disks,
    #[serde(default)]
    imports: Imports,
    #[serde(default)]
    network: Network,
    #[serde(default)]
    guest: Guest,
    #[serde(default)]
    builds: Builds,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Socket {
    path: Option<PathBuf>,
    group: Option<String>,
    users: Option<Vec<String>>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Paths {
    state: Option<PathBuf>,
    images: Option<PathBuf>,
    imports: Option<PathBuf>,
    firecracker: Option<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Vms {
    user: Option<String>,
    memory_overhead_mib: Option<u32>,
    ready_timeout: Option<String>,
    stop_timeout: Option<String>,
    check_every: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Disks {
    min_free_gib: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Imports {
    min_free_gib: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Network {
    pool: Option<String>,
    tap_prefix: Option<String>,
    nft_table: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Guest {
    ready_port: Option<u32>,
    agent_port: Option<u32>,
    group: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Builds {
    image: Option<PathBuf>,
    cache_gib: Option<u64>,
    output_gib: Option<u64>,
    min_free_gib: Option<u64>,
    log_lines: Option<u32>,
}

/// Collects the keys that are missing, so that all are named at once.
#[derive(Default)]
struct Missing(Vec<&'static str>);

impl Missing {
    fn take<T>(&mut self, key: &'static str, value: Option<T>) -> Option<T> {
        if value.is_none() {
            self.0.push(key);
        }
        value
    }
}

fn parsed<T, E: std::fmt::Display>(
    key: &'static str,
    value: Option<String>,
    parse: impl FnOnce(&str) -> Result<T, E>,
) -> Result<Option<T>, ConfigError> {
    value
        .map(|value| {
            parse(&value).map_err(|e| ConfigError::Invalid {
                key,
                reason: e.to_string(),
            })
        })
        .transpose()
}

impl std::str::FromStr for Config {
    type Err = ConfigError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let file: File = toml::from_str(text)?;
        let mut missing = Missing::default();
        let socket = (
            missing.take("socket.path", file.socket.path),
            missing.take("socket.group", file.socket.group),
            missing.take("socket.users", file.socket.users),
        );
        let paths = (
            missing.take("paths.state", file.paths.state),
            missing.take("paths.images", file.paths.images),
            missing.take("paths.imports", file.paths.imports),
            missing.take("paths.firecracker", file.paths.firecracker),
        );
        let ready_timeout = parsed("vms.ready_timeout", file.vms.ready_timeout, duration)?;
        let stop_timeout = parsed("vms.stop_timeout", file.vms.stop_timeout, duration)?;
        let check_every = parsed("vms.check_every", file.vms.check_every, duration)?;
        let vms = (
            missing.take("vms.user", file.vms.user),
            missing.take("vms.memory_overhead_mib", file.vms.memory_overhead_mib),
            missing.take("vms.ready_timeout", ready_timeout),
            missing.take("vms.stop_timeout", stop_timeout),
            missing.take("vms.check_every", check_every),
        );
        let min_free_gib = missing.take("disks.min_free_gib", file.disks.min_free_gib);
        let import_min_free_gib = missing.take("imports.min_free_gib", file.imports.min_free_gib);
        let pool = parsed("network.pool", file.network.pool, str::parse)?;
        let tap_prefix = parsed("network.tap_prefix", file.network.tap_prefix, str::parse)?;
        let nft_table = parsed("network.nft_table", file.network.nft_table, str::parse)?;
        let network = (
            missing.take("network.pool", pool),
            missing.take("network.tap_prefix", tap_prefix),
            missing.take("network.nft_table", nft_table),
        );
        let guest = (
            missing.take("guest.ready_port", file.guest.ready_port),
            missing.take("guest.agent_port", file.guest.agent_port),
            missing.take("guest.group", file.guest.group),
        );
        let builds = (
            missing.take("builds.image", file.builds.image),
            missing.take("builds.cache_gib", file.builds.cache_gib),
            missing.take("builds.output_gib", file.builds.output_gib),
            missing.take("builds.min_free_gib", file.builds.min_free_gib),
            missing.take("builds.log_lines", file.builds.log_lines),
        );

        match (
            socket,
            paths,
            vms,
            min_free_gib,
            import_min_free_gib,
            network,
            guest,
            builds,
        ) {
            (
                (Some(path), Some(group), Some(users)),
                (Some(state), Some(images), Some(imports), Some(firecracker)),
                (
                    Some(vm_user),
                    Some(memory_overhead_mib),
                    Some(ready_timeout),
                    Some(stop_timeout),
                    Some(check_every),
                ),
                Some(min_free_gib),
                Some(import_min_free_gib),
                (Some(pool), Some(tap_prefix), Some(nft_table)),
                (Some(ready_port), Some(agent_port), Some(guest_group)),
                (
                    Some(image),
                    Some(cache_gib),
                    Some(output_gib),
                    Some(builds_min_free_gib),
                    Some(log_lines),
                ),
            ) => Ok(Self {
                socket: SocketConfig { path, group, users },
                firecracker: FirecrackerConfig {
                    state,
                    images,
                    imports,
                    import_min_free_gib,
                    firecracker,
                    vm_user,
                    memory_overhead_mib,
                    ready_timeout,
                    stop_timeout,
                    check_every,
                    min_free_gib,
                    pool,
                    tap_prefix,
                    nft_table,
                    ready_port,
                    agent_port,
                    guest_group,
                    builds: BuildsConfig {
                        image,
                        cache_gib,
                        output_gib,
                        min_free_gib: builds_min_free_gib,
                        log_lines,
                    },
                },
            }),
            _ => Err(ConfigError::Missing(missing.0)),
        }
    }
}

/// A duration such as `250ms`, `30s`, `2m` or `1h`.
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

    const COMPLETE: &str = r#"
[socket]
path = "/run/boxface/worker.sock"
group = "boxface"
users = ["boxface"]

[paths]
state = "/var/lib/boxface/worker"
images = "/var/lib/boxface/images"
imports = "/var/lib/boxface/imports"
firecracker = "/usr/local/bin/firecracker"

[vms]
user = "boxface-vm"
memory_overhead_mib = 256
ready_timeout = "2m"
stop_timeout = "30s"
check_every = "250ms"

[disks]
min_free_gib = 2

[imports]
min_free_gib = 10

[network]
pool = "172.20.0.0/16"
tap_prefix = "bfx"
nft_table = "boxface"

[guest]
ready_port = 1024
agent_port = 1026
group = "boxface"

[builds]
image = "/var/lib/boxface/images/builder"
cache_gib = 40
output_gib = 16
min_free_gib = 10
log_lines = 200
"#;

    #[test]
    fn a_complete_file() {
        let config: Config = COMPLETE.parse().unwrap();
        assert_eq!(config.socket.users, ["boxface"]);
        assert_eq!(config.firecracker.ready_timeout, Duration::from_secs(120));
        assert_eq!(config.firecracker.check_every, Duration::from_millis(250));
        assert_eq!(config.firecracker.pool.to_string(), "172.20.0.0/16");
    }

    #[test]
    fn every_missing_key_is_named() {
        let error = "".parse::<Config>().unwrap_err();
        assert_eq!(
            error.to_string(),
            "missing keys: socket.path, socket.group, socket.users, paths.state, paths.images, \
             paths.imports, paths.firecracker, vms.user, vms.memory_overhead_mib, \
             vms.ready_timeout, vms.stop_timeout, vms.check_every, disks.min_free_gib, \
             imports.min_free_gib, network.pool, \
             network.tap_prefix, network.nft_table, guest.ready_port, guest.agent_port, \
             guest.group, builds.image, \
             builds.cache_gib, builds.output_gib, builds.min_free_gib, builds.log_lines"
        );
        let without_pool = COMPLETE.replace("pool = \"172.20.0.0/16\"\n", "");
        assert_eq!(
            without_pool.parse::<Config>().unwrap_err().to_string(),
            "missing keys: network.pool"
        );
    }

    #[test]
    fn unknown_keys_and_bad_values_are_refused() {
        let unknown = COMPLETE.replace("[guest]", "[guest]\nbroker_port = 1025");
        assert!(matches!(
            unknown.parse::<Config>(),
            Err(ConfigError::Parse(_))
        ));
        let bad = COMPLETE.replace("\"2m\"", "\"2 minutes\"");
        assert!(matches!(
            bad.parse::<Config>(),
            Err(ConfigError::Invalid {
                key: "vms.ready_timeout",
                ..
            })
        ));
        let bad = COMPLETE.replace("\"bfx\"", "\"boxface\"");
        assert!(matches!(
            bad.parse::<Config>(),
            Err(ConfigError::Invalid {
                key: "network.tap_prefix",
                ..
            })
        ));
    }
}

//! The worker's configuration file, `worker.toml`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::{NftTable, Pool, TapPrefix};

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

/// What the Firecracker backend needs to know. Every value is stated: nothing is assumed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirecrackerConfig {
    /// Where the worker keeps each environment's state and the data disks.
    pub state: PathBuf,
    /// Where images are: each in a directory named by its digest's hex digits, with `vmlinux`
    /// and `rootfs.ext4`.
    pub images: PathBuf,
    /// Where an admin stages an image to import: a directory per image, with `vmlinux` and
    /// `rootfs.ext4`. On the images directory's filesystem or another.
    pub imports: PathBuf,
    /// The free space an import must leave on the images directory's filesystem, in GiB.
    pub import_min_free_gib: u64,
    /// The Firecracker binary.
    pub firecracker: PathBuf,
    /// The unprivileged user each VM runs as.
    pub vm_user: String,
    /// Memory each VM's unit may use beyond the guest's own, in MiB.
    pub memory_overhead_mib: u32,
    /// Memory kept for the host, in MiB: VMs and builds start only while what they may all use
    /// leaves it.
    pub host_reserve_mib: u64,
    /// How long a guest may take to say it is ready.
    pub ready_timeout: Duration,
    /// How long a guest may take to shut down, and then Firecracker to stop, before each is
    /// stopped by force.
    pub stop_timeout: Duration,
    /// How often a starting or stopping VM is looked at.
    pub check_every: Duration,
    /// The free space a new data disk must leave on the state directory's filesystem, in GiB.
    pub min_free_gib: u64,
    /// The range each environment's network comes from.
    pub pool: Pool,
    /// The start of every tap device's name.
    pub tap_prefix: TapPrefix,
    /// The nftables table the worker owns.
    pub nft_table: NftTable,
    /// The vsock port the guest says it is ready on.
    pub ready_port: u32,
    /// The vsock port the guest agent serves on.
    pub agent_port: u32,
    /// The group that may reach each running VM's guest agent: its vsock socket, alone in a
    /// directory of the VM's, is the group's. The server that calls guests is its member.
    pub guest_group: String,
    /// Profile builds.
    pub builds: BuildsConfig,
}

/// What profile builds need. Every value is stated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildsConfig {
    /// The builder image: a directory with `vmlinux` and `rootfs.ext4`.
    pub image: PathBuf,
    /// The size of each owner's Nix store cache, in GiB.
    pub cache_gib: u64,
    /// The most a profile drive may hold, in GiB.
    pub output_gib: u64,
    /// The free space a build must leave on the state directory's filesystem, in GiB, beyond
    /// its drive.
    pub min_free_gib: u64,
    /// How many lines of the builder VM's console to keep when it leaves no result.
    pub log_lines: u32,
}

impl Config {
    /// The file `boxface-worker init` writes: every key, each with what it means, and the
    /// paths `docs/configuration.md` and the install use.
    pub const TEMPLATE: &'static str = include_str!("../worker.toml");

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
    host_reserve_mib: Option<u64>,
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
            missing.take("vms.host_reserve_mib", file.vms.host_reserve_mib),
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
                    Some(host_reserve_mib),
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
                    host_reserve_mib,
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

    const COMPLETE: &str = Config::TEMPLATE;

    #[test]
    fn the_file_init_writes_is_complete() {
        let config: Config = COMPLETE.parse().unwrap();
        assert_eq!(config.socket.users, ["boxface"]);
        assert_eq!(
            config.socket.path,
            Path::new("/run/boxface-worker/worker.sock")
        );
        assert_eq!(config.firecracker.ready_timeout, Duration::from_secs(120));
        assert_eq!(config.firecracker.check_every, Duration::from_millis(250));
        assert_eq!(config.firecracker.pool.to_string(), "172.20.0.0/16");
    }

    #[test]
    fn the_docs_show_the_file_init_writes() {
        let docs = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/configuration.md"),
        )
        .unwrap();
        assert!(docs.contains(Config::TEMPLATE));
    }

    #[test]
    fn every_missing_key_is_named() {
        let error = "".parse::<Config>().unwrap_err();
        assert_eq!(
            error.to_string(),
            "missing keys: socket.path, socket.group, socket.users, paths.state, paths.images, \
             paths.imports, paths.firecracker, vms.user, vms.memory_overhead_mib, \
             vms.host_reserve_mib, vms.ready_timeout, vms.stop_timeout, vms.check_every, disks.min_free_gib, \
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

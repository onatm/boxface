//! The server's configuration file, `boxface.toml`: every value stated, and an unknown key an
//! error.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use boxface_catalog::BuildLimits;
use boxface_core::{Limits, OwnerId};
use boxface_tailscale::Login;
use serde::Deserialize;

/// The server's configuration. Each table is one piece of the composition.
#[derive(Clone, Debug)]
pub struct Config {
    /// Where environments, the catalog and secrets are kept.
    pub database: Database,
    /// The worker's socket, and how long connecting to it may take.
    pub worker: WorkerConfig,
    /// How each environment's guest agent is connected to.
    pub guest: GuestConfig,
    /// Where the API listens, each with the identity that says who calls.
    pub listeners: Vec<ListenerConfig>,
    /// How long a client may take to send a request's headers, a TLS handshake included.
    pub header_timeout: Duration,
    /// How the lifecycle runs.
    pub lifecycle: Lifecycle,
    /// The host's limits.
    pub limits: Limits,
    /// The flake lock every profile's flake is pinned to.
    pub flake_lock: PathBuf,
    /// How profile drives are built and pruned.
    pub builds: Builds,
    /// Secrets: their key, and how they reach running environments.
    pub secrets: SecretsConfig,
    /// tailscaled's local API, which the access page and `boxface tailscale` read; without
    /// it, the access page names no Tailscale way.
    pub tailscale: Option<TailscaleConfig>,
}

/// tailscaled's local API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailscaleConfig {
    /// Its socket.
    pub socket: PathBuf,
    /// How long it may take to answer.
    pub timeout: Duration,
}

/// Secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretsConfig {
    /// The key they are sealed with.
    pub key_file: PathBuf,
    /// How often every running environment is given its owner's secrets again, besides when
    /// it starts and when they change.
    pub deliver_every: Duration,
}

/// The database: one of its kinds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Database {
    /// A SQLite file, made on the first start.
    Sqlite(PathBuf),
}

/// The worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerConfig {
    /// Its Unix socket.
    pub socket: PathBuf,
    /// How long connecting to it may take.
    pub connect_timeout: Duration,
}

/// Connecting to guest agents, which the worker says where to find.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestConfig {
    /// How long connecting may take.
    pub connect_timeout: Duration,
    /// How often an idle connection is pinged.
    pub keepalive: Duration,
}

/// Where the API listens, and who says who calls through it.
#[derive(Clone, Debug)]
pub struct ListenerConfig {
    /// The transport.
    pub transport: TransportConfig,
    /// The identity.
    pub identity: IdentityConfig,
}

/// A listener's transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportConfig {
    /// A Unix socket, made with this mode and group.
    Unix {
        /// Its path; a socket there from before is replaced.
        path: PathBuf,
        /// Its mode, such as `0660`; never one others may open.
        mode: u32,
        /// The group that owns it.
        group: String,
    },
    /// Plain HTTP, on a loopback address only.
    Tcp {
        /// The address.
        address: SocketAddr,
    },
    /// TLS, with a certificate and key from files.
    Tls {
        /// The address.
        address: SocketAddr,
        /// The certificate chain, PEM.
        certificate: PathBuf,
        /// Its private key, PEM.
        key: PathBuf,
    },
}

/// A listener's identity.
#[derive(Clone, Debug)]
pub enum IdentityConfig {
    /// Every caller on the host is `owner`.
    Local {
        /// The owner.
        owner: OwnerId,
    },
    /// The one Tailscale user `tailscale serve` passes on from tailscaled's user id.
    Tailscale {
        /// tailscaled's user id: 0 where it runs as root.
        tailscaled_uid: u32,
        /// The login let in.
        login: Login,
        /// Whose it is.
        owner: OwnerId,
    },
}

/// How the lifecycle runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lifecycle {
    /// How long to wait before trying a step again when the worker didn't answer.
    pub retry_every: Duration,
    /// How often environments whose VMs are gone are found and stopped, and operations a store
    /// failure left unfinished are run again.
    pub reconcile_every: Duration,
}

/// How profile drives are built and pruned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Builds {
    /// Each build VM's size and time limit.
    pub limits: BuildLimits,
    /// How often the builder looks at the running build, or starts the next.
    pub check_every: Duration,
    /// How often drives nothing keeps are pruned.
    pub prune_every: Duration,
    /// How recently a drive changed that keeps it from a prune.
    pub prune_grace: Duration,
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
    Missing(Vec<String>),
    /// A key's value isn't valid.
    #[error("{key}: {reason}")]
    Invalid {
        /// The key.
        key: String,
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
    database: RawDatabase,
    #[serde(default)]
    worker: RawWorker,
    #[serde(default)]
    guest: RawGuest,
    #[serde(default)]
    listeners: Vec<RawListener>,
    #[serde(default)]
    server: RawServer,
    #[serde(default)]
    lifecycle: RawLifecycle,
    #[serde(default)]
    limits: RawLimits,
    #[serde(default)]
    catalog: RawCatalog,
    #[serde(default)]
    builds: RawBuilds,
    #[serde(default)]
    secrets: RawSecrets,
    tailscale: Option<RawTailscaled>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDatabase {
    sqlite: Option<RawSqlite>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSqlite {
    path: Option<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWorker {
    socket: Option<PathBuf>,
    connect_timeout: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuest {
    connect_timeout: Option<String>,
    keepalive: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawListener {
    unix: Option<RawUnix>,
    tcp: Option<RawTcp>,
    tls: Option<RawTls>,
    identity: Option<RawIdentity>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawUnix {
    path: Option<PathBuf>,
    mode: Option<String>,
    group: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTcp {
    address: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTls {
    address: Option<String>,
    certificate: Option<PathBuf>,
    key: Option<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawIdentity {
    local: Option<RawLocal>,
    tailscale: Option<RawTailscale>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLocal {
    owner: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTailscale {
    tailscaled_uid: Option<u32>,
    login: Option<String>,
    owner: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawServer {
    header_timeout: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLifecycle {
    retry_every: Option<String>,
    reconcile_every: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLimits {
    environments: Option<u64>,
    vcpus: Option<u64>,
    memory_mib: Option<u64>,
    disk_gib: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCatalog {
    flake_lock: Option<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBuilds {
    vcpus: Option<u32>,
    memory_mib: Option<u32>,
    timeout: Option<String>,
    check_every: Option<String>,
    prune_every: Option<String>,
    prune_grace: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSecrets {
    key_file: Option<PathBuf>,
    deliver_every: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTailscaled {
    socket: Option<PathBuf>,
    timeout: Option<String>,
}

/// Reads keys, collecting every missing one so all are named at once.
#[derive(Default)]
struct Keys {
    missing: Vec<String>,
}

impl Keys {
    fn take<T>(&mut self, key: impl Into<String>, value: Option<T>) -> Option<T> {
        if value.is_none() {
            self.missing.push(key.into());
        }
        value
    }

    /// A key's value, parsed; missing is noted, and a bad value is an error at once.
    fn parse<T, E: std::fmt::Display>(
        &mut self,
        key: impl Into<String>,
        value: Option<String>,
        parse: impl FnOnce(&str) -> Result<T, E>,
    ) -> Result<Option<T>, ConfigError> {
        let key = key.into();
        match value {
            None => {
                self.missing.push(key);
                Ok(None)
            }
            Some(value) => parse(&value).map(Some).map_err(|e| invalid(key, e)),
        }
    }
}

fn invalid(key: impl Into<String>, reason: impl std::fmt::Display) -> ConfigError {
    ConfigError::Invalid {
        key: key.into(),
        reason: reason.to_string(),
    }
}

impl std::str::FromStr for Config {
    type Err = ConfigError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let file: File = toml::from_str(text)?;
        let mut keys = Keys::default();

        let database = match file.database.sqlite {
            Some(sqlite) => keys
                .take("database.sqlite.path", sqlite.path)
                .map(Database::Sqlite),
            None => keys.take("database.sqlite", None),
        };
        let worker_socket = keys.take("worker.socket", file.worker.socket);
        let connect_timeout = keys.parse(
            "worker.connect_timeout",
            file.worker.connect_timeout,
            duration,
        )?;
        let guest = (
            keys.parse(
                "guest.connect_timeout",
                file.guest.connect_timeout,
                duration,
            )?,
            keys.parse("guest.keepalive", file.guest.keepalive, duration)?,
        );
        let header_timeout = keys.parse(
            "server.header_timeout",
            file.server.header_timeout,
            duration,
        )?;
        let retry_every = keys.parse(
            "lifecycle.retry_every",
            file.lifecycle.retry_every,
            duration,
        )?;
        let reconcile_every = keys.parse(
            "lifecycle.reconcile_every",
            file.lifecycle.reconcile_every,
            duration,
        )?;
        let limits = (
            keys.take("limits.environments", file.limits.environments),
            keys.take("limits.vcpus", file.limits.vcpus),
            keys.take("limits.memory_mib", file.limits.memory_mib),
            keys.take("limits.disk_gib", file.limits.disk_gib),
        );
        let flake_lock = keys.take("catalog.flake_lock", file.catalog.flake_lock);
        let builds = &file.builds;
        let build_vcpus = keys
            .take("builds.vcpus", builds.vcpus)
            .map(|n| boxface_core::Vcpus::try_from(n).map_err(|e| invalid("builds.vcpus", e)))
            .transpose()?;
        let build_memory = keys
            .take("builds.memory_mib", builds.memory_mib)
            .map(|n| {
                boxface_core::MemoryMib::try_from(n).map_err(|e| invalid("builds.memory_mib", e))
            })
            .transpose()?;
        let build_timeout = keys.parse("builds.timeout", builds.timeout.clone(), duration)?;
        let check_every = keys.parse("builds.check_every", builds.check_every.clone(), duration)?;
        let prune_every = keys.parse("builds.prune_every", builds.prune_every.clone(), duration)?;
        let prune_grace = keys.parse("builds.prune_grace", builds.prune_grace.clone(), duration)?;
        let secrets_key = keys.take("secrets.key_file", file.secrets.key_file);
        let deliver_every = keys.parse(
            "secrets.deliver_every",
            file.secrets.deliver_every,
            duration,
        )?;

        let tailscale = match file.tailscale {
            None => None,
            Some(raw) => {
                let socket = keys.take("tailscale.socket", raw.socket);
                let timeout = keys.parse("tailscale.timeout", raw.timeout, duration)?;
                socket
                    .zip(timeout)
                    .map(|(socket, timeout)| TailscaleConfig { socket, timeout })
            }
        };

        if file.listeners.is_empty() {
            keys.missing.push("listeners".into());
        }
        let mut listeners = Vec::new();
        for (n, raw) in file.listeners.into_iter().enumerate() {
            if let Some(listener) = listener(&mut keys, n, raw)? {
                listeners.push(listener);
            }
        }

        match (
            database,
            worker_socket,
            connect_timeout,
            guest,
            header_timeout,
            (retry_every, reconcile_every),
            limits,
            flake_lock,
            (build_vcpus, build_memory, build_timeout),
            (check_every, prune_every, prune_grace),
            (secrets_key, deliver_every),
        ) {
            (
                Some(database),
                Some(socket),
                Some(connect_timeout),
                (Some(guest_connect_timeout), Some(keepalive)),
                Some(header_timeout),
                (Some(retry_every), Some(reconcile_every)),
                (Some(environments), Some(vcpus), Some(memory_mib), Some(disk_gib)),
                Some(flake_lock),
                (Some(vcpus_build), Some(memory), Some(timeout)),
                (Some(check_every), Some(prune_every), Some(prune_grace)),
                (Some(key_file), Some(deliver_every)),
            ) if keys.missing.is_empty() => Ok(Self {
                database,
                worker: WorkerConfig {
                    socket,
                    connect_timeout,
                },
                guest: GuestConfig {
                    connect_timeout: guest_connect_timeout,
                    keepalive,
                },
                listeners,
                header_timeout,
                lifecycle: Lifecycle {
                    retry_every,
                    reconcile_every,
                },
                limits: Limits {
                    environments: Some(environments),
                    vcpus: Some(vcpus),
                    memory_mib: Some(memory_mib),
                    disk_gib: Some(disk_gib),
                },
                flake_lock,
                builds: Builds {
                    limits: BuildLimits {
                        vcpus: vcpus_build,
                        memory,
                        timeout,
                    },
                    check_every,
                    prune_every,
                    prune_grace,
                },
                secrets: SecretsConfig {
                    key_file,
                    deliver_every,
                },
                tailscale,
            }),
            _ => Err(ConfigError::Missing(keys.missing)),
        }
    }
}

/// The `n`th listener, or `None` with what it misses noted.
fn listener(
    keys: &mut Keys,
    n: usize,
    raw: RawListener,
) -> Result<Option<ListenerConfig>, ConfigError> {
    let at = format!("listeners[{n}]");
    let transport = match (raw.unix, raw.tcp, raw.tls) {
        (Some(unix), None, None) => {
            let path = keys.take(format!("{at}.unix.path"), unix.path);
            let mode = keys.parse(format!("{at}.unix.mode"), unix.mode, mode)?;
            let group = keys.take(format!("{at}.unix.group"), unix.group);
            match (path, mode, group) {
                (Some(path), Some(mode), Some(group)) => {
                    Some(TransportConfig::Unix { path, mode, group })
                }
                _ => None,
            }
        }
        (None, Some(tcp), None) => {
            let key = format!("{at}.tcp.address");
            let address = keys.parse(key.clone(), tcp.address, address)?;
            if let Some(address) = address
                && !address.ip().is_loopback()
            {
                return Err(invalid(
                    key,
                    format!("{address} isn't loopback; plain HTTP is for loopback, so use tls"),
                ));
            }
            address.map(|address| TransportConfig::Tcp { address })
        }
        (None, None, Some(tls)) => {
            let address = keys.parse(format!("{at}.tls.address"), tls.address, address)?;
            let certificate = keys.take(format!("{at}.tls.certificate"), tls.certificate);
            let key = keys.take(format!("{at}.tls.key"), tls.key);
            match (address, certificate, key) {
                (Some(address), Some(certificate), Some(key)) => Some(TransportConfig::Tls {
                    address,
                    certificate,
                    key,
                }),
                _ => None,
            }
        }
        (None, None, None) => {
            keys.missing.push(format!("{at}.unix, .tcp or .tls"));
            None
        }
        _ => {
            return Err(invalid(at, "has more than one of unix, tcp and tls"));
        }
    };
    let identity = match raw.identity {
        None => {
            keys.missing.push(format!("{at}.identity"));
            None
        }
        Some(identity) => match (identity.local, identity.tailscale) {
            (Some(local), None) => keys
                .parse(format!("{at}.identity.local.owner"), local.owner, owner)?
                .map(|owner| IdentityConfig::Local { owner }),
            (None, Some(tailscale)) => {
                let uid = keys.take(
                    format!("{at}.identity.tailscale.tailscaled_uid"),
                    tailscale.tailscaled_uid,
                );
                let login = keys.parse(
                    format!("{at}.identity.tailscale.login"),
                    tailscale.login,
                    |text| Login::try_from(text),
                )?;
                let owner = keys.parse(
                    format!("{at}.identity.tailscale.owner"),
                    tailscale.owner,
                    owner,
                )?;
                match (uid, login, owner) {
                    (Some(tailscaled_uid), Some(login), Some(owner)) => {
                        Some(IdentityConfig::Tailscale {
                            tailscaled_uid,
                            login,
                            owner,
                        })
                    }
                    _ => None,
                }
            }
            (None, None) => {
                keys.missing
                    .push(format!("{at}.identity.local or .tailscale"));
                None
            }
            (Some(_), Some(_)) => {
                return Err(invalid(
                    format!("{at}.identity"),
                    "has both local and tailscale; a listener has one identity",
                ));
            }
        },
    };
    let (Some(transport), Some(identity)) = (transport, identity) else {
        return Ok(None);
    };
    match (&transport, &identity) {
        (TransportConfig::Tls { .. }, IdentityConfig::Local { .. }) => Err(invalid(
            format!("{at}.identity"),
            "local recognises callers on this host only: a Unix socket, or tcp on loopback",
        )),
        (TransportConfig::Unix { .. }, IdentityConfig::Tailscale { .. }) => {
            Ok(Some(ListenerConfig {
                transport,
                identity,
            }))
        }
        (_, IdentityConfig::Tailscale { .. }) => Err(invalid(
            format!("{at}.identity"),
            "tailscale is on the Unix socket `tailscale serve` connects to",
        )),
        _ => Ok(Some(ListenerConfig {
            transport,
            identity,
        })),
    }
}

fn owner(text: &str) -> Result<OwnerId, String> {
    OwnerId::try_from(text).map_err(|e| e.to_string())
}

fn address(text: &str) -> Result<SocketAddr, String> {
    text.parse()
        .map_err(|_| format!("{text:?} is not an address and port, such as 127.0.0.1:7443"))
}

/// A Unix socket's mode in octal, such as `0660`: never one others may open.
fn mode(text: &str) -> Result<u32, String> {
    let mode = u32::from_str_radix(text, 8)
        .ok()
        .filter(|mode| *mode <= 0o777)
        .ok_or_else(|| format!("{text:?} is not a mode such as 0660"))?;
    if mode & 0o007 != 0 {
        return Err(format!(
            "{text} lets anyone on the host open the socket; give the group the access instead"
        ));
    }
    Ok(mode)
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

    fn template() -> String {
        crate::init::file(&OwnerId::try_from("me").unwrap())
    }

    /// The template with its first listener replaced by `listener`.
    fn with_listener(listener: &str) -> String {
        let template = template();
        let start = template.find("[[listeners]]").unwrap();
        let end = template.find("# For `tailscale serve`").unwrap();
        format!("{}{listener}\n\n{}", &template[..start], &template[end..])
    }

    #[test]
    fn the_file_init_writes_is_complete() {
        let config: Config = template().parse().unwrap();
        assert_eq!(
            config.database,
            Database::Sqlite("/var/lib/boxface/server/boxface.db".into())
        );
        assert_eq!(config.listeners.len(), 1);
        assert!(matches!(
            &config.listeners[0].transport,
            TransportConfig::Unix { mode: 0o660, group, .. } if group == "boxface"
        ));
        assert!(matches!(
            &config.listeners[0].identity,
            IdentityConfig::Local { owner } if owner.as_str() == "me"
        ));
        assert_eq!(config.limits.environments, Some(4));
        assert_eq!(config.builds.prune_grace, Duration::from_secs(15 * 60));
        assert_eq!(config.builds.limits.timeout, Duration::from_secs(3600));
        assert_eq!(
            config.tailscale,
            Some(TailscaleConfig {
                socket: "/var/run/tailscale/tailscaled.sock".into(),
                timeout: Duration::from_secs(2),
            })
        );
    }

    #[test]
    fn the_tailscale_table_may_be_left_out_but_not_half_stated() {
        let template = template();
        let start = template.find("[tailscale]").unwrap();
        let without = &template[..start];
        assert_eq!(without.parse::<Config>().unwrap().tailscale, None);
        let half = format!("{without}[tailscale]\nsocket = \"/run/t.sock\"\n");
        assert_eq!(
            half.parse::<Config>().unwrap_err().to_string(),
            "missing keys: tailscale.timeout"
        );
    }

    #[test]
    fn the_docs_show_the_file_init_writes() {
        let docs = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/configuration.md"),
        )
        .unwrap();
        assert!(docs.contains(&crate::init::TEMPLATE.replace("{owner}", "you")));
    }

    #[test]
    fn the_tailscale_listener_it_suggests_is_valid() {
        let tailscale = template()
            .lines()
            .skip_while(|line| !line.starts_with("# `boxface tailscale` adds it"))
            .skip(1)
            .take(3)
            .map(|line| line.trim_start_matches("# "))
            .collect::<Vec<_>>()
            .join("\n");
        let config: Config = format!("{}\n{tailscale}\n", template()).parse().unwrap();
        assert!(matches!(
            &config.listeners[1].identity,
            IdentityConfig::Tailscale {
                tailscaled_uid: 0,
                ..
            }
        ));
    }

    #[test]
    fn every_missing_key_is_named() {
        let error = "".parse::<Config>().unwrap_err();
        assert_eq!(
            error.to_string(),
            "missing keys: database.sqlite, worker.socket, worker.connect_timeout, \
             guest.connect_timeout, guest.keepalive, server.header_timeout, lifecycle.retry_every, lifecycle.reconcile_every, \
             limits.environments, limits.vcpus, limits.memory_mib, limits.disk_gib, \
             catalog.flake_lock, builds.vcpus, builds.memory_mib, builds.timeout, \
             builds.check_every, builds.prune_every, builds.prune_grace, secrets.key_file, \
             secrets.deliver_every, \
             listeners"
        );
        let error = with_listener("[[listeners]]\nunix = { path = \"/run/a.sock\" }")
            .parse::<Config>()
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "missing keys: listeners[0].unix.mode, listeners[0].unix.group, \
             listeners[0].identity"
        );
    }

    #[test]
    fn plain_tcp_is_for_loopback_only() {
        let local = "identity = { local = { owner = \"me\" } }";
        let loopback = with_listener(&format!(
            "[[listeners]]\ntcp = {{ address = \"127.0.0.1:7443\" }}\n{local}"
        ));
        assert!(loopback.parse::<Config>().is_ok());
        let open = with_listener(&format!(
            "[[listeners]]\ntcp = {{ address = \"0.0.0.0:7443\" }}\n{local}"
        ));
        assert!(matches!(
            open.parse::<Config>(),
            Err(ConfigError::Invalid { key, .. }) if key == "listeners[0].tcp.address"
        ));
    }

    #[test]
    fn each_identity_goes_where_it_can_judge_a_caller() {
        let tls = "tls = { address = \"0.0.0.0:7443\", certificate = \"/c\", key = \"/k\" }";
        let local_on_tls = with_listener(&format!(
            "[[listeners]]\n{tls}\nidentity = {{ local = {{ owner = \"me\" }} }}"
        ));
        assert!(matches!(
            local_on_tls.parse::<Config>(),
            Err(ConfigError::Invalid { key, .. }) if key == "listeners[0].identity"
        ));
        let tailscale_on_tls = with_listener(&format!(
            "[[listeners]]\n{tls}\nidentity = {{ tailscale = {{ tailscaled_uid = 0, \
             login = \"a@b\", owner = \"me\" }} }}"
        ));
        assert!(matches!(
            tailscale_on_tls.parse::<Config>(),
            Err(ConfigError::Invalid { key, .. }) if key == "listeners[0].identity"
        ));
        let two = with_listener(
            "[[listeners]]\ntcp = { address = \"127.0.0.1:1\" }\n\
             unix = { path = \"/a\", mode = \"0660\", group = \"g\" }\n\
             identity = { local = { owner = \"me\" } }",
        );
        assert!(matches!(
            two.parse::<Config>(),
            Err(ConfigError::Invalid { key, .. }) if key == "listeners[0]"
        ));
    }

    #[test]
    fn a_socket_anyone_may_open_is_refused() {
        let open = template().replace("mode = \"0660\"", "mode = \"0666\"");
        assert!(matches!(
            open.parse::<Config>(),
            Err(ConfigError::Invalid { key, .. }) if key == "listeners[0].unix.mode"
        ));
    }

    #[test]
    fn unknown_keys_and_bad_values_are_refused() {
        let unknown = template().replace("[server]", "[server]\nidle_timeout = \"1m\"");
        assert!(matches!(
            unknown.parse::<Config>(),
            Err(ConfigError::Parse(_))
        ));
        let bad = template().replace("\"10s\"", "\"ten seconds\"");
        assert!(matches!(
            bad.parse::<Config>(),
            Err(ConfigError::Invalid { key, .. }) if key == "server.header_timeout"
        ));
        let bad = template().replace("vcpus = 2", "vcpus = 0");
        assert!(matches!(
            bad.parse::<Config>(),
            Err(ConfigError::Invalid { key, .. }) if key == "builds.vcpus"
        ));
    }
}

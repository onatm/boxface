//! `Firecracker`: the backend for KVM hosts. Each VM is a Firecracker process in a transient
//! systemd unit, run as an unprivileged user, with a tap device on a /30 of its own.

mod build;
mod command;
mod disk;
mod image;
mod network;
mod vm;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use boxface_catalog::{BuildSpec, BuildState, ImportSource, StagedImage, Storage};
use boxface_core::{DiskGib, DiskId, EnvironmentId, ImageId, OwnerId, ProfileDriveId};
use tokio::task::JoinHandle;

pub use network::{NftTable, Pool, TapPrefix};

use crate::{Backend, BackendError, GuestSocket, Inventory, VmSpec, VmState};
use command::{Link, Unit};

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

/// The Firecracker backend. Linux only: it runs `ip`, `nft`, `systemd-run` and `mkfs.ext4`, as
/// root.
#[derive(Debug)]
pub struct Firecracker {
    config: FirecrackerConfig,
    vm_uid: u32,
    vm_gid: u32,
    guest_gid: u32,
    /// Held while a network slot is picked, so two environments don't get the same one.
    allocating: tokio::sync::Mutex<()>,
    /// Held while a build is started, read or its cache removed: one build runs at a time.
    building: tokio::sync::Mutex<()>,
    /// The ready listener of each environment with a running VM.
    listeners: std::sync::Mutex<HashMap<EnvironmentId, JoinHandle<()>>>,
}

impl Firecracker {
    /// Sets the host up and returns the backend: makes the state directories, turns on IPv4
    /// forwarding, applies the nftables ruleset, and listens again for VMs still running from
    /// before.
    pub async fn start(config: FirecrackerConfig) -> Result<Self, BackendError> {
        let user = nix::unistd::User::from_name(&config.vm_user)
            .map_err(|e| BackendError::new(format!("VM user {}: {e}", config.vm_user)))?
            .ok_or_else(|| BackendError::new(format!("no user {}", config.vm_user)))?;
        let group = nix::unistd::Group::from_name(&config.guest_group)
            .map_err(|e| BackendError::new(format!("guest group {}: {e}", config.guest_group)))?
            .ok_or_else(|| BackendError::new(format!("no group {}", config.guest_group)))?;
        let backend = Self {
            vm_uid: user.uid.as_raw(),
            vm_gid: user.gid.as_raw(),
            guest_gid: group.gid.as_raw(),
            config,
            allocating: tokio::sync::Mutex::new(()),
            building: tokio::sync::Mutex::new(()),
            listeners: std::sync::Mutex::new(HashMap::new()),
        };
        for dir in [
            backend.environments_dir(),
            backend.disks_dir(),
            backend.profiles_dir(),
            backend.config.state.join("builds"),
        ] {
            tokio::fs::create_dir_all(&dir)
                .await
                .map_err(|e| io(&dir, e))?;
        }
        tokio::fs::write("/proc/sys/net/ipv4/ip_forward", "1")
            .await
            .map_err(|e| BackendError::new(format!("turning on IPv4 forwarding: {e}")))?;
        let rules = network::ruleset(
            &backend.config.nft_table,
            backend.config.pool,
            &backend.config.tap_prefix,
        );
        command::run_with_input("nft", ["-f", "-"], Some(&rules)).await?;
        for environment in backend.environments().await? {
            if command::unit(&unit_name(environment)).await? == Unit::Running {
                backend.listen(environment)?;
            }
        }
        Ok(backend)
    }

    fn environments_dir(&self) -> PathBuf {
        self.config.state.join("environments")
    }

    fn environment_dir(&self, environment: EnvironmentId) -> PathBuf {
        self.environments_dir().join(environment.to_string())
    }

    /// The directory of an environment's that holds its vsock socket, for the guest group.
    fn guest_dir(&self, environment: EnvironmentId) -> PathBuf {
        self.environment_dir(environment).join("guest")
    }

    fn disks_dir(&self) -> PathBuf {
        self.config.state.join("disks")
    }

    fn disk_path(&self, disk: DiskId) -> PathBuf {
        self.disks_dir().join(format!("{disk}.ext4"))
    }

    fn profiles_dir(&self) -> PathBuf {
        self.config.state.join("profiles")
    }

    /// The environments the worker keeps a directory for.
    async fn environments(&self) -> Result<BTreeSet<EnvironmentId>, BackendError> {
        let dir = self.environments_dir();
        let mut entries = tokio::fs::read_dir(&dir).await.map_err(|e| io(&dir, e))?;
        let mut found = BTreeSet::new();
        while let Some(entry) = entries.next_entry().await.map_err(|e| io(&dir, e))? {
            if let Some(id) = entry.file_name().to_str().and_then(|n| n.parse().ok()) {
                found.insert(id);
            }
        }
        Ok(found)
    }
}

#[async_trait]
impl Backend for Firecracker {
    async fn create_disk(&self, disk: DiskId, size: DiskGib) -> Result<(), BackendError> {
        self.create_disk(disk, size).await
    }

    async fn remove_disk(&self, disk: DiskId) -> Result<(), BackendError> {
        self.remove_disk(disk).await
    }

    async fn create_network(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        self.create_network(environment).await
    }

    async fn remove_network(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        self.remove_network(environment).await
    }

    async fn start_vm(&self, vm: &VmSpec) -> Result<(), BackendError> {
        self.start_vm(vm).await
    }

    async fn wait_ready(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        self.wait_ready(environment).await
    }

    async fn guest_socket(&self, environment: EnvironmentId) -> Result<GuestSocket, BackendError> {
        self.guest_socket(environment).await
    }

    async fn stop_vm(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        self.stop_vm(environment).await
    }

    async fn inventory(&self) -> Result<Inventory, BackendError> {
        let mut ids = self.environments().await?;
        let units = command::run(
            "systemctl",
            [
                "list-units",
                "--all",
                "--plain",
                "--no-legend",
                "boxface-vm-*",
            ],
        )
        .await?;
        ids.extend(units.lines().filter_map(|line| {
            let unit = line.split_whitespace().next()?;
            unit.strip_prefix("boxface-vm-")?
                .strip_suffix(".service")?
                .parse::<EnvironmentId>()
                .ok()
        }));

        let mut inventory = Inventory {
            networks: BTreeSet::new(),
            vms: BTreeMap::new(),
            disks: BTreeSet::new(),
        };
        for id in ids {
            if command::link(&self.config.tap_prefix.device(id)).await? == Link::Exists {
                inventory.networks.insert(id);
            }
            if command::unit(&unit_name(id)).await? == Unit::Running {
                let state = if exists(&self.environment_dir(id).join(vm::READY)).await? {
                    VmState::Ready
                } else {
                    VmState::Booting
                };
                inventory.vms.insert(id, state);
            }
        }
        let dir = self.disks_dir();
        let mut entries = tokio::fs::read_dir(&dir).await.map_err(|e| io(&dir, e))?;
        while let Some(entry) = entries.next_entry().await.map_err(|e| io(&dir, e))? {
            let name = entry.file_name();
            if let Some(id) = name
                .to_str()
                .and_then(|n| n.strip_suffix(".ext4"))
                .and_then(|n| n.parse().ok())
            {
                inventory.disks.insert(id);
            }
        }
        Ok(inventory)
    }

    async fn start_build(&self, build: &BuildSpec) -> Result<(), BackendError> {
        self.start_build(build).await
    }

    async fn build_status(&self, drive: &ProfileDriveId) -> Result<BuildState, BackendError> {
        self.build_status(drive).await
    }

    async fn profile_drives(&self) -> Result<BTreeSet<ProfileDriveId>, BackendError> {
        self.profile_drives().await
    }

    async fn remove_profile_drive(&self, drive: &ProfileDriveId) -> Result<(), BackendError> {
        self.remove_profile_drive(drive).await
    }

    async fn remove_build_cache(&self, owner: &OwnerId) -> Result<(), BackendError> {
        self.remove_build_cache(owner).await
    }

    async fn staged_images(&self) -> Result<Vec<StagedImage>, BackendError> {
        self.staged_images().await
    }

    async fn import_image(&self, source: &ImportSource) -> Result<ImageId, BackendError> {
        self.import_image(source).await
    }

    async fn remove_image(&self, image: &ImageId) -> Result<(), BackendError> {
        self.remove_image(image).await
    }

    async fn storage(&self) -> Result<Storage, BackendError> {
        self.storage().await
    }
}

/// The systemd unit an environment's VM runs in.
fn unit_name(environment: EnvironmentId) -> String {
    format!("boxface-vm-{environment}.service")
}

fn io(path: &Path, error: std::io::Error) -> BackendError {
    BackendError::new(format!("{}: {error}", path.display()))
}

async fn exists(path: &Path) -> Result<bool, BackendError> {
    tokio::fs::try_exists(path).await.map_err(|e| io(path, e))
}

/// Removes a file, which may be gone already.
async fn remove_file(path: &Path) -> Result<(), BackendError> {
    match tokio::fs::remove_file(path).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(path, e)),
        _ => Ok(()),
    }
}

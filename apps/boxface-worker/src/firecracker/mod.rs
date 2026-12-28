//! `Firecracker`: the backend for KVM hosts. Each VM is a Firecracker process in a transient
//! systemd unit, run as an unprivileged user, with a tap device on a /30 of its own.

mod build;
mod command;
mod disk;
mod image;
mod memory;
mod network;
mod vm;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use boxface_catalog::{BuildSpec, BuildState, ImportSource, StagedImage, Storage};
use boxface_core::{
    DiskGib, DiskId, EnvironmentId, HostMemory, ImageId, OwnerId, ProfileDriveId, VmExit,
};
use tokio::task::JoinHandle;

use boxface_worker::FirecrackerConfig;

use crate::{Backend, BackendError, GuestSocket, Inventory, VmSpec, VmState};
use command::{Link, Unit};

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
    /// Held from checking that a disk, a build or an image fits in the free space until its
    /// files are made, so two don't take the same space.
    allocating_space: tokio::sync::Mutex<()>,
    /// Held from checking that a VM or a build fits in the host's memory until its unit runs,
    /// so two don't take the same memory.
    launching: tokio::sync::Mutex<()>,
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
            allocating_space: tokio::sync::Mutex::new(()),
            launching: tokio::sync::Mutex::new(()),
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

    async fn vm_exit(&self, environment: EnvironmentId) -> Result<VmExit, BackendError> {
        self.vm_exit(environment).await
    }

    async fn memory(&self) -> Result<HostMemory, BackendError> {
        self.memory().await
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

/// How ready the kernel is to kill an environment's VM when the host runs out of memory: only
/// after the host's other programs, but before the worker and the server (-950), which can't
/// free much. Not -1000, which would keep a VM's own memory limit from being enforced.
const VM_OOM_SCORE: &str = "OOMScoreAdjust=-900";
/// The same for a build's VM: before nearly everything else, since a build can run again.
const BUILD_OOM_SCORE: &str = "OOMScoreAdjust=500";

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

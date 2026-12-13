//! VMs: Firecracker under `systemd-run`, the guest's ready signal, and shutting down.

use std::os::unix::fs::chown;
use std::path::{Path, PathBuf};

use boxface_core::EnvironmentId;
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::time::Instant;

use super::network::Addressing;
use super::{Firecracker, command, exists, io, remove_file, unit_name};
use crate::{BackendError, VmSpec};
use command::Unit;

/// The file that says the guest is ready, in an environment's directory.
pub(super) const READY: &str = "ready";
/// The guest's vsock device, as a Unix socket on the host.
const VSOCK: &str = "vsock.sock";
/// Firecracker's API socket.
const API: &str = "api.sock";
/// The keys drive: kept empty, since the image's contract still has one at `vdc`.
const KEYS: &str = "keys.img";

/// Firecracker's configuration file, as much of it as Boxface sets.
#[derive(Serialize)]
struct Config {
    #[serde(rename = "boot-source")]
    boot_source: BootSource,
    drives: Vec<Drive>,
    #[serde(rename = "machine-config")]
    machine: Machine,
    #[serde(rename = "network-interfaces")]
    network_interfaces: Vec<NetworkInterface>,
    vsock: Vsock,
}

#[derive(Serialize)]
struct BootSource {
    kernel_image_path: PathBuf,
    boot_args: String,
}

#[derive(Serialize)]
struct Drive {
    drive_id: &'static str,
    path_on_host: PathBuf,
    is_root_device: bool,
    is_read_only: bool,
}

impl Drive {
    fn read_only(drive_id: &'static str, path: PathBuf) -> Self {
        Self {
            drive_id,
            path_on_host: path,
            is_root_device: false,
            is_read_only: true,
        }
    }
}

#[derive(Serialize)]
struct Machine {
    vcpu_count: u32,
    mem_size_mib: u32,
}

#[derive(Serialize)]
struct NetworkInterface {
    iface_id: &'static str,
    guest_mac: String,
    host_dev_name: String,
}

#[derive(Serialize)]
struct Vsock {
    guest_cid: u32,
    uds_path: PathBuf,
}

impl Firecracker {
    fn image_dir(&self, vm: &VmSpec) -> PathBuf {
        self.config.images.join(vm.image.hex())
    }

    /// The configuration of `vm`. Drives keep the image's order: root, data, keys, profile.
    fn vm_config(&self, vm: &VmSpec, addressing: Addressing) -> Config {
        let dir = self.environment_dir(vm.environment);
        let image = self.image_dir(vm);
        let mut drives = vec![
            Drive {
                drive_id: "rootfs",
                path_on_host: image.join("rootfs.ext4"),
                is_root_device: true,
                is_read_only: true,
            },
            Drive {
                drive_id: "data",
                path_on_host: self.disk_path(vm.disk),
                is_root_device: false,
                is_read_only: false,
            },
            Drive::read_only("keys", dir.join(KEYS)),
        ];
        if let Some(profile) = vm.profile {
            drives.push(Drive::read_only(
                "profile",
                self.profiles_dir().join(format!("{profile}.img")),
            ));
        }
        Config {
            boot_source: BootSource {
                kernel_image_path: image.join("vmlinux"),
                boot_args: format!(
                    "console=ttyS0 reboot=k panic=1 pci=off net.ifnames=0 {}",
                    addressing.boot_arg()
                ),
            },
            drives,
            machine: Machine {
                vcpu_count: vm.vcpus.get(),
                mem_size_mib: vm.memory.get(),
            },
            network_interfaces: vec![NetworkInterface {
                iface_id: "eth0",
                guest_mac: addressing.guest_mac(),
                host_dev_name: self.config.tap_prefix.device(vm.environment),
            }],
            vsock: Vsock {
                guest_cid: 3,
                uds_path: dir.join(VSOCK),
            },
        }
    }

    pub(super) async fn start_vm(&self, vm: &VmSpec) -> Result<(), BackendError> {
        let unit = unit_name(vm.environment);
        if command::unit(&unit).await? == Unit::Running {
            return self.listen(vm.environment);
        }
        let addressing = self.addressing(vm.environment).await?.ok_or_else(|| {
            BackendError::new(format!("environment {} has no network", vm.environment))
        })?;
        let config = self.vm_config(vm, addressing);
        for drive in &config.drives {
            if drive.drive_id != "keys" && !exists(&drive.path_on_host).await? {
                return Err(BackendError::new(format!(
                    "{}: not found",
                    drive.path_on_host.display()
                )));
            }
        }
        let dir = self.environment_dir(vm.environment);
        let config_path = dir.join("firecracker.json");
        let json = serde_json::to_vec_pretty(&config)
            .map_err(|e| BackendError::new(format!("{}: {e}", config_path.display())))?;
        tokio::fs::write(&config_path, json)
            .await
            .map_err(|e| io(&config_path, e))?;
        let keys = dir.join(KEYS);
        tokio::fs::write(&keys, [0u8; 4096])
            .await
            .map_err(|e| io(&keys, e))?;
        chown(&keys, Some(self.vm_uid), Some(self.vm_gid)).map_err(|e| io(&keys, e))?;
        for stale in [READY, API, VSOCK] {
            remove_file(&dir.join(stale)).await?;
        }
        self.listen(vm.environment)?;

        // A unit left failed from an earlier run would keep the name taken.
        let _ = command::run("systemctl", ["reset-failed", &unit]).await;
        let user = &self.config.vm_user;
        let memory = vm.memory.get() + self.config.memory_overhead_mib;
        command::run(
            "systemd-run",
            [
                "--unit".into(),
                unit.clone(),
                "--collect".into(),
                "--property".into(),
                format!("User={user}"),
                "--property".into(),
                format!("Group={user}"),
                "--property".into(),
                "SupplementaryGroups=kvm".into(),
                "--property".into(),
                format!("MemoryMax={memory}M"),
                "--property".into(),
                format!("TimeoutStopSec={}ms", self.config.stop_timeout.as_millis()),
                "--".into(),
                self.config.firecracker.display().to_string(),
                "--api-sock".into(),
                dir.join(API).display().to_string(),
                "--config-file".into(),
                config_path.display().to_string(),
            ],
        )
        .await?;
        Ok(())
    }

    pub(super) async fn wait_ready(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        let unit = unit_name(environment);
        let ready = self.environment_dir(environment).join(READY);
        let deadline = Instant::now() + self.config.ready_timeout;
        loop {
            if exists(&ready).await? {
                return Ok(());
            }
            if command::unit(&unit).await? == Unit::Stopped {
                return Err(BackendError::new(format!(
                    "the VM exited before the guest was ready: {}",
                    command::console_summary(&unit).await
                )));
            }
            if Instant::now() >= deadline {
                return Err(BackendError::new(format!(
                    "the guest wasn't ready within {:?}",
                    self.config.ready_timeout
                )));
            }
            tokio::time::sleep(self.config.check_every).await;
        }
    }

    pub(super) async fn stop_vm(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        let unit = unit_name(environment);
        let dir = self.environment_dir(environment);
        if command::unit(&unit).await? == Unit::Running {
            // Asking the guest is best effort: if it doesn't go, systemd stops it.
            let _ =
                tokio::time::timeout(self.config.stop_timeout, ctrl_alt_del(&dir.join(API))).await;
            let deadline = Instant::now() + self.config.stop_timeout;
            while command::unit(&unit).await? == Unit::Running && Instant::now() < deadline {
                tokio::time::sleep(self.config.check_every).await;
            }
            if command::unit(&unit).await? == Unit::Running {
                command::run("systemctl", ["stop", &unit]).await?;
            }
        }
        self.stop_listening(environment);
        remove_file(&dir.join(READY)).await
    }

    /// Listens for the guest's ready signal: Firecracker passes a connection the guest makes to
    /// the host's vsock `port` to the Unix socket `vsock.sock_<port>`.
    pub(super) fn listen(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        let mut listeners = self
            .listeners
            .lock()
            .map_err(|_| BackendError::new("the listeners' lock is poisoned"))?;
        if listeners.contains_key(&environment) {
            return Ok(());
        }
        let dir = self.environment_dir(environment);
        let path = dir.join(format!("{VSOCK}_{}", self.config.ready_port));
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&path, e)),
            _ => {}
        }
        let listener = UnixListener::bind(&path).map_err(|e| io(&path, e))?;
        chown(&path, Some(self.vm_uid), Some(self.vm_gid)).map_err(|e| io(&path, e))?;
        let ready = dir.join(READY);
        listeners.insert(
            environment,
            tokio::spawn(async move {
                while let Ok((connection, _)) = listener.accept().await {
                    tokio::spawn(signal(connection, ready.clone()));
                }
            }),
        );
        Ok(())
    }

    pub(super) fn stop_listening(&self, environment: EnvironmentId) {
        if let Ok(mut listeners) = self.listeners.lock()
            && let Some(listener) = listeners.remove(&environment)
        {
            listener.abort();
        }
    }
}

/// Reads what the guest sent, and records that it is ready if it said so.
async fn signal(connection: UnixStream, ready: PathBuf) {
    let mut message = Vec::new();
    if connection.take(64).read_to_end(&mut message).await.is_ok()
        && String::from_utf8_lossy(&message).contains("ready")
        && let Err(e) = tokio::fs::write(&ready, "").await
    {
        tracing::warn!(path = %ready.display(), "recording a guest ready: {e}");
    }
}

/// Asks Firecracker to press Ctrl-Alt-Del in the guest, which shuts it down.
async fn ctrl_alt_del(api: &Path) -> std::io::Result<()> {
    let body = r#"{"action_type":"SendCtrlAltDel"}"#;
    let mut stream = UnixStream::connect(api).await?;
    stream
        .write_all(
            format!(
                "PUT /actions HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await?;
    let mut status = [0u8; 12];
    stream.read_exact(&mut status).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::firecracker::FirecrackerConfig;
    use boxface_core::{DiskId, ImageId, ProfileRevisionId};
    use std::time::Duration;

    fn backend() -> Firecracker {
        Firecracker {
            config: FirecrackerConfig {
                state: "/var/lib/boxface/worker".into(),
                images: "/var/lib/boxface/images".into(),
                imports: "/var/lib/boxface/imports".into(),
                import_min_free_gib: 10,
                firecracker: "/usr/local/bin/firecracker".into(),
                vm_user: "boxface-vm".into(),
                memory_overhead_mib: 256,
                ready_timeout: Duration::from_secs(120),
                stop_timeout: Duration::from_secs(30),
                check_every: Duration::from_millis(250),
                min_free_gib: 2,
                pool: "172.20.0.0/16".parse().unwrap(),
                tap_prefix: "bfx".parse().unwrap(),
                nft_table: "boxface".parse().unwrap(),
                ready_port: 1024,
                builds: crate::firecracker::BuildsConfig {
                    image: "/var/lib/boxface/images/builder".into(),
                    cache_gib: 40,
                    output_gib: 16,
                    min_free_gib: 10,
                    log_lines: 200,
                },
            },
            vm_uid: 990,
            vm_gid: 990,
            allocating: tokio::sync::Mutex::new(()),
            building: tokio::sync::Mutex::new(()),
            listeners: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    #[test]
    fn a_vm_config_keeps_the_images_drive_order() {
        let backend = backend();
        let environment: EnvironmentId = "0190c6f0-1234-7abc-8def-0123456789ab".parse().unwrap();
        let (disk, profile) = (DiskId::new(), ProfileRevisionId::new());
        let image: ImageId = format!("sha256:{}", "ab".repeat(32)).parse().unwrap();
        let hex = image.hex().to_owned();
        let vm = VmSpec {
            environment,
            disk,
            image: image.clone(),
            profile: Some(profile),
            vcpus: 2.try_into().unwrap(),
            memory: 2048.try_into().unwrap(),
        };
        let addressing = backend.config.pool.slot(3).unwrap();
        let json = serde_json::to_value(backend.vm_config(&vm, addressing)).unwrap();
        let dir = format!("/var/lib/boxface/worker/environments/{environment}");
        assert_eq!(
            json,
            serde_json::json!({
                "boot-source": {
                    "kernel_image_path": format!("/var/lib/boxface/images/{hex}/vmlinux"),
                    "boot_args": "console=ttyS0 reboot=k panic=1 pci=off net.ifnames=0 ip=172.20.0.14::172.20.0.13:255.255.255.252::eth0:off",
                },
                "drives": [
                    {"drive_id": "rootfs", "path_on_host": format!("/var/lib/boxface/images/{hex}/rootfs.ext4"), "is_root_device": true, "is_read_only": true},
                    {"drive_id": "data", "path_on_host": format!("/var/lib/boxface/worker/disks/{disk}.ext4"), "is_root_device": false, "is_read_only": false},
                    {"drive_id": "keys", "path_on_host": format!("{dir}/keys.img"), "is_root_device": false, "is_read_only": true},
                    {"drive_id": "profile", "path_on_host": format!("/var/lib/boxface/worker/profiles/{profile}.img"), "is_root_device": false, "is_read_only": true},
                ],
                "machine-config": {"vcpu_count": 2, "mem_size_mib": 2048},
                "network-interfaces": [{"iface_id": "eth0", "guest_mac": "06:00:ac:14:00:0e", "host_dev_name": "bfx0190c6f01234"}],
                "vsock": {"guest_cid": 3, "uds_path": format!("{dir}/vsock.sock")},
            })
        );
    }
}

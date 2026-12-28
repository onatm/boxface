//! VMs: Firecracker under `systemd-run`, the guest's ready signal, and shutting down.

use std::os::unix::fs::{PermissionsExt, chown};
use std::path::{Path, PathBuf};

use boxface_core::{EnvironmentId, VmExit};
use http_body_util::{BodyExt, Limited};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::time::Instant;

use super::network::Addressing;
use super::{Firecracker, command, exists, io, remove_file, unit_name};
use crate::{BackendError, GuestSocket, VmSpec};
use command::Unit;

/// The file that says the guest is ready, in an environment's directory.
pub(super) const READY: &str = "ready";
/// The guest's vsock device, as a Unix socket on the host, in the guest directory.
const VSOCK: &str = "vsock.sock";
/// Firecracker's API socket.
const API: &str = "api.sock";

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

    /// The configuration of `vm`: its drives are root, data and, if it has one, profile.
    fn vm_config(&self, vm: &VmSpec, addressing: Addressing) -> Config {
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
        ];
        if let Some(profile) = &vm.profile {
            drives.push(Drive::read_only("profile", self.profile_path(profile)));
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
                uds_path: self.guest_dir(vm.environment).join(VSOCK),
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
            if !exists(&drive.path_on_host).await? {
                return Err(BackendError::new(format!(
                    "{}: not found",
                    drive.path_on_host.display()
                )));
            }
        }
        let memory = self.unit_memory_mib(vm.memory);
        let _one_at_a_time = self.launching.lock().await;
        self.require_memory(vm.memory).await?;
        let dir = self.environment_dir(vm.environment);
        let config_path = dir.join("firecracker.json");
        let json = serde_json::to_vec_pretty(&config)
            .map_err(|e| BackendError::new(format!("{}: {e}", config_path.display())))?;
        tokio::fs::write(&config_path, json)
            .await
            .map_err(|e| io(&config_path, e))?;
        for stale in [READY, API] {
            remove_file(&dir.join(stale)).await?;
        }
        self.share_guest(vm.environment).await?;
        remove_file(&self.guest_dir(vm.environment).join(VSOCK)).await?;
        self.listen(vm.environment)?;

        // A unit left failed from an earlier run would keep the name taken.
        let _ = command::run("systemctl", ["reset-failed", &unit]).await;
        let user = &self.config.vm_user;
        command::run(
            "systemd-run",
            [
                "--unit".into(),
                unit.clone(),
                "--property".into(),
                format!("User={user}"),
                "--property".into(),
                format!("Group={user}"),
                "--property".into(),
                "SupplementaryGroups=kvm".into(),
                // The vsock socket is made in the guest directory, whose group may connect.
                "--property".into(),
                "UMask=0007".into(),
                "--property".into(),
                format!("MemoryMax={memory}M"),
                "--property".into(),
                super::VM_OOM_SCORE.into(),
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
                if self.vm_exit(environment).await? == VmExit::OutOfMemory {
                    return Err(BackendError::new(
                        "the kernel killed the VM for lack of memory before the guest was ready",
                    ));
                }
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

    /// How an environment's VM, which isn't running, ended. A unit that failed is kept with its
    /// result until `remove_network`; one that is gone has the result of a success.
    pub(super) async fn vm_exit(&self, environment: EnvironmentId) -> Result<VmExit, BackendError> {
        let unit = unit_name(environment);
        let result =
            command::run("systemctl", ["show", "--property=Result", "--value", &unit]).await?;
        Ok(match result.trim() {
            "oom-kill" => VmExit::OutOfMemory,
            _ => VmExit::Other,
        })
    }

    pub(super) async fn stop_vm(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        let unit = unit_name(environment);
        let dir = self.environment_dir(environment);
        if command::unit(&unit).await? == Unit::Running {
            // Asking the guest is best effort: if it doesn't go, systemd stops it.
            let asked =
                tokio::time::timeout(self.config.stop_timeout, ctrl_alt_del(&dir.join(API))).await;
            let refused = match asked {
                Ok(Ok(())) => None,
                Ok(Err(refused)) => Some(refused),
                Err(_) => Some(Shutdown::NoAnswer(self.config.stop_timeout)),
            };
            if let Some(refused) = refused {
                tracing::warn!(%environment, "asking the guest to shut down: {refused}; systemd stops it");
            }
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
        let path = self
            .guest_dir(environment)
            .join(format!("{VSOCK}_{}", self.config.ready_port));
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&path, e)),
            _ => {}
        }
        let listener = UnixListener::bind(&path).map_err(|e| io(&path, e))?;
        chown(&path, Some(self.vm_uid), Some(self.vm_gid)).map_err(|e| io(&path, e))?;
        // Only Firecracker, as the VM's user, says a guest is ready.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| io(&path, e))?;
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

    /// Makes an environment's guest directory, where its vsock socket is made: the VM's, with
    /// the guest group, which the socket takes. The environment's directory lets the group
    /// through without listing it, so Firecracker's API socket stays the VM's.
    async fn share_guest(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        let dir = self.environment_dir(environment);
        let guest = self.guest_dir(environment);
        tokio::fs::create_dir_all(&guest)
            .await
            .map_err(|e| io(&guest, e))?;
        for (path, mode) in [(&dir, 0o710), (&guest, 0o2750)] {
            chown(path, Some(self.vm_uid), Some(self.guest_gid)).map_err(|e| io(path, e))?;
            tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
                .await
                .map_err(|e| io(path, e))?;
        }
        Ok(())
    }

    /// Where a running VM's guest agent is reached.
    pub(super) async fn guest_socket(
        &self,
        environment: EnvironmentId,
    ) -> Result<GuestSocket, BackendError> {
        if command::unit(&unit_name(environment)).await? != Unit::Running {
            return Err(BackendError::new(format!(
                "environment {environment}'s VM isn't running"
            )));
        }
        Ok(GuestSocket {
            path: self.guest_dir(environment).join(VSOCK),
            port: self.config.agent_port,
        })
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
/// The most of an error's body Firecracker's answer is read for.
const MOST_ERROR_BYTES: usize = 64 * 1024;

/// Why asking a guest to shut down didn't go through.
#[derive(Debug, thiserror::Error)]
enum Shutdown {
    /// The API socket couldn't be reached.
    #[error("{0}: {1}")]
    Unreachable(PathBuf, std::io::Error),
    /// The request or its answer broke off.
    #[error("the request failed: {0}")]
    Failed(#[from] hyper::Error),
    /// The request couldn't be made.
    #[error("the request couldn't be made: {0}")]
    Unmade(#[from] hyper::http::Error),
    /// Firecracker refused it, with its status and what it said.
    #[error("Firecracker refused it ({0}): {1}")]
    Refused(hyper::StatusCode, String),
    /// No answer within the stop timeout.
    #[error("no answer within {0:?}")]
    NoAnswer(std::time::Duration),
}

/// Asks the guest to shut down with Firecracker's `SendCtrlAltDel`, which it accepts with
/// `204 No Content`. Accepted doesn't mean the guest has gone: the caller watches its unit.
async fn ctrl_alt_del(api: &Path) -> Result<(), Shutdown> {
    let stream = UnixStream::connect(api)
        .await
        .map_err(|e| Shutdown::Unreachable(api.to_owned(), e))?;
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    let connection = tokio::spawn(connection);
    let request = hyper::Request::put("/actions")
        .header(hyper::header::HOST, "localhost")
        .header(hyper::header::CONTENT_TYPE, "application/json")
        .body(String::from(r#"{"action_type":"SendCtrlAltDel"}"#))?;
    let answered = sender.send_request(request).await;
    connection.abort();
    let response = answered?;
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let body = Limited::new(response.into_body(), MOST_ERROR_BYTES)
        .collect()
        .await
        .map(|body| String::from_utf8_lossy(&body.to_bytes()).into_owned())
        .unwrap_or_else(|e| format!("(its answer couldn't be read: {e})"));
    Err(Shutdown::Refused(status, body))
}

#[cfg(test)]
pub(super) mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use boxface_core::{DiskId, ImageId, ProfileDriveId};
    use boxface_worker::FirecrackerConfig;
    use std::time::Duration;

    fn backend() -> Firecracker {
        backend_at(Path::new("/var/lib/boxface/worker"))
    }

    /// A backend with its state in `state`.
    pub(in crate::firecracker) fn backend_at(state: &Path) -> Firecracker {
        Firecracker {
            config: FirecrackerConfig {
                state: state.into(),
                images: "/var/lib/boxface/images".into(),
                imports: "/var/lib/boxface/imports".into(),
                import_min_free_gib: 10,
                firecracker: "/usr/local/bin/firecracker".into(),
                vm_user: "boxface-vm".into(),
                memory_overhead_mib: 256,
                host_reserve_mib: 2048,
                ready_timeout: Duration::from_secs(120),
                stop_timeout: Duration::from_secs(30),
                check_every: Duration::from_millis(250),
                min_free_gib: 2,
                pool: "172.20.0.0/16".parse().unwrap(),
                tap_prefix: "bfx".parse().unwrap(),
                nft_table: "boxface".parse().unwrap(),
                ready_port: 1024,
                agent_port: 1026,
                guest_group: "boxface".into(),
                builds: boxface_worker::BuildsConfig {
                    image: "/var/lib/boxface/images/builder".into(),
                    cache_gib: 40,
                    output_gib: 16,
                    min_free_gib: 10,
                    log_lines: 200,
                },
            },
            vm_uid: 990,
            vm_gid: 990,
            guest_gid: 991,
            allocating: tokio::sync::Mutex::new(()),
            building: tokio::sync::Mutex::new(()),
            allocating_space: tokio::sync::Mutex::new(()),
            launching: tokio::sync::Mutex::new(()),
            listeners: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    #[test]
    fn a_vm_config_keeps_the_images_drive_order() {
        let backend = backend();
        let environment: EnvironmentId = "0190c6f0-1234-7abc-8def-0123456789ab".parse().unwrap();
        let (disk, profile) = (DiskId::new(), ProfileDriveId::from_sha256([0xcd; 32]));
        let image: ImageId = format!("sha256:{}", "ab".repeat(32)).parse().unwrap();
        let hex = image.hex().to_owned();
        let vm = VmSpec {
            environment,
            disk,
            image: image.clone(),
            profile: Some(profile.clone()),
            vcpus: 2.try_into().unwrap(),
            memory: 2048.try_into().unwrap(),
        };
        let addressing = crate::firecracker::network::slot(backend.config.pool, 3).unwrap();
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
                    {"drive_id": "profile", "path_on_host": format!("/var/lib/boxface/worker/profiles/{}.img", profile.hex()), "is_root_device": false, "is_read_only": true},
                ],
                "machine-config": {"vcpu_count": 2, "mem_size_mib": 2048},
                "network-interfaces": [{"iface_id": "eth0", "guest_mac": "06:00:ac:14:00:0e", "host_dev_name": "bfx0190c6f01234"}],
                "vsock": {"guest_cid": 3, "uds_path": format!("{dir}/guest/vsock.sock")},
            })
        );
    }

    /// A Firecracker API socket that reads one request and gives `answer`, then hangs up; or,
    /// with `None`, never answers.
    fn api(answer: Option<Vec<u8>>) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(API);
        let listener = UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request).await;
            match answer {
                Some(answer) => {
                    tokio::io::AsyncWriteExt::write_all(&mut stream, &answer)
                        .await
                        .unwrap();
                }
                None => std::future::pending::<()>().await,
            }
        });
        (dir, path)
    }

    #[tokio::test]
    async fn a_shutdown_firecracker_accepts_goes_through() {
        let (_dir, path) = api(Some(b"HTTP/1.1 204 No Content\r\n\r\n".to_vec()));
        ctrl_alt_del(&path).await.unwrap();
    }

    #[tokio::test]
    async fn a_shutdown_firecracker_refuses_says_what_it_said() {
        let body = r#"{"fault_message":"the VM isn't running"}"#;
        let answer = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (_dir, path) = api(Some(answer.into_bytes()));
        let refused = ctrl_alt_del(&path).await.unwrap_err();
        assert!(
            matches!(&refused, Shutdown::Refused(status, said) if *status == 400 && said == body),
            "{refused}"
        );
    }

    #[tokio::test]
    async fn an_answer_that_breaks_off_is_a_failure() {
        let (_dir, path) = api(Some(b"HTTP/1.1 20".to_vec()));
        let failed = ctrl_alt_del(&path).await.unwrap_err();
        assert!(matches!(failed, Shutdown::Failed(_)), "{failed}");
    }

    #[tokio::test]
    async fn no_socket_is_unreachable() {
        let dir = tempfile::tempdir().unwrap();
        let unreachable = ctrl_alt_del(&dir.path().join(API)).await.unwrap_err();
        assert!(
            matches!(unreachable, Shutdown::Unreachable(..)),
            "{unreachable}"
        );
    }

    #[tokio::test]
    async fn no_answer_is_bounded_by_the_caller() {
        let (_dir, path) = api(None);
        let waited =
            tokio::time::timeout(std::time::Duration::from_millis(100), ctrl_alt_del(&path)).await;
        assert!(waited.is_err());
    }
}

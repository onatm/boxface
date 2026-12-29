//! Profile builds: a builder VM that runs `nix build` on a flake and packs the result into a
//! profile drive, one build at a time.
//!
//! The builder image's contract: drives in order root, Nix store cache (`vdb`), inputs
//! (`vdc`: the flake in `flake/`, and `dotfiles-repo` and `dotfiles-ref` if any), output
//! (`vdd`, which it formats as `boxface-profile`), and result (`vde`, a JSON line then the
//! log's tail, at most 64 KiB).

use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
use std::path::{Path, PathBuf};

use boxface_core::{OwnerId, ProfileDriveId, RequestHash};
use serde::{Deserialize, Serialize};

use super::command::{self, Link, Unit};
use super::network;
use super::{Firecracker, exists, io, remove_file};
use boxface_catalog::{BuildFailure, BuildReport, BuildSpec, BuildState, Storage};

use crate::BackendError;

/// The size of the result drive, as the builder image writes it.
const RESULT_BYTES: u64 = 64 << 10;
/// The size of the inputs drive.
const INPUTS_BYTES: u64 = 64 << 20;

/// What the builder writes on the first line of the result drive.
#[derive(Deserialize)]
struct Result_ {
    status: String,
    #[serde(default)]
    error: String,
    #[serde(default)]
    home_path: String,
    #[serde(default)]
    closure_mib: u64,
    #[serde(default)]
    dotfiles_commit: String,
}

/// A finished build's outcome, kept in its directory.
#[derive(Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Record {
    Ready {
        home_path: String,
        closure_mib: u64,
        dotfiles_commit: Option<String>,
        log_tail: String,
    },
    Failed {
        error: String,
        log_tail: String,
        dotfiles_commit: Option<String>,
    },
}

impl From<Record> for BuildState {
    fn from(record: Record) -> Self {
        match record {
            Record::Ready {
                home_path,
                closure_mib,
                dotfiles_commit,
                log_tail,
            } => Self::Ready(BuildReport {
                home_path,
                closure_mib,
                dotfiles_commit,
                log_tail,
            }),
            Record::Failed {
                error,
                log_tail,
                dotfiles_commit,
            } => Self::Failed(BuildFailure {
                error,
                log_tail,
                dotfiles_commit,
            }),
        }
    }
}

fn build_unit(drive: &ProfileDriveId) -> String {
    format!("boxface-build-{}.service", drive.hex())
}

/// An empty file of `bytes`, taking no space until written.
async fn sparse(path: &Path, bytes: u64) -> Result<(), BackendError> {
    remove_file(path).await?;
    let file = tokio::fs::File::create_new(path)
        .await
        .map_err(|e| io(path, e))?;
    file.set_len(bytes).await.map_err(|e| io(path, e))
}

impl Firecracker {
    fn builds_dir(&self) -> PathBuf {
        self.config.state.join("builds")
    }

    fn build_dir(&self, drive: &ProfileDriveId) -> PathBuf {
        self.builds_dir().join(drive.hex())
    }

    pub(super) fn caches_dir(&self) -> PathBuf {
        self.builds_dir().join("cache")
    }

    /// An owner's build cache, named by a hash of the owner, which may be any text.
    fn cache_path(&self, owner: &OwnerId) -> PathBuf {
        let hash = RequestHash::of(owner.as_str().as_bytes());
        self.caches_dir().join(format!("{hash}.img"))
    }

    pub(super) fn profile_path(&self, drive: &ProfileDriveId) -> PathBuf {
        self.profiles_dir().join(format!("{}.img", drive.hex()))
    }

    fn output_path(&self, drive: &ProfileDriveId) -> PathBuf {
        self.profiles_dir()
            .join(format!("{}.img.partial", drive.hex()))
    }

    /// The build running, if one is.
    async fn running_build(&self) -> Result<Option<String>, BackendError> {
        let units = command::run(
            "systemctl",
            [
                "list-units",
                "--plain",
                "--no-legend",
                "--state=active,activating",
                "boxface-build-*",
            ],
        )
        .await?;
        Ok(units.lines().find_map(|line| {
            let unit = line.split_whitespace().next()?;
            Some(
                unit.strip_prefix("boxface-build-")?
                    .strip_suffix(".service")?
                    .to_owned(),
            )
        }))
    }

    pub(super) async fn start_build(&self, build: &BuildSpec) -> Result<(), BackendError> {
        let profile = &build.drive;
        if exists(&self.profile_path(profile)).await? {
            return Ok(());
        }
        let _one_at_a_time = self.building.lock().await;
        let unit = build_unit(profile);
        if command::unit(&unit).await? == Unit::Running {
            return Ok(());
        }
        if let Some(other) = self.running_build().await? {
            return Err(BackendError::new(format!(
                "another build ({other}) is running"
            )));
        }
        let builds = &self.config.builds;
        let (kernel, root) = (
            builds.image.join("vmlinux"),
            builds.image.join("rootfs.ext4"),
        );
        for path in [&kernel, &root] {
            if !exists(path).await? {
                return Err(BackendError::new(format!(
                    "the builder image has no {}",
                    path.display()
                )));
            }
        }

        let cache = self.cache_path(&build.inputs.owner);
        let output = self.output_path(profile);
        // One left by a build cut short would count against this one, which replaces it.
        remove_file(&output).await?;
        let new_cache_gib = if exists(&cache).await? {
            0
        } else {
            builds.cache_gib
        };
        let _allocating = self.allocating_space.lock().await;
        self.require_space(
            "a profile build",
            &self.config.state,
            builds.output_gib.saturating_add(new_cache_gib) << 30,
            builds.min_free_gib,
        )?;

        let memory = self.unit_memory_mib(build.limits.memory);
        let _launching = self.launching.lock().await;
        self.require_memory(build.limits.memory).await?;

        let dir = self.build_dir(profile);
        match tokio::fs::remove_dir_all(&dir).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&dir, e)),
            _ => {}
        }
        let inputs = dir.join("inputs");
        let flake = inputs.join("flake");
        tokio::fs::create_dir_all(&flake)
            .await
            .map_err(|e| io(&flake, e))?;
        let mut files = vec![
            (flake.join("flake.nix"), build.inputs.flake.nix.as_str()),
            (flake.join("flake.lock"), build.inputs.flake.lock.as_str()),
        ];
        if let Some(user) = &build.inputs.flake.user {
            files.push((flake.join("user.nix"), user));
        }
        let dotfiles;
        if let Some(d) = &build.inputs.dotfiles {
            // The builder reads an empty reference as the repository's default branch.
            let reference = d.reference.as_ref().map_or("", |r| r.as_str());
            dotfiles = [format!("{}\n", d.repository), format!("{reference}\n")];
            files.push((inputs.join("dotfiles-repo"), &dotfiles[0]));
            files.push((inputs.join("dotfiles-ref"), &dotfiles[1]));
        }
        for (path, contents) in files {
            tokio::fs::write(&path, contents)
                .await
                .map_err(|e| io(&path, e))?;
        }
        let inputs_image = dir.join("inputs.ext4");
        sparse(&inputs_image, INPUTS_BYTES).await?;
        command::run(
            "mkfs.ext4",
            [
                "-q".as_ref(),
                "-L".as_ref(),
                "boxface-inputs".as_ref(),
                "-d".as_ref(),
                inputs.as_os_str(),
                inputs_image.as_os_str(),
            ],
        )
        .await?;
        tokio::fs::remove_dir_all(&inputs)
            .await
            .map_err(|e| io(&inputs, e))?;

        tokio::fs::create_dir_all(self.caches_dir())
            .await
            .map_err(|e| io(&self.caches_dir(), e))?;
        if !exists(&cache).await? {
            sparse(&cache, builds.cache_gib << 30).await?;
        }
        sparse(&output, builds.output_gib << 30).await?;
        let result = dir.join("result.img");
        sparse(&result, RESULT_BYTES).await?;
        for path in [&dir, &inputs_image, &cache, &output, &result] {
            chown(path, Some(self.vm_uid), Some(self.vm_gid)).map_err(|e| io(path, e))?;
        }

        let addressing = network::build_slot(self.config.pool);
        let tap = network::build_device(&self.config.tap_prefix);
        if command::link(&tap).await? == Link::Missing {
            let uid = self.vm_uid.to_string();
            command::run(
                "ip",
                ["tuntap", "add", "dev", &tap, "mode", "tap", "user", &uid],
            )
            .await?;
        }
        let address = format!("{}/30", addressing.host);
        command::run("ip", ["addr", "replace", &address, "dev", &tap]).await?;
        command::run("ip", ["link", "set", "dev", &tap, "up"]).await?;

        let drive = |id: &str, path: &Path, root: bool, read_only: bool| {
            serde_json::json!({
                "drive_id": id,
                "path_on_host": path,
                "is_root_device": root,
                "is_read_only": read_only,
            })
        };
        let config = serde_json::json!({
            "boot-source": {
                "kernel_image_path": kernel,
                "boot_args": format!(
                    "console=ttyS0 reboot=k panic=1 pci=off net.ifnames=0 {}",
                    addressing.boot_arg()
                ),
            },
            "drives": [
                drive("rootfs", &root, true, true),
                drive("cache", &cache, false, false),
                drive("inputs", &inputs_image, false, true),
                drive("output", &output, false, false),
                drive("result", &result, false, false),
            ],
            "machine-config": {"vcpu_count": build.limits.vcpus.get(), "mem_size_mib": build.limits.memory.get()},
            "network-interfaces": [{
                "iface_id": "eth0",
                "guest_mac": addressing.guest_mac(),
                "host_dev_name": tap,
            }],
        });
        let config_path = dir.join("firecracker.json");
        let json = serde_json::to_vec_pretty(&config)
            .map_err(|e| BackendError::new(format!("{}: {e}", config_path.display())))?;
        tokio::fs::write(&config_path, json)
            .await
            .map_err(|e| io(&config_path, e))?;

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
                "--property".into(),
                format!("MemoryMax={memory}M"),
                "--property".into(),
                super::BUILD_OOM_SCORE.into(),
                "--property".into(),
                format!("RuntimeMaxSec={}", build.limits.timeout.as_secs()),
                "--property".into(),
                format!("TimeoutStopSec={}ms", self.config.stop_timeout.as_millis()),
                "--".into(),
                self.config.firecracker.display().to_string(),
                // The worker never calls a builder's API: it runs from its config file, and
                // systemd stops it at its timeout. No socket, whose path, under a directory
                // named by the drive's 64 hex digits, would be too long for a Unix socket.
                "--no-api".into(),
                "--config-file".into(),
                config_path.display().to_string(),
            ],
        )
        .await?;
        Ok(())
    }

    pub(super) async fn build_status(
        &self,
        profile: &ProfileDriveId,
    ) -> Result<BuildState, BackendError> {
        let _one_at_a_time = self.building.lock().await;
        let dir = self.build_dir(profile);
        let saved = dir.join("status.json");
        match tokio::fs::read(&saved).await {
            Ok(bytes) => {
                let record: Record = serde_json::from_slice(&bytes)
                    .map_err(|e| BackendError::new(format!("{}: {e}", saved.display())))?;
                return Ok(record.into());
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&saved, e)),
            Err(_) => {}
        }
        if !exists(&dir).await? {
            return Ok(BuildState::Unknown);
        }
        let unit = build_unit(profile);
        if command::unit(&unit).await? == Unit::Running {
            return Ok(BuildState::Running);
        }

        let record = self.collect(profile).await?;
        let json = serde_json::to_vec(&record)
            .map_err(|e| BackendError::new(format!("{}: {e}", saved.display())))?;
        let partial = dir.join("status.json.partial");
        tokio::fs::write(&partial, json)
            .await
            .map_err(|e| io(&partial, e))?;
        tokio::fs::rename(&partial, &saved)
            .await
            .map_err(|e| io(&saved, e))?;
        for leftover in ["inputs.ext4", "result.img"] {
            remove_file(&dir.join(leftover)).await?;
        }
        remove_file(&self.output_path(profile)).await?;
        let _ = command::run("systemctl", ["reset-failed", &unit]).await;
        let tap = network::build_device(&self.config.tap_prefix);
        if command::link(&tap).await? == Link::Exists {
            command::run("ip", ["link", "del", "dev", &tap]).await?;
        }
        Ok(record.into())
    }

    /// Reads what an ended build left, and publishes its drive if it made one.
    async fn collect(&self, profile: &ProfileDriveId) -> Result<Record, BackendError> {
        let result = self.build_dir(profile).join("result.img");
        let raw = tokio::fs::read(&result).await.unwrap_or_default();
        let text = String::from_utf8_lossy(&raw);
        let text = text.trim_end_matches('\0');
        let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
        let commit = |c: String| (!c.is_empty()).then_some(c);
        let Ok(outcome) = serde_json::from_str::<Result_>(first) else {
            let unit = build_unit(profile);
            let lines = self.config.builds.log_lines.to_string();
            let journal = command::run(
                "journalctl",
                [
                    "--unit",
                    &unit,
                    "--lines",
                    &lines,
                    "--no-pager",
                    "--output",
                    "cat",
                ],
            )
            .await
            .unwrap_or_default();
            return Ok(Record::Failed {
                error: format!(
                    "the builder exited without a result (out of memory, or over the time limit?): {}",
                    command::console_summary(&unit).await
                ),
                log_tail: journal,
                dotfiles_commit: None,
            });
        };
        let log_tail = rest.trim_end().to_owned();
        if outcome.status != "ok" {
            return Ok(Record::Failed {
                error: if outcome.error.is_empty() {
                    "the build failed".into()
                } else {
                    outcome.error
                },
                log_tail,
                dotfiles_commit: commit(outcome.dotfiles_commit),
            });
        }
        let output = self.output_path(profile);
        let published = self.profile_path(profile);
        if !exists(&published).await? {
            let label = command::run(
                "blkid",
                [
                    "-o".as_ref(),
                    "value".as_ref(),
                    "-s".as_ref(),
                    "LABEL".as_ref(),
                    output.as_os_str(),
                ],
            )
            .await
            .unwrap_or_default();
            if label.trim() != "boxface-profile" {
                return Ok(Record::Failed {
                    error: "the builder said it succeeded, but the profile drive isn't valid"
                        .into(),
                    log_tail,
                    dotfiles_commit: commit(outcome.dotfiles_commit),
                });
            }
            // The drive is read-only to VMs, and root's from now on.
            chown(&output, Some(0), Some(0)).map_err(|e| io(&output, e))?;
            tokio::fs::set_permissions(&output, std::fs::Permissions::from_mode(0o644))
                .await
                .map_err(|e| io(&output, e))?;
            tokio::fs::rename(&output, &published)
                .await
                .map_err(|e| io(&published, e))?;
        }
        Ok(Record::Ready {
            home_path: outcome.home_path,
            closure_mib: outcome.closure_mib,
            dotfiles_commit: commit(outcome.dotfiles_commit),
            log_tail,
        })
    }

    pub(super) async fn profile_drives(
        &self,
    ) -> Result<std::collections::BTreeSet<ProfileDriveId>, BackendError> {
        let dir = self.profiles_dir();
        let mut entries = tokio::fs::read_dir(&dir).await.map_err(|e| io(&dir, e))?;
        let mut found = std::collections::BTreeSet::new();
        while let Some(entry) = entries.next_entry().await.map_err(|e| io(&dir, e))? {
            if let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".img"))
                .and_then(|hex| format!("sha256:{hex}").parse().ok())
            {
                found.insert(id);
            }
        }
        Ok(found)
    }

    pub(super) async fn remove_profile_drive(
        &self,
        profile: &ProfileDriveId,
    ) -> Result<(), BackendError> {
        let path = self.profile_path(profile);
        let needle = serde_json::to_string(&path)
            .map_err(|e| BackendError::new(format!("{}: {e}", path.display())))?;
        for environment in self.environments().await? {
            let config = self.environment_dir(environment).join("firecracker.json");
            let Ok(text) = tokio::fs::read_to_string(&config).await else {
                continue;
            };
            if text.contains(&needle)
                && command::unit(&super::unit_name(environment)).await? == Unit::Running
            {
                return Err(BackendError::new(format!(
                    "profile drive {profile} is attached to environment {environment}, whose VM is running"
                )));
            }
        }
        remove_file(&path).await?;
        let dir = self.build_dir(profile);
        match tokio::fs::remove_dir_all(&dir).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(&dir, e)),
            _ => Ok(()),
        }
    }

    pub(super) async fn remove_build_cache(&self, owner: &OwnerId) -> Result<(), BackendError> {
        let _one_at_a_time = self.building.lock().await;
        if let Some(running) = self.running_build().await? {
            return Err(BackendError::new(format!(
                "a build ({running}) is running; remove the cache after it ends"
            )));
        }
        remove_file(&self.cache_path(owner)).await
    }

    pub(super) async fn storage(&self) -> Result<Storage, BackendError> {
        let (total, free) = super::disk::filesystem(&self.config.state)?;
        let data_disks = allocated(&self.disks_dir());
        Ok(Storage {
            total,
            free,
            images: allocated(&self.config.images),
            profile_drives: allocated(&self.profiles_dir()),
            build_caches: allocated(&self.caches_dir()),
            data_disks,
            data_disks_full: Some(
                data_disks.saturating_add(super::disk::growth(&self.disks_dir(), "")?),
            ),
            largest_disk: Some(self.largest_disk()?),
        })
    }
}

/// The bytes the files under `root` take on disk, sparse files counted by what they hold.
fn allocated(root: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => allocated(&entry.path()),
            Ok(meta) => meta.blocks() * 512,
            Err(_) => 0,
        })
        .sum()
}

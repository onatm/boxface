//! What the worker leaves on the host, read the way an admin would, and its services.

use std::path::{Path, PathBuf};

use boxface_core::{DiskId, EnvironmentId, ImageId};
use boxface_worker::firecracker::FirecrackerConfig;

use crate::Fallible;
use crate::report::failure;

/// The server's unit, as `rust/deploy` installs it.
pub const SERVER_UNIT: &str = "boxface.service";
/// The worker's unit, as `rust/deploy` installs it.
pub const WORKER_UNIT: &str = "boxface-worker.service";

/// Where the worker keeps things, from its configuration.
#[derive(Debug)]
pub struct Host {
    config: FirecrackerConfig,
}

impl Host {
    /// Reads the worker's configuration.
    pub fn load(path: &Path) -> Fallible<Self> {
        let config = boxface_worker::Config::load(path)?;
        Ok(Self {
            config: config.firecracker,
        })
    }

    /// A data disk's file.
    pub fn disk(&self, disk: DiskId) -> PathBuf {
        self.config.state.join("disks").join(format!("{disk}.ext4"))
    }

    /// How many data disks there are.
    pub fn disks(&self) -> Fallible<usize> {
        Ok(std::fs::read_dir(self.config.state.join("disks"))?.count())
    }

    /// An environment's directory, there while its VM is.
    pub fn environment_dir(&self, environment: EnvironmentId) -> PathBuf {
        self.config
            .state
            .join("environments")
            .join(environment.to_string())
    }

    /// An image's directory.
    pub fn image_dir(&self, image: &ImageId) -> PathBuf {
        self.config.images.join(image.hex())
    }

    /// Where images are staged for import.
    pub fn imports(&self) -> &Path {
        &self.config.imports
    }

    /// Whether an environment's tap device is there.
    pub fn tap(&self, environment: EnvironmentId) -> bool {
        Path::new("/sys/class/net")
            .join(self.config.tap_prefix.device(environment))
            .exists()
    }
}

/// Whether an environment's VM unit is active.
pub async fn vm_running(environment: EnvironmentId) -> bool {
    unit_active(&format!("boxface-vm-{environment}.service")).await
}

/// Whether a unit is active.
pub async fn unit_active(unit: &str) -> bool {
    succeeds("systemctl", &["is-active", "--quiet", unit]).await
}

/// Kills a unit's main process, as a crash would.
pub async fn kill_main(unit: &str) -> Fallible<()> {
    let pid = run("systemctl", &["show", "-p", "MainPID", "--value", unit]).await?;
    run("kill", &["-KILL", pid.trim()]).await?;
    Ok(())
}

/// Whether this runs as root.
pub async fn is_root() -> Fallible<bool> {
    Ok(run("id", &["-u"]).await?.trim() == "0")
}

/// Runs a program to its end; what it wrote, or what it said when it failed.
pub async fn run(program: &str, args: &[&str]) -> Fallible<String> {
    let output = tokio::process::Command::new(program)
        .args(args)
        .output()
        .await?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(failure(format!(
            "{program} {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// Whether a program succeeds.
pub async fn succeeds(program: &str, args: &[&str]) -> bool {
    run(program, args).await.is_ok()
}

//! What the worker leaves on the host, read the way an admin would, and its services.

use std::path::{Path, PathBuf};

use boxface_core::{DiskId, EnvironmentId, ImageId};
use boxface_worker::FirecrackerConfig;

use crate::Fallible;
use crate::report::failure;

/// The server's unit, as `deploy` installs it.
pub const SERVER_UNIT: &str = "boxface.service";
/// The worker's unit, as `deploy` installs it.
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

    /// What is free on the filesystem of the worker's state, in GiB.
    pub async fn free_gib(&self) -> Fallible<u32> {
        let state = self.config.state.display().to_string();
        let out = run("df", &["--output=avail", "--block-size=1G", &state]).await?;
        let free = out.lines().last().unwrap_or_default().trim();
        // df rounds up.
        Ok(free.parse::<u32>()?.saturating_sub(1))
    }

    /// The host's memory in MiB, which no VM fits in beside the worker's reserve.
    pub fn memory_mib(&self) -> Fallible<u32> {
        let meminfo = std::fs::read_to_string("/proc/meminfo")?;
        let kib: u64 = meminfo
            .lines()
            .find_map(|line| line.strip_prefix("MemTotal:"))
            .and_then(|rest| rest.split_whitespace().next())
            .ok_or_else(|| failure("/proc/meminfo has no MemTotal"))?
            .parse()?;
        Ok(u32::try_from(kib.div_ceil(1024))?)
    }

    /// Whether an environment's tap device is there.
    pub fn tap(&self, environment: EnvironmentId) -> bool {
        Path::new("/sys/class/net")
            .join(self.config.tap_prefix.device(environment))
            .exists()
    }
}

/// The `oom_score_adj` of a unit's main process.
pub async fn oom_score(unit: &str) -> Fallible<i32> {
    let pid = run("systemctl", &["show", "-p", "MainPID", "--value", unit]).await?;
    let score = std::fs::read_to_string(format!("/proc/{}/oom_score_adj", pid.trim()))?;
    Ok(score.trim().parse()?)
}

/// Lowers an environment's VM's memory limit far below what its guest has touched, so the kernel
/// kills it.
pub async fn starve(environment: EnvironmentId) -> Fallible<()> {
    let unit = format!("boxface-vm-{environment}.service");
    let args = [
        "set-property",
        "--runtime",
        &unit,
        "MemorySwapMax=0",
        "MemoryMax=16M",
    ];
    run("systemctl", &args).await?;
    Ok(())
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

//! Running the host's tools: `ip`, `nft`, `systemctl`, `systemd-run`, `mkfs.ext4`, `journalctl`.

use std::ffi::OsStr;
use std::process::Stdio;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::BackendError;

/// systemd's notification socket, which the worker's own unit is given. A tool the worker runs
/// must not inherit it, or systemd hears from processes that aren't the worker.
const NOTIFY_SOCKET: &str = "NOTIFY_SOCKET";

/// Runs `program` with `args`, and returns what it wrote to stdout. A failure names the
/// command and carries what it wrote to stderr.
pub(crate) async fn run<I, S>(program: &str, args: I) -> Result<String, BackendError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_with_input(program, args, None).await
}

/// Runs `program` with `input` on its stdin.
pub(crate) async fn run_with_input<I, S>(
    program: &str,
    args: I,
    input: Option<&str>,
) -> Result<String, BackendError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<_> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    let line = || {
        let args: Vec<_> = args.iter().map(|a| a.to_string_lossy()).collect();
        format!("{program} {}", args.join(" "))
    };
    let mut child = Command::new(program)
        .args(&args)
        .env_remove(NOTIFY_SOCKET)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| BackendError::new(format!("{}: {e}", line())))?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin
            .write_all(input.as_bytes())
            .await
            .map_err(|e| BackendError::new(format!("{}: {e}", line())))?;
    }
    let output = child
        .wait_with_output()
        .await
        .map_err(|e| BackendError::new(format!("{}: {e}", line())))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(BackendError::new(format!(
            "{}: {}: {}",
            line(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// Whether a systemd unit runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unit {
    /// Active, or on its way in or out.
    Running,
    /// Anything else, including not loaded at all.
    Stopped,
}

/// Whether a unit in systemd's active state `state` runs.
pub(crate) fn is_running(state: &str) -> bool {
    matches!(
        state,
        "active" | "activating" | "deactivating" | "reloading"
    )
}

pub(crate) async fn unit(name: &str) -> Result<Unit, BackendError> {
    let output = Command::new("systemctl")
        .args(["is-active", name])
        .env_remove(NOTIFY_SOCKET)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| BackendError::new(format!("systemctl is-active {name}: {e}")))?;
    // It exits non-zero for every state but active, so only what it prints counts.
    Ok(
        if is_running(String::from_utf8_lossy(&output.stdout).trim()) {
            Unit::Running
        } else {
            Unit::Stopped
        },
    )
}

/// Whether a network device exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    Exists,
    Missing,
}

pub(crate) async fn link(device: &str) -> Result<Link, BackendError> {
    let status = Command::new("ip")
        .args(["link", "show", "dev", device])
        .env_remove(NOTIFY_SOCKET)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map_err(|e| BackendError::new(format!("ip link show dev {device}: {e}")))?;
    Ok(if status.success() {
        Link::Exists
    } else {
        Link::Missing
    })
}

/// The last lines a unit wrote, in one line: a kernel panic if the guest had one, else the
/// last five lines.
pub(crate) async fn console_summary(unit: &str) -> String {
    let journal = run(
        "journalctl",
        [
            "--unit",
            unit,
            "--lines",
            "200",
            "--no-pager",
            "--output",
            "cat",
        ],
    )
    .await
    .unwrap_or_default();
    summary(&journal)
}

fn summary(console: &str) -> String {
    let lines: Vec<&str> = console.trim().lines().collect();
    if let Some(panic) = lines
        .iter()
        .rev()
        .find_map(|line| line.split_once("Kernel panic - not syncing: "))
    {
        return format!("guest kernel panic: {}", panic.1.trim());
    }
    lines[lines.len().saturating_sub(5)..].join(" | ")
}

#[cfg(test)]
mod tests {
    use super::summary;

    #[test]
    fn a_console_is_summed_up_by_its_panic_or_its_last_lines() {
        let console = "a\nb\n[ 1.0] Kernel panic - not syncing: VFS: unable to mount root\nc\n";
        assert_eq!(
            summary(console),
            "guest kernel panic: VFS: unable to mount root"
        );
        assert_eq!(summary("1\n2\n3\n4\n5\n6\n7"), "3 | 4 | 5 | 6 | 7");
        assert_eq!(summary(""), "");
    }
}

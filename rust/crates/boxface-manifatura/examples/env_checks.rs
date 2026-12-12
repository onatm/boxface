//! Runs manifatura's `EnvChecks` against `VmEnv` on a running VM, through its Firecracker vsock
//! socket, with every check on. Each check gets a fresh directory under `/tmp/boxface-env-checks`
//! in the VM. Run it as a user that may connect to the socket (root, on a Boxface host):
//!
//! ```sh
//! cargo run --release -p boxface-manifatura --example env_checks -- /path/to/vsock.sock 1026
//! ```
//!
//! It prints each check's outcome and exits non-zero if any failed.

// A fresh env that can't be made fails its check with the reason, as a panic in a check does.
#![allow(clippy::expect_used)]

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use boxface_client::{Exec, Guest, connect};
use boxface_manifatura::VmEnv;
use boxface_proto::{Argv, GuestPath};
use manifatura_testing::{EnvChecks, Fresh};

const ROOT: &str = "/tmp/boxface-env-checks";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let (Some(socket), Some(port)) = (args.get(1), args.get(2).and_then(|p| p.parse().ok())) else {
        eprintln!("usage: env_checks <vsock socket> <guest agent port>");
        return ExitCode::from(2);
    };
    let options = connect::Options {
        connect_timeout: Duration::from_secs(10),
        keepalive: Duration::from_secs(30),
    };
    let guest = match connect::firecracker(socket.as_ref(), port, &options).await {
        Ok(channel) => Guest::new(channel),
        Err(e) => {
            eprintln!("connect: {e}");
            return ExitCode::FAILURE;
        }
    };

    let made = Arc::new(AtomicUsize::new(0));
    let fresh = move || {
        let (guest, n) = (guest.clone(), made.fetch_add(1, Ordering::Relaxed));
        async move {
            let dir = format!("{ROOT}/{}-{n}", std::process::id());
            let (cwd, temp_dir) = (format!("{dir}/work"), format!("{dir}/tmp"));
            let mkdir = Argv::try_from(vec![
                "mkdir".to_owned(),
                "-p".to_owned(),
                cwd.clone(),
                temp_dir.clone(),
            ])
            .expect("mkdir's arguments");
            let log = GuestPath::try_from(format!("{ROOT}-mkdir.log")).expect("the log's path");
            let code = guest
                .exec(Exec::new(mkdir, log.clone(), log))
                .await
                .expect("starting mkdir")
                .wait()
                .await
                .expect("mkdir's exit");
            assert_eq!(code, 0, "mkdir -p {dir}");
            let env = VmEnv::new(
                guest,
                GuestPath::try_from(cwd).expect("the workspace's path"),
                GuestPath::try_from(temp_dir).expect("the scratch directory's path"),
            )
            .await
            .expect("the guest agent's info");
            Fresh::new(env)
        }
    };

    let report = EnvChecks::new(fresh).run().await;
    for check in report.passed() {
        println!("pass  {check}");
    }
    for skipped in report.skipped() {
        println!("skip  {}: {}", skipped.check, skipped.reason);
    }
    let mut failed = 0;
    for failure in report.failures() {
        println!("FAIL  {}: {}", failure.check, failure.reason);
        failed += 1;
    }
    if failed == 0 {
        println!("all checks passed");
        ExitCode::SUCCESS
    } else {
        println!("{failed} checks failed");
        ExitCode::FAILURE
    }
}

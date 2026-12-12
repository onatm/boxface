//! What `VmEnv` promises beyond manifatura's `EnvChecks`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::path::Path;
use std::time::Duration;

use boxface_manifatura::VmEnv;
use boxface_testing::GuestHarness;
use manifatura_core::{Env, ExecSpec};

async fn env() -> (VmEnv, GuestHarness) {
    let harness = GuestHarness::start().await.unwrap();
    let (cwd, temp_dir) = (harness.path("work").unwrap(), harness.path("tmp").unwrap());
    std::fs::create_dir(cwd.as_path()).unwrap();
    std::fs::create_dir(temp_dir.as_path()).unwrap();
    let env = VmEnv::new(harness.guest().clone(), cwd, temp_dir)
        .await
        .unwrap();
    (env, harness)
}

fn spec(env: &VmEnv, argv: &[&str]) -> ExecSpec {
    ExecSpec {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        stdout: env.temp_dir().join("out"),
        stderr: env.temp_dir().join("err"),
        ..ExecSpec::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_wait_leaves_the_command_running() {
    let (env, _harness) = env().await;
    let mut process = env
        .exec(spec(&env, &["sh", "-c", "sleep 1; echo done > finished"]))
        .await
        .unwrap();
    // A caller reporting progress waits a little at a time, and gives up each time.
    for _ in 0..3 {
        let waited = tokio::time::timeout(Duration::from_millis(100), process.wait()).await;
        assert!(waited.is_err(), "the command ended early");
    }
    assert_eq!(process.wait().await.unwrap(), 0);
    assert_eq!(env.read(Path::new("finished")).await.unwrap(), b"done\n");
    // Waiting again gives the same code.
    assert_eq!(process.wait().await.unwrap(), 0);
    assert_eq!(process.id(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsandboxed_command_runs_in_the_vm_like_any_other() {
    let (env, _harness) = env().await;
    let mut unsandboxed = spec(&env, &["sh", "-c", "pwd > where"]);
    unsandboxed.unsandboxed = true;
    assert_eq!(
        env.exec(unsandboxed).await.unwrap().wait().await.unwrap(),
        0
    );
    let at = env.read(Path::new("where")).await.unwrap();
    assert_eq!(
        String::from_utf8(at).unwrap().trim(),
        env.cwd().to_str().unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn describe_names_the_guest_agents_user() {
    let (env, _harness) = env().await;
    let user = std::env::var("USER").unwrap();
    assert!(env.describe().contains(&user), "{}", env.describe());
    assert!(!env.is_local());
}

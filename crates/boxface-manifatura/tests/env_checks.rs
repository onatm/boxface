//! manifatura's `EnvChecks` against `VmEnv`, with every check on, on a guest agent served on a
//! Unix socket: the same guest agent as in a VM, without the VM.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use boxface_manifatura::VmEnv;
use boxface_testing::GuestHarness;
use manifatura_testing::{EnvChecks, Fresh};

/// A fresh guest agent, with an empty workspace and scratch directory of its own.
async fn fresh() -> Fresh {
    let harness = GuestHarness::start().await.unwrap();
    let (cwd, temp_dir) = (harness.path("work").unwrap(), harness.path("tmp").unwrap());
    std::fs::create_dir(cwd.as_path()).unwrap();
    std::fs::create_dir(temp_dir.as_path()).unwrap();
    let env = VmEnv::new(harness.guest().clone(), cwd, temp_dir)
        .await
        .unwrap();
    Fresh::new(env).keep(harness)
}

#[tokio::test(flavor = "multi_thread")]
async fn vm_env_keeps_the_env_contract() {
    let report = EnvChecks::new(fresh).run().await;
    report.assert_passed();
    // Only the checks for what a VM has are skipped: it runs commands, has terminals, spawns
    // programs and has links, and its paths are not on this machine.
    let mut skipped: Vec<&str> = report.skipped().map(|s| s.check.as_str()).collect();
    skipped.sort_unstable();
    assert_eq!(
        skipped,
        [
            "a_local_envs_paths_are_on_this_machine",
            "a_tty_spec_is_refused",
            "exec_is_refused",
            "spawn_is_refused_as_unsupported",
        ]
    );
    println!("{} checks passed", report.passed().count());
}

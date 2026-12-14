//! R1, R2, R4 and R5, Go's recovery checks: operations outlive restarts of the server and the
//! worker, VMs outlive the worker, and a VM that fails to boot is cleaned up.

use std::time::Duration;

use boxface_api_client::Imported;
use boxface_catalog::{ImageRef, ImportSource};
use boxface_core::{DiskDisposal, EnvironmentId, ObservedState, OperationState};

use crate::Fallible;
use crate::host::{self, SERVER_UNIT, WORKER_UNIT, run as host_run};
use crate::suite::Suite;

/// Runs R1, R2, R4 and R5.
pub async fn run(s: &mut Suite) -> Fallible<()> {
    s.report.section("R1: a create outlives the server");
    let spec = s.spec("r1", s.image.clone(), 1024)?;
    let created = s.create(&spec, &s.key("r1")?).await?;
    let r1 = created.environment;
    host::kill_main(SERVER_UNIT).await?;
    // Started again here, whether or not its unit restarts it on a crash.
    host_run("systemctl", &["start", SERVER_UNIT]).await?;
    s.server_back().await?;
    s.report.check(
        "the create finishes after the server restarts",
        s.succeeds(created.id).await?,
    );
    s.report.check("running", s.is_running(r1).await?);
    s.report.check("its VM runs", host::vm_running(r1).await);
    let disk = s.environment(r1).await?.disk.id;
    s.report
        .check("its disk is there", s.host.disk(disk).exists());

    s.report
        .section("R2: VMs outlive the worker, and a stop waits for it");
    host_run("systemctl", &["stop", WORKER_UNIT]).await?;
    let outcome = without_worker(s, r1).await;
    host_run("systemctl", &["start", WORKER_UNIT]).await?;
    let stop = outcome?;
    s.report
        .check("the worker is back", host::unit_active(WORKER_UNIT).await);
    s.report
        .check("the stop finishes once it is", s.succeeds(stop).await?);
    s.report.check(
        "stopped",
        matches!(
            s.environment(r1).await?.observed,
            ObservedState::Stopped { .. }
        ),
    );
    s.report
        .check("its VM is gone", !host::vm_running(r1).await);

    unbootable(s, r1).await?;

    s.report.section("R5: a delete outlives the worker");
    let r5 = s.running("r5", 512).await?;
    let r5_disk = s.environment(r5).await?.disk.id;
    let delete = s.client.delete(r5, DiskDisposal::Retain, None).await?;
    host_run("systemctl", &["restart", WORKER_UNIT]).await?;
    s.report.check(
        "the delete finishes after the worker restarts",
        s.succeeds(delete.id).await?,
    );
    s.report.check(
        "deleted",
        matches!(s.environment(r5).await?.observed, ObservedState::Deleted),
    );
    s.report
        .check("its disk stays", s.host.disk(r5_disk).exists());
    s.report
        .check("its VM is gone", !host::vm_running(r5).await);
    s.report.check("its tap is gone", !s.host.tap(r5));
    s.report.check(
        "another environment's disk stays",
        s.host.disk(disk).exists(),
    );
    s.report.check(
        "and it stays stopped",
        matches!(
            s.environment(r1).await?.observed,
            ObservedState::Stopped { .. }
        ),
    );
    Ok(())
}

/// With the worker stopped: the VM runs on, and a stop waits. The stop's operation.
async fn without_worker(s: &mut Suite, r1: EnvironmentId) -> Fallible<boxface_core::OperationId> {
    s.report.check(
        "its VM runs on without the worker",
        host::vm_running(r1).await,
    );
    let stop = s.client.stop(r1, None).await?;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let waiting = s.client.operation(stop.id).await?;
    s.report
        .check("a stop waits for the worker", !waiting.state.is_finished());
    s.report.check(
        "and leaves the VM alone meanwhile",
        host::vm_running(r1).await,
    );
    Ok(stop.id)
}

/// R4, with an image imported for it: Go's check, and an image import besides.
async fn unbootable(s: &mut Suite, r1: EnvironmentId) -> Fallible<()> {
    s.report
        .section("R4: an imported image that doesn't boot is cleaned up after");
    let image = s.environment(r1).await?.image;
    let source = ImportSource::try_from(format!("{}-unbootable", s.run))?;
    let staged = s.host.imports().join(source.to_string());
    std::fs::create_dir_all(&staged)?;
    std::fs::copy(
        s.host.image_dir(&image).join("vmlinux"),
        staged.join("vmlinux"),
    )?;
    std::fs::File::create(staged.join("rootfs.ext4"))?.set_len(64 << 20)?;
    let listed = s.client.staged_images().await?;
    s.report
        .check("it is staged", listed.iter().any(|i| i.source == source));
    let imported = match s.client.import_image(&source).await? {
        Imported::New(view) | Imported::Existing(view) => view.id,
    };
    s.report.check("it imports", true);
    std::fs::remove_dir_all(&staged)?;
    let spec = s.spec("r4", ImageRef::Id(imported.clone()), 512)?;
    let created = s.create(&spec, &s.key("r4")?).await?;
    let r4 = created.environment;
    let finished = s.finish(created.id).await?;
    s.report.check(
        "the create fails",
        matches!(finished.state, OperationState::Failed { .. }),
    );
    if let OperationState::Failed { error } = &finished.state {
        s.report
            .note(format!("{error:?}").chars().take(160).collect::<String>());
    }
    let environment = s.environment(r4).await?;
    s.report.check(
        "it is stopped",
        matches!(environment.observed, ObservedState::Stopped { .. }),
    );
    s.report
        .check("its disk stays", s.host.disk(environment.disk.id).exists());
    s.report.check("no VM", !host::vm_running(r4).await);
    s.report.check("no tap", !s.host.tap(r4));
    s.report
        .check("no directory", !s.host.environment_dir(r4).exists());
    let purge = s.client.delete(r4, DiskDisposal::Purge, None).await?;
    s.finish(purge.id).await?;
    s.client.remove_image(&imported).await?;
    s.report.check(
        "the image is removed",
        !s.host.image_dir(&imported).exists(),
    );
    Ok(())
}

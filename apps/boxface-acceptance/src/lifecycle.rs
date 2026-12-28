//! L1–L6, Go's lifecycle checks, and S2, the audit log.

use boxface_api::wire::ErrorCode;
use boxface_api_client::ClientError;
use boxface_core::{
    AuditAction, DesiredState, DiskDisposal, DiskGib, EnvironmentId, LifecycleStore, ObservedState,
    OperationState,
};
use boxface_proto::GuestPath;
use boxface_store::SqliteStore;

use crate::Fallible;
use crate::host::{self, SERVER_UNIT, WORKER_UNIT};
use crate::report::failure;
use crate::suite::Suite;

/// Two running environments, for the sections after.
#[derive(Debug)]
pub struct Guests {
    /// One.
    pub first: EnvironmentId,
    /// Another.
    pub second: EnvironmentId,
}

fn refused(outcome: &Result<impl Sized, ClientError>, code: ErrorCode) -> bool {
    outcome.as_ref().err().and_then(ClientError::code) == Some(code)
}

/// M1: a VM the host has no memory for isn't started, whatever the server's limits allow.
async fn too_large(s: &mut Suite) -> Fallible<()> {
    s.report.section("M1: a VM larger than the host's memory");
    let spec = s.spec("m1", s.image.clone(), s.host.memory_mib()?)?;
    let key = s.key("m1")?;
    let created = match s.create(&spec, &key).await {
        Ok(created) => created,
        Err(error) => {
            s.report.note(format!(
                "not checked: the server refused the create before the worker was asked \
                 (raise limits.memory_mib above the host's memory to check it): {error}"
            ));
            return Ok(());
        }
    };
    let m1 = created.environment;
    let state = s.finish(created.id).await?.state;
    s.report.check(
        "the create fails for want of memory",
        matches!(&state, OperationState::Failed { error }
            if error.to_string().contains("not enough memory on the host")),
    );
    s.report.note(format!("{state:?}"));
    s.report.check(
        "it is left stopped",
        matches!(
            s.environment(m1).await?.observed,
            ObservedState::Stopped { .. }
        ),
    );
    s.report.check("no VM", !host::vm_running(m1).await);
    s.report.check("no tap", !s.host.tap(m1));
    let purge = s.client.delete(m1, DiskDisposal::Purge, None).await?;
    s.report
        .check("purge succeeds", s.succeeds(purge.id).await?);
    Ok(())
}

/// D1: space promised to a disk isn't given out again, though the disk hasn't taken it; and
/// O1, with the VM it made: what the kernel is told to spare.
async fn overpromised(s: &mut Suite) -> Fallible<()> {
    s.report
        .section("D1: two disks that don't fit in the free space together");
    let size = DiskGib::try_from((s.host.free_gib().await? / 5 * 3).max(1))?;
    let mut specs = Vec::new();
    for tag in ["d1a", "d1b"] {
        let mut spec = s.spec(tag, s.image.clone(), 512)?;
        spec.disk_gib = Some(size);
        specs.push((spec, s.key(tag)?));
    }
    let mut made = Vec::new();
    let mut states = Vec::new();
    for (spec, key) in &specs {
        match s.create(spec, key).await {
            Ok(created) => {
                made.push(created.environment);
                states.push(s.finish(created.id).await?.state);
            }
            Err(error) => {
                s.report.note(format!(
                    "not checked: the server refused a create before the worker was asked \
                     (raise limits.disk_gib to check it): {error}"
                ));
                break;
            }
        }
    }
    let no_space = |state: &OperationState| {
        matches!(state, OperationState::Failed { error }
            if error.to_string().contains("not enough free space"))
    };
    if let [first, second] = states.as_slice() {
        if no_space(first) {
            s.report.note(format!(
                "not checked: the host's disks are promised too much already: {first:?}"
            ));
        } else {
            s.report.check(
                "the first is made",
                matches!(first, OperationState::Succeeded),
            );
            s.report
                .check("the second is refused for want of space", no_space(second));
            s.report.note(format!("{second:?}"));
        }
    }
    if let (Some(id), Some(OperationState::Succeeded)) = (made.first(), states.first()) {
        s.report
            .section("O1: what the kernel spares when memory runs out");
        for (unit, score) in [
            (format!("boxface-vm-{id}.service"), -900),
            (SERVER_UNIT.to_owned(), -950),
            (WORKER_UNIT.to_owned(), -950),
        ] {
            s.report.check(
                &format!("{unit}: {score}"),
                host::oom_score(&unit).await? == score,
            );
        }
    }
    for id in made {
        let purge = s.client.delete(id, DiskDisposal::Purge, None).await?;
        s.report
            .check("purge succeeds", s.succeeds(purge.id).await?);
    }
    Ok(())
}

/// Runs L1 to L6, M1, D1, O1 and S2; the environments L6 left running.
pub async fn run(s: &mut Suite) -> Fallible<Guests> {
    s.report.section("L1: create, and the same request again");
    let disks = s.host.disks()?;
    let spec = s.spec("l1", s.image.clone(), 1024)?;
    let key = s.key("l1")?;
    let created = s.create(&spec, &key).await?;
    let l1 = created.environment;
    let succeeded = s.succeeds(created.id).await?;
    s.report.check("create succeeds", succeeded);
    let again = s.client.create(&spec, Some(&key)).await?;
    s.report.check(
        "the retry returns the same operation",
        again.id == created.id,
    );
    s.report
        .check("and the same environment", again.environment == l1);
    s.report
        .check("one disk more", s.host.disks()? == disks + 1);
    s.report.check("its VM runs", host::vm_running(l1).await);
    s.report.check("its tap is there", s.host.tap(l1));

    s.report.section("L2: the same key for another request");
    let environments = s.client.environments().await?.len();
    let disks = s.host.disks()?;
    let other = s.spec("l2", s.image.clone(), 1024)?;
    let outcome = s.client.create(&other, Some(&key)).await;
    s.report.check(
        "refused: idempotency_conflict",
        refused(&outcome, ErrorCode::IdempotencyConflict),
    );
    s.report.check(
        "no environment made",
        s.client.environments().await?.len() == environments,
    );
    s.report.check("no disk made", s.host.disks()? == disks);

    s.report.section("L3: stopping and starting keeps the disk");
    let guest = s.guest(l1).await?;
    let home = guest.info().await?.home;
    let marker = GuestPath::try_from(format!("{home}/acceptance-marker"))?;
    guest.write(&marker, s.run.as_bytes()).await?;
    drop(guest);
    let stop = s.client.stop(l1, None).await?;
    s.report.check("stop succeeds", s.succeeds(stop.id).await?);
    s.report
        .check("no VM once stopped", !host::vm_running(l1).await);
    let start = s.client.start(l1, None).await?;
    s.report
        .check("start succeeds", s.succeeds(start.id).await?);
    s.report.check("running", s.is_running(l1).await?);
    let kept = s.guest(l1).await?.read(&marker, 0, None).await?.bytes;
    s.report
        .check("the disk kept what was written", kept == s.run.as_bytes());

    s.report.section("L4: a stop right after a start");
    let stop = s.client.stop(l1, None).await?;
    s.report.check("stop succeeds", s.succeeds(stop.id).await?);
    let start = s.client.start(l1, None).await?;
    let stop = s.client.stop(l1, None).await?;
    let started = s.finish(start.id).await?;
    s.report.note(format!("the start: {:?}", started.state));
    s.report
        .check("the stop succeeds", s.succeeds(stop.id).await?);
    let environment = s.environment(l1).await?;
    s.report.check(
        "it ends stopped, as last asked",
        matches!(environment.desired, DesiredState::Stopped)
            && matches!(environment.observed, ObservedState::Stopped { .. }),
    );
    s.report.check("no VM", !host::vm_running(l1).await);

    s.report.section("L5: delete, keeping or purging the disk");
    let l5a = s.running("l5a", 512).await?;
    let l5b = s.running("l5b", 512).await?;
    let l5a_disk = s.environment(l5a).await?.disk.id;
    let l5b_disk = s.environment(l5b).await?.disk.id;
    let delete = s.client.delete(l5a, DiskDisposal::Retain, None).await?;
    s.report
        .check("delete succeeds", s.succeeds(delete.id).await?);
    s.report.check(
        "the deleted one's disk stays",
        s.host.disk(l5a_disk).exists(),
    );
    s.report.check(
        "it shows as deleted",
        matches!(s.environment(l5a).await?.observed, ObservedState::Deleted),
    );
    s.report.check(
        "and isn't listed",
        !s.client.environments().await?.iter().any(|e| e.id == l5a),
    );
    let purge = s.client.delete(l5b, DiskDisposal::Purge, None).await?;
    s.report
        .check("purge succeeds", s.succeeds(purge.id).await?);
    s.report.check(
        "the purged one's disk is gone",
        !s.host.disk(l5b_disk).exists(),
    );
    let l1_disk = s.environment(l1).await?.disk.id;
    s.report.check(
        "another environment's disk stays",
        s.host.disk(l1_disk).exists(),
    );

    too_large(s).await?;
    overpromised(s).await?;

    s.report.section("L6: a create beyond the host's limit");
    let limit = s.client.capabilities().await?.limits.environments;
    s.report
        .check("a limit on environments is set", limit.is_some());
    let limit = limit.ok_or_else(|| failure("the server sets no limit on environments"))?;
    let live = u64::try_from(s.client.environments().await?.len())?;
    let mut fillers = Vec::new();
    for i in live..limit {
        fillers.push(s.running(&format!("l6-{i}"), 512).await?);
    }
    let disks = s.host.disks()?;
    let over = s.spec("l6-over", s.image.clone(), 512)?;
    let outcome = s.client.create(&over, Some(&s.key("l6-over")?)).await;
    s.report.check(
        "refused: capacity_exceeded",
        refused(&outcome, ErrorCode::CapacityExceeded),
    );
    if let Err(error) = &outcome {
        s.report.note(error);
    }
    s.report.check("no disk made", s.host.disks()? == disks);

    s.report.section("S2: the audit log");
    if !host::unit_active(SERVER_UNIT).await {
        // Opening the database while the server is stopped could leave it files it can't use.
        return Err(failure(
            "the server isn't running, so its database is left alone",
        ));
    }
    let owner = s.environment(l1).await?.owner;
    let events = SqliteStore::open(&s.database).await?.audit(&owner).await?;
    let of = |id: EnvironmentId| -> Vec<AuditAction> {
        events
            .iter()
            .filter(|e| e.target == id)
            .map(|e| e.action)
            .collect()
    };
    s.report.check(
        "one create recorded, despite the retry",
        of(l1).iter().filter(|a| **a == AuditAction::Create).count() == 1,
    );
    let created_deleted = [AuditAction::Create, AuditAction::Delete];
    s.report
        .check("a create and a delete recorded", of(l5a) == created_deleted);
    s.report
        .check("a create and a purge recorded", of(l5b) == created_deleted);

    match fillers.as_slice() {
        [first, second, ..] => Ok(Guests {
            first: *first,
            second: *second,
        }),
        _ => Err(failure(format!(
            "the limit, {limit}, leaves room for fewer than two running environments"
        ))),
    }
}

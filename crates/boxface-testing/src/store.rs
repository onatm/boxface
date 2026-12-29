//! `StoreChecks`: what every `LifecycleStore` must do, checked the same way for each backend.

use std::future::Future;

use boxface_core::{
    AuditAction, Cleanup, CreateParams, DesiredState, DiskDisposal, DiskGib, EnvironmentId,
    EnvironmentName, Failure, IdempotencyKey, LifecycleStore, Limits, MemoryMib, NoMemory,
    ObservedState, Operation, OperationError, OperationKind, OperationState, OwnerId, Refusal,
    RequestHash, Resource, Resources, Retention, Step, StopCause, StoreError, Submission,
    SubmitError, Submitted, Timestamp, Usage, Vcpus,
};

/// Runs every check against a store, each on a fresh one from `fresh`.
///
/// ```no_run
/// use boxface_core::LifecycleStore;
/// use boxface_testing::StoreChecks;
///
/// // `fresh` makes an empty store of the backend being checked.
/// async fn check<S: LifecycleStore + 'static>(fresh: impl Fn() -> S) {
///     StoreChecks::run(|| async { fresh() }).await.assert_passed();
/// }
/// ```
#[derive(Debug)]
pub struct StoreChecks;

type Check<S> = (&'static str, fn(S) -> CheckFuture);
type CheckFuture = std::pin::Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

macro_rules! checks {
    ($($name:ident),* $(,)?) => {
        fn all<S: LifecycleStore + 'static>() -> Vec<Check<S>> {
            vec![$((stringify!($name), |store: S| Box::pin($name(store)) as CheckFuture)),*]
        }
    };
}

checks!(
    a_create_is_kept_queued_with_its_environment,
    a_key_sent_again_gets_the_same_operation,
    a_key_with_another_request_is_refused,
    a_key_is_scoped_to_its_owner_and_kind,
    names_are_unique_per_owner_until_deleted,
    no_owner_sees_another_owners_environments,
    an_environment_is_found_by_its_id_alone,
    unfinished_operations_come_back_in_the_order_they_came,
    the_latest_request_sets_the_desired_state,
    steps_are_recorded_once_in_the_order_they_ran,
    an_interrupted_operation_stays_running_with_its_steps,
    success_leaves_the_environment_as_the_kind_has_it,
    a_failure_cleaned_up_stops_the_environment,
    a_failure_not_cleaned_up_leaves_an_error,
    finishing_needs_a_running_operation,
    a_delete_keeps_the_disk_unless_asked_to_purge_it,
    retained_disks_are_listed_until_purged,
    a_deleted_environment_takes_nothing_but_a_purge,
    a_failed_delete_can_be_asked_again,
    limits_count_what_is_kept,
    usage_counts_every_owner_as_limits_do,
    a_request_without_memory_is_refused_unless_its_key_was_used,
    a_lost_vm_stops_only_an_idle_running_environment,
    every_request_is_audited,
);

impl StoreChecks {
    /// Runs every check, each against a fresh store, and reports what failed.
    pub async fn run<S, F, Fut>(fresh: F) -> Report
    where
        S: LifecycleStore + 'static,
        F: Fn() -> Fut,
        Fut: Future<Output = S>,
    {
        let mut report = Report::default();
        for (name, check) in all::<S>() {
            report.record(name, check(fresh().await).await);
        }
        report
    }
}

/// What [`StoreChecks::run`] or [`CatalogChecks::run`](crate::CatalogChecks::run) found.
#[derive(Debug, Default)]
pub struct Report {
    passed: Vec<&'static str>,
    failures: Vec<(&'static str, String)>,
}

impl Report {
    pub(crate) fn record(&mut self, name: &'static str, outcome: Outcome) {
        match outcome {
            Ok(()) => self.passed.push(name),
            Err(failure) => self.failures.push((name, failure)),
        }
    }

    /// The checks that passed.
    pub fn passed(&self) -> &[&'static str] {
        &self.passed
    }

    /// The checks that failed, with why.
    pub fn failures(&self) -> &[(&'static str, String)] {
        &self.failures
    }

    /// Panics, listing every failure, unless every check passed: for a test.
    #[allow(clippy::panic)]
    pub fn assert_passed(&self) {
        if !self.failures.is_empty() {
            let list: Vec<String> = self
                .failures
                .iter()
                .map(|(name, why)| format!("{name}: {why}"))
                .collect();
            panic!(
                "{} of {} checks failed:\n{}",
                self.failures.len(),
                self.failures.len() + self.passed.len(),
                list.join("\n")
            );
        }
    }
}

pub(crate) type Outcome = Result<(), String>;

pub(crate) fn ensure(ok: bool, why: impl FnOnce() -> String) -> Outcome {
    if ok { Ok(()) } else { Err(why()) }
}

pub(crate) fn eq<T: PartialEq + std::fmt::Debug>(what: &str, got: T, want: T) -> Outcome {
    ensure(got == want, || {
        format!("{what}: got {got:?}, want {want:?}")
    })
}

pub(crate) fn failed(error: impl std::fmt::Display) -> String {
    format!("the store failed: {error}")
}

pub(crate) fn owner(name: &str) -> OwnerId {
    OwnerId::try_from(name).unwrap_or_else(|_| unreachable!("a valid owner"))
}

/// Now, to the microsecond: what a store keeps.
pub(crate) fn now() -> Timestamp {
    let micros = Timestamp::now().as_microsecond();
    Timestamp::from_microsecond(micros).unwrap_or_else(|_| unreachable!("now is in range"))
}

pub(crate) fn resources(vcpus: u32, memory: u32, disk: u32) -> Resources {
    let valid = "valid amounts";
    Resources {
        vcpus: Vcpus::try_from(vcpus).unwrap_or_else(|_| unreachable!("{valid}")),
        memory: MemoryMib::try_from(memory).unwrap_or_else(|_| unreachable!("{valid}")),
        disk: DiskGib::try_from(disk).unwrap_or_else(|_| unreachable!("{valid}")),
    }
}

fn create(owner: &OwnerId, name: &str) -> Submission {
    let name = EnvironmentName::try_from(name).unwrap_or_else(|_| unreachable!("a valid name"));
    submission(
        owner,
        EnvironmentId::new(),
        OperationKind::Create(CreateParams {
            name,
            image: crate::image_id(0),
            profile: None,
            resources: resources(2, 2048, 20),
        }),
    )
}

pub(crate) fn submission(
    owner: &OwnerId,
    target: EnvironmentId,
    kind: OperationKind,
) -> Submission {
    Submission {
        actor: owner.clone(),
        owner: owner.clone(),
        target,
        request_hash: RequestHash::of(format!("{}\0{target}", kind.name()).as_bytes()),
        kind,
        idempotency_key: None,
        limits: Limits::default(),
        memory: Ok(()),
        at: now(),
    }
}

fn keyed(mut submission: Submission, key: &str) -> Submission {
    submission.idempotency_key =
        Some(IdempotencyKey::try_from(key).unwrap_or_else(|_| unreachable!("a valid key")));
    submission
}

pub(crate) async fn new(
    store: &impl LifecycleStore,
    submission: Submission,
) -> Result<Operation, String> {
    match store.submit(submission).await.map_err(failed)? {
        Submitted::New(operation) => Ok(operation),
        other => Err(format!("expected a new operation, got {other:?}")),
    }
}

async fn refused(store: &impl LifecycleStore, submission: Submission) -> Result<Refusal, String> {
    match store.submit(submission).await {
        Err(SubmitError::Refused(refusal)) => Ok(refusal),
        other => Err(format!("expected a refusal, got {other:?}")),
    }
}

/// Runs an operation through to `outcome`, recording all its steps.
pub(crate) async fn run(
    store: &impl LifecycleStore,
    operation: &Operation,
    outcome: Result<(), Failure>,
) -> Outcome {
    store.begin(operation.id, now()).await.map_err(failed)?;
    for step in operation.kind.steps() {
        store
            .complete_step(operation.id, *step, now())
            .await
            .map_err(failed)?;
    }
    store
        .finish(operation.id, outcome, now())
        .await
        .map_err(failed)
}

async fn observed(
    store: &impl LifecycleStore,
    operation: &Operation,
) -> Result<ObservedState, String> {
    Ok(environment(store, operation).await?.observed)
}

async fn environment(
    store: &impl LifecycleStore,
    operation: &Operation,
) -> Result<boxface_core::Environment, String> {
    store
        .environment(&operation.owner, operation.target)
        .await
        .map_err(failed)?
        .ok_or_else(|| format!("environment {} is not there", operation.target))
}

fn step_failed(step: Step) -> OperationError {
    OperationError::Step {
        step,
        message: "it broke".into(),
    }
}

async fn a_create_is_kept_queued_with_its_environment(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let submission = create(&alice, "dev");
    let operation = new(&store, submission.clone()).await?;
    eq(
        "the operation's state",
        &operation.state,
        &OperationState::Queued,
    )?;
    eq("the operation's kind", &operation.kind, &submission.kind)?;
    let read = store
        .operation(&alice, operation.id)
        .await
        .map_err(failed)?;
    eq("the operation read back", read.as_ref(), Some(&operation))?;
    let environment = environment(&store, &operation).await?;
    eq("its name", environment.name.as_str(), "dev")?;
    eq(
        "its desired state",
        environment.desired,
        DesiredState::Running,
    )?;
    eq(
        "its observed state",
        environment.observed,
        ObservedState::Pending,
    )?;
    eq("its disk", environment.disk.retention, Retention::Attached)?;
    eq("its disk's size", environment.disk.size.get(), 20)?;
    let listed = store.environments(&alice).await.map_err(failed)?;
    eq("the owner's environments", listed.len(), 1)
}

async fn a_key_sent_again_gets_the_same_operation(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let submission = keyed(create(&alice, "dev"), "k1");
    let first = new(&store, submission.clone()).await?;
    run(&store, &first, Ok(())).await?;
    match store.submit(submission).await.map_err(failed)? {
        Submitted::Existing(again) => {
            eq("the operation", again.id, first.id)?;
            eq(
                "its state, as it is now",
                again.state,
                OperationState::Succeeded,
            )
        }
        other => Err(format!("expected the first operation, got {other:?}")),
    }?;
    eq(
        "the owner's environments",
        store.environments(&alice).await.map_err(failed)?.len(),
        1,
    )
}

async fn a_key_with_another_request_is_refused(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    new(&store, keyed(create(&alice, "dev"), "k1")).await?;
    let refusal = refused(&store, keyed(create(&alice, "other"), "k1")).await?;
    eq("the refusal", refusal, Refusal::KeyConflict)
}

async fn a_key_is_scoped_to_its_owner_and_kind(store: impl LifecycleStore) -> Outcome {
    let (alice, bob) = (owner("alice"), owner("bob"));
    let created = new(&store, keyed(create(&alice, "dev"), "k1")).await?;
    new(&store, keyed(create(&bob, "dev"), "k1")).await?;
    let stop = submission(&alice, created.target, OperationKind::Stop);
    new(&store, keyed(stop, "k1")).await.map(drop)
}

async fn names_are_unique_per_owner_until_deleted(store: impl LifecycleStore) -> Outcome {
    let (alice, bob) = (owner("alice"), owner("bob"));
    let created = new(&store, create(&alice, "dev")).await?;
    eq(
        "the same name again",
        refused(&store, create(&alice, "dev")).await?,
        Refusal::NameTaken,
    )?;
    new(&store, create(&bob, "dev")).await?;
    run(&store, &created, Ok(())).await?;
    let delete = new(
        &store,
        submission(
            &alice,
            created.target,
            OperationKind::Delete {
                disk: DiskDisposal::Retain,
            },
        ),
    )
    .await?;
    run(&store, &delete, Ok(())).await?;
    new(&store, create(&alice, "dev")).await.map(drop)
}

async fn no_owner_sees_another_owners_environments(store: impl LifecycleStore) -> Outcome {
    let (alice, bob) = (owner("alice"), owner("bob"));
    let created = new(&store, create(&alice, "dev")).await?;
    let theirs = store
        .environment(&bob, created.target)
        .await
        .map_err(failed)?;
    eq("another's environment", theirs, None)?;
    let theirs = store.operation(&bob, created.id).await.map_err(failed)?;
    eq("another's operation", theirs, None)?;
    eq(
        "another's environments",
        store.environments(&bob).await.map_err(failed)?.len(),
        0,
    )?;
    eq(
        "another's audit log",
        store.audit(&bob).await.map_err(failed)?.len(),
        0,
    )?;
    let stop = submission(&bob, created.target, OperationKind::Stop);
    eq(
        "stopping another's environment",
        refused(&store, stop).await?,
        Refusal::NotFound,
    )
}

async fn an_environment_is_found_by_its_id_alone(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let created = new(&store, create(&alice, "dev")).await?;
    let found = store
        .find_environment(created.target)
        .await
        .map_err(failed)?;
    eq("its owner", found.map(|e| e.owner), Some(alice))?;
    let missing = store
        .find_environment(EnvironmentId::new())
        .await
        .map_err(failed)?;
    eq("an id no one has", missing, None)
}

async fn unfinished_operations_come_back_in_the_order_they_came(
    store: impl LifecycleStore,
) -> Outcome {
    let (alice, bob) = (owner("alice"), owner("bob"));
    let a = new(&store, create(&alice, "a")).await?;
    let b = new(&store, create(&bob, "b")).await?;
    let stop = new(&store, submission(&alice, a.target, OperationKind::Stop)).await?;
    run(&store, &b, Ok(())).await?;
    let ids: Vec<_> = store
        .unfinished()
        .await
        .map_err(failed)?
        .iter()
        .map(|operation| operation.id)
        .collect();
    eq("the unfinished operations", ids, vec![a.id, stop.id])
}

async fn the_latest_request_sets_the_desired_state(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let created = new(&store, create(&alice, "dev")).await?;
    let stop = new(
        &store,
        submission(&alice, created.target, OperationKind::Stop),
    )
    .await?;
    eq(
        "the desired state",
        environment(&store, &created).await?.desired,
        DesiredState::Stopped,
    )?;
    eq("the stop", stop.state, OperationState::Queued)?;
    let unfinished = store.unfinished().await.map_err(failed)?;
    eq("both still to run", unfinished.len(), 2)
}

async fn steps_are_recorded_once_in_the_order_they_ran(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let created = new(&store, create(&alice, "dev")).await?;
    store.begin(created.id, now()).await.map_err(failed)?;
    for step in [Step::CreateDisk, Step::CreateNetwork, Step::CreateDisk] {
        store
            .complete_step(created.id, step, now())
            .await
            .map_err(failed)?;
    }
    eq(
        "the steps done",
        store.steps_done(created.id).await.map_err(failed)?,
        vec![Step::CreateDisk, Step::CreateNetwork],
    )
}

async fn an_interrupted_operation_stays_running_with_its_steps(
    store: impl LifecycleStore,
) -> Outcome {
    let alice = owner("alice");
    let created = new(&store, create(&alice, "dev")).await?;
    store.begin(created.id, now()).await.map_err(failed)?;
    store
        .complete_step(created.id, Step::CreateDisk, now())
        .await
        .map_err(failed)?;
    // A restart: what was running is found running, and begun again.
    let unfinished = store.unfinished().await.map_err(failed)?;
    eq(
        "the operation found",
        unfinished.first().map(|o| (o.id, o.state.clone())),
        Some((created.id, OperationState::Running)),
    )?;
    store.begin(created.id, now()).await.map_err(failed)?;
    eq(
        "the steps done",
        store.steps_done(created.id).await.map_err(failed)?,
        vec![Step::CreateDisk],
    )?;
    eq(
        "its environment",
        observed(&store, &created).await?,
        ObservedState::Starting,
    )
}

async fn success_leaves_the_environment_as_the_kind_has_it(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let created = new(&store, create(&alice, "dev")).await?;
    store.begin(created.id, now()).await.map_err(failed)?;
    eq(
        "while it runs",
        observed(&store, &created).await?,
        ObservedState::Starting,
    )?;
    store
        .finish(created.id, Ok(()), now())
        .await
        .map_err(failed)?;
    eq(
        "after",
        observed(&store, &created).await?,
        ObservedState::Running,
    )?;
    let stop = new(
        &store,
        submission(&alice, created.target, OperationKind::Stop),
    )
    .await?;
    store.begin(stop.id, now()).await.map_err(failed)?;
    eq(
        "while stopping",
        observed(&store, &created).await?,
        ObservedState::Stopping,
    )?;
    store.finish(stop.id, Ok(()), now()).await.map_err(failed)?;
    eq(
        "stopped",
        observed(&store, &created).await?,
        ObservedState::stopped(),
    )?;
    let read = store.operation(&alice, stop.id).await.map_err(failed)?;
    eq(
        "the stop's state",
        read.map(|o| o.state),
        Some(OperationState::Succeeded),
    )
}

async fn a_failure_cleaned_up_stops_the_environment(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let created = new(&store, create(&alice, "dev")).await?;
    let error = step_failed(Step::StartVm);
    let failure = Failure {
        error: error.clone(),
        cleanup: Cleanup::Done,
    };
    run(&store, &created, Err(failure)).await?;
    let environment = environment(&store, &created).await?;
    eq(
        "its observed state",
        environment.observed,
        ObservedState::Stopped {
            cause: Some(StopCause::StartFailed {
                message: error.to_string(),
            }),
        },
    )?;
    eq(
        "its desired state",
        environment.desired,
        DesiredState::Stopped,
    )?;
    let read = store.operation(&alice, created.id).await.map_err(failed)?;
    eq(
        "the operation",
        read.map(|o| o.state),
        Some(OperationState::Failed { error }),
    )
}

async fn a_failure_not_cleaned_up_leaves_an_error(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let created = new(&store, create(&alice, "dev")).await?;
    run(&store, &created, Ok(())).await?;
    let stop = new(
        &store,
        submission(&alice, created.target, OperationKind::Stop),
    )
    .await?;
    let error = step_failed(Step::StopVm);
    let failure = Failure {
        error: error.clone(),
        cleanup: Cleanup::NotDone,
    };
    run(&store, &stop, Err(failure)).await?;
    let environment = environment(&store, &created).await?;
    eq(
        "its observed state",
        environment.observed,
        ObservedState::Error {
            message: error.to_string(),
        },
    )?;
    eq(
        "its desired state",
        environment.desired,
        DesiredState::Stopped,
    )
}

async fn finishing_needs_a_running_operation(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let created = new(&store, create(&alice, "dev")).await?;
    let queued = store.finish(created.id, Ok(()), now()).await;
    ensure(matches!(queued, Err(StoreError::NoOperation(_))), || {
        format!("finishing a queued operation: got {queued:?}")
    })?;
    run(&store, &created, Ok(())).await?;
    let again = store.begin(created.id, now()).await;
    ensure(matches!(again, Err(StoreError::NoOperation(_))), || {
        format!("beginning a finished operation: got {again:?}")
    })
}

async fn a_delete_keeps_the_disk_unless_asked_to_purge_it(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    for (name, disk, retention) in [
        ("kept", DiskDisposal::Retain, Retention::Retained),
        ("purged", DiskDisposal::Purge, Retention::Purged),
    ] {
        let created = new(&store, create(&alice, name)).await?;
        run(&store, &created, Ok(())).await?;
        let delete = new(
            &store,
            submission(&alice, created.target, OperationKind::Delete { disk }),
        )
        .await?;
        run(&store, &delete, Ok(())).await?;
        let environment = environment(&store, &created).await?;
        eq(
            "the environment",
            environment.observed,
            ObservedState::Deleted,
        )?;
        eq("its disk", environment.disk.retention, retention)?;
    }
    eq(
        "the environments not deleted",
        store.environments(&alice).await.map_err(failed)?.len(),
        0,
    )
}

async fn retained_disks_are_listed_until_purged(store: impl LifecycleStore) -> Outcome {
    let (alice, bob) = (owner("alice"), owner("bob"));
    let created = new(&store, create(&alice, "dev")).await?;
    run(&store, &created, Ok(())).await?;
    for (disk, listed) in [
        (None, vec![]),
        (Some(DiskDisposal::Retain), vec![created.target]),
        (Some(DiskDisposal::Purge), vec![]),
    ] {
        if let Some(disk) = disk {
            let delete = new(
                &store,
                submission(&alice, created.target, OperationKind::Delete { disk }),
            )
            .await?;
            run(&store, &delete, Ok(())).await?;
        }
        let retained = store.retained(&alice).await.map_err(failed)?;
        let ids: Vec<_> = retained.iter().map(|environment| environment.id).collect();
        eq("the retained", ids, listed)?;
        eq(
            "another owner's",
            store.retained(&bob).await.map_err(failed)?.len(),
            0,
        )?;
    }
    Ok(())
}

async fn a_deleted_environment_takes_nothing_but_a_purge(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let created = new(&store, create(&alice, "dev")).await?;
    run(&store, &created, Ok(())).await?;
    let target = created.target;
    let delete = new(
        &store,
        submission(
            &alice,
            target,
            OperationKind::Delete {
                disk: DiskDisposal::Retain,
            },
        ),
    )
    .await?;
    run(&store, &delete, Ok(())).await?;
    for kind in [
        OperationKind::Start,
        OperationKind::Delete {
            disk: DiskDisposal::Retain,
        },
    ] {
        let refusal = refused(&store, submission(&alice, target, kind)).await?;
        eq(
            "a request for a deleted environment",
            refusal,
            Refusal::Deleted,
        )?;
    }
    let purge = new(
        &store,
        submission(
            &alice,
            target,
            OperationKind::Delete {
                disk: DiskDisposal::Purge,
            },
        ),
    )
    .await?;
    run(&store, &purge, Ok(())).await?;
    eq(
        "the disk",
        environment(&store, &created).await?.disk.retention,
        Retention::Purged,
    )?;
    let again = refused(
        &store,
        submission(
            &alice,
            target,
            OperationKind::Delete {
                disk: DiskDisposal::Purge,
            },
        ),
    )
    .await?;
    eq("purging again", again, Refusal::Deleted)
}

async fn a_failed_delete_can_be_asked_again(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let created = new(&store, create(&alice, "dev")).await?;
    run(&store, &created, Ok(())).await?;
    let delete = OperationKind::Delete {
        disk: DiskDisposal::Retain,
    };
    let first = new(&store, submission(&alice, created.target, delete.clone())).await?;
    let failure = Failure {
        error: step_failed(Step::RemoveNetwork),
        cleanup: Cleanup::NotDone,
    };
    run(&store, &first, Err(failure)).await?;
    let refusal = refused(
        &store,
        submission(&alice, created.target, OperationKind::Start),
    )
    .await?;
    eq("a start after the failed delete", refusal, Refusal::Deleted)?;
    let again = new(&store, submission(&alice, created.target, delete.clone())).await?;
    run(&store, &again, Ok(())).await?;
    eq(
        "its observed state",
        environment(&store, &created).await?.observed,
        ObservedState::Deleted,
    )?;
    let refusal = refused(&store, submission(&alice, created.target, delete)).await?;
    eq("a delete once deleted", refusal, Refusal::Deleted)
}

async fn limits_count_what_is_kept(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let limits = Limits {
        environments: Some(2),
        disk_gib: Some(40),
        ..Limits::default()
    };
    let within = |name: &str| Submission {
        limits,
        ..create(&alice, name)
    };
    let first = new(&store, within("a")).await?;
    run(&store, &first, Ok(())).await?;
    new(&store, within("b")).await?;
    eq(
        "a third environment",
        refused(&store, within("c")).await?,
        Refusal::OverCapacity {
            resource: Resource::Environments,
            would_be: 3,
            limit: 2,
        },
    )?;
    // A deleted environment no longer counts, but its retained disk still does.
    let delete = new(
        &store,
        submission(
            &alice,
            first.target,
            OperationKind::Delete {
                disk: DiskDisposal::Retain,
            },
        ),
    )
    .await?;
    run(&store, &delete, Ok(())).await?;
    eq(
        "with a retained disk",
        refused(&store, within("c")).await?,
        Refusal::OverCapacity {
            resource: Resource::DiskGib,
            would_be: 60,
            limit: 40,
        },
    )?;
    let purge = new(
        &store,
        submission(
            &alice,
            first.target,
            OperationKind::Delete {
                disk: DiskDisposal::Purge,
            },
        ),
    )
    .await?;
    run(&store, &purge, Ok(())).await?;
    new(&store, within("c")).await.map(drop)
}

async fn usage_counts_every_owner_as_limits_do(store: impl LifecycleStore) -> Outcome {
    let usage = |environments: u64, disks: u64| Usage {
        environments,
        vcpus: 2 * environments,
        memory_mib: 2048 * environments,
        disk_gib: 20 * disks,
    };
    let (alice, bob) = (owner("alice"), owner("bob"));
    eq("nothing", store.usage().await.map_err(failed)?, usage(0, 0))?;
    let first = new(&store, create(&alice, "a")).await?;
    run(&store, &first, Ok(())).await?;
    new(&store, create(&bob, "b")).await?;
    eq(
        "two owners",
        store.usage().await.map_err(failed)?,
        usage(2, 2),
    )?;
    let stop = new(
        &store,
        submission(&alice, first.target, OperationKind::Stop),
    )
    .await?;
    run(&store, &stop, Ok(())).await?;
    eq(
        "one stopped",
        store.usage().await.map_err(failed)?,
        usage(2, 2),
    )?;
    for (disk, disks) in [(DiskDisposal::Retain, 2), (DiskDisposal::Purge, 1)] {
        let delete = new(
            &store,
            submission(&alice, first.target, OperationKind::Delete { disk }),
        )
        .await?;
        run(&store, &delete, Ok(())).await?;
        eq(
            "one deleted",
            store.usage().await.map_err(failed)?,
            usage(1, disks),
        )?;
    }
    Ok(())
}

async fn a_request_without_memory_is_refused_unless_its_key_was_used(
    store: impl LifecycleStore,
) -> Outcome {
    let alice = owner("alice");
    let no_memory = NoMemory::Unavailable {
        needs: 2 << 30,
        reserve: 1 << 30,
    };
    let without = |submission: Submission| Submission {
        memory: Err(no_memory.clone()),
        ..submission
    };
    let request = keyed(create(&alice, "dev"), "a");
    eq(
        "a create",
        refused(&store, without(request.clone())).await?,
        Refusal::NoMemory(no_memory.clone()),
    )?;
    let kept = store.environments(&alice).await.map_err(failed)?;
    eq("what a refused create left", kept, vec![])?;

    let created = new(&store, request.clone()).await?;
    let again = store.submit(without(request)).await.map_err(failed)?;
    eq(
        "the same create again",
        again,
        Submitted::Existing(created.clone()),
    )?;
    run(&store, &created, Ok(())).await?;
    let start = submission(&alice, created.target, OperationKind::Start);
    eq(
        "a start",
        refused(&store, without(start)).await?,
        Refusal::NoMemory(no_memory.clone()),
    )
}

async fn a_lost_vm_stops_only_an_idle_running_environment(store: impl LifecycleStore) -> Outcome {
    let alice = owner("alice");
    let idle = new(&store, create(&alice, "idle")).await?;
    run(&store, &idle, Ok(())).await?;
    let busy = new(&store, create(&alice, "busy")).await?;
    run(&store, &busy, Ok(())).await?;
    new(&store, submission(&alice, busy.target, OperationKind::Stop)).await?;
    new(&store, create(&alice, "pending")).await?;

    let running: Vec<_> = store
        .running_idle()
        .await
        .map_err(failed)?
        .iter()
        .map(|environment| environment.id)
        .collect();
    eq("the idle running environments", running, vec![idle.target])?;
    let stopped = store
        .stop_lost(idle.target, StopCause::OutOfMemory, now())
        .await
        .map_err(failed)?;
    eq(
        "stopping the idle one",
        stopped.map(|e| e.id),
        Some(idle.target),
    )?;
    let environment = environment(&store, &idle).await?;
    eq(
        "its observed state",
        environment.observed,
        ObservedState::Stopped {
            cause: Some(StopCause::OutOfMemory),
        },
    )?;
    eq(
        "its desired state",
        environment.desired,
        DesiredState::Stopped,
    )?;
    let stopped = store
        .stop_lost(busy.target, StopCause::VmLost, now())
        .await
        .map_err(failed)?;
    eq("stopping one with an operation to run", stopped, None)?;
    let stopped = store
        .stop_lost(idle.target, StopCause::VmLost, now())
        .await
        .map_err(failed)?;
    eq("stopping a stopped one", stopped, None)
}

async fn every_request_is_audited(store: impl LifecycleStore) -> Outcome {
    let (alice, admin) = (owner("alice"), owner("admin"));
    let created = new(&store, create(&alice, "dev")).await?;
    let stop = Submission {
        actor: admin.clone(),
        ..submission(&alice, created.target, OperationKind::Stop)
    };
    let stop = new(&store, stop).await?;
    refused(&store, create(&alice, "dev")).await?;
    let events = store.audit(&alice).await.map_err(failed)?;
    let summary: Vec<_> = events
        .iter()
        .map(|e| (e.actor.clone(), e.action, e.target, e.operation))
        .collect();
    eq(
        "the audit log",
        summary,
        vec![
            (
                alice.clone(),
                AuditAction::Create,
                created.target,
                created.id,
            ),
            (admin, AuditAction::Stop, created.target, stop.id),
        ],
    )
}

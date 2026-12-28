//! `Boxface` on `SqliteStore` and `FakeWorker`: requests, the runner, restarts and reconcile.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::sync::Arc;
use std::time::Duration;

use boxface_core::{
    Access, AccessError, AuditAction, Boxface, BoxfaceBuilder, CreateParams, CreateRequest,
    DesiredState, DiskDisposal, Environment, EnvironmentName, Error, HostMemory, IdempotencyKey,
    Limits, NoMemory, NoSharing, ObservedState, Operation, OperationError, OperationId,
    OperationState, OwnerId, Principal, Progress, Refusal, Resource, Resources, Role, Step,
    StopCause, async_trait,
};
use boxface_store::SqliteStore;
use boxface_testing::{Call, FakeWorker, FaultyStore};

fn principal(owner: &str) -> Principal {
    Principal {
        owner: OwnerId::try_from(owner).unwrap(),
    }
}

fn request(name: &str) -> CreateRequest {
    CreateRequest {
        params: CreateParams {
            name: EnvironmentName::try_from(name).unwrap(),
            image: boxface_testing::image_id(0),
            profile: None,
            resources: Resources {
                vcpus: 2.try_into().unwrap(),
                memory: 2048.try_into().unwrap(),
                disk: 20.try_into().unwrap(),
            },
        },
        idempotency_key: None,
    }
}

async fn builder(worker: &FakeWorker) -> BoxfaceBuilder {
    Boxface::builder(
        SqliteStore::memory().await.unwrap(),
        worker.clone(),
        NoSharing,
    )
}

async fn boxface_on(worker: &FakeWorker) -> Boxface {
    builder(worker).await.build()
}

/// Waits for an operation to finish, and returns it.
async fn finished(boxface: &Boxface, owner: &Principal, id: OperationId) -> Operation {
    for _ in 0..500 {
        let operation = boxface
            .store()
            .operation(&owner.owner, id)
            .await
            .unwrap()
            .unwrap();
        if operation.state.is_finished() {
            return operation;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("operation {id} did not finish");
}

async fn environment_of(
    boxface: &Boxface,
    owner: &Principal,
    operation: &Operation,
) -> Environment {
    boxface
        .environment(owner, operation.target)
        .await
        .unwrap()
        .environment
}

#[tokio::test]
async fn a_create_runs_its_steps_and_leaves_the_environment_running() {
    let worker = FakeWorker::new();
    let boxface = boxface_on(&worker).await;
    let alice = principal("alice");
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    let created = finished(&boxface, &alice, created.id).await;
    assert_eq!(created.state, OperationState::Succeeded);
    assert_eq!(
        worker.steps(created.target),
        [
            Step::CreateDisk,
            Step::CreateNetwork,
            Step::StartVm,
            Step::WaitReady
        ]
    );
    let environment = environment_of(&boxface, &alice, &created).await;
    assert_eq!(environment.observed, ObservedState::Running);
    assert_eq!(environment.desired, DesiredState::Running);
}

#[tokio::test]
async fn operations_on_one_environment_run_one_at_a_time_in_order() {
    let worker = FakeWorker::new();
    worker.hold(Step::WaitReady);
    let boxface = boxface_on(&worker).await;
    let alice = principal("alice");
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    let stop = boxface.stop(&alice, created.target, None).await.unwrap();
    // The create is waiting on its last step; the stop waits for it.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let queued = boxface
        .store()
        .operation(&alice.owner, stop.id)
        .await
        .unwrap();
    assert_eq!(queued.unwrap().state, OperationState::Queued);
    assert_eq!(
        environment_of(&boxface, &alice, &created).await.desired,
        DesiredState::Stopped
    );

    worker.release(Step::WaitReady, 1);
    assert_eq!(
        finished(&boxface, &alice, stop.id).await.state,
        OperationState::Succeeded
    );
    assert_eq!(
        worker.steps(created.target),
        [
            Step::CreateDisk,
            Step::CreateNetwork,
            Step::StartVm,
            Step::WaitReady,
            Step::StopVm,
            Step::RemoveNetwork
        ]
    );
    assert_eq!(
        environment_of(&boxface, &alice, &created).await.observed,
        ObservedState::stopped()
    );
}

#[tokio::test]
async fn a_failed_start_is_cleaned_up_and_left_stopped() {
    let worker = FakeWorker::new();
    worker.fail(Step::WaitReady, "no answer");
    let boxface = boxface_on(&worker).await;
    let alice = principal("alice");
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    let created = finished(&boxface, &alice, created.id).await;
    let error = OperationError::Step {
        step: Step::WaitReady,
        message: "no answer".into(),
    };
    assert_eq!(
        created.state,
        OperationState::Failed {
            error: error.clone()
        }
    );
    assert_eq!(
        worker.steps(created.target)[4..],
        [Step::StopVm, Step::RemoveNetwork]
    );
    let environment = environment_of(&boxface, &alice, &created).await;
    assert_eq!(
        environment.observed,
        ObservedState::Stopped {
            cause: Some(StopCause::StartFailed {
                message: error.to_string()
            })
        }
    );
    assert_eq!(environment.desired, DesiredState::Stopped);
}

#[tokio::test]
async fn a_failed_clean_up_leaves_an_error() {
    let worker = FakeWorker::new();
    worker.fail(Step::WaitReady, "no answer");
    worker.fail(Step::StopVm, "stuck");
    let boxface = boxface_on(&worker).await;
    let alice = principal("alice");
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    let created = finished(&boxface, &alice, created.id).await;
    assert_eq!(
        environment_of(&boxface, &alice, &created).await.observed,
        ObservedState::Error {
            message: "wait_ready: no answer".into()
        }
    );
}

#[tokio::test]
async fn an_unavailable_worker_is_tried_again_only_when_asked() {
    let alice = principal("alice");

    let worker = FakeWorker::new();
    worker.unavailable(2);
    let boxface = builder(&worker)
        .await
        .retry_every(Duration::from_millis(10))
        .build();
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    let created = finished(&boxface, &alice, created.id).await;
    assert_eq!(created.state, OperationState::Succeeded);
    assert_eq!(worker.steps(created.target)[..3], [Step::CreateDisk; 3]);

    let worker = FakeWorker::new();
    worker.unavailable(1);
    let boxface = boxface_on(&worker).await;
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    let created = finished(&boxface, &alice, created.id).await;
    let OperationState::Failed {
        error: OperationError::Step { step, message },
    } = created.state
    else {
        panic!("expected a failed step, got {:?}", created.state);
    };
    assert_eq!(step, Step::CreateDisk);
    assert!(message.contains("unavailable"), "{message}");
}

#[tokio::test]
async fn a_restart_runs_an_operation_again_from_the_first_step_not_done() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("boxface.db");
    let alice = principal("alice");

    // The first run gets as far as create_disk, then its process ends, as in a crash: it runs
    // in a runtime of its own, shut down while create_network is held.
    let first = FakeWorker::new();
    first.hold(Step::CreateNetwork);
    let created = {
        let (path, first, alice) = (path.clone(), first.clone(), alice.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let created = runtime.block_on(async {
                let store = SqliteStore::open(&path).await.unwrap();
                let boxface = Boxface::builder(store, first.clone(), NoSharing).build();
                let created = boxface.create(&alice, request("dev")).await.unwrap();
                while !first.steps(created.target).contains(&Step::CreateNetwork) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                created
            });
            runtime.shutdown_background();
            created
        })
        .join()
        .unwrap()
    };

    let second = FakeWorker::new();
    let boxface = Boxface::builder(
        SqliteStore::open(&path).await.unwrap(),
        second.clone(),
        NoSharing,
    )
    .build();
    boxface.kick().await.unwrap();
    let created = finished(&boxface, &alice, created.id).await;
    assert_eq!(created.state, OperationState::Succeeded);
    assert_eq!(
        second.steps(created.target),
        [Step::CreateNetwork, Step::StartVm, Step::WaitReady]
    );
}

#[tokio::test]
async fn a_request_sent_again_with_its_key_is_done_once() {
    let worker = FakeWorker::new();
    let boxface = boxface_on(&worker).await;
    let alice = principal("alice");
    let keyed = CreateRequest {
        idempotency_key: Some(IdempotencyKey::try_from("create-dev").unwrap()),
        ..request("dev")
    };
    let first = boxface.create(&alice, keyed.clone()).await.unwrap();
    finished(&boxface, &alice, first.id).await;
    let again = boxface.create(&alice, keyed.clone()).await.unwrap();
    assert_eq!(again.id, first.id);
    assert_eq!(again.state, OperationState::Succeeded);

    let other = CreateRequest {
        params: request("other").params,
        ..keyed
    };
    assert!(matches!(
        boxface.create(&alice, other).await,
        Err(Error::Refused(Refusal::KeyConflict))
    ));
    let listed = boxface.store().environments(&alice.owner).await.unwrap();
    assert_eq!(listed.len(), 1);
}

/// Bob may use Alice's environments, and nothing more.
#[derive(Debug)]
struct BobUses;

#[async_trait]
impl Access for BobUses {
    async fn environment(
        &self,
        principal: &Principal,
        _environment: &Environment,
    ) -> Result<Option<Role>, AccessError> {
        Ok((principal.owner.as_str() == "bob").then_some(Role::Use))
    }
}

#[tokio::test]
async fn access_decides_what_others_may_do() {
    let worker = FakeWorker::new();
    let store = SqliteStore::memory().await.unwrap();
    let boxface = Boxface::builder(store, worker.clone(), BobUses).build();
    let (alice, bob, carol) = (principal("alice"), principal("bob"), principal("carol"));
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    finished(&boxface, &alice, created.id).await;

    assert!(matches!(
        boxface.stop(&carol, created.target, None).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        boxface
            .delete(&bob, created.target, DiskDisposal::Retain, None)
            .await,
        Err(Error::NotAllowed)
    ));
    let stop = boxface.stop(&bob, created.target, None).await.unwrap();
    assert_eq!(stop.owner, alice.owner);
    finished(&boxface, &alice, stop.id).await;

    let audit = boxface.store().audit(&alice.owner).await.unwrap();
    let actions: Vec<_> = audit.iter().map(|e| (e.actor.as_str(), e.action)).collect();
    assert_eq!(
        actions,
        [("alice", AuditAction::Create), ("bob", AuditAction::Stop)]
    );
}

#[tokio::test]
async fn reconcile_stops_an_environment_whose_vm_is_gone() {
    let worker = FakeWorker::new();
    let boxface = boxface_on(&worker).await;
    let alice = principal("alice");
    let lost = boxface.create(&alice, request("lost")).await.unwrap();
    let kept = boxface.create(&alice, request("kept")).await.unwrap();
    finished(&boxface, &alice, lost.id).await;
    finished(&boxface, &alice, kept.id).await;

    worker.lose(lost.target);
    let stopped = boxface.reconcile().await.unwrap();
    assert_eq!(
        stopped.iter().map(|e| e.id).collect::<Vec<_>>(),
        [lost.target]
    );
    let environment = environment_of(&boxface, &alice, &lost).await;
    assert_eq!(
        environment.observed,
        ObservedState::Stopped {
            cause: Some(StopCause::VmLost)
        }
    );
    assert_eq!(environment.desired, DesiredState::Stopped);
    assert_eq!(worker.steps(lost.target).last(), Some(&Step::RemoveNetwork));
    assert_eq!(
        environment_of(&boxface, &alice, &kept).await.observed,
        ObservedState::Running
    );
    assert!(boxface.reconcile().await.unwrap().is_empty());
}

/// `Boxface` on a store whose calls a test can fail, with the store to fail them.
async fn faulty_on(worker: &FakeWorker) -> (Boxface, FaultyStore<SqliteStore>) {
    let store = FaultyStore::new(SqliteStore::memory().await.unwrap());
    let boxface = Boxface::builder(store.clone(), worker.clone(), NoSharing).build();
    (boxface, store)
}

/// Waits until the worker has started `step` on `id`.
async fn started(worker: &FakeWorker, id: boxface_core::EnvironmentId, step: Step) {
    for _ in 0..500 {
        if worker.calls().contains(&(step, id)) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{step:?} did not start");
}

/// Checks an operation is still unfinished a while after its runner stopped.
async fn left_unfinished(boxface: &Boxface, owner: &Principal, id: OperationId) {
    tokio::time::sleep(Duration::from_millis(100)).await;
    let operation = boxface
        .store()
        .operation(&owner.owner, id)
        .await
        .unwrap()
        .unwrap();
    assert!(!operation.state.is_finished(), "{:?}", operation.state);
}

#[tokio::test]
async fn a_step_the_store_failed_to_record_is_run_again_not_failed() {
    let worker = FakeWorker::new();
    worker.hold(Step::StartVm);
    let (boxface, store) = faulty_on(&worker).await;
    let alice = principal("alice");
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    started(&worker, created.target, Step::StartVm).await;

    // The VM starts, but the store can't record it.
    store.fail(Call::CompleteStep, 1);
    worker.release(Step::StartVm, 2);
    left_unfinished(&boxface, &alice, created.id).await;

    boxface.kick().await.unwrap();
    let created = finished(&boxface, &alice, created.id).await;
    assert_eq!(created.state, OperationState::Succeeded);
    assert_eq!(
        worker.steps(created.target),
        [
            Step::CreateDisk,
            Step::CreateNetwork,
            Step::StartVm,
            Step::StartVm,
            Step::WaitReady
        ]
    );
    assert_eq!(
        environment_of(&boxface, &alice, &created).await.observed,
        ObservedState::Running
    );
}

#[tokio::test]
async fn an_operation_the_store_failed_to_begin_or_finish_runs_at_the_next_kick() {
    let worker = FakeWorker::new();
    let (boxface, store) = faulty_on(&worker).await;
    let alice = principal("alice");

    store.fail(Call::Begin, 1);
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    left_unfinished(&boxface, &alice, created.id).await;
    boxface.kick().await.unwrap();
    assert_eq!(
        finished(&boxface, &alice, created.id).await.state,
        OperationState::Succeeded
    );

    store.fail(Call::Finish, 1);
    let stop = boxface.stop(&alice, created.target, None).await.unwrap();
    left_unfinished(&boxface, &alice, stop.id).await;
    boxface.kick().await.unwrap();
    assert_eq!(
        finished(&boxface, &alice, stop.id).await.state,
        OperationState::Succeeded
    );
    assert_eq!(
        environment_of(&boxface, &alice, &created).await.observed,
        ObservedState::stopped()
    );
}

#[tokio::test]
async fn a_store_failure_that_ends_a_run_is_reported() {
    let worker = FakeWorker::new();
    let store = FaultyStore::new(SqliteStore::memory().await.unwrap());
    let failures = Arc::new(std::sync::Mutex::new(Vec::new()));
    let boxface = Boxface::builder(store.clone(), worker.clone(), NoSharing)
        .on_store_failure({
            let failures = Arc::clone(&failures);
            move |failure| {
                failures.lock().unwrap().push((
                    failure.environment,
                    failure.operation,
                    failure.error.to_string(),
                ));
            }
        })
        .build();
    let alice = principal("alice");

    store.fail(Call::Begin, 1);
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    left_unfinished(&boxface, &alice, created.id).await;
    for _ in 0..500 {
        if !failures.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let failures = failures.lock().unwrap().clone();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].0, created.target);
    assert_eq!(failures[0].1, Some(created.id));
}

#[tokio::test]
async fn a_request_that_came_while_reconcile_failed_still_runs() {
    let worker = FakeWorker::new();
    let (boxface, store) = faulty_on(&worker).await;
    let alice = principal("alice");
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    finished(&boxface, &alice, created.id).await;

    // Reconcile holds the environment while it removes a lost VM's network.
    worker.lose(created.target);
    worker.hold(Step::RemoveNetwork);
    let reconciling = {
        let boxface = boxface.clone();
        tokio::spawn(async move { boxface.reconcile().await })
    };
    started(&worker, created.target, Step::RemoveNetwork).await;
    let delete = boxface
        .delete(&alice, created.target, DiskDisposal::Retain, None)
        .await
        .unwrap();

    // Then the store fails to mark it stopped.
    store.fail(Call::StopLost, 1);
    worker.release(Step::RemoveNetwork, 3);
    assert!(reconciling.await.unwrap().is_err());
    assert_eq!(
        finished(&boxface, &alice, delete.id).await.state,
        OperationState::Succeeded
    );
}

#[tokio::test]
async fn a_create_over_the_limits_is_refused() {
    let worker = FakeWorker::new();
    let boxface = builder(&worker)
        .await
        .limits(Limits {
            vcpus: Some(3),
            ..Limits::default()
        })
        .build();
    let alice = principal("alice");
    boxface.create(&alice, request("a")).await.unwrap();
    assert!(matches!(
        boxface.create(&alice, request("b")).await,
        Err(Error::Refused(Refusal::OverCapacity {
            resource: Resource::Vcpus,
            would_be: 4,
            limit: 3
        }))
    ));
}

/// A host where one environment of `request`'s fits at a time.
fn room_for_one() -> HostMemory {
    HostMemory {
        total: 4 << 30,
        available: 4 << 30,
        reserve: 1 << 30,
        overhead: 256 << 20,
        ..HostMemory::default()
    }
}

/// The same with one running.
fn full() -> HostMemory {
    HostMemory {
        vms: 1,
        vms_promised: (2 << 30) + (256 << 20),
        ..room_for_one()
    }
}

fn no_memory(outcome: Result<Operation, Error>) -> bool {
    matches!(
        outcome,
        Err(Error::Refused(Refusal::NoMemory(NoMemory::Promised { .. })))
    )
}

#[tokio::test]
async fn what_the_host_has_no_memory_for_is_refused_before_anything_is_made() {
    let worker = FakeWorker::new();
    let boxface = boxface_on(&worker).await;
    let alice = principal("alice");
    worker.set_memory(room_for_one());
    let mut first = request("first");
    first.idempotency_key = Some("first".parse().unwrap());
    let created = boxface.create(&alice, first.clone()).await.unwrap();
    finished(&boxface, &alice, created.id).await;

    worker.set_memory(full());
    assert!(no_memory(boxface.create(&alice, request("second")).await));
    assert_eq!(boxface.environments(&alice).await.unwrap().len(), 1);
    // The memory the first holds doesn't refuse the request that made it, nor a start of it.
    let again = boxface.create(&alice, first).await.unwrap();
    assert_eq!(again.id, created.id);
    let start = boxface.start(&alice, created.target, None).await.unwrap();
    assert_eq!(
        finished(&boxface, &alice, start.id).await.state,
        OperationState::Succeeded
    );

    let stop = boxface.stop(&alice, created.target, None).await.unwrap();
    finished(&boxface, &alice, stop.id).await;
    assert!(no_memory(boxface.start(&alice, created.target, None).await));
    worker.set_memory(room_for_one());
    boxface.start(&alice, created.target, None).await.unwrap();
}

#[tokio::test]
async fn a_worker_that_cant_say_what_memory_there_is_refuses_nothing_early() {
    let worker = FakeWorker::new();
    let boxface = boxface_on(&worker).await;
    let alice = principal("alice");
    assert!(boxface.memory().await.is_err());
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    assert_eq!(
        finished(&boxface, &alice, created.id).await.state,
        OperationState::Succeeded
    );
}

#[tokio::test]
async fn reconcile_says_a_vm_ran_out_of_memory() {
    let worker = FakeWorker::new();
    let boxface = boxface_on(&worker).await;
    let alice = principal("alice");
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    finished(&boxface, &alice, created.id).await;
    worker.run_out_of_memory(created.target);
    let stopped = boxface.reconcile().await.unwrap();
    assert_eq!(
        stopped.first().map(|e| &e.observed),
        Some(&ObservedState::Stopped {
            cause: Some(StopCause::OutOfMemory)
        })
    );
}

#[tokio::test]
async fn a_watch_sees_each_step_as_it_is_done_then_the_end() {
    let worker = FakeWorker::new();
    worker.hold(Step::WaitReady);
    let boxface = boxface_on(&worker).await;
    let alice = principal("alice");
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    let mut watch = boxface.watch(&alice, created.id).await.unwrap();
    let steps = [Step::CreateDisk, Step::CreateNetwork, Step::StartVm];
    for (number, step) in (1..).zip(steps) {
        assert_eq!(
            watch.next().await.unwrap(),
            Some(Progress::Step { number, step })
        );
    }
    // Nothing more until the held step is let through.
    let waiting = tokio::time::timeout(Duration::from_millis(100), watch.next()).await;
    assert!(waiting.is_err(), "{waiting:?}");
    worker.release(Step::WaitReady, 1);
    assert_eq!(
        watch.next().await.unwrap(),
        Some(Progress::Step {
            number: 4,
            step: Step::WaitReady
        })
    );
    let Some(Progress::Finished(operation)) = watch.next().await.unwrap() else {
        panic!("expected the end");
    };
    assert_eq!(operation.state, OperationState::Succeeded);
    assert_eq!(watch.next().await.unwrap(), None);
}

#[tokio::test]
async fn a_late_watch_gets_what_it_missed_and_can_resume() {
    let worker = FakeWorker::new();
    let boxface = boxface_on(&worker).await;
    let alice = principal("alice");
    let created = boxface.create(&alice, request("dev")).await.unwrap();
    finished(&boxface, &alice, created.id).await;

    let mut late = boxface.watch(&alice, created.id).await.unwrap();
    let mut numbers = Vec::new();
    while let Some(progress) = late.next().await.unwrap() {
        match progress {
            Progress::Step { number, .. } => numbers.push(number),
            Progress::Finished(operation) => assert!(operation.state.is_finished()),
        }
    }
    assert_eq!(numbers, [1, 2, 3, 4]);

    let mut resumed = boxface
        .watch(&alice, created.id)
        .await
        .unwrap()
        .resume_after(3);
    assert_eq!(
        resumed.next().await.unwrap(),
        Some(Progress::Step {
            number: 4,
            step: Step::WaitReady
        })
    );
}

#[tokio::test]
async fn no_one_watches_or_reads_another_owners_operation() {
    let worker = FakeWorker::new();
    let boxface = boxface_on(&worker).await;
    let created = boxface
        .create(&principal("alice"), request("dev"))
        .await
        .unwrap();
    let bob = principal("bob");
    assert!(matches!(
        boxface.watch(&bob, created.id).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        boxface.operation(&bob, created.id).await,
        Err(Error::NotFound)
    ));
    assert!(boxface.environments(&bob).await.unwrap().is_empty());
    assert_eq!(
        boxface
            .environments(&principal("alice"))
            .await
            .unwrap()
            .len(),
        1
    );
}

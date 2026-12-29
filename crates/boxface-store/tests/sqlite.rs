//! `SqliteStore` against `StoreChecks`, in memory and in a file.

#![allow(clippy::unwrap_used, clippy::expect_used)] // Tests may fail by panicking.

use boxface_core::{LifecycleStore, Step, Timestamp};
use boxface_store::SqliteStore;
use boxface_testing::{CatalogChecks, SecretChecks, StoreChecks};

#[tokio::test]
async fn an_in_memory_store_passes_the_store_checks() {
    let report = StoreChecks::run(|| async { SqliteStore::memory().await.unwrap() }).await;
    report.assert_passed();
    assert_eq!(report.passed().len(), 24);
}

#[tokio::test]
async fn an_in_memory_store_passes_the_catalog_checks() {
    let report = CatalogChecks::run(|| async { SqliteStore::memory().await.unwrap() }).await;
    report.assert_passed();
    assert_eq!(report.passed().len(), 18);
}

#[tokio::test]
async fn an_in_memory_store_passes_the_secret_checks() {
    let report = SecretChecks::run(|| async { SqliteStore::memory().await.unwrap() }).await;
    report.assert_passed();
    assert_eq!(report.passed().len(), 5);
}

#[tokio::test]
async fn a_file_keeps_what_was_running_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("boxface.db");
    let store = SqliteStore::open(&path).await.unwrap();
    let report = StoreChecks::run(|| {
        let path = dir
            .path()
            .join(format!("{}.db", boxface_core::OperationId::new()));
        async move { SqliteStore::open(&path).await.unwrap() }
    })
    .await;
    report.assert_passed();

    let owner = boxface_core::OwnerId::try_from("alice").unwrap();
    let name = boxface_core::EnvironmentName::try_from("dev").unwrap();
    let kind = boxface_core::OperationKind::Create(boxface_core::CreateParams {
        name,
        image: boxface_testing::image_id(0),
        profile: None,
        resources: boxface_core::Resources {
            vcpus: 1.try_into().unwrap(),
            memory: 512.try_into().unwrap(),
            disk: 1.try_into().unwrap(),
        },
    });
    let submission = boxface_core::Submission {
        actor: owner.clone(),
        owner,
        target: boxface_core::EnvironmentId::new(),
        request_hash: boxface_core::RequestHash::of(b"create"),
        kind,
        idempotency_key: None,
        limits: boxface_core::Limits::default(),
        memory: Ok(()),
        // What a store keeps: times to the microsecond.
        at: Timestamp::from_microsecond(Timestamp::now().as_microsecond()).unwrap(),
    };
    let boxface_core::Submitted::New(operation) = store.submit(submission).await.unwrap() else {
        panic!("expected a new operation");
    };
    store.begin(operation.id, Timestamp::now()).await.unwrap();
    store
        .complete_step(operation.id, Step::CreateDisk, Timestamp::now())
        .await
        .unwrap();
    drop(store);

    let store = SqliteStore::open(&path).await.unwrap();
    let unfinished = store.unfinished().await.unwrap();
    assert_eq!(
        unfinished,
        vec![boxface_core::Operation {
            state: boxface_core::OperationState::Running,
            updated_at: unfinished[0].updated_at,
            ..operation.clone()
        }]
    );
    assert_eq!(
        store.steps_done(operation.id).await.unwrap(),
        vec![Step::CreateDisk]
    );
}

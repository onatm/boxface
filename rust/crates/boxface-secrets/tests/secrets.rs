//! Secrets over the SQLite store with a key file: what is stored, and who may change what.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use boxface_core::{OwnerId, Principal};
use boxface_secrets::{Bindings, KeyFile, Saved, SecretName, SecretValue, Secrets, SecretsError};
use boxface_store::SqliteStore;

fn principal(owner: &str) -> Principal {
    Principal {
        owner: OwnerId::try_from(owner).unwrap(),
    }
}

fn bindings(json: &str) -> Bindings {
    serde_json::from_str(json).unwrap()
}

fn name(name: &str) -> SecretName {
    SecretName::try_from(name).unwrap()
}

#[tokio::test]
async fn a_value_is_stored_only_sealed() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("boxface.db");
    let keeper = KeyFile::create(&dir.path().join("secrets.key")).unwrap();
    let secrets = Secrets::new(SqliteStore::open(&database).await.unwrap(), keeper);
    let value = SecretValue::try_from("ghp_the-value-itself-0123456789").unwrap();
    let saved = secrets
        .save(
            &principal("alice"),
            &name("github"),
            &value,
            &bindings(r#"[{"consumer": "gh", "variable": "GH_TOKEN"}]"#),
        )
        .await
        .unwrap();
    assert!(matches!(saved, Saved::New(_)));
    drop(secrets);

    let mut stored = Vec::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.to_string_lossy().contains("boxface.db") {
            stored.extend(std::fs::read(path).unwrap());
        }
    }
    assert!(!stored.is_empty());
    let needle = value.expose().as_bytes();
    assert!(
        !stored.windows(needle.len()).any(|w| w == needle),
        "the value is in the database"
    );
}

#[tokio::test]
async fn a_secret_is_saved_bound_and_removed_by_its_owner() {
    let dir = tempfile::tempdir().unwrap();
    let keeper = KeyFile::create(&dir.path().join("secrets.key")).unwrap();
    let secrets = Secrets::new(SqliteStore::memory().await.unwrap(), keeper);
    let (alice, bob) = (principal("alice"), principal("bob"));
    let github = name("github");
    let value = SecretValue::try_from("ghp_1").unwrap();
    let gh = bindings(r#"[{"consumer": "gh", "variable": "GH_TOKEN"}]"#);

    let Saved::New(made) = secrets.save(&alice, &github, &value, &gh).await.unwrap() else {
        panic!("expected a new secret");
    };
    assert_eq!(made.bindings, gh);
    let Saved::Replaced(_) = secrets.save(&alice, &github, &value, &gh).await.unwrap() else {
        panic!("expected the secret replaced");
    };

    let taken = secrets
        .save(&alice, &name("work"), &value, &gh)
        .await
        .unwrap_err();
    assert!(
        matches!(&taken, SecretsError::BindingTaken(taken) if taken.by == github),
        "{taken}"
    );
    assert_eq!(
        taken.to_string(),
        "GH_TOKEN for gh is bound by secret github; unbind it there first"
    );

    let session = bindings(r#"[{"consumer": "session", "variable": "GITHUB_TOKEN"}]"#);
    let bound = secrets.bind(&alice, &github, &session).await.unwrap();
    assert_eq!(bound.bindings, session);

    assert!(matches!(
        secrets.secret(&bob, &github).await,
        Err(SecretsError::NoSuchSecret(_))
    ));
    assert!(matches!(
        secrets.bind(&bob, &github, &session).await,
        Err(SecretsError::NoSuchSecret(_))
    ));
    assert!(matches!(
        secrets.remove(&bob, &github).await,
        Err(SecretsError::NoSuchSecret(_))
    ));

    secrets.remove(&alice, &github).await.unwrap();
    assert!(secrets.secrets(&alice).await.unwrap().is_empty());
}

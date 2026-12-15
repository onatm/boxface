//! Secrets over the SQLite store with a key file: what is stored, and who may change what.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use boxface_core::{OwnerId, Principal};
use boxface_secrets::{Given, KeyFile, Saved, Scope, SecretValue, Secrets, SecretsError, Variable};
use boxface_store::SqliteStore;

fn principal(owner: &str) -> Principal {
    Principal {
        owner: OwnerId::try_from(owner).unwrap(),
    }
}

fn variable(name: &str) -> Variable {
    Variable::try_from(name).unwrap()
}

fn only(commands: &str) -> Scope {
    Scope::Only(commands.parse().unwrap())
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
            &variable("GH_TOKEN"),
            &value,
            &only("gh"),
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
async fn a_secret_is_saved_scoped_and_removed_by_its_owner() {
    let dir = tempfile::tempdir().unwrap();
    let keeper = KeyFile::create(&dir.path().join("secrets.key")).unwrap();
    let secrets = Secrets::new(SqliteStore::memory().await.unwrap(), keeper);
    let (alice, bob) = (principal("alice"), principal("bob"));
    let gh_token = variable("GH_TOKEN");
    let value = SecretValue::try_from("ghp_1").unwrap();

    let Saved::New(made) = secrets
        .save(&alice, &gh_token, &value, &only("gh"))
        .await
        .unwrap()
    else {
        panic!("expected a new secret");
    };
    assert_eq!(made.scope, only("gh"));
    let Saved::Replaced(_) = secrets
        .save(&alice, &gh_token, &value, &Scope::Everywhere)
        .await
        .unwrap()
    else {
        panic!("expected the secret replaced");
    };

    let scoped = secrets
        .scope(&alice, &gh_token, &only("gh git"))
        .await
        .unwrap();
    assert_eq!(scoped.scope.to_string(), "only gh git");

    assert!(matches!(
        secrets.secret(&bob, &gh_token).await,
        Err(SecretsError::NoSuchSecret(_))
    ));
    let refused = secrets
        .scope(&bob, &gh_token, &Scope::Everywhere)
        .await
        .unwrap_err();
    assert_eq!(refused.to_string(), "no secret is GH_TOKEN");
    assert!(matches!(
        secrets.remove(&bob, &gh_token).await,
        Err(SecretsError::NoSuchSecret(_))
    ));

    secrets.remove(&alice, &gh_token).await.unwrap();
    assert!(secrets.secrets(&alice).await.unwrap().is_empty());
}

#[tokio::test]
async fn secrets_open_for_their_owner_and_changes_wake_whoever_gives_them() {
    let dir = tempfile::tempdir().unwrap();
    let keeper = KeyFile::create(&dir.path().join("secrets.key")).unwrap();
    let store = SqliteStore::open(&dir.path().join("boxface.db"))
        .await
        .unwrap();
    let secrets = Secrets::new(store, keeper);
    let alice = principal("alice");
    let mut changes = secrets.changes();
    changes.borrow_and_update();

    for (name, value, scope) in [
        ("GH_TOKEN", "ghp_1", only("gh git")),
        ("NPM_TOKEN", "npm_2", only("npm")),
        ("OPENAI_API_KEY", "sk_3", Scope::Everywhere),
    ] {
        secrets
            .save(&alice, &variable(name), &value.try_into().unwrap(), &scope)
            .await
            .unwrap();
    }
    assert!(changes.has_changed().unwrap(), "a save wakes them");

    let opened = secrets.opened(&alice).await.unwrap();
    let shown = |given: &[Given]| {
        given
            .iter()
            .map(|g| format!("{}={}", g.variable, g.value.expose()))
            .collect::<Vec<_>>()
    };
    assert_eq!(shown(&opened.everywhere), ["OPENAI_API_KEY=sk_3"]);
    let commands: Vec<_> = opened
        .commands
        .iter()
        .map(|(command, given)| (command.to_string(), shown(given)))
        .collect();
    assert_eq!(
        commands,
        [
            ("gh".to_owned(), vec!["GH_TOKEN=ghp_1".to_owned()]),
            ("git".to_owned(), vec!["GH_TOKEN=ghp_1".to_owned()]),
            ("npm".to_owned(), vec!["NPM_TOKEN=npm_2".to_owned()]),
        ]
    );
    // No one else's.
    let bob = secrets.opened(&principal("bob")).await.unwrap();
    assert!(bob.everywhere.is_empty() && bob.commands.is_empty());

    changes.borrow_and_update();
    secrets
        .scope(&alice, &variable("NPM_TOKEN"), &Scope::Everywhere)
        .await
        .unwrap();
    assert!(
        changes.has_changed().unwrap(),
        "a change of scope wakes them"
    );
    changes.borrow_and_update();
    for name in ["GH_TOKEN", "NPM_TOKEN", "OPENAI_API_KEY"] {
        secrets.remove(&alice, &variable(name)).await.unwrap();
    }
    assert!(changes.has_changed().unwrap(), "a remove wakes them");
    let opened = secrets.opened(&alice).await.unwrap();
    assert!(opened.everywhere.is_empty() && opened.commands.is_empty());
}

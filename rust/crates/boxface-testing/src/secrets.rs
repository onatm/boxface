//! `SecretChecks`: what every `SecretStore` must do, checked the same way for each backend.

use std::future::Future;

use boxface_secrets::{
    Binding, Bindings, Bound, Sealed, SealedSecret, Secret, SecretName, SecretStore, Stored, Taken,
};

use crate::Report;
use crate::store::{Outcome, eq, failed, now, owner};

/// Runs every check against a secret store, each on a fresh one from `fresh`.
///
/// ```no_run
/// use boxface_secrets::SecretStore;
/// use boxface_testing::SecretChecks;
///
/// async fn check<S: SecretStore + 'static>(fresh: impl Fn() -> S) {
///     SecretChecks::run(|| async { fresh() }).await.assert_passed();
/// }
/// ```
#[derive(Debug)]
pub struct SecretChecks;

type CheckFuture = std::pin::Pin<Box<dyn Future<Output = Outcome> + Send>>;
type Check<S> = (&'static str, fn(S) -> CheckFuture);

macro_rules! checks {
    ($($name:ident),* $(,)?) => {
        fn all<S: SecretStore + 'static>() -> Vec<Check<S>> {
            vec![$((stringify!($name), |store: S| Box::pin($name(store)) as CheckFuture)),*]
        }
    };
}

checks!(
    a_secret_is_saved_replaced_and_removed,
    bindings_are_replaced_and_the_value_kept,
    a_binding_belongs_to_one_secret,
    a_secret_never_saved_is_not_found,
    no_owner_sees_another_owners_secrets,
    bound_secrets_come_with_their_sealed_values,
);

impl SecretChecks {
    /// Runs every check, each against a fresh store, and reports what failed.
    pub async fn run<S, F, Fut>(fresh: F) -> Report
    where
        S: SecretStore + 'static,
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

async fn bound_secrets_come_with_their_sealed_values(store: impl SecretStore) -> Outcome {
    let alice = owner("alice");
    let at = now();
    let gh = bindings(&[("gh", "GH_TOKEN"), ("session", "GITHUB_TOKEN")]);
    for (secret, value, bound) in [
        ("github", 1, gh.clone()),
        ("unused", 2, Bindings::default()),
    ] {
        store
            .save_secret(&alice, &name(secret), &sealed(value), &bound, at)
            .await
            .map_err(failed)
            .and_then(saved)?;
    }
    store
        .save_secret(
            &owner("bob"),
            &name("npm"),
            &sealed(3),
            &bindings(&[("npm", "NPM_TOKEN")]),
            at,
        )
        .await
        .map_err(failed)
        .and_then(saved)?;
    eq(
        "alice's bound secrets, without the unbound one or bob's",
        store.bound_secrets(&alice).await.map_err(failed)?,
        vec![SealedSecret {
            name: name("github"),
            sealed: sealed(1),
            bindings: gh,
        }],
    )?;
    eq(
        "an owner with none",
        store.bound_secrets(&owner("carol")).await.map_err(failed)?,
        vec![],
    )
}

fn name(name: &str) -> SecretName {
    SecretName::try_from(name).unwrap_or_else(|_| unreachable!("a valid name"))
}

fn binding(consumer: &str, variable: &str) -> Binding {
    Binding {
        consumer: consumer
            .parse()
            .unwrap_or_else(|_| unreachable!("a valid consumer")),
        variable: variable
            .parse()
            .unwrap_or_else(|_| unreachable!("a valid variable")),
    }
}

fn bindings(list: &[(&str, &str)]) -> Bindings {
    let list = list
        .iter()
        .map(|(consumer, variable)| binding(consumer, variable))
        .collect::<Vec<_>>();
    Bindings::try_from(list).unwrap_or_else(|_| unreachable!("each once"))
}

/// Bytes a keeper might have sealed; the store keeps them as they are.
fn sealed(n: u8) -> Sealed {
    Sealed::from_bytes(vec![n; 40])
}

fn saved(stored: Stored) -> Result<Secret, String> {
    match stored {
        Stored::New(secret) | Stored::Replaced(secret) => Ok(secret),
        Stored::Taken(taken) => Err(format!("expected it saved, got {taken:?} taken")),
    }
}

async fn a_secret_is_saved_replaced_and_removed(store: impl SecretStore) -> Outcome {
    let alice = owner("alice");
    let github = name("github");
    let gh = bindings(&[("gh", "GH_TOKEN"), ("session", "GITHUB_TOKEN")]);
    let at = now();
    let stored = store
        .save_secret(&alice, &github, &sealed(1), &gh, at)
        .await
        .map_err(failed)?;
    let made = Secret {
        name: github.clone(),
        bindings: gh.clone(),
        created_at: at,
        updated_at: at,
    };
    eq("saving it", stored, Stored::New(made.clone()))?;
    eq(
        "reading it",
        store.secret(&alice, &github).await.map_err(failed)?,
        Some(made.clone()),
    )?;

    let later = second_after(at);
    let fewer = bindings(&[("gh", "GH_TOKEN")]);
    let stored = store
        .save_secret(&alice, &github, &sealed(2), &fewer, later)
        .await
        .map_err(failed)?;
    let replaced = Secret {
        name: github.clone(),
        bindings: fewer,
        created_at: at,
        updated_at: later,
    };
    eq(
        "saving it again",
        stored,
        Stored::Replaced(replaced.clone()),
    )?;
    eq(
        "the secrets",
        store.secrets(&alice).await.map_err(failed)?,
        vec![replaced.clone()],
    )?;

    eq(
        "removing it",
        store.remove_secret(&alice, &github).await.map_err(failed)?,
        Some(replaced),
    )?;
    eq(
        "removing it again",
        store.remove_secret(&alice, &github).await.map_err(failed)?,
        None,
    )?;
    eq(
        "the secrets",
        store.secrets(&alice).await.map_err(failed)?,
        vec![],
    )
}

async fn bindings_are_replaced_and_the_value_kept(store: impl SecretStore) -> Outcome {
    let alice = owner("alice");
    let github = name("github");
    let at = now();
    store
        .save_secret(
            &alice,
            &github,
            &sealed(1),
            &bindings(&[("gh", "GH_TOKEN")]),
            at,
        )
        .await
        .map_err(failed)
        .and_then(saved)?;
    let later = second_after(at);
    let other = bindings(&[("git", "GH_TOKEN"), ("session", "GITHUB_TOKEN")]);
    let bound = store
        .bind_secret(&alice, &github, &other, later)
        .await
        .map_err(failed)?;
    eq(
        "binding it",
        bound,
        Bound::Bound(Secret {
            name: github.clone(),
            bindings: other,
            created_at: at,
            updated_at: later,
        }),
    )?;
    let none = Bindings::default();
    let unbound = store
        .bind_secret(&alice, &github, &none, later)
        .await
        .map_err(failed)?;
    let Bound::Bound(unbound) = unbound else {
        return Err(format!("expected it bound to nothing, got {unbound:?}"));
    };
    eq("its bindings", unbound.bindings, none)?;
    eq(
        "binding a secret never saved",
        store
            .bind_secret(&alice, &name("other"), &Bindings::default(), later)
            .await
            .map_err(failed)?,
        Bound::NotFound,
    )
}

async fn a_binding_belongs_to_one_secret(store: impl SecretStore) -> Outcome {
    let alice = owner("alice");
    let (github, work) = (name("github"), name("work"));
    let token = bindings(&[("gh", "GH_TOKEN")]);
    let first = store
        .save_secret(&alice, &github, &sealed(1), &token, now())
        .await
        .map_err(failed)
        .and_then(saved)?;
    let taken = Taken {
        binding: binding("gh", "GH_TOKEN"),
        by: github.clone(),
    };
    let both = bindings(&[("gh", "GH_TOKEN"), ("session", "WORK_TOKEN")]);
    eq(
        "saving another with it",
        store
            .save_secret(&alice, &work, &sealed(2), &both, now())
            .await
            .map_err(failed)?,
        Stored::Taken(taken.clone()),
    )?;
    eq(
        "the other, never saved",
        store.secret(&alice, &work).await.map_err(failed)?,
        None,
    )?;
    store
        .save_secret(&alice, &work, &sealed(2), &Bindings::default(), now())
        .await
        .map_err(failed)
        .and_then(saved)?;
    eq(
        "binding another with it",
        store
            .bind_secret(&alice, &work, &both, now())
            .await
            .map_err(failed)?,
        Bound::Taken(taken),
    )?;
    eq(
        "the other's bindings, unchanged",
        store
            .secret(&alice, &work)
            .await
            .map_err(failed)?
            .map(|secret| secret.bindings),
        Some(Bindings::default()),
    )?;
    eq(
        "the first, unchanged",
        store.secret(&alice, &github).await.map_err(failed)?,
        Some(first),
    )?;
    // The same secret binds what it has again; once it is removed, another may.
    store
        .save_secret(&alice, &github, &sealed(3), &token, now())
        .await
        .map_err(failed)
        .and_then(saved)?;
    store.remove_secret(&alice, &github).await.map_err(failed)?;
    let rebound = store
        .bind_secret(&alice, &work, &both, now())
        .await
        .map_err(failed)?;
    let Bound::Bound(rebound) = rebound else {
        return Err(format!("expected the binding free, got {rebound:?}"));
    };
    eq("the other's bindings", rebound.bindings, both)
}

async fn a_secret_never_saved_is_not_found(store: impl SecretStore) -> Outcome {
    let alice = owner("alice");
    let github = name("github");
    eq(
        "reading it",
        store.secret(&alice, &github).await.map_err(failed)?,
        None,
    )?;
    eq(
        "removing it",
        store.remove_secret(&alice, &github).await.map_err(failed)?,
        None,
    )
}

async fn no_owner_sees_another_owners_secrets(store: impl SecretStore) -> Outcome {
    let (alice, bob) = (owner("alice"), owner("bob"));
    let github = name("github");
    let token = bindings(&[("gh", "GH_TOKEN")]);
    store
        .save_secret(&alice, &github, &sealed(1), &token, now())
        .await
        .map_err(failed)
        .and_then(saved)?;
    eq(
        "bob's secrets",
        store.secrets(&bob).await.map_err(failed)?,
        vec![],
    )?;
    eq(
        "bob reading alice's",
        store.secret(&bob, &github).await.map_err(failed)?,
        None,
    )?;
    // Bob has his own of the same name, with the same binding.
    let stored = store
        .save_secret(&bob, &github, &sealed(2), &token, now())
        .await
        .map_err(failed)?;
    let Stored::New(_) = stored else {
        return Err(format!("expected bob's own, got {stored:?}"));
    };
    eq(
        "bob removing his",
        store
            .remove_secret(&bob, &github)
            .await
            .map_err(failed)?
            .map(|secret| secret.name),
        Some(github.clone()),
    )?;
    eq(
        "alice's, still there",
        store
            .secret(&alice, &github)
            .await
            .map_err(failed)?
            .map(|secret| secret.bindings),
        Some(token),
    )
}

/// A second after `at`.
fn second_after(at: boxface_core::Timestamp) -> boxface_core::Timestamp {
    boxface_core::Timestamp::from_microsecond(at.as_microsecond() + 1_000_000)
        .unwrap_or_else(|_| unreachable!("in range"))
}

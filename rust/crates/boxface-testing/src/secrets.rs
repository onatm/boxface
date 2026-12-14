//! `SecretChecks`: what every `SecretStore` must do, checked the same way for each backend.

use std::future::Future;

use boxface_secrets::{Scope, Sealed, SealedSecret, Secret, SecretStore, Stored, Variable};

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
    its_scope_is_replaced_and_its_value_kept,
    a_secret_never_saved_is_not_found,
    no_owner_sees_another_owners_secrets,
    sealed_secrets_come_with_their_values_and_scopes,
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

fn variable(name: &str) -> Variable {
    Variable::try_from(name).unwrap_or_else(|_| unreachable!("a valid variable"))
}

fn only(commands: &str) -> Scope {
    Scope::Only(
        commands
            .parse()
            .unwrap_or_else(|_| unreachable!("valid commands")),
    )
}

/// Bytes a keeper might have sealed; the store keeps them as they are.
fn sealed(n: u8) -> Sealed {
    Sealed::from_bytes(vec![n; 40])
}

fn saved(stored: Stored) -> Secret {
    match stored {
        Stored::New(secret) | Stored::Replaced(secret) => secret,
    }
}

async fn a_secret_is_saved_replaced_and_removed(store: impl SecretStore) -> Outcome {
    let alice = owner("alice");
    let gh_token = variable("GH_TOKEN");
    let at = now();
    let stored = store
        .save_secret(&alice, &gh_token, &sealed(1), &only("gh git"), at)
        .await
        .map_err(failed)?;
    let made = Secret {
        variable: gh_token.clone(),
        scope: only("gh git"),
        created_at: at,
        updated_at: at,
    };
    eq("saving it", stored, Stored::New(made.clone()))?;
    eq(
        "reading it",
        store.secret(&alice, &gh_token).await.map_err(failed)?,
        Some(made.clone()),
    )?;

    let later = second_after(at);
    let stored = store
        .save_secret(&alice, &gh_token, &sealed(2), &Scope::Everywhere, later)
        .await
        .map_err(failed)?;
    let replaced = Secret {
        variable: gh_token.clone(),
        scope: Scope::Everywhere,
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
        store
            .remove_secret(&alice, &gh_token)
            .await
            .map_err(failed)?,
        Some(replaced),
    )?;
    eq(
        "removing it again",
        store
            .remove_secret(&alice, &gh_token)
            .await
            .map_err(failed)?,
        None,
    )?;
    eq(
        "the secrets",
        store.secrets(&alice).await.map_err(failed)?,
        vec![],
    )
}

async fn its_scope_is_replaced_and_its_value_kept(store: impl SecretStore) -> Outcome {
    let alice = owner("alice");
    let gh_token = variable("GH_TOKEN");
    let at = now();
    store
        .save_secret(&alice, &gh_token, &sealed(1), &only("gh"), at)
        .await
        .map_err(failed)
        .map(saved)?;
    let later = second_after(at);
    let scoped = store
        .scope_secret(&alice, &gh_token, &Scope::Everywhere, later)
        .await
        .map_err(failed)?;
    eq(
        "scoping it",
        scoped,
        Some(Secret {
            variable: gh_token.clone(),
            scope: Scope::Everywhere,
            created_at: at,
            updated_at: later,
        }),
    )?;
    let sealed_now = store.sealed_secrets(&alice).await.map_err(failed)?;
    eq(
        "its value",
        sealed_now.first().map(|s| s.sealed.clone()),
        Some(sealed(1)),
    )?;
    eq(
        "scoping a secret never saved",
        store
            .scope_secret(&alice, &variable("OTHER"), &Scope::Everywhere, later)
            .await
            .map_err(failed)?,
        None,
    )
}

async fn a_secret_never_saved_is_not_found(store: impl SecretStore) -> Outcome {
    let alice = owner("alice");
    eq(
        "reading it",
        store
            .secret(&alice, &variable("NEVER"))
            .await
            .map_err(failed)?,
        None,
    )?;
    eq(
        "removing it",
        store
            .remove_secret(&alice, &variable("NEVER"))
            .await
            .map_err(failed)?,
        None,
    )
}

async fn no_owner_sees_another_owners_secrets(store: impl SecretStore) -> Outcome {
    let (alice, bob) = (owner("alice"), owner("bob"));
    let gh_token = variable("GH_TOKEN");
    let at = now();
    store
        .save_secret(&alice, &gh_token, &sealed(1), &only("gh"), at)
        .await
        .map_err(failed)
        .map(saved)?;
    // Bob's secret for the same variable is his own.
    store
        .save_secret(&bob, &gh_token, &sealed(2), &Scope::Everywhere, at)
        .await
        .map_err(failed)
        .map(saved)?;
    eq(
        "alice's scope",
        store
            .secret(&alice, &gh_token)
            .await
            .map_err(failed)?
            .map(|s| s.scope),
        Some(only("gh")),
    )?;
    store.remove_secret(&bob, &gh_token).await.map_err(failed)?;
    eq(
        "alice's, after bob removed his",
        store.secrets(&alice).await.map_err(failed)?.len(),
        1,
    )?;
    eq("bob's", store.secrets(&bob).await.map_err(failed)?, vec![])
}

async fn sealed_secrets_come_with_their_values_and_scopes(store: impl SecretStore) -> Outcome {
    let alice = owner("alice");
    let at = now();
    for (name, n, scope) in [
        ("GH_TOKEN", 1, only("gh")),
        ("OPENAI_API_KEY", 2, Scope::Everywhere),
    ] {
        store
            .save_secret(&alice, &variable(name), &sealed(n), &scope, at)
            .await
            .map_err(failed)
            .map(saved)?;
    }
    store
        .save_secret(
            &owner("bob"),
            &variable("NPM_TOKEN"),
            &sealed(3),
            &only("npm"),
            at,
        )
        .await
        .map_err(failed)
        .map(saved)?;
    eq(
        "alice's, by variable, without bob's",
        store.sealed_secrets(&alice).await.map_err(failed)?,
        vec![
            SealedSecret {
                variable: variable("GH_TOKEN"),
                sealed: sealed(1),
                scope: only("gh"),
            },
            SealedSecret {
                variable: variable("OPENAI_API_KEY"),
                sealed: sealed(2),
                scope: Scope::Everywhere,
            },
        ],
    )?;
    eq(
        "an owner with none",
        store
            .sealed_secrets(&owner("carol"))
            .await
            .map_err(failed)?,
        vec![],
    )
}

fn second_after(at: boxface_core::Timestamp) -> boxface_core::Timestamp {
    boxface_core::Timestamp::from_microsecond(at.as_microsecond() + 1_000_000)
        .unwrap_or_else(|_| unreachable!("in range"))
}

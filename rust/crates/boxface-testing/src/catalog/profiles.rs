//! The checks of profiles, their revisions and drives.

use boxface_catalog::{
    BuildFailure, BuildInputs, BuildReport, CatalogStore, DriveState, Flake, Home, NamedTemplate,
    Packages, PendingBuild, ProfileChoice, ProfileName, ProfileRemoval, ProfileSpec, Revision,
    Saved, Template, Unfree,
};
use boxface_core::{
    CreateParams, EnvironmentId, EnvironmentName, LifecycleStore, OperationKind, OwnerId,
    ProfileDriveId, Timestamp,
};

use super::template_name;
use crate::image_id;
use crate::store::{Outcome, ensure, eq, failed, new, now, owner, resources, run, submission};

fn profile_name(name: &str) -> ProfileName {
    ProfileName::try_from(name).unwrap_or_else(|_| unreachable!("a valid name"))
}

/// A spec of the packages `packages`.
fn spec(packages: &[&str]) -> ProfileSpec {
    let packages = packages
        .iter()
        .map(|p| {
            p.parse()
                .unwrap_or_else(|_| unreachable!("a valid package"))
        })
        .collect::<Vec<_>>();
    ProfileSpec {
        home: Home::Packages(
            Packages::try_from(packages).unwrap_or_else(|_| unreachable!("few packages")),
        ),
        unfree: Unfree::Refused,
        dotfiles: None,
    }
}

/// What `owner`'s `spec` builds from, with a flake that stands for it.
fn inputs(owner: &OwnerId, spec: &ProfileSpec) -> BuildInputs {
    BuildInputs {
        owner: owner.clone(),
        flake: Flake {
            nix: format!("{spec:?}"),
            lock: "{}".into(),
            user: None,
        },
        dotfiles: None,
    }
}

/// `seconds` from now, or before it if negative.
fn later(seconds: i64) -> Timestamp {
    Timestamp::from_microsecond(now().as_microsecond() + seconds * 1_000_000)
        .unwrap_or_else(|_| unreachable!("in range"))
}

fn ready() -> DriveState {
    DriveState::Ready(BuildReport {
        home_path: "/nix/store/home".into(),
        closure_mib: 10,
        dotfiles_commit: None,
        log_tail: "built".into(),
    })
}

/// Saves `spec` as `owner`'s profile `name`, at `at`, and returns what the store did.
async fn save(
    store: &impl CatalogStore,
    owner: &OwnerId,
    name: &str,
    spec: &ProfileSpec,
    at: Timestamp,
) -> Result<Saved, String> {
    store
        .save_profile(owner, &profile_name(name), spec, &inputs(owner, spec), at)
        .await
        .map_err(failed)
}

/// The latest revision of a profile saved as new.
fn new_revision(saved: Saved) -> Result<Revision, String> {
    match saved {
        Saved::New(profile) => Ok(profile.latest),
        Saved::Unchanged(_) => Err(format!("expected a new revision, got {saved:?}")),
    }
}

fn unchanged_revision(saved: Saved) -> Result<Revision, String> {
    match saved {
        Saved::Unchanged(profile) => Ok(profile.latest),
        Saved::New(_) => Err(format!("expected no new revision, got {saved:?}")),
    }
}

async fn numbers(
    store: &impl CatalogStore,
    owner: &OwnerId,
    name: &str,
) -> Result<Vec<u32>, String> {
    Ok(store
        .revisions(owner, &profile_name(name))
        .await
        .map_err(failed)?
        .ok_or("the profile is gone")?
        .iter()
        .map(|revision| revision.number.get())
        .collect())
}

pub(super) async fn a_profile_is_saved_as_numbered_revisions(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let alice = owner("alice");
    let first = new_revision(save(&store, &alice, "dev", &spec(&["ripgrep"]), now()).await?)?;
    eq("the first revision's number", first.number.get(), 1)?;
    eq("its state", first.drive.state.clone(), DriveState::Pending)?;
    eq(
        "its drive",
        first.drive.id.clone(),
        inputs(&alice, &spec(&["ripgrep"])).drive(),
    )?;
    let again = unchanged_revision(save(&store, &alice, "dev", &spec(&["ripgrep"]), now()).await?)?;
    eq("saving it again", again.number.get(), 1)?;
    let second = new_revision(save(&store, &alice, "dev", &spec(&["fd"]), now()).await?)?;
    eq("the second revision's number", second.number.get(), 2)?;
    eq(
        "the revisions, newest first",
        numbers(&store, &alice, "dev").await?,
        vec![2, 1],
    )?;
    let profiles = store.profiles(&alice).await.map_err(failed)?;
    eq("the profiles", profiles.len(), 1)?;
    eq(
        "the listed revision",
        profiles[0].latest.clone(),
        second.clone(),
    )?;
    eq(
        "the profile read back",
        store
            .profile(&alice, &profile_name("dev"))
            .await
            .map_err(failed)?
            .map(|profile| profile.latest),
        Some(second),
    )
}

pub(super) async fn revisions_that_build_one_drive_share_it(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let alice = owner("alice");
    let first = new_revision(save(&store, &alice, "dev", &spec(&["ripgrep"]), now()).await?)?;
    store
        .set_drive_state(&first.drive.id, &ready(), now())
        .await
        .map_err(failed)?;
    new_revision(save(&store, &alice, "dev", &spec(&["fd"]), now()).await?)?;
    // Back to the first spec: a new revision, and its drive is ready already.
    let third = new_revision(save(&store, &alice, "dev", &spec(&["ripgrep"]), now()).await?)?;
    eq("the third revision's number", third.number.get(), 3)?;
    eq("its drive", third.drive.id, first.drive.id)?;
    eq("its state", third.drive.state, ready())?;
    // Another profile with the spec shares the drive too.
    let other = new_revision(save(&store, &alice, "other", &spec(&["ripgrep"]), now()).await?)?;
    eq("the other profile's state", other.drive.state, ready())
}

pub(super) async fn a_failed_or_pruned_drive_is_built_again_when_saved_again(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let alice = owner("alice");
    let first = new_revision(save(&store, &alice, "dev", &spec(&["ripgrep"]), now()).await?)?;
    let failure = BuildFailure {
        error: "no such package".into(),
        log_tail: "error".into(),
        dotfiles_commit: None,
    };
    store
        .set_drive_state(&first.drive.id, &DriveState::Failed(failure.clone()), now())
        .await
        .map_err(failed)?;
    let read = store
        .profile(&alice, &profile_name("dev"))
        .await
        .map_err(failed)?
        .ok_or("the profile is gone")?;
    eq(
        "the failed state",
        read.latest.drive.state,
        DriveState::Failed(failure),
    )?;
    let again = unchanged_revision(save(&store, &alice, "dev", &spec(&["ripgrep"]), now()).await?)?;
    eq(
        "saved again after failing",
        again.drive.state,
        DriveState::Pending,
    )?;
    store
        .set_drive_state(&first.drive.id, &ready(), now())
        .await
        .map_err(failed)?;
    store
        .drive_pruned(&first.drive.id, now())
        .await
        .map_err(failed)?;
    let read = store
        .profile(&alice, &profile_name("dev"))
        .await
        .map_err(failed)?
        .ok_or("the profile is gone")?;
    eq(
        "the pruned state",
        read.latest.drive.state,
        DriveState::Pruned,
    )?;
    let again = unchanged_revision(save(&store, &alice, "dev", &spec(&["ripgrep"]), now()).await?)?;
    eq(
        "saved again after pruning",
        again.drive.state,
        DriveState::Pending,
    )
}

pub(super) async fn the_builder_is_given_the_drive_that_waited_longest(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let (alice, bob) = (owner("alice"), owner("bob"));
    eq(
        "nothing pending",
        store.next_pending().await.map_err(failed)?,
        None,
    )?;
    let first = new_revision(save(&store, &alice, "dev", &spec(&["ripgrep"]), now()).await?)?;
    let second = new_revision(save(&store, &bob, "dev", &spec(&["fd"]), later(1)).await?)?;
    eq(
        "the first pending",
        store.next_pending().await.map_err(failed)?,
        Some(PendingBuild {
            drive: first.drive.id.clone(),
            inputs: inputs(&alice, &spec(&["ripgrep"])),
            refused: None,
        }),
    )?;
    store
        .set_drive_state(&first.drive.id, &DriveState::Building, later(2))
        .await
        .map_err(failed)?;
    eq(
        "building",
        store.building().await.map_err(failed)?,
        vec![first.drive.id],
    )?;
    eq(
        "the next pending",
        store
            .next_pending()
            .await
            .map_err(failed)?
            .map(|pending| pending.drive),
        Some(second.drive.id),
    )
}

pub(super) async fn kept_drives_are_the_latest_ready_those_in_use_and_recent(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let alice = owner("alice");
    let (a, b, c) = (spec(&["a"]), spec(&["b"]), spec(&["c"]));
    let drive = |spec: &ProfileSpec| inputs(&alice, spec).drive();
    for (spec, state) in [(&a, ready()), (&b, ready()), (&c, DriveState::Building)] {
        save(&store, &alice, "dev", spec, now()).await?;
        store
            .set_drive_state(&drive(spec), &state, now())
            .await
            .map_err(failed)?;
    }
    let after = later(60);
    eq(
        "kept: the latest ready drive, and the one building",
        store.kept_drives(after).await.map_err(failed)?,
        [drive(&b), drive(&c)].into_iter().collect(),
    )?;
    eq(
        "kept within the grace: all of them",
        store.kept_drives(later(-60)).await.map_err(failed)?,
        [drive(&a), drive(&b), drive(&c)].into_iter().collect(),
    )?;
    // An environment made with the older drive keeps it, until it is deleted.
    let created = new(
        &store,
        submission(
            &alice,
            EnvironmentId::new(),
            OperationKind::Create(CreateParams {
                name: EnvironmentName::try_from("work")
                    .unwrap_or_else(|_| unreachable!("a valid name")),
                image: image_id(1),
                profile: Some(drive(&a)),
                resources: resources(2, 2048, 20),
            }),
        ),
    )
    .await?;
    run(&store, &created, Ok(())).await?;
    eq(
        "kept: the one the environment uses, too",
        store.kept_drives(after).await.map_err(failed)?,
        [drive(&a), drive(&b), drive(&c)].into_iter().collect(),
    )
}

pub(super) async fn a_profile_a_template_names_is_kept(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let alice = owner("alice");
    let first = new_revision(save(&store, &alice, "dev", &spec(&["ripgrep"]), now()).await?)?;
    store
        .set_drive_state(&first.drive.id, &ready(), now())
        .await
        .map_err(failed)?;
    let named = |name: &str, profile| NamedTemplate {
        name: template_name(name),
        template: Template {
            profile: Some(profile),
            ..Template::default()
        },
    };
    let uses = named("uses", ProfileChoice::Named(profile_name("dev")));
    let without = named("without", ProfileChoice::Without);
    for template in [&uses, &without] {
        store
            .save_template(&alice, template, now())
            .await
            .map_err(failed)?;
    }
    eq(
        "a template with no profile, read back",
        store
            .template(&alice, &template_name("without"))
            .await
            .map_err(failed)?,
        Some(without.template),
    )?;
    eq(
        "a template naming the profile, read back",
        store
            .template(&alice, &template_name("uses"))
            .await
            .map_err(failed)?,
        Some(uses.template),
    )?;
    eq(
        "removing the profile",
        store
            .remove_profile(&alice, &profile_name("dev"))
            .await
            .map_err(failed)?,
        ProfileRemoval::InUse {
            templates: vec![template_name("uses")],
        },
    )?;
    store
        .remove_template(&alice, &template_name("uses"))
        .await
        .map_err(failed)?;
    eq(
        "removing it once no template names it",
        store
            .remove_profile(&alice, &profile_name("dev"))
            .await
            .map_err(failed)?,
        ProfileRemoval::Removed,
    )?;
    eq(
        "its revisions",
        store
            .revisions(&alice, &profile_name("dev"))
            .await
            .map_err(failed)?,
        None,
    )?;
    eq(
        "removing it again",
        store
            .remove_profile(&alice, &profile_name("dev"))
            .await
            .map_err(failed)?,
        ProfileRemoval::NotFound,
    )?;
    // Its drive, which nothing builds now, is no longer kept, and is forgotten when pruned.
    let kept: Vec<ProfileDriveId> = store
        .kept_drives(later(60))
        .await
        .map_err(failed)?
        .into_iter()
        .collect();
    eq("kept drives", kept, vec![])?;
    store
        .drive_pruned(&first.drive.id, now())
        .await
        .map_err(failed)?;
    let back = new_revision(save(&store, &alice, "dev", &spec(&["ripgrep"]), now()).await?)?;
    eq(
        "a new profile of the name starts at 1",
        back.number.get(),
        1,
    )?;
    eq(
        "and builds its drive again",
        back.drive.state,
        DriveState::Pending,
    )
}

pub(super) async fn no_owner_sees_another_owners_profiles(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let (alice, bob) = (owner("alice"), owner("bob"));
    save(&store, &alice, "dev", &spec(&["ripgrep"]), now()).await?;
    eq(
        "bob's profiles",
        store.profiles(&bob).await.map_err(failed)?.len(),
        0,
    )?;
    eq(
        "bob's dev",
        store
            .profile(&bob, &profile_name("dev"))
            .await
            .map_err(failed)?,
        None,
    )?;
    ensure(
        store
            .revisions(&bob, &profile_name("dev"))
            .await
            .map_err(failed)?
            .is_none(),
        || "bob sees alice's revisions".into(),
    )?;
    // Bob's own dev is his, with his own drive, as builds use their owner's cache.
    let his = new_revision(save(&store, &bob, "dev", &spec(&["ripgrep"]), now()).await?)?;
    eq("bob's first revision", his.number.get(), 1)?;
    ensure(
        his.drive.id != inputs(&alice, &spec(&["ripgrep"])).drive(),
        || "bob shares alice's drive".into(),
    )
}

pub(super) async fn a_waiting_drive_is_given_again_with_why(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let alice = owner("alice");
    let first = new_revision(save(&store, &alice, "dev", &spec(&["ripgrep"]), now()).await?)?;
    let waiting = DriveState::Waiting("not enough free space".into());
    store
        .set_drive_state(&first.drive.id, &waiting, later(1))
        .await
        .map_err(failed)?;
    eq(
        "the waiting drive, given again",
        store.next_pending().await.map_err(failed)?,
        Some(PendingBuild {
            drive: first.drive.id.clone(),
            inputs: inputs(&alice, &spec(&["ripgrep"])),
            refused: Some("not enough free space".into()),
        }),
    )?;
    let read = store
        .profile(&alice, &profile_name("dev"))
        .await
        .map_err(failed)?
        .ok_or("the profile is gone")?;
    eq("its state", read.latest.drive.state, waiting)?;
    ensure(
        store
            .kept_drives(later(60))
            .await
            .map_err(failed)?
            .contains(&first.drive.id),
        || "a waiting drive isn't kept".into(),
    )?;
    store
        .set_drive_state(&first.drive.id, &DriveState::Building, later(2))
        .await
        .map_err(failed)?;
    eq(
        "nothing pending once it builds",
        store.next_pending().await.map_err(failed)?,
        None,
    )
}

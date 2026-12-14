//! `CatalogChecks`: what every `CatalogStore` must do, checked the same way for each backend.

use std::future::Future;

use boxface_catalog::{
    Added, CatalogStore, ImageAlias, ImageRef, NamedTemplate, Pointed, Removal, Template,
    TemplateName,
};
use boxface_core::{
    CreateParams, DiskDisposal, EnvironmentId, EnvironmentName, ImageId, LifecycleStore,
    OperationKind, Vcpus,
};

use crate::store::{Outcome, ensure, eq, failed, new, now, owner, resources, run, submission};
use crate::{Report, image_id};

mod profiles;

use profiles::{
    a_failed_or_pruned_drive_is_built_again_when_saved_again, a_profile_a_template_names_is_kept,
    a_profile_is_saved_as_numbered_revisions, a_waiting_drive_is_given_again_with_why,
    kept_drives_are_the_latest_ready_those_in_use_and_recent,
    no_owner_sees_another_owners_profiles, revisions_that_build_one_drive_share_it,
    the_builder_is_given_the_drive_that_waited_longest,
};

/// Runs every check against a catalog store, each on a fresh one from `fresh`. The store is a
/// `LifecycleStore` too, since an image an environment uses is kept.
///
/// ```no_run
/// use boxface_catalog::CatalogStore;
/// use boxface_core::LifecycleStore;
/// use boxface_testing::CatalogChecks;
///
/// async fn check<S: CatalogStore + LifecycleStore + 'static>(fresh: impl Fn() -> S) {
///     CatalogChecks::run(|| async { fresh() }).await.assert_passed();
/// }
/// ```
#[derive(Debug)]
pub struct CatalogChecks;

type CheckFuture = std::pin::Pin<Box<dyn Future<Output = Outcome> + Send>>;
type Check<S> = (&'static str, fn(S) -> CheckFuture);

macro_rules! checks {
    ($($name:ident),* $(,)?) => {
        fn all<S: CatalogStore + LifecycleStore + 'static>() -> Vec<Check<S>> {
            vec![$((stringify!($name), |store: S| Box::pin($name(store)) as CheckFuture)),*]
        }
    };
}

checks!(
    an_added_image_is_as_it_is_kept,
    an_image_is_added_once,
    a_removed_image_is_gone_until_it_is_added_again,
    an_alias_points_to_one_image_and_moves,
    an_alias_needs_an_image_that_is_there,
    an_image_an_alias_points_to_is_kept,
    an_image_an_environment_uses_is_kept_until_it_is_deleted,
    removing_an_image_never_added_finds_nothing,
    templates_are_saved_replaced_and_removed,
    no_owner_sees_another_owners_templates,
    a_profile_is_saved_as_numbered_revisions,
    revisions_that_build_one_drive_share_it,
    a_failed_or_pruned_drive_is_built_again_when_saved_again,
    the_builder_is_given_the_drive_that_waited_longest,
    a_waiting_drive_is_given_again_with_why,
    kept_drives_are_the_latest_ready_those_in_use_and_recent,
    a_profile_a_template_names_is_kept,
    no_owner_sees_another_owners_profiles,
);

impl CatalogChecks {
    /// Runs every check, each against a fresh store, and reports what failed.
    pub async fn run<S, F, Fut>(fresh: F) -> Report
    where
        S: CatalogStore + LifecycleStore + 'static,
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

fn alias(name: &str) -> ImageAlias {
    ImageAlias::try_from(name).unwrap_or_else(|_| unreachable!("a valid alias"))
}

pub(crate) fn template_name(name: &str) -> TemplateName {
    TemplateName::try_from(name).unwrap_or_else(|_| unreachable!("a valid name"))
}

async fn added(store: &impl CatalogStore, n: u8) -> Result<ImageId, String> {
    match store.add_image(&image_id(n), now()).await.map_err(failed)? {
        Added::New(image) => Ok(image.id),
        other => Err(format!("expected a new image, got {other:?}")),
    }
}

async fn an_added_image_is_as_it_is_kept(store: impl CatalogStore + LifecycleStore) -> Outcome {
    // A time finer than a microsecond, which a store may not keep.
    let at = boxface_core::Timestamp::from_nanosecond(1_765_000_000_123_456_789)
        .unwrap_or_else(|_| unreachable!("a valid time"));
    let added = store.add_image(&image_id(1), at).await.map_err(failed)?;
    let Added::New(image) = added else {
        return Err(format!("expected a new image, got {added:?}"));
    };
    eq(
        "the image read back",
        store.image(&image.id).await.map_err(failed)?,
        Some(image.clone()),
    )?;
    let again = store.add_image(&image_id(1), now()).await.map_err(failed)?;
    eq("the image added again", again, Added::Existing(image))
}

async fn an_image_is_added_once(store: impl CatalogStore + LifecycleStore) -> Outcome {
    let first = added(&store, 1).await?;
    let again = store.add_image(&image_id(1), now()).await.map_err(failed)?;
    let Added::Existing(existing) = again else {
        return Err(format!("expected the existing image, got {again:?}"));
    };
    eq("the existing image", existing.id, first.clone())?;
    let other = added(&store, 2).await?;
    let images: Vec<ImageId> = store
        .images()
        .await
        .map_err(failed)?
        .into_iter()
        .map(|image| image.id)
        .collect();
    eq("the images, oldest first", images, vec![first, other])
}

async fn a_removed_image_is_gone_until_it_is_added_again(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let first = added(&store, 1).await?;
    eq(
        "removing it",
        store.remove_image(&first, now()).await.map_err(failed)?,
        Removal::Removed,
    )?;
    eq(
        "removing it again",
        store.remove_image(&first, now()).await.map_err(failed)?,
        Removal::Removed,
    )?;
    ensure(store.image(&first).await.map_err(failed)?.is_none(), || {
        "the removed image is still found".into()
    })?;
    eq("the images", store.images().await.map_err(failed)?, vec![])?;
    // The same files again: the same image, back.
    let back = added(&store, 1).await?;
    eq("the image added again", back, first)
}

async fn an_alias_points_to_one_image_and_moves(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let (old, new) = (added(&store, 1).await?, added(&store, 2).await?);
    let main = alias("main");
    for image in [old.clone(), new.clone()] {
        eq(
            "pointing main",
            store
                .point_alias(&main, &image, now())
                .await
                .map_err(failed)?,
            Pointed::Pointed,
        )?;
        eq(
            "where main points",
            store.alias(&main).await.map_err(failed)?,
            Some(image),
        )?;
    }
    let found = store.image(&new).await.map_err(failed)?;
    eq(
        "the new image's aliases",
        found.map(|image| image.aliases),
        Some(vec![main.clone()]),
    )?;
    let found = store.image(&old).await.map_err(failed)?;
    eq(
        "the old image's aliases",
        found.map(|image| image.aliases),
        Some(vec![]),
    )?;
    eq(
        "removing main",
        store.remove_alias(&main).await.map_err(failed)?,
        Some(new),
    )?;
    eq(
        "removing main again",
        store.remove_alias(&main).await.map_err(failed)?,
        None,
    )
}

async fn an_alias_needs_an_image_that_is_there(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let main = alias("main");
    eq(
        "pointing main to no image",
        store
            .point_alias(&main, &image_id(99), now())
            .await
            .map_err(failed)?,
        Pointed::NoSuchImage,
    )?;
    let removed = added(&store, 1).await?;
    store.remove_image(&removed, now()).await.map_err(failed)?;
    eq(
        "pointing main to a removed image",
        store
            .point_alias(&main, &removed, now())
            .await
            .map_err(failed)?,
        Pointed::NoSuchImage,
    )?;
    eq("main", store.alias(&main).await.map_err(failed)?, None)
}

async fn an_image_an_alias_points_to_is_kept(store: impl CatalogStore + LifecycleStore) -> Outcome {
    let image = added(&store, 1).await?;
    store
        .point_alias(&alias("main"), &image, now())
        .await
        .map_err(failed)?;
    eq(
        "removing it",
        store.remove_image(&image, now()).await.map_err(failed)?,
        Removal::InUse {
            aliases: vec![alias("main")],
            environments: vec![],
        },
    )?;
    ensure(store.image(&image).await.map_err(failed)?.is_some(), || {
        "the image was removed".into()
    })
}

async fn an_image_an_environment_uses_is_kept_until_it_is_deleted(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let alice = owner("alice");
    let image = added(&store, 1).await?;
    let name = EnvironmentName::try_from("work").unwrap_or_else(|_| unreachable!("a valid name"));
    let created = new(
        &store,
        submission(
            &alice,
            EnvironmentId::new(),
            OperationKind::Create(CreateParams {
                name: name.clone(),
                image: image.clone(),
                profile: None,
                resources: resources(2, 2048, 20),
            }),
        ),
    )
    .await?;
    run(&store, &created, Ok(())).await?;
    eq(
        "removing it",
        store.remove_image(&image, now()).await.map_err(failed)?,
        Removal::InUse {
            aliases: vec![],
            environments: vec![name],
        },
    )?;
    let delete = new(
        &store,
        submission(
            &alice,
            created.target,
            OperationKind::Delete {
                disk: DiskDisposal::Purge,
            },
        ),
    )
    .await?;
    run(&store, &delete, Ok(())).await?;
    eq(
        "removing it once the environment is deleted",
        store.remove_image(&image, now()).await.map_err(failed)?,
        Removal::Removed,
    )
}

async fn removing_an_image_never_added_finds_nothing(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    eq(
        "removing it",
        store
            .remove_image(&image_id(99), now())
            .await
            .map_err(failed)?,
        Removal::NotFound,
    )
}

async fn templates_are_saved_replaced_and_removed(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let alice = owner("alice");
    let small = Template {
        image: Some(ImageRef::Alias(alias("main"))),
        vcpus: Some(Vcpus::try_from(2).unwrap_or_else(|_| unreachable!("valid vcpus"))),
        ..Template::default()
    };
    let named = |name: &str, template: &Template| NamedTemplate {
        name: template_name(name),
        template: template.clone(),
    };
    store
        .save_template(&alice, &named("small", &small), now())
        .await
        .map_err(failed)?;
    store
        .save_template(&alice, &named("empty", &Template::default()), now())
        .await
        .map_err(failed)?;
    eq(
        "small, as saved",
        store
            .template(&alice, &template_name("small"))
            .await
            .map_err(failed)?,
        Some(small.clone()),
    )?;
    let bigger = Template {
        image: Some(ImageRef::Id(image_id(99))),
        vcpus: None,
        ..resources_template()
    };
    store
        .save_template(&alice, &named("small", &bigger), now())
        .await
        .map_err(failed)?;
    eq(
        "small, replaced",
        store
            .template(&alice, &template_name("small"))
            .await
            .map_err(failed)?,
        Some(bigger.clone()),
    )?;
    eq(
        "the templates, by name",
        store.templates(&alice).await.map_err(failed)?,
        vec![
            named("empty", &Template::default()),
            named("small", &bigger),
        ],
    )?;
    eq(
        "removing small",
        store
            .remove_template(&alice, &template_name("small"))
            .await
            .map_err(failed)?,
        Some(bigger),
    )?;
    eq(
        "removing small again",
        store
            .remove_template(&alice, &template_name("small"))
            .await
            .map_err(failed)?,
        None,
    )
}

fn resources_template() -> Template {
    let resources = resources(4, 4096, 40);
    Template {
        image: None,
        vcpus: Some(resources.vcpus),
        memory_mib: Some(resources.memory),
        disk_gib: Some(resources.disk),
        profile: None,
    }
}

async fn no_owner_sees_another_owners_templates(
    store: impl CatalogStore + LifecycleStore,
) -> Outcome {
    let (alice, bob) = (owner("alice"), owner("bob"));
    let default = TemplateName::default_template();
    store
        .save_template(
            &alice,
            &NamedTemplate {
                name: default.clone(),
                template: resources_template(),
            },
            now(),
        )
        .await
        .map_err(failed)?;
    eq(
        "bob's default",
        store.template(&bob, &default).await.map_err(failed)?,
        None,
    )?;
    eq(
        "bob's templates",
        store.templates(&bob).await.map_err(failed)?,
        vec![],
    )?;
    eq(
        "bob removing alice's default",
        store
            .remove_template(&bob, &default)
            .await
            .map_err(failed)?,
        None,
    )?;
    ensure(
        store
            .template(&alice, &default)
            .await
            .map_err(failed)?
            .is_some(),
        || "alice's default is gone".into(),
    )
}

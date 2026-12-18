//! Profiles: their specs, the flakes made from them, the drives they build, and the `Builder`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::time::Duration;

use boxface_catalog::{
    Admin, BuildFailure, BuildInputs, BuildLimits, BuildReport, BuildState, BuildStep, Builder,
    Catalog, CatalogError, Choice, Dotfiles, DriveState, FlakeLock, GitRef, Home, Module,
    NamedTemplate, NixAttribute, Packages, ProfileChoice, ProfileName, ProfileSpec, Repository,
    Saved, Storage, Template, TemplateName, Unfree,
};
use boxface_core::{
    DiskGib, ImageId, MemoryMib, OwnerId, Principal, ProfileDriveId, Vcpus, WorkerError,
};
use boxface_store::SqliteStore;
use boxface_testing::{FakeWorker, flake_lock, image_id};

fn packages(names: &[&str]) -> Packages {
    Packages::try_from(
        names
            .iter()
            .map(|name| NixAttribute::try_from(*name).unwrap())
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

fn spec(names: &[&str]) -> ProfileSpec {
    ProfileSpec {
        home: Home::Packages(packages(names)),
        unfree: Unfree::Refused,
        dotfiles: None,
    }
}

#[test]
fn packages_are_sorted_once_each() {
    let listed = packages(&["ripgrep", "git", "fd", "ripgrep"]);
    let names: Vec<&str> = listed.as_slice().iter().map(NixAttribute::as_str).collect();
    assert_eq!(names, ["fd", "git", "ripgrep"]);
    let many: Vec<NixAttribute> = (0..301)
        .map(|n| NixAttribute::try_from(format!("p{n}")).unwrap())
        .collect();
    assert!(Packages::try_from(many).is_err());
}

#[test]
fn spec_values_are_checked_where_they_enter() {
    for good in ["ripgrep", "python3Packages.requests", "_x", "a-b'c"] {
        assert!(NixAttribute::try_from(good).is_ok(), "{good}");
    }
    for bad in ["", "1x", "a..b", "a b", "a;b", "${x}", &"a".repeat(101)] {
        assert!(NixAttribute::try_from(bad).is_err(), "{bad}");
    }
    assert!(Module::try_from("{ }").is_ok());
    for bad in [String::new(), "a\0b".into(), "x".repeat((64 << 10) + 1)] {
        assert!(Module::try_from(bad).is_err());
    }
    assert!(Repository::try_from("https://github.com/me/dotfiles.git").is_ok());
    for bad in [
        "http://github.com/me/dotfiles",
        "https://",
        "https:///path",
        "https://user:secret@github.com/me/dotfiles",
        "https://github.com/me/dotfiles?x=1",
        "https://github.com/me/dotfiles#main",
        "https://github.com/me/dot files",
        "https://github.com/me/dotfiles\nextra",
    ] {
        assert!(Repository::try_from(bad).is_err(), "{bad}");
    }
    for good in ["main", "v1.2", "feature/x", "0a1b2c"] {
        assert!(GitRef::try_from(good).is_ok(), "{good}");
    }
    for bad in ["", "-x", "a..b", "a b", &"a".repeat(201)] {
        assert!(GitRef::try_from(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_spec_is_packages_or_a_module_as_json() {
    let spec: ProfileSpec =
        serde_json::from_str(r#"{"home": {"packages": ["ripgrep", "fd"]}, "unfree": "refused"}"#)
            .unwrap();
    assert_eq!(spec, self::spec(&["fd", "ripgrep"]));
    let module: ProfileSpec = serde_json::from_str(
        r#"{"home": {"module": "{ }"}, "unfree": "allowed",
            "dotfiles": {"repository": "https://github.com/me/dotfiles"}}"#,
    )
    .unwrap();
    assert!(matches!(module.home, Home::Module(_)));
    assert_eq!(module.dotfiles.unwrap().reference, None);
    for bad in [
        r#"{"home": {"packages": [], "module": "{ }"}, "unfree": "refused"}"#,
        r#"{"home": {"packages": []}}"#,
        r#"{"home": {"packages": []}, "unfree": "refused", "extra": 1}"#,
        r#"{"home": {"packages": []}, "unfree": true}"#,
    ] {
        assert!(serde_json::from_str::<ProfileSpec>(bad).is_err(), "{bad}");
    }
}

#[test]
fn the_flake_pins_what_the_lock_pins_and_lists_the_packages() {
    let lock = flake_lock();
    let flake = lock.flake(&spec(&["ripgrep"]));
    assert!(
        flake
            .nix
            .contains(&format!("github:NixOS/nixpkgs/{}", "a".repeat(40)))
    );
    assert!(flake.nix.contains(&format!(
        "github:nix-community/home-manager/{}",
        "b".repeat(40)
    )));
    assert!(
        flake
            .nix
            .contains("home.packages = with pkgs; [ ripgrep ];")
    );
    assert!(flake.nix.contains("config.allowUnfree = false;"));
    assert!(!flake.nix.contains("./user.nix"));
    assert_eq!(flake.lock, lock.as_str());
    assert_eq!(flake.user, None);

    let module = ProfileSpec {
        home: Home::Module(Module::try_from("{ programs.git.enable = true; }").unwrap()),
        unfree: Unfree::Allowed,
        dotfiles: None,
    };
    let flake = lock.flake(&module);
    assert!(flake.nix.contains("./user.nix"));
    assert!(flake.nix.contains("config.allowUnfree = true;"));
    assert!(flake.nix.contains("home.packages = with pkgs; [  ];"));
    assert_eq!(
        flake.user.as_deref(),
        Some("{ programs.git.enable = true; }")
    );
}

#[test]
fn a_lock_must_pin_both_inputs_to_github_commits() {
    let pinned = flake_lock().as_str().to_owned();
    assert!(FlakeLock::parse(pinned.clone()).is_ok());
    for bad in [
        "{}".to_owned(),
        pinned.replace("\"github\"", "\"git\""),
        pinned.replace("NixOS", "Nix\\\"OS"),
        pinned.replace("NixOS", ""),
    ] {
        assert!(FlakeLock::parse(bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn a_drive_is_named_by_everything_it_is_built_from() {
    let lock = flake_lock();
    let inputs = |owner: &str, spec: &ProfileSpec, reference: Option<&str>| BuildInputs {
        owner: OwnerId::try_from(owner).unwrap(),
        flake: lock.flake(spec),
        dotfiles: Some(Dotfiles {
            repository: "https://github.com/me/dotfiles".parse().unwrap(),
            reference: reference.map(|r| r.parse().unwrap()),
        }),
    };
    let base = inputs("alice", &spec(&["fd"]), None).drive();
    assert_eq!(inputs("alice", &spec(&["fd"]), None).drive(), base);
    assert!(base.as_str().starts_with("sha256:"));
    for other in [
        inputs("bob", &spec(&["fd"]), None),
        inputs("alice", &spec(&["rg"]), None),
        inputs("alice", &spec(&["fd"]), Some("main")),
        BuildInputs {
            dotfiles: None,
            ..inputs("alice", &spec(&["fd"]), None)
        },
    ] {
        assert_ne!(other.drive(), base, "{other:?}");
    }
}

struct Host {
    catalog: Catalog,
    builder: Builder,
    worker: FakeWorker,
    alice: Principal,
}

fn limits() -> BuildLimits {
    BuildLimits {
        vcpus: Vcpus::try_from(2).unwrap(),
        memory: MemoryMib::try_from(2048).unwrap(),
        timeout: Duration::from_secs(1800),
    }
}

async fn host() -> Host {
    let worker = FakeWorker::new();
    let catalog = Catalog::new(
        SqliteStore::memory().await.unwrap(),
        worker.clone(),
        flake_lock(),
    );
    Host {
        builder: catalog.builder(limits()),
        catalog,
        worker,
        alice: Principal {
            owner: OwnerId::try_from("alice").unwrap(),
        },
    }
}

fn dev() -> ProfileName {
    ProfileName::try_from("dev").unwrap()
}

fn report() -> BuildReport {
    BuildReport {
        home_path: "/nix/store/home".into(),
        closure_mib: 100,
        dotfiles_commit: None,
        log_tail: "done".into(),
    }
}

impl Host {
    async fn save(&self, spec: &ProfileSpec) -> Saved {
        self.catalog
            .save_profile(&self.alice, &dev(), spec)
            .await
            .unwrap()
    }

    async fn image(&self) -> ImageId {
        let source = "base".try_into().unwrap();
        self.worker.stage(source, image_id(1));
        let admin = Admin::new(self.alice.clone());
        self.catalog
            .import(&admin, &"base".try_into().unwrap())
            .await
            .unwrap();
        image_id(1)
    }

    /// Resolves a create of `profile`, with everything else given.
    async fn resolve(
        &self,
        profile: Option<ProfileChoice>,
    ) -> Result<Option<ProfileDriveId>, CatalogError> {
        let image = self.image().await;
        let choice = Choice {
            name: "work".try_into().unwrap(),
            template: None,
            given: Template {
                image: Some(image.into_ref()),
                vcpus: Some(Vcpus::try_from(2).unwrap()),
                memory_mib: Some(MemoryMib::try_from(2048).unwrap()),
                disk_gib: Some(DiskGib::try_from(20).unwrap()),
                profile,
            },
        };
        Ok(self.catalog.resolve(&self.alice, choice).await?.profile)
    }

    /// Builds what is pending, the worker finishing each build as `state`.
    async fn build(&self, state: BuildState) -> ProfileDriveId {
        let BuildStep::Started(drive) = self.builder.step().await.unwrap() else {
            panic!("nothing started");
        };
        assert_eq!(
            self.builder.step().await.unwrap(),
            BuildStep::Running(drive.clone())
        );
        self.worker.finish_build(&drive, state);
        assert_eq!(
            self.builder.step().await.unwrap(),
            BuildStep::Finished(drive.clone())
        );
        drive
    }
}

trait IntoRef {
    fn into_ref(self) -> boxface_catalog::ImageRef;
}

impl IntoRef for ImageId {
    fn into_ref(self) -> boxface_catalog::ImageRef {
        boxface_catalog::ImageRef::Id(self)
    }
}

fn named(profile: &Saved) -> &boxface_catalog::Profile {
    match profile {
        Saved::New(profile) | Saved::Unchanged(profile) => profile,
    }
}

#[tokio::test]
async fn a_saved_profile_is_built_and_then_used_by_a_create() {
    let host = host().await;
    let saved = host.save(&spec(&["ripgrep"])).await;
    assert!(matches!(saved, Saved::New(_)));
    assert_eq!(named(&saved).latest.drive.state, DriveState::Pending);
    let error = host
        .resolve(Some(ProfileChoice::Named(dev())))
        .await
        .unwrap_err();
    assert!(matches!(error, CatalogError::ProfileNotReady(name) if name == dev()));

    let drive = host.build(BuildState::Ready(report())).await;
    let started = host.worker.builds_started();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].drive, drive);
    assert_eq!(started[0].inputs.drive(), drive);
    assert_eq!(started[0].limits, limits());
    assert_eq!(host.builder.step().await.unwrap(), BuildStep::Idle);

    assert_eq!(
        host.resolve(Some(ProfileChoice::Named(dev())))
            .await
            .unwrap(),
        Some(drive)
    );
    assert_eq!(
        host.resolve(Some(ProfileChoice::Without)).await.unwrap(),
        None
    );
    assert_eq!(host.resolve(None).await.unwrap(), None);
    let error = host
        .resolve(Some(ProfileChoice::Named("nope".try_into().unwrap())))
        .await
        .unwrap_err();
    assert!(matches!(error, CatalogError::NoSuchProfile(_)));
}

#[tokio::test]
async fn going_back_to_a_spec_built_before_is_ready_at_once() {
    let host = host().await;
    host.save(&spec(&["ripgrep"])).await;
    let first = host.build(BuildState::Ready(report())).await;
    host.save(&spec(&["fd"])).await;
    let back = host.save(&spec(&["ripgrep"])).await;
    let Saved::New(profile) = back else {
        panic!("expected a new revision");
    };
    assert_eq!(profile.latest.number.get(), 3);
    assert_eq!(profile.latest.drive.id, first);
    assert!(matches!(profile.latest.drive.state, DriveState::Ready(_)));
    // Until revision 2 is built, a create gets the latest ready drive: revision 3's.
    assert_eq!(
        host.resolve(Some(ProfileChoice::Named(dev())))
            .await
            .unwrap(),
        Some(first)
    );
}

#[tokio::test]
async fn a_failed_build_is_built_again_when_saved_again() {
    let host = host().await;
    host.save(&spec(&["nope"])).await;
    let failure = BuildFailure {
        error: "no attribute nope".into(),
        log_tail: "error: attribute 'nope' missing".into(),
        dotfiles_commit: None,
    };
    host.build(BuildState::Failed(failure.clone())).await;
    let (profile, _) = host.catalog.profile(&host.alice, &dev()).await.unwrap();
    assert_eq!(profile.latest.drive.state, DriveState::Failed(failure));
    assert_eq!(host.builder.step().await.unwrap(), BuildStep::Idle);
    let again = host.save(&spec(&["nope"])).await;
    assert!(matches!(&again, Saved::Unchanged(p) if p.latest.drive.state == DriveState::Pending));
    assert!(matches!(
        host.builder.step().await.unwrap(),
        BuildStep::Started(_)
    ));
}

#[tokio::test]
async fn a_build_the_worker_forgot_is_started_again() {
    let host = host().await;
    host.save(&spec(&["ripgrep"])).await;
    let BuildStep::Started(drive) = host.builder.step().await.unwrap() else {
        panic!("nothing started");
    };
    host.worker.forget_builds();
    assert_eq!(
        host.builder.step().await.unwrap(),
        BuildStep::Requeued(drive.clone())
    );
    assert_eq!(
        host.builder.step().await.unwrap(),
        BuildStep::Started(drive)
    );
    assert_eq!(host.worker.builds_started().len(), 2);
}

#[tokio::test]
async fn a_build_the_worker_refuses_waits_with_why_until_it_starts() {
    let host = host().await;
    host.save(&spec(&["ripgrep"])).await;
    let space = "not enough free space for a profile build";
    host.worker.refuse_builds(space);
    let Ok(BuildStep::Waiting(drive, reason)) = host.builder.step().await else {
        panic!("expected the drive to wait");
    };
    assert_eq!(reason, space);
    let (profile, _) = host.catalog.profile(&host.alice, &dev()).await.unwrap();
    assert_eq!(
        profile.latest.drive.state,
        DriveState::Waiting(space.into())
    );
    let updated_at = profile.latest.drive.updated_at;

    // The same reason again: nothing is recorded, or logged, again.
    assert_eq!(
        host.builder.step().await.unwrap(),
        BuildStep::StillWaiting(drive.clone())
    );
    let (profile, _) = host.catalog.profile(&host.alice, &dev()).await.unwrap();
    assert_eq!(profile.latest.drive.updated_at, updated_at);

    // Another reason is recorded.
    host.worker.refuse_builds("another build is running");
    assert!(matches!(
        host.builder.step().await.unwrap(),
        BuildStep::Waiting(_, reason) if reason == "another build is running"
    ));

    host.worker.accept_builds();
    assert_eq!(
        host.builder.step().await.unwrap(),
        BuildStep::Started(drive)
    );
    let (profile, _) = host.catalog.profile(&host.alice, &dev()).await.unwrap();
    assert_eq!(profile.latest.drive.state, DriveState::Building);
}

#[tokio::test]
async fn a_build_step_the_worker_doesnt_answer_leaves_the_drive_as_it_was() {
    let host = host().await;
    host.save(&spec(&["ripgrep"])).await;
    host.worker.unavailable(1);
    assert!(matches!(
        host.builder.step().await,
        Err(CatalogError::Worker(WorkerError::Unavailable(_)))
    ));
    let (profile, _) = host.catalog.profile(&host.alice, &dev()).await.unwrap();
    assert_eq!(profile.latest.drive.state, DriveState::Pending);
}

#[tokio::test]
async fn a_prune_the_worker_fails_leaves_the_drive_pruned_and_the_next_removes_it() {
    let host = host().await;
    host.save(&spec(&["ripgrep"])).await;
    let old = host.build(BuildState::Ready(report())).await;
    host.save(&spec(&["fd"])).await;
    host.build(BuildState::Ready(report())).await;
    host.worker.refuse_removals("busy");
    assert!(matches!(
        host.builder.prune(Duration::ZERO).await,
        Err(CatalogError::Worker(WorkerError::Failed(_)))
    ));
    // The store no longer offers the drive, though the worker still has it.
    assert!(host.worker.drives().contains(&old));
    let (_, revisions) = host.catalog.profile(&host.alice, &dev()).await.unwrap();
    assert_eq!(revisions[1].drive.state, DriveState::Pruned);
    host.worker.accept_removals();
    assert_eq!(
        host.builder.prune(Duration::ZERO).await.unwrap(),
        vec![old.clone()]
    );
    assert!(!host.worker.drives().contains(&old));
}

#[tokio::test]
async fn pruning_keeps_the_latest_ready_drive_and_removes_the_rest() {
    let host = host().await;
    host.save(&spec(&["ripgrep"])).await;
    let old = host.build(BuildState::Ready(report())).await;
    host.save(&spec(&["fd"])).await;
    let latest = host.build(BuildState::Ready(report())).await;
    // Within the grace, both stay.
    assert_eq!(
        host.builder.prune(Duration::from_secs(3600)).await.unwrap(),
        vec![]
    );
    assert_eq!(
        host.builder.prune(Duration::ZERO).await.unwrap(),
        vec![old.clone()]
    );
    assert_eq!(host.worker.drives(), [latest].into_iter().collect());
    let (_, revisions) = host.catalog.profile(&host.alice, &dev()).await.unwrap();
    assert_eq!(revisions[1].drive.state, DriveState::Pruned);
    // Saving it again builds it again.
    let again = host.save(&spec(&["ripgrep"])).await;
    assert_eq!(named(&again).latest.drive.id, old);
    assert_eq!(named(&again).latest.drive.state, DriveState::Pending);
}

#[tokio::test]
async fn a_template_names_a_profile_that_is_there_and_keeps_it() {
    let host = host().await;
    let template = |profile| NamedTemplate {
        name: TemplateName::try_from("work").unwrap(),
        template: Template {
            profile: Some(profile),
            ..Template::default()
        },
    };
    let error = host
        .catalog
        .save_template(&host.alice, &template(ProfileChoice::Named(dev())))
        .await
        .unwrap_err();
    assert!(matches!(error, CatalogError::NoSuchProfile(_)));
    host.save(&spec(&["ripgrep"])).await;
    host.catalog
        .save_template(&host.alice, &template(ProfileChoice::Named(dev())))
        .await
        .unwrap();
    let error = host
        .catalog
        .remove_profile(&host.alice, &dev())
        .await
        .unwrap_err();
    assert!(
        matches!(&error, CatalogError::ProfileInUse { templates } if templates[0].as_str() == "work")
    );
    assert!(error.to_string().contains("work"), "{error}");
    host.catalog
        .save_template(&host.alice, &template(ProfileChoice::Without))
        .await
        .unwrap();
    host.catalog
        .remove_profile(&host.alice, &dev())
        .await
        .unwrap();
    assert!(matches!(
        host.catalog.profile(&host.alice, &dev()).await,
        Err(CatalogError::NoSuchProfile(_))
    ));
}

#[tokio::test]
async fn a_null_profile_in_a_request_overrides_the_default_templates() {
    let host = host().await;
    host.save(&spec(&["ripgrep"])).await;
    let drive = host.build(BuildState::Ready(report())).await;
    host.catalog
        .save_template(
            &host.alice,
            &NamedTemplate {
                name: TemplateName::default_template(),
                template: Template {
                    profile: Some(ProfileChoice::Named(dev())),
                    ..Template::default()
                },
            },
        )
        .await
        .unwrap();
    assert_eq!(host.resolve(None).await.unwrap(), Some(drive));
    assert_eq!(
        host.resolve(Some(ProfileChoice::Without)).await.unwrap(),
        None
    );
    // As JSON: `null` is none, and leaving it out is the template's.
    let given: Template = serde_json::from_str(r#"{"profile": null}"#).unwrap();
    assert_eq!(given.profile, Some(ProfileChoice::Without));
    let left_out: Template = serde_json::from_str("{}").unwrap();
    assert_eq!(left_out.profile, None);
    assert_eq!(
        serde_json::to_string(&given).unwrap(),
        r#"{"profile":null}"#
    );
}

#[tokio::test]
async fn storage_is_the_admins_and_a_build_cache_its_owners() {
    let host = host().await;
    let storage = Storage {
        total: 100,
        free: 40,
        ..Storage::default()
    };
    host.worker.set_storage(storage);
    let admin = Admin::new(host.alice.clone());
    assert_eq!(host.catalog.storage(&admin).await.unwrap(), storage);
    host.catalog.remove_build_cache(&host.alice).await.unwrap();
    assert_eq!(host.worker.caches_removed(), vec![host.alice.owner.clone()]);
}

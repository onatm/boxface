//! P1: a profile built in the builder VM, and an environment that has it.

use std::time::{Duration, Instant};

use boxface_api::wire::BuildView;
use boxface_catalog::{
    Home, NixAttribute, Packages, ProfileChoice, ProfileName, ProfileSpec, Unfree,
};
use boxface_core::{DiskDisposal, OperationState};

use crate::Fallible;
use crate::guest::sh;
use crate::report::failure;
use crate::suite::Suite;

/// How long the build may take: the first one fetches Nix's packages.
const BUILD_WAIT: Duration = Duration::from_secs(1800);

/// Runs P1.
pub async fn run(s: &mut Suite) -> Fallible<()> {
    s.report.section("P1: a profile, built and booted");
    let name = ProfileName::try_from(s.run.clone())?;
    let spec = ProfileSpec {
        home: Home::Packages(Packages::try_from(vec![NixAttribute::try_from(
            "hello".to_owned(),
        )?])?),
        unfree: Unfree::Refused,
        dotfiles: None,
    };
    s.client.save_profile(&name, &spec).await?;
    let outcome = built(s, &name).await;
    s.client.remove_profile(&name).await?;
    outcome
}

async fn built(s: &mut Suite, name: &ProfileName) -> Fallible<()> {
    let started = Instant::now();
    let mut waiting_for = None;
    let build = loop {
        let profiles = s.client.profiles().await?;
        let profile = profiles
            .iter()
            .find(|p| &p.name == name)
            .ok_or_else(|| failure("the profile isn't listed"))?;
        match &profile.latest.build {
            BuildView::Ready { .. } | BuildView::Failed { .. } => {
                break profile.latest.build.clone();
            }
            BuildView::Pending { waiting } if *waiting != waiting_for => {
                if let Some(reason) = waiting {
                    s.report.note(format!("waiting: {reason}"));
                }
                waiting_for.clone_from(waiting);
            }
            _ if started.elapsed() > BUILD_WAIT => {
                return Err(failure(format!("the build didn't end in {BUILD_WAIT:?}")));
            }
            _ => tokio::time::sleep(Duration::from_secs(5)).await,
        }
    };
    s.report.note(format!("built in {:?}", started.elapsed()));
    if let BuildView::Failed {
        error, log_tail, ..
    } = &build
    {
        s.report.note(format!("{error}\n{log_tail}"));
    }
    s.report
        .check("its drive builds", matches!(build, BuildView::Ready { .. }));
    if !matches!(build, BuildView::Ready { .. }) {
        return Ok(());
    }
    let mut spec = s.spec("p1", s.image.clone(), 1024)?;
    spec.profile = Some(ProfileChoice::Named(name.clone()));
    let created = s.create(&spec, &s.key("p1")?).await?;
    let finished = s.finish(created.id).await?;
    let succeeded = matches!(finished.state, OperationState::Succeeded);
    if let OperationState::Failed { error } = &finished.state {
        s.report.note(format!("{error:?}"));
    }
    s.report.check("an environment with it starts", succeeded);
    if succeeded {
        let guest = s.guest(created.environment).await?;
        let hello = sh(&guest, "bash -lc hello").await?;
        s.report.check(
            "its packages are on a login shell's PATH",
            hello.text.contains("Hello, world!"),
        );
    }
    // The profile can't be removed while an environment has it.
    let purge = s
        .client
        .delete(created.environment, DiskDisposal::Purge, None)
        .await?;
    s.finish(purge.id).await?;
    Ok(())
}

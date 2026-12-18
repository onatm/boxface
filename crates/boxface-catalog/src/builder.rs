//! `Builder`: builds profile drives one at a time, and prunes the ones nothing keeps.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use boxface_core::{ProfileDriveId, Timestamp, WorkerError};

use crate::{
    BuildLimits, BuildSpec, BuildState, CatalogError, CatalogStore, CatalogWorker, DriveState,
};

/// Builds the drives saved profiles need, one at a time, and removes the drives nothing keeps.
/// It has no timer: the app calls [`step`](Builder::step) and [`prune`](Builder::prune) as
/// often as it chooses, from one task. Made by [`Catalog::builder`](crate::Catalog::builder).
#[derive(Clone)]
pub struct Builder {
    store: Arc<dyn CatalogStore>,
    worker: Arc<dyn CatalogWorker>,
    limits: BuildLimits,
}

impl fmt::Debug for Builder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Builder")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

/// What a [`step`](Builder::step) did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildStep {
    /// Nothing is pending or building.
    Idle,
    /// The drive being built is still building.
    Running(ProfileDriveId),
    /// The drive's build finished, ready or failed.
    Finished(ProfileDriveId),
    /// The worker knew nothing of the drive's build, as after it restarted: it is pending
    /// again.
    Requeued(ProfileDriveId),
    /// The drive's build started.
    Started(ProfileDriveId),
    /// The worker refused to start the drive's build, for a reason other than last time's:
    /// it waits, with why.
    Waiting(ProfileDriveId, String),
    /// The worker refused to start the drive's build for the same reason as last time.
    StillWaiting(ProfileDriveId),
}

impl Builder {
    pub(crate) fn new(
        store: Arc<dyn CatalogStore>,
        worker: Arc<dyn CatalogWorker>,
        limits: BuildLimits,
    ) -> Self {
        Self {
            store,
            worker,
            limits,
        }
    }

    /// Follows the build that is running, or starts the pending drive that has waited
    /// longest. A drive whose build the worker refused to start waits, with why
    /// ([`DriveState::Waiting`]), and is tried again at the next step; if the worker didn't
    /// answer, it stays as it was, and the error is returned.
    pub async fn step(&self) -> Result<BuildStep, CatalogError> {
        if let Some(drive) = self.store.building().await?.into_iter().next() {
            let state = match self.worker.build_status(&drive).await? {
                BuildState::Running => return Ok(BuildStep::Running(drive)),
                BuildState::Ready(report) => DriveState::Ready(report),
                BuildState::Failed(failure) => DriveState::Failed(failure),
                BuildState::Unknown => {
                    tracing::warn!(%drive, "the worker knew nothing of a build; it waits again");
                    self.store
                        .set_drive_state(&drive, &DriveState::Pending, Timestamp::now())
                        .await?;
                    return Ok(BuildStep::Requeued(drive));
                }
            };
            self.store
                .set_drive_state(&drive, &state, Timestamp::now())
                .await?;
            tracing::info!(%drive, ready = matches!(state, DriveState::Ready(_)), "build finished");
            return Ok(BuildStep::Finished(drive));
        }
        let Some(pending) = self.store.next_pending().await? else {
            return Ok(BuildStep::Idle);
        };
        let build = BuildSpec {
            drive: pending.drive,
            inputs: pending.inputs,
            limits: self.limits,
        };
        let reason = match self.worker.start_build(&build).await {
            Ok(()) => None,
            Err(WorkerError::Failed(reason)) => Some(reason),
            Err(error) => return Err(error.into()),
        };
        if let Some(reason) = reason {
            if pending.refused.as_ref() == Some(&reason) {
                return Ok(BuildStep::StillWaiting(build.drive));
            }
            self.store
                .set_drive_state(
                    &build.drive,
                    &DriveState::Waiting(reason.clone()),
                    Timestamp::now(),
                )
                .await?;
            tracing::warn!(drive = %build.drive, %reason, "the worker refused to start a build; it waits");
            return Ok(BuildStep::Waiting(build.drive, reason));
        }
        self.store
            .set_drive_state(&build.drive, &DriveState::Building, Timestamp::now())
            .await?;
        tracing::info!(drive = %build.drive, owner = %build.inputs.owner, "build started");
        Ok(BuildStep::Started(build.drive))
    }

    /// Removes the worker's drives that nothing keeps, and returns them: kept are each
    /// profile's latest ready drive, the drives of environments that aren't deleted, pending
    /// and building ones, and any changed within `grace`, so a drive just saved again isn't
    /// removed under it. A pruned drive is built again if a revision with it is saved again.
    ///
    /// Each drive is recorded as pruned before the worker removes it, so a prune cut short
    /// leaves a drive the store no longer keeps, which the next prune removes, never one the
    /// store says is ready but the worker has lost.
    pub async fn prune(&self, grace: Duration) -> Result<Vec<ProfileDriveId>, CatalogError> {
        let now = Timestamp::now();
        let since = now
            .checked_sub(grace)
            .map_err(|_| CatalogError::GraceTooLong(grace))?;
        let kept = self.store.kept_drives(since).await?;
        let mut removed = Vec::new();
        for drive in self.worker.profile_drives().await? {
            if kept.contains(&drive) {
                continue;
            }
            self.store.drive_pruned(&drive, now).await?;
            self.worker.remove_profile_drive(&drive).await?;
            tracing::info!(%drive, "unused profile drive removed");
            removed.push(drive);
        }
        Ok(removed)
    }
}

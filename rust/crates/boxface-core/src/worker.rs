//! What runs the steps: the root process that manages VMs, networks and disks, or a fake.

use std::collections::BTreeSet;

use async_trait::async_trait;

use crate::{Environment, EnvironmentId, Step};

/// Runs an operation's steps for an environment, and says which VMs are running. Every step
/// must be safe to run again: an operation interrupted by a restart runs again from the first
/// step not recorded as done.
#[async_trait]
pub trait Worker: Send + Sync {
    /// Runs one step for `environment`.
    async fn run(&self, step: Step, environment: &Environment) -> Result<(), WorkerError>;

    /// The environments whose VMs are running.
    async fn running(&self) -> Result<BTreeSet<EnvironmentId>, WorkerError>;
}

/// A step the worker didn't run.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum WorkerError {
    /// The worker couldn't be reached: the step may be tried again later.
    #[error("the worker is unavailable: {0}")]
    Unavailable(String),
    /// The step failed.
    #[error("{0}")]
    Failed(String),
}

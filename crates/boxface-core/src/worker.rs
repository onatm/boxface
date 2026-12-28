//! What runs the steps: the root process that manages VMs, networks and disks, or a fake.

use std::collections::BTreeSet;

use async_trait::async_trait;

use crate::{Environment, EnvironmentId, HostMemory, Step};

/// Runs an operation's steps for an environment, and says which VMs are running, why one that
/// isn't stopped, and what memory there is for more. Every step
/// must be safe to run again: an operation interrupted by a restart runs again from the first
/// step not recorded as done.
#[async_trait]
pub trait Worker: Send + Sync {
    /// Runs one step for `environment`.
    async fn run(&self, step: Step, environment: &Environment) -> Result<(), WorkerError>;

    /// The environments whose VMs are running.
    async fn running(&self) -> Result<BTreeSet<EnvironmentId>, WorkerError>;

    /// How an environment's VM, which isn't running, ended. Known until
    /// [`Step::RemoveNetwork`] runs.
    async fn vm_exit(&self, environment: EnvironmentId) -> Result<VmExit, WorkerError>;

    /// The host's memory, and what is promised of it.
    async fn memory(&self) -> Result<HostMemory, WorkerError>;
}

/// How a VM ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VmExit {
    /// The kernel killed it because the host, or the VM's own limit, ran out of memory.
    OutOfMemory,
    /// Another way, or the worker can't tell, such as after the host restarted.
    Other,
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

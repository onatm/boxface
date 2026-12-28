//! The suite's state: the client, the host, and every environment it made.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use boxface_api::wire::{CreateEnvironment, EnvironmentView, OperationView};
use boxface_api_client::{ApiClient, Endpoint};
use boxface_catalog::{ImageRef, ProfileChoice};
use boxface_client::{Guest, connect};
use boxface_core::{
    DiskDisposal, DiskGib, EnvironmentId, EnvironmentName, IdempotencyKey, MemoryMib,
    ObservedState, OperationId, OperationState, Vcpus,
};

use crate::Fallible;
use crate::host::{self, Host};
use crate::report::{Report, failure};

/// How long an operation may take before the suite gives up on it.
const OPERATION_WAIT: Duration = Duration::from_secs(300);

/// The suite as it runs.
#[derive(Debug)]
pub struct Suite {
    /// The API, through the server's local socket.
    pub client: ApiClient,
    /// The server's local socket.
    pub socket: PathBuf,
    /// The server's database.
    pub database: PathBuf,
    /// Where the worker keeps things.
    pub host: Host,
    /// The image environments boot.
    pub image: ImageRef,
    /// This run's name, the start of every environment's name: `acc` and the time it started.
    pub run: String,
    /// The checks so far.
    pub report: Report,
    /// Every environment it made, to purge at the end.
    pub made: Vec<EnvironmentId>,
}

impl Suite {
    /// Connects to the server and reads the worker's configuration.
    pub async fn new(
        socket: PathBuf,
        database: PathBuf,
        worker_config: &Path,
        image: ImageRef,
    ) -> Fallible<Self> {
        let client =
            ApiClient::builder(Endpoint::Unix(socket.clone()), Duration::from_secs(5)).build()?;
        client.health().await?;
        let started = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        Ok(Self {
            client,
            socket,
            database,
            host: Host::load(worker_config)?,
            image,
            run: format!("acc{started}"),
            report: Report::default(),
            made: Vec::new(),
        })
    }

    /// An environment of this run, named `tag`, booting `image` with one vCPU, `memory_mib`
    /// and a 4 GiB disk, without a profile.
    pub fn spec(&self, tag: &str, image: ImageRef, memory_mib: u32) -> Fallible<CreateEnvironment> {
        Ok(CreateEnvironment {
            name: EnvironmentName::try_from(format!("{}-{tag}", self.run))?,
            template: None,
            image: Some(image),
            profile: Some(ProfileChoice::Without),
            vcpus: Some(Vcpus::try_from(1)?),
            memory_mib: Some(MemoryMib::try_from(memory_mib)?),
            disk_gib: Some(DiskGib::try_from(4)?),
        })
    }

    /// The idempotency key of this run's request `tag`.
    pub fn key(&self, tag: &str) -> Fallible<IdempotencyKey> {
        Ok(IdempotencyKey::try_from(format!("{}-{tag}", self.run))?)
    }

    /// Asks for an environment, remembering it to purge at the end.
    pub async fn create(
        &mut self,
        spec: &CreateEnvironment,
        key: &IdempotencyKey,
    ) -> Fallible<OperationView> {
        let operation = self.client.create(spec, Some(key)).await?;
        if !self.made.contains(&operation.environment) {
            self.made.push(operation.environment);
        }
        Ok(operation)
    }

    /// Makes an environment and waits for it to run.
    pub async fn running(&mut self, tag: &str, memory_mib: u32) -> Fallible<EnvironmentId> {
        let spec = self.spec(tag, self.image.clone(), memory_mib)?;
        let key = self.key(tag)?;
        let operation = self.create(&spec, &key).await?;
        match self.finish(operation.id).await?.state {
            OperationState::Succeeded => Ok(operation.environment),
            state => Err(failure(format!("creating {tag}: {state:?}"))),
        }
    }

    /// Waits for an operation to finish, across restarts of the server.
    pub async fn finish(&self, operation: OperationId) -> Fallible<OperationView> {
        let deadline = Instant::now() + OPERATION_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(failure(format!(
                    "operation {operation} didn't finish in {OPERATION_WAIT:?}"
                )));
            }
            if let Ok(Ok(view)) = tokio::time::timeout(left, self.client.wait(operation)).await
                && view.state.is_finished()
            {
                return Ok(view);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    /// Whether an operation succeeds.
    pub async fn succeeds(&self, operation: OperationId) -> Fallible<bool> {
        Ok(matches!(
            self.finish(operation).await?.state,
            OperationState::Succeeded
        ))
    }

    /// An environment as the API shows it.
    pub async fn environment(&self, id: EnvironmentId) -> Fallible<EnvironmentView> {
        Ok(self.client.environment(id).await?)
    }

    /// Whether an environment is running.
    pub async fn is_running(&self, id: EnvironmentId) -> Fallible<bool> {
        Ok(matches!(
            self.environment(id).await?.observed,
            ObservedState::Running
        ))
    }

    /// A running environment's guest agent, through the API's tunnel.
    pub async fn guest(&self, id: EnvironmentId) -> Fallible<Guest> {
        let options = connect::Options {
            connect_timeout: Duration::from_secs(5),
            keepalive: Duration::from_secs(30),
        };
        Ok(self.client.guest(id, &options).await?)
    }

    /// Waits for the server to answer again, after a restart.
    pub async fn server_back(&self) -> Fallible<()> {
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.client.health().await.is_err() {
            if Instant::now() > deadline {
                return Err(failure("the server didn't come back in a minute"));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Ok(())
    }

    /// Deletes every environment this run made, purging its disk, deleted ones too. What
    /// can't be purged is noted, and the cleanup checks find it.
    pub async fn purge(&mut self) {
        for id in self.made.clone() {
            if let Err(error) = self.purge_one(id).await {
                self.report.note(format!("purging {id}: {error}"));
            }
        }
    }

    async fn purge_one(&self, id: EnvironmentId) -> Fallible<()> {
        let environment = self.environment(id).await?;
        if matches!(environment.observed, ObservedState::Deleted)
            && !self.host.disk(environment.disk.id).exists()
        {
            return Ok(());
        }
        let operation = self.client.delete(id, DiskDisposal::Purge, None).await?;
        self.finish(operation.id).await?;
        Ok(())
    }

    /// Checks that nothing this run made is left on the host.
    pub async fn left_behind(&mut self) {
        self.report.section("cleanup");
        let mut vms = 0;
        let mut taps = 0;
        let mut disks = 0;
        for id in &self.made {
            vms += usize::from(host::vm_running(*id).await);
            taps += usize::from(self.host.tap(*id));
            if let Ok(environment) = self.client.environment(*id).await {
                disks += usize::from(self.host.disk(environment.disk.id).exists());
            }
        }
        self.report.check("no VM of this run is left", vms == 0);
        self.report.check("no tap of this run is left", taps == 0);
        self.report.check("no disk of this run is left", disks == 0);
    }
}

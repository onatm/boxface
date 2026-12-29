//! `WorkerClient`: calls a worker over its Unix socket.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use boxface_catalog::{
    BuildFailure, BuildReport, BuildSpec, BuildState, CatalogWorker, ImportSource, StagedImage,
    Storage,
};
use boxface_core::{
    DiskGib, DiskId, Environment, EnvironmentId, HostMemory, ImageId, OwnerId, ProfileDriveId,
    Step, VmExit, Worker, WorkerError,
};
use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Status};

use crate::v1::worker_client::WorkerClient as Generated;
use crate::{GuestSocket, Inventory, VmSpec, VmState, v1};

/// A client of a worker over its Unix socket. It is the lifecycle's `Worker` and the
/// catalog's `CatalogWorker`.
///
/// It connects when first called and again whenever the connection breaks, so it can be made
/// before the worker is up. A worker that can't be reached, or that stops in the middle of a
/// call, is [`WorkerError::Unavailable`]; anything else it answers with is
/// [`WorkerError::Failed`].
#[derive(Clone, Debug)]
pub struct WorkerClient {
    inner: Generated<Channel>,
}

impl WorkerClient {
    /// A client of the worker serving on `socket`, giving up on a connection after
    /// `connect_timeout`.
    pub fn new(socket: impl Into<PathBuf>, connect_timeout: Duration) -> Self {
        let socket: PathBuf = socket.into();
        // The URI names no address: every connection goes to the socket.
        let channel = Endpoint::from_static("http://worker")
            .connect_timeout(connect_timeout)
            .connect_with_connector_lazy(tower::service_fn(move |_| {
                let socket = socket.clone();
                async move { UnixStream::connect(socket).await.map(TokioIo::new) }
            }));
        Self {
            inner: Generated::new(channel),
        }
    }

    /// Creates a data disk of `size`.
    pub async fn create_disk(&self, disk: DiskId, size: DiskGib) -> Result<(), WorkerError> {
        let request = v1::CreateDiskRequest {
            disk: disk.to_string(),
            size_gib: size.get(),
        };
        self.inner
            .clone()
            .create_disk(request)
            .await
            .map_err(error)?;
        Ok(())
    }

    /// Removes a data disk.
    pub async fn remove_disk(&self, disk: DiskId) -> Result<(), WorkerError> {
        let request = v1::DiskRequest {
            disk: disk.to_string(),
        };
        self.inner
            .clone()
            .remove_disk(request)
            .await
            .map_err(error)?;
        Ok(())
    }

    /// Gives an environment its network.
    pub async fn create_network(&self, environment: EnvironmentId) -> Result<(), WorkerError> {
        let request = environment_request(environment);
        self.inner
            .clone()
            .create_network(request)
            .await
            .map_err(error)?;
        Ok(())
    }

    /// Removes an environment's network.
    pub async fn remove_network(&self, environment: EnvironmentId) -> Result<(), WorkerError> {
        let request = environment_request(environment);
        self.inner
            .clone()
            .remove_network(request)
            .await
            .map_err(error)?;
        Ok(())
    }

    /// Starts a VM.
    pub async fn start_vm(&self, vm: &VmSpec) -> Result<(), WorkerError> {
        let request = v1::StartVmRequest {
            environment: vm.environment.to_string(),
            disk: vm.disk.to_string(),
            image: vm.image.to_string(),
            profile: vm.profile.as_ref().map(ToString::to_string),
            vcpus: vm.vcpus.get(),
            memory_mib: vm.memory.get(),
        };
        self.inner.clone().start_vm(request).await.map_err(error)?;
        Ok(())
    }

    /// Waits until an environment's guest says it is ready.
    pub async fn wait_ready(&self, environment: EnvironmentId) -> Result<(), WorkerError> {
        let request = environment_request(environment);
        self.inner
            .clone()
            .wait_ready(request)
            .await
            .map_err(error)?;
        Ok(())
    }

    /// Where the guest agent of an environment's running VM is reached.
    pub async fn guest_socket(
        &self,
        environment: EnvironmentId,
    ) -> Result<GuestSocket, WorkerError> {
        let request = environment_request(environment);
        let socket = self
            .inner
            .clone()
            .guest_socket(request)
            .await
            .map_err(error)?
            .into_inner();
        Ok(GuestSocket {
            path: socket.path.into(),
            port: socket.port,
        })
    }

    /// Stops an environment's VM.
    pub async fn stop_vm(&self, environment: EnvironmentId) -> Result<(), WorkerError> {
        let request = environment_request(environment);
        self.inner.clone().stop_vm(request).await.map_err(error)?;
        Ok(())
    }

    /// What the worker has.
    pub async fn inventory(&self) -> Result<Inventory, WorkerError> {
        let response = self
            .inner
            .clone()
            .inventory(v1::InventoryRequest {})
            .await
            .map_err(error)?
            .into_inner();
        let vms = response
            .vms
            .iter()
            .map(|vm| {
                let state = match v1::VmState::try_from(vm.state) {
                    Ok(v1::VmState::Booting) => VmState::Booting,
                    Ok(v1::VmState::Ready) => VmState::Ready,
                    Ok(v1::VmState::Unspecified) | Err(_) => {
                        return Err(answer(format!("VM state {}", vm.state)));
                    }
                };
                Ok((parse(&vm.environment)?, state))
            })
            .collect::<Result<_, _>>()?;
        Ok(Inventory {
            networks: response
                .networks
                .iter()
                .map(|id| parse(id))
                .collect::<Result<_, _>>()?,
            vms,
            disks: response
                .disks
                .iter()
                .map(|id| parse(id))
                .collect::<Result<_, _>>()?,
        })
    }
}

#[async_trait]
impl Worker for WorkerClient {
    async fn run(&self, step: Step, environment: &Environment) -> Result<(), WorkerError> {
        match step {
            Step::CreateDisk => {
                self.create_disk(environment.disk.id, environment.disk.size)
                    .await
            }
            Step::CreateNetwork => self.create_network(environment.id).await,
            Step::StartVm => self.start_vm(&VmSpec::from(environment)).await,
            Step::WaitReady => self.wait_ready(environment.id).await,
            Step::StopVm => self.stop_vm(environment.id).await,
            Step::RemoveNetwork => self.remove_network(environment.id).await,
            Step::PurgeDisk => self.remove_disk(environment.disk.id).await,
        }
    }

    async fn running(&self) -> Result<BTreeSet<EnvironmentId>, WorkerError> {
        Ok(self.inventory().await?.vms.into_keys().collect())
    }

    async fn vm_exit(&self, environment: EnvironmentId) -> Result<VmExit, WorkerError> {
        let request = environment_request(environment);
        let exit = self
            .inner
            .clone()
            .vm_exit(request)
            .await
            .map_err(error)?
            .into_inner()
            .exit;
        match v1::VmExit::try_from(exit) {
            Ok(v1::VmExit::OutOfMemory) => Ok(VmExit::OutOfMemory),
            Ok(v1::VmExit::Other) => Ok(VmExit::Other),
            Ok(v1::VmExit::Unspecified) | Err(_) => Err(answer(format!("VM exit {exit}"))),
        }
    }

    async fn memory(&self) -> Result<HostMemory, WorkerError> {
        let response = self
            .inner
            .clone()
            .memory(v1::MemoryRequest {})
            .await
            .map_err(error)?
            .into_inner();
        Ok(HostMemory {
            total: response.total,
            available: response.available,
            reserve: response.reserve,
            overhead: response.overhead,
            vms: response.vms,
            vms_promised: response.vms_promised,
            builds_promised: response.builds_promised,
        })
    }
}

fn environment_request(environment: EnvironmentId) -> v1::EnvironmentRequest {
    v1::EnvironmentRequest {
        environment: environment.to_string(),
    }
}

/// A worker that couldn't be reached is unavailable, and may be tried again; anything else it
/// answers is a failure.
#[async_trait]
impl CatalogWorker for WorkerClient {
    async fn staged_images(&self) -> Result<Vec<StagedImage>, WorkerError> {
        let response = self
            .inner
            .clone()
            .staged_images(v1::StagedImagesRequest {})
            .await
            .map_err(error)?
            .into_inner();
        response
            .images
            .into_iter()
            .map(|image| {
                Ok(StagedImage {
                    source: ImportSource::try_from(image.source.as_str())
                        .map_err(|_| answer(format!("source {:?}", image.source)))?,
                    bytes: image.bytes,
                })
            })
            .collect()
    }

    async fn import_image(&self, source: &ImportSource) -> Result<ImageId, WorkerError> {
        let request = v1::ImportImageRequest {
            source: source.as_str().to_owned(),
        };
        let image = self
            .inner
            .clone()
            .import_image(request)
            .await
            .map_err(error)?
            .into_inner()
            .image;
        parse(&image)
    }

    async fn remove_image(&self, image: &ImageId) -> Result<(), WorkerError> {
        let request = v1::ImageRequest {
            image: image.to_string(),
        };
        self.inner
            .clone()
            .remove_image(request)
            .await
            .map_err(error)?;
        Ok(())
    }

    async fn start_build(&self, build: &BuildSpec) -> Result<(), WorkerError> {
        let (inputs, limits) = (&build.inputs, &build.limits);
        let request = v1::StartBuildRequest {
            drive: build.drive.to_string(),
            owner: inputs.owner.as_str().to_owned(),
            flake_nix: inputs.flake.nix.clone(),
            flake_lock: inputs.flake.lock.clone(),
            user_nix: inputs.flake.user.clone(),
            dotfiles: inputs.dotfiles.as_ref().map(|dotfiles| v1::Dotfiles {
                repository: dotfiles.repository.to_string(),
                reference: dotfiles.reference.as_ref().map(ToString::to_string),
            }),
            vcpus: limits.vcpus.get(),
            memory_mib: limits.memory.get(),
            timeout_secs: limits.timeout.as_secs(),
        };
        self.inner
            .clone()
            .start_build(request)
            .await
            .map_err(error)?;
        Ok(())
    }

    async fn build_status(&self, drive: &ProfileDriveId) -> Result<BuildState, WorkerError> {
        let request = v1::DriveRequest {
            drive: drive.to_string(),
        };
        let response = self
            .inner
            .clone()
            .build_status(request)
            .await
            .map_err(error)?
            .into_inner();
        use v1::build_status_response::State;
        match response.state {
            Some(State::Unknown(_)) => Ok(BuildState::Unknown),
            Some(State::Running(_)) => Ok(BuildState::Running),
            Some(State::Ready(report)) => Ok(BuildState::Ready(BuildReport {
                home_path: report.home_path,
                closure_mib: report.closure_mib,
                dotfiles_commit: report.dotfiles_commit,
                log_tail: report.log_tail,
            })),
            Some(State::Failed(failure)) => Ok(BuildState::Failed(BuildFailure {
                error: failure.error,
                log_tail: failure.log_tail,
                dotfiles_commit: failure.dotfiles_commit,
            })),
            None => Err(answer("build state".into())),
        }
    }

    async fn profile_drives(&self) -> Result<BTreeSet<ProfileDriveId>, WorkerError> {
        let response = self
            .inner
            .clone()
            .profile_drives(v1::ProfileDrivesRequest {})
            .await
            .map_err(error)?
            .into_inner();
        response.drives.iter().map(|id| parse(id)).collect()
    }

    async fn remove_profile_drive(&self, drive: &ProfileDriveId) -> Result<(), WorkerError> {
        let request = v1::DriveRequest {
            drive: drive.to_string(),
        };
        self.inner
            .clone()
            .remove_profile_drive(request)
            .await
            .map_err(error)?;
        Ok(())
    }

    async fn remove_build_cache(&self, owner: &OwnerId) -> Result<(), WorkerError> {
        let request = v1::OwnerRequest {
            owner: owner.as_str().to_owned(),
        };
        self.inner
            .clone()
            .remove_build_cache(request)
            .await
            .map_err(error)?;
        Ok(())
    }

    async fn storage(&self) -> Result<Storage, WorkerError> {
        let response = self
            .inner
            .clone()
            .storage(v1::StorageRequest {})
            .await
            .map_err(error)?
            .into_inner();
        Ok(Storage {
            total: response.total,
            free: response.free,
            images: response.images,
            profile_drives: response.profile_drives,
            build_caches: response.build_caches,
            data_disks: response.data_disks,
            data_disks_full: response.data_disks_full,
            largest_disk: response.largest_disk,
        })
    }
}

fn error(status: Status) -> WorkerError {
    // A status with a source was made on this side, from the transport: the call got no
    // answer, as when the worker stopped in the middle of it. One the worker answered with
    // has none. Every call is idempotent, so either is tried again like a refused connection.
    let unanswered = std::error::Error::source(&status).is_some();
    if unanswered || status.code() == Code::Unavailable {
        WorkerError::Unavailable(status.message().to_owned())
    } else {
        WorkerError::Failed(status.message().to_owned())
    }
}

fn answer(what: String) -> WorkerError {
    WorkerError::Failed(format!("the worker answered with an invalid {what}"))
}

fn parse<T: FromStr>(id: &str) -> Result<T, WorkerError> {
    id.parse().map_err(|_| answer(format!("id {id:?}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_cut_off_is_unavailable_and_an_answer_is_not() {
        let cut_off = Status::from_error(Box::new(std::io::Error::other("connection reset")));
        assert!(matches!(error(cut_off), WorkerError::Unavailable(_)));
        assert!(matches!(
            error(Status::unavailable("stopping")),
            WorkerError::Unavailable(_)
        ));
        assert!(matches!(
            error(Status::internal("no such disk")),
            WorkerError::Failed(_)
        ));
    }
}

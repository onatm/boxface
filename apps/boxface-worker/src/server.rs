//! `WorkerServer`: a backend served over a Unix socket, to the peers it is given.

use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use boxface_catalog::{
    BuildInputs, BuildLimits, BuildSpec, BuildState, Dotfiles, Flake, GitRef, ImportSource,
    Repository,
};
use boxface_core::{
    DiskGib, DiskId, EnvironmentId, ImageId, InvalidValue, MemoryMib, OwnerId, ProfileDriveId,
    Vcpus, VmExit,
};
use tokio::net::UnixListener;
use tokio_stream::wrappers::UnixListenerStream;
use tonic::transport::server::UdsConnectInfo;
use tonic::{Request, Response, Status};

use crate::v1::worker_server::{self, WorkerServer as Generated};
use crate::{Backend, BackendError, VmSpec, VmState, v1};

/// The users allowed to call a worker, by uid. Nobody is allowed unless named, root included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peers(BTreeSet<u32>);

impl Peers {
    /// The users with these uids.
    pub fn uids(uids: impl IntoIterator<Item = u32>) -> Self {
        Self(uids.into_iter().collect())
    }

    /// Whether the caller of `request` is one of them. A caller whose credentials can't be
    /// read isn't.
    fn check<T>(&self, request: &Request<T>) -> Result<(), Status> {
        let uid = request
            .extensions()
            .get::<UdsConnectInfo>()
            .and_then(|info| info.peer_cred)
            .map(|cred| cred.uid());
        match uid {
            Some(uid) if self.0.contains(&uid) => Ok(()),
            Some(uid) => {
                tracing::warn!(uid, "refused a worker call");
                Err(Status::permission_denied(format!(
                    "uid {uid} may not call the worker"
                )))
            }
            None => Err(Status::permission_denied(
                "the caller's credentials couldn't be read",
            )),
        }
    }
}

/// Serves a [`Backend`] over a Unix socket. Each call is checked against [`Peers`] first.
#[derive(Debug)]
pub struct WorkerServer<B> {
    backend: Arc<B>,
    peers: Peers,
}

impl<B: Backend> WorkerServer<B> {
    /// Serves `backend` to `peers`.
    pub fn new(backend: B, peers: Peers) -> Self {
        Self {
            backend: Arc::new(backend),
            peers,
        }
    }

    /// Serves connections on `listener` until `shutdown` completes. Making the socket and
    /// setting who may open it are the caller's.
    ///
    /// Shutting down doesn't wait for calls in flight: they end with `UNAVAILABLE`. Every call
    /// is idempotent and the backend's state is on the host, so the caller retries the call once
    /// a worker serves again. Waiting instead would hang on clients that keep idle connections.
    pub async fn serve(
        self,
        listener: UnixListener,
        shutdown: impl Future<Output = ()> + Send,
    ) -> Result<(), ServeError> {
        let peers = self.peers;
        let service = Generated::with_interceptor(
            Service {
                backend: self.backend,
            },
            move |request: Request<()>| peers.check(&request).map(|()| request),
        );
        let serving = tonic::transport::Server::builder()
            .add_service(service)
            .serve_with_incoming(UnixListenerStream::new(listener));
        tokio::select! {
            served = serving => Ok(served?),
            () = shutdown => Ok(()),
        }
    }
}

/// A worker server that stopped.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServeError {
    /// The transport failed.
    #[error(transparent)]
    Transport(#[from] tonic::transport::Error),
}

struct Service<B> {
    backend: Arc<B>,
}

fn id<T: FromStr>(field: &str, value: &str) -> Result<T, Status> {
    value
        .parse()
        .map_err(|_| Status::invalid_argument(format!("{field}: {value:?} is not an id")))
}

fn amount<T: TryFrom<u32>>(field: &str, value: u32) -> Result<T, Status> {
    T::try_from(value)
        .map_err(|_| Status::invalid_argument(format!("{field}: {value} is out of range")))
}

/// A line of text that the worker writes into a file the builder reads line by line.
fn internal(error: BackendError) -> Status {
    Status::internal(error.to_string())
}

fn done(result: Result<(), BackendError>) -> Result<Response<v1::Done>, Status> {
    result
        .map(|()| Response::new(v1::Done {}))
        .map_err(|error| Status::internal(error.to_string()))
}

#[tonic::async_trait]
impl<B: Backend> worker_server::Worker for Service<B> {
    async fn create_disk(
        &self,
        request: Request<v1::CreateDiskRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let disk: DiskId = id("disk", &request.disk)?;
        let size: DiskGib = amount("size_gib", request.size_gib)?;
        done(self.backend.create_disk(disk, size).await)
    }

    async fn remove_disk(
        &self,
        request: Request<v1::DiskRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let disk: DiskId = id("disk", &request.into_inner().disk)?;
        done(self.backend.remove_disk(disk).await)
    }

    async fn create_network(
        &self,
        request: Request<v1::EnvironmentRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let environment = id("environment", &request.into_inner().environment)?;
        done(self.backend.create_network(environment).await)
    }

    async fn remove_network(
        &self,
        request: Request<v1::EnvironmentRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let environment = id("environment", &request.into_inner().environment)?;
        done(self.backend.remove_network(environment).await)
    }

    async fn start_vm(
        &self,
        request: Request<v1::StartVmRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        let vm = VmSpec {
            environment: id::<EnvironmentId>("environment", &request.environment)?,
            disk: id::<DiskId>("disk", &request.disk)?,
            image: id::<ImageId>("image", &request.image)?,
            profile: request
                .profile
                .as_deref()
                .map(|profile| id::<ProfileDriveId>("profile", profile))
                .transpose()?,
            vcpus: amount::<Vcpus>("vcpus", request.vcpus)?,
            memory: amount::<MemoryMib>("memory_mib", request.memory_mib)?,
        };
        done(self.backend.start_vm(&vm).await)
    }

    async fn wait_ready(
        &self,
        request: Request<v1::EnvironmentRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let environment = id("environment", &request.into_inner().environment)?;
        done(self.backend.wait_ready(environment).await)
    }

    async fn guest_socket(
        &self,
        request: Request<v1::EnvironmentRequest>,
    ) -> Result<Response<v1::GuestSocketResponse>, Status> {
        let environment = id("environment", &request.into_inner().environment)?;
        let socket = self
            .backend
            .guest_socket(environment)
            .await
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(v1::GuestSocketResponse {
            path: socket.path.display().to_string(),
            port: socket.port,
        }))
    }

    async fn stop_vm(
        &self,
        request: Request<v1::EnvironmentRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let environment = id("environment", &request.into_inner().environment)?;
        done(self.backend.stop_vm(environment).await)
    }

    async fn vm_exit(
        &self,
        request: Request<v1::EnvironmentRequest>,
    ) -> Result<Response<v1::VmExitResponse>, Status> {
        let environment = id("environment", &request.into_inner().environment)?;
        let exit = match self.backend.vm_exit(environment).await.map_err(internal)? {
            VmExit::OutOfMemory => v1::VmExit::OutOfMemory,
            VmExit::Other => v1::VmExit::Other,
        };
        Ok(Response::new(v1::VmExitResponse { exit: exit.into() }))
    }

    async fn memory(
        &self,
        _: Request<v1::MemoryRequest>,
    ) -> Result<Response<v1::MemoryResponse>, Status> {
        let memory = self.backend.memory().await.map_err(internal)?;
        Ok(Response::new(v1::MemoryResponse {
            total: memory.total,
            available: memory.available,
            reserve: memory.reserve,
            overhead: memory.overhead,
            vms: memory.vms,
            vms_promised: memory.vms_promised,
            builds_promised: memory.builds_promised,
        }))
    }

    async fn inventory(
        &self,
        _: Request<v1::InventoryRequest>,
    ) -> Result<Response<v1::InventoryResponse>, Status> {
        let inventory = self
            .backend
            .inventory()
            .await
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(v1::InventoryResponse {
            networks: inventory.networks.iter().map(ToString::to_string).collect(),
            vms: inventory
                .vms
                .iter()
                .map(|(environment, state)| v1::Vm {
                    environment: environment.to_string(),
                    state: match state {
                        VmState::Booting => v1::VmState::Booting,
                        VmState::Ready => v1::VmState::Ready,
                    }
                    .into(),
                })
                .collect(),
            disks: inventory.disks.iter().map(ToString::to_string).collect(),
        }))
    }

    async fn start_build(
        &self,
        request: Request<v1::StartBuildRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let request = request.into_inner();
        if request.timeout_secs == 0 {
            return Err(Status::invalid_argument(
                "timeout_secs: must be more than 0",
            ));
        }
        let value =
            |field: &str, e: InvalidValue| Status::invalid_argument(format!("{field}: {e}"));
        let build = BuildSpec {
            drive: id::<ProfileDriveId>("drive", &request.drive)?,
            inputs: BuildInputs {
                owner: OwnerId::try_from(request.owner).map_err(|e| value("owner", e))?,
                flake: Flake {
                    nix: request.flake_nix,
                    lock: request.flake_lock,
                    user: request.user_nix,
                },
                dotfiles: request
                    .dotfiles
                    .map(|dotfiles| {
                        Ok::<_, Status>(Dotfiles {
                            repository: Repository::try_from(dotfiles.repository)
                                .map_err(|e| value("dotfiles.repository", e))?,
                            reference: dotfiles
                                .reference
                                .map(GitRef::try_from)
                                .transpose()
                                .map_err(|e| value("dotfiles.reference", e))?,
                        })
                    })
                    .transpose()?,
            },
            limits: BuildLimits {
                vcpus: amount::<Vcpus>("vcpus", request.vcpus)?,
                memory: amount::<MemoryMib>("memory_mib", request.memory_mib)?,
                timeout: Duration::from_secs(request.timeout_secs),
            },
        };
        if build.inputs.flake.nix.is_empty() || build.inputs.flake.lock.is_empty() {
            return Err(Status::invalid_argument(
                "a build needs flake_nix and flake_lock",
            ));
        }
        // The drive is named by what it is built from, so a drive's file is what its name says.
        if build.inputs.drive() != build.drive {
            return Err(Status::invalid_argument(
                "drive: isn't the hash of what it is built from; the catalog and the worker \
                 hash it differently, so one of them is another version",
            ));
        }
        done(self.backend.start_build(&build).await)
    }

    async fn build_status(
        &self,
        request: Request<v1::DriveRequest>,
    ) -> Result<Response<v1::BuildStatusResponse>, Status> {
        let drive = id("drive", &request.into_inner().drive)?;
        use v1::build_status_response::State;
        let state = match self.backend.build_status(&drive).await.map_err(internal)? {
            BuildState::Unknown => State::Unknown(v1::Unknown {}),
            BuildState::Running => State::Running(v1::Running {}),
            BuildState::Ready(report) => State::Ready(v1::BuildReport {
                home_path: report.home_path,
                closure_mib: report.closure_mib,
                dotfiles_commit: report.dotfiles_commit,
                log_tail: report.log_tail,
            }),
            BuildState::Failed(failure) => State::Failed(v1::BuildFailure {
                error: failure.error,
                log_tail: failure.log_tail,
                dotfiles_commit: failure.dotfiles_commit,
            }),
        };
        Ok(Response::new(v1::BuildStatusResponse {
            state: Some(state),
        }))
    }

    async fn profile_drives(
        &self,
        _: Request<v1::ProfileDrivesRequest>,
    ) -> Result<Response<v1::ProfileDrivesResponse>, Status> {
        let drives = self.backend.profile_drives().await.map_err(internal)?;
        Ok(Response::new(v1::ProfileDrivesResponse {
            drives: drives.iter().map(ToString::to_string).collect(),
        }))
    }

    async fn remove_profile_drive(
        &self,
        request: Request<v1::DriveRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let drive = id("drive", &request.into_inner().drive)?;
        done(self.backend.remove_profile_drive(&drive).await)
    }

    async fn remove_build_cache(
        &self,
        request: Request<v1::OwnerRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let owner = OwnerId::try_from(request.into_inner().owner)
            .map_err(|e| Status::invalid_argument(format!("owner: {e}")))?;
        done(self.backend.remove_build_cache(&owner).await)
    }

    async fn staged_images(
        &self,
        _: Request<v1::StagedImagesRequest>,
    ) -> Result<Response<v1::StagedImagesResponse>, Status> {
        let images = self.backend.staged_images().await.map_err(internal)?;
        Ok(Response::new(v1::StagedImagesResponse {
            images: images
                .into_iter()
                .map(|image| v1::StagedImage {
                    source: image.source.into(),
                    bytes: image.bytes,
                })
                .collect(),
        }))
    }

    async fn import_image(
        &self,
        request: Request<v1::ImportImageRequest>,
    ) -> Result<Response<v1::ImportImageResponse>, Status> {
        let request = request.into_inner();
        let source = ImportSource::try_from(request.source)
            .map_err(|e| Status::invalid_argument(format!("source: {e}")))?;
        let image = self.backend.import_image(&source).await.map_err(internal)?;
        Ok(Response::new(v1::ImportImageResponse {
            image: image.into(),
        }))
    }

    async fn remove_image(
        &self,
        request: Request<v1::ImageRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let image = id::<ImageId>("image", &request.into_inner().image)?;
        done(self.backend.remove_image(&image).await)
    }

    async fn storage(
        &self,
        _: Request<v1::StorageRequest>,
    ) -> Result<Response<v1::StorageResponse>, Status> {
        let storage = self.backend.storage().await.map_err(internal)?;
        Ok(Response::new(v1::StorageResponse {
            total: storage.total,
            free: storage.free,
            images: storage.images,
            profile_drives: storage.profile_drives,
            build_caches: storage.build_caches,
            data_disks: storage.data_disks,
            data_disks_full: storage.data_disks_full,
            largest_disk: storage.largest_disk,
        }))
    }
}

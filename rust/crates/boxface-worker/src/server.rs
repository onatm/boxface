//! `WorkerServer`: a backend served over a Unix socket, to the peers it is given.

use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::Arc;

use boxface_core::{DiskGib, DiskId, EnvironmentId, ImageId, MemoryMib, ProfileRevisionId, Vcpus};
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
        tonic::transport::Server::builder()
            .add_service(service)
            .serve_with_incoming_shutdown(UnixListenerStream::new(listener), shutdown)
            .await?;
        Ok(())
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
                .map(|profile| id::<ProfileRevisionId>("profile", profile))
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

    async fn stop_vm(
        &self,
        request: Request<v1::EnvironmentRequest>,
    ) -> Result<Response<v1::Done>, Status> {
        let environment = id("environment", &request.into_inner().environment)?;
        done(self.backend.stop_vm(environment).await)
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
}

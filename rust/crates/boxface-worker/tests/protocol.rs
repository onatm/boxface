//! The worker's protocol end to end: `WorkerClient` calling a fake backend that
//! `WorkerServer` serves over a Unix socket.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use boxface_core::{
    DataDisk, DesiredState, DiskGib, DiskId, Environment, EnvironmentId, EnvironmentName, ImageId,
    ObservedState, OwnerId, ProfileRevisionId, Resources, Retention, Step, Timestamp, Worker,
    WorkerError, async_trait,
};
use boxface_worker::{
    Backend, BackendError, Inventory, Peers, VmSpec, VmState, WorkerClient, WorkerServer,
};
use tokio::net::UnixListener;
use tokio::sync::oneshot;

/// What the fake backend was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    CreateDisk(DiskId, DiskGib),
    RemoveDisk(DiskId),
    CreateNetwork(EnvironmentId),
    RemoveNetwork(EnvironmentId),
    StartVm(VmSpec),
    WaitReady(EnvironmentId),
    StopVm(EnvironmentId),
}

#[derive(Clone, Default)]
struct Fake {
    calls: Arc<Mutex<Vec<Call>>>,
    inventory: Arc<Mutex<Inventory>>,
    failing: Arc<Mutex<Option<String>>>,
}

impl Fake {
    fn record(&self, call: Call) -> Result<(), BackendError> {
        self.calls.lock().unwrap().push(call);
        match self.failing.lock().unwrap().clone() {
            Some(message) => Err(BackendError::new(message)),
            None => Ok(()),
        }
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl Backend for Fake {
    async fn create_disk(&self, disk: DiskId, size: DiskGib) -> Result<(), BackendError> {
        self.record(Call::CreateDisk(disk, size))
    }
    async fn remove_disk(&self, disk: DiskId) -> Result<(), BackendError> {
        self.record(Call::RemoveDisk(disk))
    }
    async fn create_network(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        self.record(Call::CreateNetwork(environment))
    }
    async fn remove_network(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        self.record(Call::RemoveNetwork(environment))
    }
    async fn start_vm(&self, vm: &VmSpec) -> Result<(), BackendError> {
        self.record(Call::StartVm(vm.clone()))
    }
    async fn wait_ready(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        self.record(Call::WaitReady(environment))
    }
    async fn stop_vm(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        self.record(Call::StopVm(environment))
    }
    async fn inventory(&self) -> Result<Inventory, BackendError> {
        Ok(self.inventory.lock().unwrap().clone())
    }
}

/// A served fake, until dropped.
struct Served {
    fake: Fake,
    socket: PathBuf,
    _stop: oneshot::Sender<()>,
    _dir: tempfile::TempDir,
}

/// Our own uid, as the owner of a directory we made.
fn own_uid(dir: &Path) -> u32 {
    std::fs::metadata(dir).unwrap().uid()
}

fn serve_at(socket: &Path, fake: &Fake, peers: Peers) -> oneshot::Sender<()> {
    let listener = UnixListener::bind(socket).unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let server = WorkerServer::new(fake.clone(), peers);
    tokio::spawn(server.serve(listener, async {
        stopped.await.ok();
    }));
    stop
}

fn serve(peers: impl FnOnce(u32) -> Peers) -> Served {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("worker.sock");
    let fake = Fake::default();
    let stop = serve_at(&socket, &fake, peers(own_uid(dir.path())));
    Served {
        fake,
        socket,
        _stop: stop,
        _dir: dir,
    }
}

fn client(socket: &Path) -> WorkerClient {
    WorkerClient::new(socket, Duration::from_secs(5))
}

fn environment(profile: Option<ProfileRevisionId>) -> Environment {
    Environment {
        id: EnvironmentId::new(),
        owner: OwnerId::try_from("alice").unwrap(),
        name: EnvironmentName::try_from("dev").unwrap(),
        image: ImageId::new(),
        profile,
        resources: Resources {
            vcpus: 2.try_into().unwrap(),
            memory: 2048.try_into().unwrap(),
            disk: 20.try_into().unwrap(),
        },
        disk: DataDisk {
            id: DiskId::new(),
            size: 20.try_into().unwrap(),
            retention: Retention::Attached,
        },
        desired: DesiredState::Running,
        observed: ObservedState::Pending,
        created_at: Timestamp::now(),
        updated_at: Timestamp::now(),
    }
}

#[tokio::test]
async fn each_step_becomes_its_call() {
    let served = serve(|uid| Peers::uids([uid]));
    let worker = client(&served.socket);
    for profile in [None, Some(ProfileRevisionId::new())] {
        let environment = environment(profile);
        for step in [
            Step::CreateDisk,
            Step::CreateNetwork,
            Step::StartVm,
            Step::WaitReady,
            Step::StopVm,
            Step::RemoveNetwork,
            Step::PurgeDisk,
        ] {
            worker.run(step, &environment).await.unwrap();
        }
        let calls = served
            .fake
            .calls
            .lock()
            .unwrap()
            .drain(..)
            .collect::<Vec<_>>();
        assert_eq!(
            calls,
            [
                Call::CreateDisk(environment.disk.id, environment.disk.size),
                Call::CreateNetwork(environment.id),
                Call::StartVm(VmSpec::from(&environment)),
                Call::WaitReady(environment.id),
                Call::StopVm(environment.id),
                Call::RemoveNetwork(environment.id),
                Call::RemoveDisk(environment.disk.id),
            ]
        );
    }
}

#[tokio::test]
async fn the_inventory_comes_back_as_it_was_given() {
    let served = serve(|uid| Peers::uids([uid]));
    let (booting, ready) = (EnvironmentId::new(), EnvironmentId::new());
    let inventory = Inventory {
        networks: [booting, ready, EnvironmentId::new()].into(),
        vms: BTreeMap::from([(booting, VmState::Booting), (ready, VmState::Ready)]),
        disks: [DiskId::new(), DiskId::new()].into(),
    };
    *served.fake.inventory.lock().unwrap() = inventory.clone();
    let worker = client(&served.socket);
    assert_eq!(worker.inventory().await.unwrap(), inventory);
    assert_eq!(worker.running().await.unwrap(), [booting, ready].into());
}

#[tokio::test]
async fn a_backend_failure_is_a_failed_step_with_its_message() {
    let served = serve(|uid| Peers::uids([uid]));
    *served.fake.failing.lock().unwrap() = Some("no space left".into());
    let result = client(&served.socket)
        .run(Step::CreateDisk, &environment(None))
        .await;
    assert_eq!(result, Err(WorkerError::Failed("no space left".into())));
}

#[tokio::test]
async fn a_caller_not_among_the_peers_is_refused_before_anything_is_done() {
    let served = serve(|uid| Peers::uids([uid + 1]));
    let result = client(&served.socket)
        .run(Step::CreateNetwork, &environment(None))
        .await;
    let Err(WorkerError::Failed(message)) = result else {
        panic!("expected a refusal, got {result:?}");
    };
    assert!(message.contains("may not call the worker"), "{message}");
    assert!(served.fake.calls().is_empty());

    let served = serve(|_| Peers::uids([]));
    assert!(matches!(
        client(&served.socket).inventory().await,
        Err(WorkerError::Failed(_))
    ));
}

#[tokio::test]
async fn a_worker_that_isnt_up_is_unavailable_until_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("worker.sock");
    let worker = client(&socket);
    let environment = environment(None);
    assert!(matches!(
        worker.run(Step::CreateNetwork, &environment).await,
        Err(WorkerError::Unavailable(_))
    ));

    let fake = Fake::default();
    let _stop = serve_at(&socket, &fake, Peers::uids([own_uid(dir.path())]));
    worker.run(Step::CreateNetwork, &environment).await.unwrap();
    assert_eq!(fake.calls(), [Call::CreateNetwork(environment.id)]);
}

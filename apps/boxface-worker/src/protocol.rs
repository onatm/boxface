//! The worker's protocol end to end: `WorkerClient` calling a fake backend that
//! `WorkerServer` serves over a Unix socket.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use boxface_catalog::{
    BuildFailure, BuildInputs, BuildLimits, BuildReport, BuildSpec, BuildState, CatalogWorker,
    Dotfiles, Flake, ImportSource, StagedImage, Storage,
};
use boxface_core::{
    DataDisk, DesiredState, DiskGib, DiskId, Environment, EnvironmentId, EnvironmentName,
    HostMemory, ImageId, ObservedState, OwnerId, ProfileDriveId, Resources, Retention, Step,
    Timestamp, VmExit, Worker, WorkerError, async_trait,
};
use boxface_worker::{GuestSocket, Inventory, VmSpec, VmState, WorkerClient};

use crate::server::{Peers, WorkerServer};
use crate::{Backend, BackendError};
use tokio::net::UnixListener;
use tokio::sync::oneshot;

/// The image the fake imports.
fn image_id() -> ImageId {
    format!("sha256:{}", "ab".repeat(32)).parse().unwrap()
}

/// The memory of the fake's host, each amount another.
const MEMORY: HostMemory = HostMemory {
    total: 64 << 30,
    available: 40 << 30,
    reserve: 2 << 30,
    overhead: 256 << 20,
    vms: 3,
    vms_promised: 12 << 30,
    builds_promised: 4 << 30,
};

/// What the fake backend was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    CreateDisk(DiskId, DiskGib),
    RemoveDisk(DiskId),
    CreateNetwork(EnvironmentId),
    RemoveNetwork(EnvironmentId),
    StartVm(VmSpec),
    WaitReady(EnvironmentId),
    GuestSocket(EnvironmentId),
    StopVm(EnvironmentId),
    StartBuild(BuildSpec),
    RemoveProfileDrive(ProfileDriveId),
    RemoveBuildCache(OwnerId),
    ImportImage(ImportSource),
    RemoveImage(ImageId),
}

#[derive(Clone, Default)]
struct Fake {
    calls: Arc<Mutex<Vec<Call>>>,
    inventory: Arc<Mutex<Inventory>>,
    out_of_memory: Arc<Mutex<Option<EnvironmentId>>>,
    build: Arc<Mutex<Option<BuildState>>>,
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
    async fn guest_socket(&self, environment: EnvironmentId) -> Result<GuestSocket, BackendError> {
        self.record(Call::GuestSocket(environment))?;
        Ok(GuestSocket {
            path: PathBuf::from(format!(
                "/state/environments/{environment}/guest/vsock.sock"
            )),
            port: 1026,
        })
    }
    async fn stop_vm(&self, environment: EnvironmentId) -> Result<(), BackendError> {
        self.record(Call::StopVm(environment))
    }
    async fn vm_exit(&self, environment: EnvironmentId) -> Result<VmExit, BackendError> {
        Ok(
            if *self.out_of_memory.lock().unwrap() == Some(environment) {
                VmExit::OutOfMemory
            } else {
                VmExit::Other
            },
        )
    }
    async fn memory(&self) -> Result<HostMemory, BackendError> {
        Ok(MEMORY)
    }
    async fn inventory(&self) -> Result<Inventory, BackendError> {
        Ok(self.inventory.lock().unwrap().clone())
    }
    async fn start_build(&self, build: &BuildSpec) -> Result<(), BackendError> {
        self.record(Call::StartBuild(build.clone()))
    }
    async fn build_status(&self, _: &ProfileDriveId) -> Result<BuildState, BackendError> {
        Ok(self
            .build
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(BuildState::Unknown))
    }
    async fn profile_drives(&self) -> Result<BTreeSet<ProfileDriveId>, BackendError> {
        let calls = self.calls();
        Ok(calls
            .iter()
            .filter_map(|call| match call {
                Call::StartBuild(build) => Some(build.drive.clone()),
                _ => None,
            })
            .collect())
    }
    async fn remove_profile_drive(&self, drive: &ProfileDriveId) -> Result<(), BackendError> {
        self.record(Call::RemoveProfileDrive(drive.clone()))
    }
    async fn remove_build_cache(&self, owner: &OwnerId) -> Result<(), BackendError> {
        self.record(Call::RemoveBuildCache(owner.clone()))
    }
    async fn staged_images(&self) -> Result<Vec<StagedImage>, BackendError> {
        Ok(vec![StagedImage {
            source: ImportSource::try_from("base").unwrap(),
            bytes: 2 << 30,
        }])
    }
    async fn import_image(&self, source: &ImportSource) -> Result<ImageId, BackendError> {
        self.record(Call::ImportImage(source.clone()))?;
        Ok(image_id())
    }
    async fn remove_image(&self, image: &ImageId) -> Result<(), BackendError> {
        self.record(Call::RemoveImage(image.clone()))
    }
    async fn storage(&self) -> Result<Storage, BackendError> {
        Ok(Storage {
            total: 80 << 30,
            free: 30 << 30,
            images: 3 << 30,
            profile_drives: 1 << 30,
            build_caches: 5 << 30,
            data_disks: 2 << 30,
            data_disks_full: Some(20 << 30),
            largest_disk: Some(10 << 30),
        })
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

fn environment(profile: Option<ProfileDriveId>) -> Environment {
    Environment {
        id: EnvironmentId::new(),
        owner: OwnerId::try_from("alice").unwrap(),
        name: EnvironmentName::try_from("dev").unwrap(),
        image: image_id(),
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
async fn the_hosts_memory_and_how_a_vm_ended_come_back() {
    let served = serve(|uid| Peers::uids([uid]));
    let worker = client(&served.socket);
    assert_eq!(worker.memory().await.unwrap(), MEMORY);
    let killed = EnvironmentId::new();
    *served.fake.out_of_memory.lock().unwrap() = Some(killed);
    assert_eq!(worker.vm_exit(killed).await.unwrap(), VmExit::OutOfMemory);
    let other = worker.vm_exit(EnvironmentId::new()).await.unwrap();
    assert_eq!(other, VmExit::Other);
}

#[tokio::test]
async fn each_step_becomes_its_call() {
    let served = serve(|uid| Peers::uids([uid]));
    let worker = client(&served.socket);
    for profile in [None, Some(build(None).drive)] {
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
async fn a_guest_socket_comes_through_whole() {
    let served = serve(|uid| Peers::uids([uid]));
    let environment = EnvironmentId::new();
    let worker = client(&served.socket);
    let socket = worker.guest_socket(environment).await.unwrap();
    assert_eq!(
        socket,
        GuestSocket {
            path: PathBuf::from(format!(
                "/state/environments/{environment}/guest/vsock.sock"
            )),
            port: 1026,
        }
    );
    assert_eq!(served.fake.calls(), [Call::GuestSocket(environment)]);

    *served.fake.failing.lock().unwrap() = Some("environment's VM isn't running".into());
    assert_eq!(
        worker.guest_socket(environment).await,
        Err(WorkerError::Failed("environment's VM isn't running".into()))
    );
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

fn build(dotfiles: Option<Dotfiles>) -> BuildSpec {
    let inputs = BuildInputs {
        owner: OwnerId::try_from("alice@example.com").unwrap(),
        flake: Flake {
            nix: "{ outputs = _: { }; }".into(),
            lock: "{}".into(),
            user: Some("{ }".into()),
        },
        dotfiles,
    };
    BuildSpec {
        drive: inputs.drive(),
        inputs,
        limits: BuildLimits {
            vcpus: 2.try_into().unwrap(),
            memory: 2048.try_into().unwrap(),
            timeout: Duration::from_secs(1800),
        },
    }
}

#[tokio::test]
async fn image_calls_come_through_whole() {
    let served = serve(|uid| Peers::uids([uid]));
    let client = client(&served.socket);
    let staged = client.staged_images().await.unwrap();
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].source.as_str(), "base");
    assert_eq!(staged[0].bytes, 2 << 30);
    let source = ImportSource::try_from("base").unwrap();
    let image = client.import_image(&source).await.unwrap();
    assert_eq!(image, image_id());
    client.remove_image(&image).await.unwrap();
    assert_eq!(
        served.fake.calls(),
        vec![Call::ImportImage(source), Call::RemoveImage(image)]
    );
}

#[tokio::test]
async fn builds_and_their_states_come_through_whole() {
    let served = serve(|uid| Peers::uids([uid]));
    let worker = client(&served.socket);
    let spec = build(Some(dotfiles()));
    worker.start_build(&spec).await.unwrap();
    assert_eq!(served.fake.calls(), [Call::StartBuild(spec.clone())]);
    assert_eq!(
        worker.profile_drives().await.unwrap(),
        [spec.drive.clone()].into()
    );

    for state in [
        BuildState::Unknown,
        BuildState::Running,
        BuildState::Ready(BuildReport {
            home_path: "/nix/store/abc-home-manager-path".into(),
            closure_mib: 412,
            dotfiles_commit: Some("0123abcd".into()),
            log_tail: "== packing the profile drive".into(),
        }),
        BuildState::Failed(BuildFailure {
            error: "nix build failed".into(),
            log_tail: "error: attribute missing".into(),
            dotfiles_commit: None,
        }),
    ] {
        *served.fake.build.lock().unwrap() = Some(state.clone());
        assert_eq!(worker.build_status(&spec.drive).await.unwrap(), state);
    }

    worker.remove_profile_drive(&spec.drive).await.unwrap();
    worker.remove_build_cache(&spec.inputs.owner).await.unwrap();
    assert_eq!(
        served.fake.calls()[1..],
        [
            Call::RemoveProfileDrive(spec.drive.clone()),
            Call::RemoveBuildCache(spec.inputs.owner.clone())
        ]
    );
    assert_eq!(worker.storage().await.unwrap().build_caches, 5 << 30);
}

#[tokio::test]
async fn a_build_whose_drive_isnt_its_inputs_hash_is_refused() {
    let served = serve(|uid| Peers::uids([uid]));
    let mut spec = build(None);
    spec.drive = build(Some(dotfiles())).drive;
    let result = client(&served.socket).start_build(&spec).await;
    let Err(WorkerError::Failed(message)) = result else {
        panic!("expected a refusal, got {result:?}");
    };
    assert!(message.contains("drive"), "{message}");
    assert!(served.fake.calls().is_empty());
}

fn dotfiles() -> Dotfiles {
    Dotfiles {
        repository: "https://example.com/dotfiles.git".parse().unwrap(),
        reference: Some("main".parse().unwrap()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn shutting_down_doesnt_wait_for_a_client_that_stopped_answering() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("worker.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let uid = own_uid(dir.path());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(
        WorkerServer::new(Fake::default(), Peers::uids([uid])).serve(listener, async {
            let _ = stopped.await;
        }),
    );
    // A client on its own runtime calls once, keeping its connection open, then stops running.
    let (called, wait_called) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let client_thread = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let worker = runtime.block_on(async {
            let worker = client(&socket);
            worker.inventory().await.unwrap();
            worker
        });
        called.send(()).unwrap();
        let _ = released.recv();
        drop(worker);
    });
    wait_called.recv().unwrap();
    stop.send(()).unwrap();
    let stopped = tokio::time::timeout(Duration::from_secs(5), server).await;
    release.send(()).unwrap();
    client_thread.join().unwrap();
    stopped.expect("the server stopped").unwrap().unwrap();
}

//! The lifecycle on a real KVM host: `Boxface`, on SQLite, running its steps through
//! `WorkerClient` and a `boxface-worker` serving the Firecracker backend. Ignored unless asked
//! for, since it needs the worker running as root, Firecracker, and an image:
//!
//! ```text
//! BOXFACE_KVM_SOCKET=/run/boxface-rust/worker.sock \
//! BOXFACE_KVM_STATE=/var/lib/boxface-rust/worker \
//! BOXFACE_KVM_IMAGE=<image id, sha256:...> BOXFACE_KVM_GUEST_PORT=1026 \
//! BOXFACE_KVM_FLAKE=<a directory with flake.nix and flake.lock> \
//! BOXFACE_KVM_PROFILE_IMAGE=<an image built from images/base, which mounts a profile> \
//! BOXFACE_KVM_WORKER_UNIT=<the worker's systemd unit, which the tests restart> \
//!   ./kvm --ignored --nocapture --test-threads=1
//! ```
//!
//! It runs as root, which the worker's `socket.users` must name, so that it can kill a VM
//! behind Boxface's back to check reconcile.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use boxface_catalog::{
    BuildInputs, BuildLimits, BuildSpec, BuildState, CatalogWorker, Dotfiles, Flake,
};
use boxface_client::Exec;
use boxface_client::Guest;
use boxface_client::connect::{Options, firecracker};
use boxface_core::{
    Boxface, CreateParams, CreateRequest, DiskDisposal, Environment, EnvironmentName, NoSharing,
    ObservedState, Operation, OperationId, OperationState, OwnerId, Principal, ProfileDriveId,
    Resources, StopCause, Worker,
};
use boxface_proto::Argv;
use boxface_proto::GuestPath;
use boxface_store::SqliteStore;
use boxface_worker::{VmSpec, VmState, WorkerClient};

struct Host {
    socket: PathBuf,
    state: PathBuf,
    image: String,
    guest_port: u32,
    worker_unit: String,
}

fn host() -> Host {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    Host {
        socket: var("BOXFACE_KVM_SOCKET").into(),
        state: var("BOXFACE_KVM_STATE").into(),
        image: var("BOXFACE_KVM_IMAGE"),
        guest_port: var("BOXFACE_KVM_GUEST_PORT").parse().unwrap(),
        worker_unit: var("BOXFACE_KVM_WORKER_UNIT"),
    }
}

async fn systemctl(verb: &str, unit: &str) {
    let status = tokio::process::Command::new("systemctl")
        .args([verb, unit])
        .status()
        .await
        .unwrap();
    assert!(status.success(), "systemctl {verb} {unit}");
}

/// Restarts the worker, and waits until it answers again.
async fn restart_worker(host: &Host, worker: &WorkerClient) {
    systemctl("restart", &host.worker_unit).await;
    wait_for_worker(worker).await;
}

async fn wait_for_worker(worker: &WorkerClient) {
    let started = Instant::now();
    while worker.inventory().await.is_err() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the worker didn't come back"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Runs a command in the guest, and returns its exit code and output.
async fn run(guest: &Guest, argv: &[&str]) -> (i32, String) {
    let out = GuestPath::try_from("/tmp/kvm-command.out").unwrap();
    let argv = Argv::try_from(argv.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>()).unwrap();
    let code = guest
        .exec(Exec::new(argv, out.clone(), out.clone()))
        .await
        .unwrap()
        .wait()
        .await
        .unwrap();
    let output = guest.read(&out, 0, None).await.unwrap();
    (code, String::from_utf8_lossy(&output.bytes).into_owned())
}

async fn finished(boxface: &Boxface, principal: &Principal, id: OperationId) -> Operation {
    let started = Instant::now();
    loop {
        let operation = boxface
            .store()
            .operation(&principal.owner, id)
            .await
            .unwrap()
            .unwrap();
        if operation.state.is_finished() {
            println!(
                "  {} {:?} in {:.1?}",
                operation.kind.name(),
                operation.state,
                started.elapsed()
            );
            return operation;
        }
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "{id} is stuck"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn environment(
    boxface: &Boxface,
    principal: &Principal,
    id: boxface_core::EnvironmentId,
) -> Environment {
    boxface
        .environment(principal, id)
        .await
        .unwrap()
        .environment
}

async fn guest(host: &Host, environment: &Environment) -> Guest {
    let socket = host
        .state
        .join("environments")
        .join(environment.id.to_string())
        .join("vsock.sock");
    let options = Options {
        connect_timeout: Duration::from_secs(5),
        keepalive: Duration::from_secs(30),
    };
    Guest::new(
        firecracker(&socket, host.guest_port, &options)
            .await
            .unwrap(),
    )
}

#[tokio::test]
#[ignore = "needs a KVM host with boxface-worker running; see the module's docs"]
async fn an_environment_runs_survives_a_restart_and_is_deleted() {
    let host = host();
    let worker = WorkerClient::new(&host.socket, Duration::from_secs(5));
    let boxface = Boxface::builder(
        SqliteStore::memory().await.unwrap(),
        worker.clone(),
        NoSharing,
    )
    .build();
    let alice = Principal {
        owner: OwnerId::try_from("alice").unwrap(),
    };

    println!("create");
    let request = CreateRequest {
        params: CreateParams {
            name: EnvironmentName::try_from("kvm").unwrap(),
            image: host.image.parse().unwrap(),
            profile: None,
            resources: Resources {
                vcpus: 2.try_into().unwrap(),
                memory: 1024.try_into().unwrap(),
                disk: 4.try_into().unwrap(),
            },
        },
        idempotency_key: None,
    };
    let created = boxface.create(&alice, request).await.unwrap();
    let created = finished(&boxface, &alice, created.id).await;
    assert_eq!(created.state, OperationState::Succeeded);
    let id = created.target;
    let env = environment(&boxface, &alice, id).await;
    assert_eq!(env.observed, ObservedState::Running);
    let inventory = worker.inventory().await.unwrap();
    assert_eq!(inventory.vms.get(&id), Some(&VmState::Ready));
    assert!(inventory.networks.contains(&id));
    assert!(inventory.disks.contains(&env.disk.id));

    println!("write to the data disk");
    let info = guest(&host, &env).await.info().await.unwrap();
    let marker = GuestPath::try_from(format!("{}/kvm-marker", info.home)).unwrap();
    guest(&host, &env)
        .await
        .write(&marker, id.to_string().as_bytes())
        .await
        .unwrap();

    println!("stop and start");
    let stop = boxface.stop(&alice, id, None).await.unwrap();
    assert_eq!(
        finished(&boxface, &alice, stop.id).await.state,
        OperationState::Succeeded
    );
    let inventory = worker.inventory().await.unwrap();
    assert!(!inventory.vms.contains_key(&id) && !inventory.networks.contains(&id));
    let start = boxface.start(&alice, id, None).await.unwrap();
    assert_eq!(
        finished(&boxface, &alice, start.id).await.state,
        OperationState::Succeeded
    );
    let read = guest(&host, &env)
        .await
        .read(&marker, 0, None)
        .await
        .unwrap();
    assert_eq!(
        read.bytes,
        id.to_string().as_bytes(),
        "the data disk kept the file"
    );

    println!("lose the VM, and reconcile");
    assert!(boxface.reconcile().await.unwrap().is_empty());
    let killed = std::process::Command::new("systemctl")
        .args([
            "kill",
            "--kill-whom=main",
            "--signal=SIGKILL",
            &format!("boxface-vm-{id}.service"),
        ])
        .status()
        .unwrap();
    assert!(killed.success());
    let started = Instant::now();
    while worker.running().await.unwrap().contains(&id) {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the VM didn't die"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let stopped = boxface.reconcile().await.unwrap();
    assert_eq!(stopped.iter().map(|e| e.id).collect::<Vec<_>>(), [id]);
    assert_eq!(
        environment(&boxface, &alice, id).await.observed,
        ObservedState::Stopped {
            cause: Some(StopCause::VmLost)
        }
    );

    println!("delete, purging the disk");
    let delete = boxface
        .delete(&alice, id, DiskDisposal::Purge, None)
        .await
        .unwrap();
    assert_eq!(
        finished(&boxface, &alice, delete.id).await.state,
        OperationState::Succeeded
    );
    let inventory = worker.inventory().await.unwrap();
    assert!(!inventory.vms.contains_key(&id));
    assert!(!inventory.networks.contains(&id));
    assert!(!inventory.disks.contains(&env.disk.id));
    assert!(
        !host
            .state
            .join("environments")
            .join(id.to_string())
            .exists()
    );
}

#[tokio::test]
#[ignore = "needs a KVM host with boxface-worker running; see the module's docs"]
async fn a_profile_drive_is_built_and_attached_to_a_vm() {
    let host = host();
    let flake = PathBuf::from(std::env::var("BOXFACE_KVM_FLAKE").expect("BOXFACE_KVM_FLAKE"));
    let worker = WorkerClient::new(&host.socket, Duration::from_secs(5));
    let owner = OwnerId::try_from("kvm-owner").unwrap();
    let inputs = BuildInputs {
        owner: owner.clone(),
        flake: Flake {
            nix: std::fs::read_to_string(flake.join("flake.nix")).unwrap(),
            lock: std::fs::read_to_string(flake.join("flake.lock")).unwrap(),
            user: None,
        },
        // GitHub's tiny sample repository: enough to fetch, record and render.
        dotfiles: Some(Dotfiles {
            repository: "https://github.com/octocat/Hello-World.git"
                .parse()
                .unwrap(),
            reference: Some("master".parse().unwrap()),
        }),
    };
    let profile: ProfileDriveId = inputs.drive();
    let spec = BuildSpec {
        drive: profile.clone(),
        inputs,
        limits: BuildLimits {
            vcpus: 2.try_into().unwrap(),
            memory: 2048.try_into().unwrap(),
            timeout: Duration::from_secs(40 * 60),
        },
    };
    // The drive is named by its inputs, which are the same each run: remove it, so it is
    // built again. The owner's build cache stays.
    worker.remove_profile_drive(&profile).await.unwrap();

    println!("build");
    let started = Instant::now();
    worker.start_build(&spec).await.unwrap();
    // Starting it again while it runs is done already, and the worker may restart meanwhile.
    worker.start_build(&spec).await.unwrap();
    restart_worker(&host, &worker).await;
    assert_eq!(
        worker.build_status(&profile).await.unwrap(),
        BuildState::Running
    );
    let state = loop {
        match worker.build_status(&profile).await.unwrap() {
            BuildState::Running => tokio::time::sleep(Duration::from_secs(5)).await,
            state => break state,
        }
        assert!(
            started.elapsed() < Duration::from_secs(45 * 60),
            "the build is stuck"
        );
    };
    let BuildState::Ready(report) = state else {
        panic!("the build didn't succeed: {state:?}");
    };
    println!(
        "  built in {:.0?}: {} MiB, {}",
        started.elapsed(),
        report.closure_mib,
        report.home_path
    );
    assert!(report.home_path.starts_with("/nix/store/"));
    let commit = report.dotfiles_commit.clone().expect("the dotfiles commit");
    assert_eq!(commit.len(), 40, "{commit}");
    assert_eq!(
        worker.build_status(&profile).await.unwrap(),
        BuildState::Ready(report),
        "the outcome is kept"
    );
    assert!(worker.profile_drives().await.unwrap().contains(&profile));
    assert!(worker.storage().await.unwrap().profile_drives > 0);

    println!("boot with the drive");
    let boxface = Boxface::builder(
        SqliteStore::memory().await.unwrap(),
        worker.clone(),
        NoSharing,
    )
    .build();
    let alice = Principal {
        owner: owner.clone(),
    };
    let request = CreateRequest {
        params: CreateParams {
            name: EnvironmentName::try_from("profiled").unwrap(),
            image: std::env::var("BOXFACE_KVM_PROFILE_IMAGE")
                .expect("BOXFACE_KVM_PROFILE_IMAGE")
                .parse()
                .unwrap(),
            profile: Some(profile.clone()),
            resources: Resources {
                vcpus: 2.try_into().unwrap(),
                memory: 1024.try_into().unwrap(),
                disk: 4.try_into().unwrap(),
            },
        },
        idempotency_key: None,
    };
    let created = boxface.create(&alice, request).await.unwrap();
    let created = finished(&boxface, &alice, created.id).await;
    assert_eq!(created.state, OperationState::Succeeded);
    let env = environment(&boxface, &alice, created.target).await;
    // Mounting the drive at /nix is the image's part; the worker's is to attach it, read-only,
    // as the fourth drive.
    let guest = guest(&host, &env).await;
    let read_only = guest
        .read(&GuestPath::try_from("/sys/block/vdd/ro").unwrap(), 0, None)
        .await
        .unwrap();
    assert_eq!(
        read_only.bytes, b"1\n",
        "the profile drive is vdd, read-only"
    );
    // And an image that mounts it uses it: the profile's packages and its dotfiles' commit.
    let (code, output) = run(&guest, &["/nix/profile/bin/hello"]).await;
    assert_eq!((code, output.trim()), (0, "Hello, world!"));
    let revision = guest
        .read(
            &GuestPath::try_from("/nix/boxface/dotfiles-revision").unwrap(),
            0,
            None,
        )
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&revision.bytes).trim(), commit);
    assert!(
        worker.remove_profile_drive(&profile).await.is_err(),
        "a drive in use can't be removed"
    );

    println!("clean up");
    let delete = boxface
        .delete(&alice, env.id, DiskDisposal::Purge, None)
        .await
        .unwrap();
    assert_eq!(
        finished(&boxface, &alice, delete.id).await.state,
        OperationState::Succeeded
    );
    worker.remove_profile_drive(&profile).await.unwrap();
    worker.remove_build_cache(&owner).await.unwrap();
    assert!(!worker.profile_drives().await.unwrap().contains(&profile));
    assert_eq!(
        worker.build_status(&profile).await.unwrap(),
        BuildState::Unknown
    );
}

#[tokio::test]
#[ignore = "needs a KVM host with boxface-worker running; see the module's docs"]
async fn a_worker_down_while_a_vm_boots_still_hears_it_is_ready() {
    let host = host();
    let worker = WorkerClient::new(&host.socket, Duration::from_secs(5));
    let vm = VmSpec {
        environment: boxface_core::EnvironmentId::new(),
        disk: boxface_core::DiskId::new(),
        image: host.image.parse().unwrap(),
        profile: None,
        vcpus: 2.try_into().unwrap(),
        memory: 1024.try_into().unwrap(),
    };
    worker
        .create_disk(vm.disk, 4.try_into().unwrap())
        .await
        .unwrap();
    worker.create_network(vm.environment).await.unwrap();
    worker.start_vm(&vm).await.unwrap();
    // The worker is down for longer than the guest takes to boot: the guest keeps trying to
    // say it is ready, and the worker hears it once it is back.
    systemctl("stop", &host.worker_unit).await;
    tokio::time::sleep(Duration::from_secs(20)).await;
    systemctl("start", &host.worker_unit).await;
    wait_for_worker(&worker).await;
    let started = Instant::now();
    worker.wait_ready(vm.environment).await.unwrap();
    println!(
        "  ready {:.1?} after the worker came back",
        started.elapsed()
    );
    assert_eq!(
        worker.inventory().await.unwrap().vms.get(&vm.environment),
        Some(&VmState::Ready)
    );

    // And once ready, a restart keeps it ready.
    restart_worker(&host, &worker).await;
    assert_eq!(
        worker.inventory().await.unwrap().vms.get(&vm.environment),
        Some(&VmState::Ready)
    );

    worker.stop_vm(vm.environment).await.unwrap();
    worker.remove_network(vm.environment).await.unwrap();
    worker.remove_disk(vm.disk).await.unwrap();
    let inventory = worker.inventory().await.unwrap();
    assert!(!inventory.vms.contains_key(&vm.environment));
    assert!(!inventory.networks.contains(&vm.environment));
    assert!(!inventory.disks.contains(&vm.disk));
}

//! The lifecycle on a real KVM host: `Boxface`, on SQLite, running its steps through
//! `WorkerClient` and a `boxface-worker` serving the Firecracker backend. Ignored unless asked
//! for, since it needs the worker running as root, Firecracker, and an image:
//!
//! ```text
//! BOXFACE_KVM_SOCKET=/run/boxface-rust/worker.sock \
//! BOXFACE_KVM_STATE=/var/lib/boxface-rust/worker \
//! BOXFACE_KVM_IMAGE=<image id> BOXFACE_KVM_GUEST_PORT=1026 \
//!   ./kvm --ignored --nocapture
//! ```
//!
//! It runs as root, which the worker's `socket.users` must name, so that it can kill a VM
//! behind Boxface's back to check reconcile.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use boxface_client::Guest;
use boxface_client::connect::{Options, firecracker};
use boxface_core::{
    Boxface, CreateParams, CreateRequest, DiskDisposal, Environment, EnvironmentName, NoSharing,
    ObservedState, Operation, OperationId, OperationState, OwnerId, Principal, Resources,
    StopCause, Worker,
};
use boxface_proto::GuestPath;
use boxface_store::SqliteStore;
use boxface_worker::{VmState, WorkerClient};

struct Host {
    socket: PathBuf,
    state: PathBuf,
    image: String,
    guest_port: u32,
}

fn host() -> Host {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    Host {
        socket: var("BOXFACE_KVM_SOCKET").into(),
        state: var("BOXFACE_KVM_STATE").into(),
        image: var("BOXFACE_KVM_IMAGE"),
        guest_port: var("BOXFACE_KVM_GUEST_PORT").parse().unwrap(),
    }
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

//! `boxfacectl` run as a program against the API served on a Unix socket, over `Boxface` on
//! `SqliteStore` and `FakeWorker`, with a guest agent in a temporary directory; `connect` runs
//! in a pseudo-terminal.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use boxface_api::{GuestConnection, GuestError, Guests, Listener, Transport, serve};
use boxface_catalog::{Catalog, ImportSource};
use boxface_core::{Boxface, EnvironmentId, Limits, NoSharing, OwnerId, async_trait};
use boxface_identity::Local;
use boxface_store::SqliteStore;
use boxface_testing::{FakeWorker, GuestHarness, flake_lock, image_id};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

struct HarnessGuests {
    guest: boxface_client::Guest,
    socket: PathBuf,
    /// The next connection breaks once this many bytes went to the guest agent, or came from
    /// it; none does at 0.
    cut: std::sync::Arc<AtomicU64>,
}

#[async_trait]
impl Guests for HarnessGuests {
    async fn guest(&self, _: EnvironmentId) -> Result<boxface_client::Guest, GuestError> {
        Ok(self.guest.clone())
    }

    async fn connection(&self, _: EnvironmentId) -> Result<GuestConnection, GuestError> {
        let connection = tokio::net::UnixStream::connect(&self.socket)
            .await
            .map_err(|e| GuestError(e.to_string()))?;
        let cut = self.cut.swap(0, Ordering::SeqCst);
        if cut == 0 {
            return Ok(Box::new(connection));
        }
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let (from_client, mut to_client) = tokio::io::split(theirs);
            let (from_guest, mut to_guest) = connection.into_split();
            let (mut from_client, mut from_guest) = (from_client.take(cut), from_guest.take(cut));
            tokio::select! {
                _ = tokio::io::copy(&mut from_client, &mut to_guest) => {}
                _ = tokio::io::copy(&mut from_guest, &mut to_client) => {}
            }
        });
        Ok(Box::new(ours))
    }
}

/// The API on a Unix socket, a staged image named `base`, and `boxfacectl.toml` for it.
struct Served {
    config: PathBuf,
    /// The secrets behind the API, for what only the secrets page does.
    secrets: boxface_secrets::Secrets,
    /// The worker and the builder behind the catalog, which the tests step through builds.
    worker: FakeWorker,
    builder: boxface_catalog::Builder,
    guest: GuestHarness,
    cut: std::sync::Arc<AtomicU64>,
    _stop: oneshot::Sender<()>,
    _dir: tempfile::TempDir,
}

async fn served(forwards: &[u16]) -> Served {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("api.sock");
    let worker = FakeWorker::new();
    worker.stage(ImportSource::try_from("base").unwrap(), image_id(1));
    let store = SqliteStore::memory().await.unwrap();
    let catalog = Catalog::new(store.clone(), worker.clone(), flake_lock());
    let builder = catalog.builder(boxface_catalog::BuildLimits {
        vcpus: boxface_core::Vcpus::try_from(2).unwrap(),
        memory: boxface_core::MemoryMib::try_from(2048).unwrap(),
        timeout: Duration::from_secs(1800),
    });
    let keeper = boxface_secrets::KeyFile::create(&dir.path().join("secrets.key")).unwrap();
    let secrets = boxface_secrets::Secrets::new(store.clone(), keeper);
    let boxface = Boxface::builder(store, worker.clone(), NoSharing).build();
    let guest = GuestHarness::start().await.unwrap();
    let cut = std::sync::Arc::new(AtomicU64::new(0));
    let guests = std::sync::Arc::new(HarnessGuests {
        guest: guest.guest().clone(),
        socket: guest.socket().to_owned(),
        cut: cut.clone(),
    });
    let app = axum::Router::new()
        .merge(boxface_api::environments(boxface.clone(), catalog.clone()))
        .merge(boxface_api::guests(boxface, guests))
        .merge(boxface_api::catalog(catalog))
        .merge(boxface_api::secrets(secrets.clone()))
        .merge(boxface_api::host(Limits::default()));
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(serve(
        app,
        vec![Listener::new(
            Transport::Unix(listener),
            Local::new(OwnerId::try_from("me").unwrap()),
        )],
        Duration::from_secs(5),
        async {
            let _ = stopped.await;
        },
    ));
    let config = dir.path().join("boxfacectl.toml");
    let init = ctl(&config, &["init", "--socket", socket.to_str().unwrap()]).await;
    assert!(init.status.success(), "{}", text(&init.stderr));
    // The shell the guest harness has, and the forwards asked for.
    let file = std::fs::read_to_string(&config)
        .unwrap()
        .replace(r#"argv = ["bash", "-l"]"#, r#"argv = ["sh"]"#)
        .replace("forwards = []", &format!("forwards = {forwards:?}"));
    std::fs::write(&config, file).unwrap();
    Served {
        config,
        secrets,
        worker,
        builder,
        guest,
        cut,
        _stop: stop,
        _dir: dir,
    }
}

async fn ctl(config: &Path, args: &[&str]) -> Output {
    tokio::process::Command::new(env!("CARGO_BIN_EXE_boxfacectl"))
        .arg("--config")
        .arg(config)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap()
}

/// Runs a command that must succeed, and returns its stdout.
async fn ok(served: &Served, args: &[&str]) -> String {
    let output = ctl(&served.config, args).await;
    assert!(
        output.status.success(),
        "{args:?}: {}",
        text(&output.stderr)
    );
    text(&output.stdout)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn json(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn setup_then_an_environment_is_created_stopped_started_and_deleted() {
    let served = served(&[]).await;
    let setup = ok(
        &served,
        &[
            "--json",
            "setup",
            "base",
            "main",
            "--vcpus",
            "2",
            "--memory-mib",
            "2048",
            "--disk-gib",
            "10",
        ],
    )
    .await;
    assert_eq!(json(&setup)["image"], "main");
    // Setting up again leaves the default template as it is.
    let again = ctl(&served.config, &["setup", "base", "main"]).await;
    assert!(
        text(&again.stderr).contains("there already"),
        "{}",
        text(&again.stderr)
    );

    let created = json(&ok(&served, &["--json", "create", "dev"]).await);
    assert_eq!(created["name"], "dev");
    assert_eq!(created["observed"]["state"], "running");
    assert_eq!(created["vcpus"], 2);

    let listed = ok(&served, &["list"]).await;
    let lines: Vec<&str> = listed.lines().collect();
    assert!(lines[0].starts_with("NAME"), "{listed}");
    assert!(
        lines[1].starts_with("dev ") && lines[1].contains("running"),
        "{listed}"
    );

    let stopped = json(&ok(&served, &["--json", "stop", "dev"]).await);
    assert_eq!(stopped["observed"]["state"], "stopped");
    let accepted = json(&ok(&served, &["--json", "start", "dev", "--no-wait"]).await);
    let operation = accepted["id"].as_str().unwrap().to_owned();
    ok(&served, &["operation", &operation, "--follow"]).await;
    let inspected = ok(&served, &["inspect", "dev"]).await;
    assert!(
        inspected.contains("state:") && inspected.contains("running"),
        "{inspected}"
    );

    // Deleting asks for the name, which a program without a terminal can't type.
    let refused = ctl(&served.config, &["delete", "dev"]).await;
    assert!(!refused.status.success());
    assert!(
        text(&refused.stderr).contains("--yes"),
        "{}",
        text(&refused.stderr)
    );
    let deleted = json(
        &ok(
            &served,
            &["--json", "delete", "dev", "--yes", "--purge-data"],
        )
        .await,
    );
    assert_eq!(deleted["disk"]["retention"], "purged");
    assert_eq!(
        json(&ok(&served, &["--json", "list"]).await),
        serde_json::json!([])
    );
}

#[tokio::test]
async fn secrets_are_listed_scoped_and_removed_never_with_their_values() {
    let served = served(&[]).await;
    let me = boxface_core::Principal {
        owner: OwnerId::try_from("me").unwrap(),
    };
    // Values are entered on the secrets page; boxfacectl never sends one.
    served
        .secrets
        .save(
            &me,
            &"GH_TOKEN".try_into().unwrap(),
            &"ghp_never-shown".try_into().unwrap(),
            &boxface_secrets::Scope::Everywhere,
        )
        .await
        .unwrap();
    let scoped = ok(
        &served,
        &["secret", "scope", "GH_TOKEN", "--only", "gh", "git"],
    )
    .await;
    assert_eq!(scoped, "GH_TOKEN: given to only gh git\n");
    let listed = ok(&served, &["secret", "list"]).await;
    assert!(
        listed.contains("GH_TOKEN") && listed.contains("only gh git"),
        "{listed}"
    );
    let as_json = json(&ok(&served, &["--json", "secret", "list"]).await);
    assert_eq!(
        as_json[0]["scope"],
        serde_json::json!({"only": ["gh", "git"]})
    );
    assert!(
        !as_json.to_string().contains("ghp_never-shown"),
        "{as_json}"
    );

    for bad in [
        &["secret", "scope", "GH_TOKEN"][..],
        &[
            "secret",
            "scope",
            "GH_TOKEN",
            "--everywhere",
            "--only",
            "gh",
        ],
        &["secret", "scope", "GH_TOKEN", "--only"],
        &["secret", "scope", "gh_token", "--everywhere"],
    ] {
        let refused = ctl(&served.config, bad).await;
        assert!(!refused.status.success(), "{bad:?}");
    }

    assert_eq!(
        ok(&served, &["secret", "scope", "GH_TOKEN", "--everywhere"]).await,
        "GH_TOKEN: given to every program\n"
    );
    // Without a terminal to ask on, removing needs --yes.
    let asked = ctl(&served.config, &["secret", "remove", "GH_TOKEN"]).await;
    assert!(!asked.status.success());
    assert!(
        text(&asked.stderr).contains("--yes"),
        "{}",
        text(&asked.stderr)
    );
    assert_eq!(
        ok(&served, &["secret", "remove", "GH_TOKEN", "--yes"]).await,
        "removed GH_TOKEN\n"
    );
    let listed = json(&ok(&served, &["--json", "secret", "list"]).await);
    assert_eq!(listed, serde_json::json!([]));
}

/// Runs the build that is waiting to its end, as `state`.
async fn build(served: &Served, state: boxface_catalog::BuildState) {
    use boxface_catalog::BuildStep;
    let drive = loop {
        if let BuildStep::Started(drive) = served.builder.step().await.unwrap() {
            break drive;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    served.worker.finish_build(&drive, state);
    while !matches!(served.builder.step().await.unwrap(), BuildStep::Finished(_)) {}
}

#[tokio::test]
async fn profiles_are_saved_followed_to_their_build_listed_shown_and_removed() {
    use boxface_catalog::{BuildFailure, BuildReport, BuildState};
    let served = served(&[]).await;
    let save = |args: &'static [&'static str]| {
        let config = served.config.clone();
        tokio::spawn(async move {
            let mut all = vec!["--json", "profile", "save"];
            all.extend_from_slice(args);
            ctl(&config, &all).await
        })
    };

    // Saving follows the build until the drive is ready.
    let saving = save(&[
        "agents",
        "--package",
        "ripgrep",
        "--package",
        "claude-code",
        "--unfree",
    ]);
    build(
        &served,
        BuildState::Ready(BuildReport {
            home_path: "/nix/store/home".into(),
            closure_mib: 100,
            dotfiles_commit: None,
            log_tail: "done".into(),
        }),
    )
    .await;
    let saved = saving.await.unwrap();
    assert!(saved.status.success(), "{}", text(&saved.stderr));
    let revision = json(&text(&saved.stdout));
    assert_eq!(revision["number"], 1);
    assert_eq!(revision["build"]["state"], "ready", "{revision}");

    // The same spec again adds no revision.
    let again = ok(
        &served,
        &[
            "profile",
            "save",
            "agents",
            "--package",
            "claude-code",
            "--package",
            "ripgrep",
            "--unfree",
        ],
    )
    .await;
    assert_eq!(again.trim(), "ready, 100 MiB");

    let list = ok(&served, &["profile", "list"]).await;
    assert!(
        list.contains("agents") && list.contains("ready, 100 MiB"),
        "{list}"
    );
    let show = ok(&served, &["profile", "show", "agents"]).await;
    assert!(
        show.contains("claude-code ripgrep") && show.contains("allowed"),
        "{show}"
    );

    // A build that fails says why, and the command fails.
    let saving = save(&["broken", "--package", "nope"]);
    build(
        &served,
        BuildState::Failed(BuildFailure {
            error: "nix build failed".into(),
            log_tail: "error: attribute 'nope' missing".into(),
            dotfiles_commit: None,
        }),
    )
    .await;
    let failed = saving.await.unwrap();
    assert!(!failed.status.success());
    let stderr = text(&failed.stderr);
    assert!(
        stderr.contains("nix build failed") && stderr.contains("attribute 'nope' missing"),
        "{stderr}"
    );

    // --no-wait returns while it is pending; remove takes it away.
    let pending = ok(
        &served,
        &["profile", "save", "later", "--package", "fd", "--no-wait"],
    )
    .await;
    assert_eq!(pending.trim(), "pending");
    ok(&served, &["profile", "remove", "later"]).await;
    let list = ok(&served, &["profile", "list"]).await;
    assert!(!list.contains("later"), "{list}");
}

#[tokio::test]
async fn memory_says_what_is_promised_and_free() {
    let served = served(&[]).await;
    served.worker.set_memory(boxface_core::HostMemory {
        total: 16 << 30,
        available: 15 << 30,
        reserve: 2 << 30,
        overhead: 256 << 20,
        vms: 2,
        vms_promised: 8 << 30,
        builds_promised: 1 << 30,
    });
    assert_eq!(
        ok(&served, &["memory"]).await,
        "total:                 16384 MiB\n\
         kept for the host:     2048 MiB\n\
         running environments:  8192 MiB (2)\n\
         profile builds:        1024 MiB\n\
         free for one more:     5120 MiB, 256 MiB of it overhead\n"
    );
    let memory = json(&ok(&served, &["memory", "--json"]).await);
    assert_eq!(memory["free"], 5_u64 << 30);
}

#[tokio::test]
async fn images_are_imported_listed_and_removed() {
    let served = served(&[]).await;
    let listed = json(&ok(&served, &["--json", "image", "list"]).await);
    assert_eq!(listed["images"], serde_json::json!([]));
    assert_eq!(listed["staged"][0]["source"], "base");
    let id = json(
        &ok(
            &served,
            &["--json", "image", "import", "base", "--alias", "main"],
        )
        .await,
    );
    let id = id.as_str().unwrap().to_owned();
    let listed = ok(&served, &["image", "list"]).await;
    assert!(listed.contains(&id) && listed.contains("main"), "{listed}");
    // An alias points to it, so it stays.
    let refused = ctl(&served.config, &["image", "delete", &id]).await;
    assert!(!refused.status.success());
    assert!(
        text(&refused.stderr).contains("image_in_use"),
        "{}",
        text(&refused.stderr)
    );
}

#[tokio::test]
async fn a_missing_or_incomplete_configuration_is_refused_and_init_never_replaces_one() {
    let served = served(&[]).await;
    let dir = tempfile::tempdir().unwrap();
    let missing = ctl(&dir.path().join("none.toml"), &["list"]).await;
    assert!(
        text(&missing.stderr).contains("boxfacectl init"),
        "{}",
        text(&missing.stderr)
    );
    let partial = dir.path().join("partial.toml");
    std::fs::write(&partial, "[server]\nsocket = \"/run/a.sock\"\n").unwrap();
    let partial = ctl(&partial, &["list"]).await;
    assert!(
        text(&partial.stderr).contains("missing keys: server.connect_timeout"),
        "{}",
        text(&partial.stderr)
    );
    let again = ctl(
        &served.config,
        &["init", "--url", "https://boxface.example"],
    )
    .await;
    assert!(!again.status.success());
    assert!(
        text(&again.stderr).contains("never replaces"),
        "{}",
        text(&again.stderr)
    );
    // A create the server can't fill in says what is missing.
    let create = ctl(&served.config, &["create", "dev"]).await;
    assert!(
        text(&create.stderr).contains("image"),
        "{}",
        text(&create.stderr)
    );
}

/// `boxfacectl` in a pseudo-terminal.
struct Pty {
    child: tokio::process::Child,
    pty: pty_process::Pty,
    seen: Vec<u8>,
}

impl Pty {
    fn spawn(config: &Path, args: &[&str]) -> Self {
        let (pty, pts) = pty_process::open().unwrap();
        pty.resize(pty_process::Size::new(24, 80)).unwrap();
        let child = pty_process::Command::new(env!("CARGO_BIN_EXE_boxfacectl"))
            .arg("--config")
            .arg(config)
            .args(args)
            .spawn(pts)
            .unwrap();
        Self {
            child,
            pty,
            seen: Vec::new(),
        }
    }

    async fn until(&mut self, needle: &str) {
        let mut chunk = [0; 4096];
        let found = tokio::time::timeout(Duration::from_secs(20), async {
            while !text(&self.seen).contains(needle) {
                let n = self.pty.read(&mut chunk).await.unwrap();
                assert!(
                    n > 0,
                    "the terminal closed before {needle:?}: {}",
                    text(&self.seen)
                );
                self.seen.extend_from_slice(&chunk[..n]);
            }
        })
        .await;
        assert!(found.is_ok(), "no {needle:?} in {:?}", text(&self.seen));
    }

    async fn type_in(&mut self, bytes: &[u8]) {
        self.pty.write_all(bytes).await.unwrap();
    }

    async fn exit_code(mut self) -> Option<i32> {
        // Read what is left, so the program isn't held writing.
        let mut chunk = [0; 4096];
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            while let Ok(n) = self.pty.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                self.seen.extend_from_slice(&chunk[..n]);
            }
        })
        .await;
        tokio::time::timeout(Duration::from_secs(10), self.child.wait())
            .await
            .expect("boxfacectl exits")
            .unwrap()
            .code()
    }
}

async fn running(served: &Served) {
    ok(
        served,
        &[
            "setup",
            "base",
            "main",
            "--vcpus",
            "2",
            "--memory-mib",
            "2048",
            "--disk-gib",
            "10",
        ],
    )
    .await;
    ok(served, &["create", "dev"]).await;
}

#[tokio::test]
async fn connect_opens_a_terminal_detaches_and_attaches_again_to_the_same_one() {
    let served = served(&[]).await;
    running(&served).await;

    let mut first = Pty::spawn(&served.config, &["connect", "dev"]);
    first.until("opened terminal main; ctrl-] detaches").await;
    first.type_in(b"MARK=kept; echo first-$MARK\r").await;
    first.until("first-kept").await;
    first.type_in(b"\x1d").await;
    assert_eq!(first.exit_code().await, Some(0));

    let terminals = ok(&served, &["--json", "list"]).await;
    assert!(terminals.contains("dev"));
    let mut second = Pty::spawn(&served.config, &["connect", "dev"]);
    second.until("joined terminal main").await;
    // The same shell: what the first client set is still there.
    second.type_in(b"echo again-$MARK\r").await;
    second.until("again-kept").await;
    // A resized window reaches the terminal.
    second.pty.resize(pty_process::Size::new(40, 120)).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    second.type_in(b"stty size\r").await;
    second.until("40 120").await;
    second.type_in(b"exit 3\r").await;
    second.until("exited with 3").await;
    assert_eq!(second.exit_code().await, Some(3));
}

#[tokio::test]
async fn connect_forwards_ports_while_attached() {
    // Something listening in the "guest", which is this host for the harness.
    let guest = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let guest_port = guest.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = guest.accept().await {
            tokio::spawn(async move {
                let mut line = [0; 5];
                stream.read_exact(&mut line).await.unwrap();
                stream.write_all(b"pong\n").await.unwrap();
            });
        }
    });
    let free = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = free.local_addr().unwrap().port();
    drop(free);
    // A configured forward whose port is taken here is left out, with a line saying so.
    let taken = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let taken_port = taken.local_addr().unwrap().port();
    let served = served(&[taken_port]).await;
    running(&served).await;

    let forward = format!("{local}:{guest_port}");
    let mut attached = Pty::spawn(&served.config, &["connect", "dev", "--forward", &forward]);
    attached.until("opened terminal main").await;
    assert!(text(&attached.seen).contains(&format!("not forwarding 127.0.0.1:{taken_port}")));
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", local))
        .await
        .unwrap();
    stream.write_all(b"ping\n").await.unwrap();
    let mut answer = [0; 5];
    stream.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer, b"pong\n");
    attached.type_in(b"\x1d").await;
    assert_eq!(attached.exit_code().await, Some(0));
}

#[tokio::test]
async fn exec_passes_output_input_and_the_exit_code_through() {
    let served = served(&[]).await;
    running(&served).await;

    let script = "echo out; echo err >&2; echo $MARK; pwd; cat; exit 7";
    let root = served.guest.root().to_string();
    let run = [
        "exec", "--env", "MARK=a=b", "--cwd", &root, "dev", "sh", "-c", script,
    ];
    let output = ctl(&served.config, &run).await;
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(text(&output.stdout), format!("out\na=b\n{root}\n"));
    assert_eq!(text(&output.stderr), "err\n");

    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_boxfacectl"))
        .arg("--config")
        .arg(&served.config)
        .args(["exec", "-i", "dev", "--", "cat"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let sent: Vec<u8> = bytes(3 * 1024 * 1024);
    let mut stdin = child.stdin.take().unwrap();
    let input = sent.clone();
    tokio::spawn(async move { stdin.write_all(&input).await });
    let output = child.wait_with_output().await.unwrap();
    assert!(output.status.success());
    assert!(output.stdout == sent, "cat gave back something else");

    let missing = ctl(&served.config, &["exec", "dev", "no-such-program"]).await;
    assert_eq!(missing.status.code(), Some(1));
    assert!(text(&missing.stderr).contains("not found"));
}

#[tokio::test]
async fn ctrl_c_interrupts_what_exec_runs() {
    let served = served(&[]).await;
    running(&served).await;
    let script = "trap 'echo caught; exit 5' INT; echo ready; while :; do sleep 0.1; done";
    let mut pty = Pty::spawn(&served.config, &["exec", "dev", "sh", "-c", script]);
    pty.until("ready").await;
    pty.type_in(b"\x03").await;
    pty.until("caught").await;
    assert_eq!(pty.exit_code().await, Some(5));
}

/// Bytes with no period a copy's blocks could hide.
fn bytes(len: usize) -> Vec<u8> {
    let mut state = 1_u32;
    std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    })
    .take(len)
    .collect()
}

/// The files a copy gathers in, in a directory.
fn partials(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).unwrap();
    let paths = entries.map(|entry| entry.unwrap().path());
    let partial = |path: &PathBuf| path.extension().is_some_and(|e| e == "partial");
    paths.filter(partial).collect()
}

#[tokio::test]
async fn cp_copies_a_file_both_ways_and_goes_on_when_the_connection_breaks() {
    use std::os::unix::fs::PermissionsExt;
    let served = served(&[]).await;
    running(&served).await;
    let here = tempfile::tempdir().unwrap();
    let there = served.guest.root().as_path().to_owned();
    let from = here.path().join("it's a tool");
    let contents = bytes(5 * 1024 * 1024 + 17);
    std::fs::write(&from, &contents).unwrap();
    std::fs::set_permissions(&from, std::fs::Permissions::from_mode(0o750)).unwrap();

    // Into a directory, broken once on the way.
    served.cut.store(2 * 1024 * 1024, Ordering::SeqCst);
    let to = format!("dev:{}", there.display());
    let output = ctl(&served.config, &["cp", from.to_str().unwrap(), &to]).await;
    let said = text(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert!(said.contains("the connection broke"), "{said}");
    assert!(said.contains("going on from"), "{said}");
    let copied = there.join("it's a tool");
    assert!(std::fs::read(&copied).unwrap() == contents);
    let mode = std::fs::metadata(&copied).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o750);
    assert!(partials(&there).is_empty());

    // And back, over a file that is there, broken once on the way.
    let back = here.path().join("back");
    std::fs::write(&back, "old").unwrap();
    served.cut.store(2 * 1024 * 1024, Ordering::SeqCst);
    let source = format!("dev:{}", copied.display());
    let output = ctl(&served.config, &["cp", &source, back.to_str().unwrap()]).await;
    let said = text(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert!(said.contains("going on from"), "{said}");
    assert!(std::fs::read(&back).unwrap() == contents);
    let mode = std::fs::metadata(&back).unwrap().permissions().mode();
    assert_eq!(mode & 0o111, 0o111);
    assert!(partials(here.path()).is_empty());

    // An empty file is a file.
    let empty = here.path().join("empty");
    std::fs::write(&empty, "").unwrap();
    let to = format!("dev:{}/nothing", there.display());
    ok(&served, &["cp", empty.to_str().unwrap(), &to]).await;
    assert_eq!(std::fs::read(there.join("nothing")).unwrap(), b"");
}

#[tokio::test]
async fn cp_never_puts_a_damaged_copy_in_place() {
    let served = served(&[]).await;
    running(&served).await;
    let here = tempfile::tempdir().unwrap();
    let there = served.guest.root().as_path().to_owned();
    let from = here.path().join("data");
    std::fs::write(&from, bytes(300 * 1024)).unwrap();
    let to = there.join("data");
    std::fs::write(&to, "old").unwrap();

    // What an earlier copy left, damaged since.
    let digest = ctl(
        &served.config,
        &["exec", "dev", "sha256sum", from.to_str().unwrap()],
    )
    .await;
    let digest = text(&digest.stdout)[..16].to_owned();
    let partial = there.join(format!(".data.{digest}.partial"));
    std::fs::write(&partial, vec![0; 128 * 1024]).unwrap();

    let arguments = [
        "cp",
        from.to_str().unwrap(),
        &format!("dev:{}", to.display()),
    ];
    let output = ctl(&served.config, &arguments).await;
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("isn't what was sent"));
    assert_eq!(std::fs::read(&to).unwrap(), b"old");
    assert!(partials(&there).is_empty());
    ok(&served, &arguments).await;
    assert!(std::fs::read(&to).unwrap() == bytes(300 * 1024));

    for (from, to) in [("here", "there"), ("dev:/a", "dev:/b")] {
        let refused = ctl(&served.config, &["cp", from, to]).await;
        assert!(text(&refused.stderr).contains("one side is NAME:PATH"));
    }
    let dir = ctl(
        &served.config,
        &["cp", here.path().to_str().unwrap(), "dev:/tmp"],
    )
    .await;
    assert!(text(&dir.stderr).contains("cp copies one file"));
}

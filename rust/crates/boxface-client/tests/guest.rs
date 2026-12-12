//! The client against a real guest agent, served on a Unix socket in a temporary directory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::path::Path;
use std::time::Duration;

use boxface_client::{ErrorKind, Event, Exec, FileKind, Guest, Signal, Spawn, TtySize, connect};
use boxface_proto::{Argv, GuestPath, MAX_CHUNK, Variable, v1};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio_stream::wrappers::{ReceiverStream, UnixListenerStream};

const OPTIONS: connect::Options = connect::Options {
    connect_timeout: Duration::from_secs(5),
    keepalive: Duration::from_secs(30),
};

/// A guest agent serving in a temporary directory, which the tests also use for files.
struct Harness {
    dir: TempDir,
    guest: Guest,
}

impl Harness {
    async fn new() -> Self {
        // macOS's temporary directory is behind a symbolic link; the guest sees real paths.
        let dir = TempDir::new().unwrap();
        let socket = dir.path().join("guest.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let guest = boxface_guest::Guest::new().unwrap();
        tokio::spawn(guest.serve(UnixListenerStream::new(listener)));
        let channel = connect::unix(&socket, &OPTIONS).await.unwrap();
        Self {
            dir,
            guest: Guest::new(channel),
        }
    }

    /// The temporary directory, as the guest sees it.
    fn root(&self) -> GuestPath {
        let path = self.dir.path().canonicalize().unwrap();
        GuestPath::try_from(path.to_str().unwrap()).unwrap()
    }

    fn path(&self, name: &str) -> GuestPath {
        let path = self.dir.path().canonicalize().unwrap().join(name);
        GuestPath::try_from(path.to_str().unwrap()).unwrap()
    }

    async fn contents(&self, path: &GuestPath) -> String {
        String::from_utf8(self.guest.read(path, 0, None).await.unwrap()).unwrap()
    }
}

fn argv(args: &[&str]) -> Argv {
    Argv::try_from(args.iter().map(|&a| a.to_owned()).collect::<Vec<_>>()).unwrap()
}

fn sh(script: &str) -> Argv {
    argv(&["sh", "-c", script])
}

#[tokio::test]
async fn info_names_the_user_it_runs_as() {
    let h = Harness::new().await;
    let info = h.guest.info().await.unwrap();
    assert_eq!(info.revision, boxface_proto::REVISION);
    assert_eq!(
        Some(info.user.as_str()),
        std::env::var("USER").ok().as_deref()
    );
}

#[tokio::test]
async fn exec_writes_output_to_files_and_returns_the_exit_code() {
    let h = Harness::new().await;
    let (out, err) = (h.path("out"), h.path("err"));
    let command = Exec::new(
        sh("echo out; echo err >&2; exit 3"),
        out.clone(),
        err.clone(),
    );
    let code = h.guest.exec(command).await.unwrap().wait().await.unwrap();
    assert_eq!(code, 3);
    assert_eq!(h.contents(&out).await, "out\n");
    assert_eq!(h.contents(&err).await, "err\n");
}

#[tokio::test]
async fn exec_to_one_file_keeps_the_order() {
    let h = Harness::new().await;
    let log = h.path("log");
    let command = Exec::new(sh("echo 1; echo 2 >&2; echo 3"), log.clone(), log.clone());
    h.guest.exec(command).await.unwrap().wait().await.unwrap();
    assert_eq!(h.contents(&log).await, "1\n2\n3\n");
}

#[tokio::test]
async fn exec_runs_in_cwd_with_variables() {
    let h = Harness::new().await;
    let log = h.path("log");
    let cwd = h.root();
    let variable = Variable::try_from(v1::Variable {
        name: "GREETING".into(),
        value: "hello".into(),
    })
    .unwrap();
    let command = Exec::new(sh("echo $GREETING; pwd"), log.clone(), log.clone())
        .cwd(cwd.clone())
        .env(variable);
    h.guest.exec(command).await.unwrap().wait().await.unwrap();
    assert_eq!(
        h.contents(&log).await,
        format!("hello\n{}\n", cwd.as_path().display())
    );
}

#[tokio::test]
async fn exec_streams_stdin() {
    let h = Harness::new().await;
    let log = h.path("log");
    let execution = h
        .guest
        .exec(Exec::new(argv(&["cat"]), log.clone(), log.clone()).stdin())
        .await
        .unwrap();
    let control = execution.control();
    control.stdin(b"hello ").await.unwrap();
    control.stdin(b"world").await.unwrap();
    control.close_stdin().await.unwrap();
    assert_eq!(execution.wait().await.unwrap(), 0);
    assert_eq!(h.contents(&log).await, "hello world");
}

#[tokio::test]
async fn a_signal_reaches_the_command() {
    let h = Harness::new().await;
    let log = h.path("log");
    let execution = h
        .guest
        .exec(Exec::new(argv(&["sleep", "30"]), log.clone(), log))
        .await
        .unwrap();
    execution.control().signal(Signal::Terminate).await.unwrap();
    assert_eq!(execution.wait().await.unwrap(), 128 + 15);
}

#[tokio::test]
async fn dropping_an_execution_kills_the_command_and_what_it_started() {
    let h = Harness::new().await;
    let (log, pids) = (h.path("log"), h.path("pids"));
    // The command starts a child in the background and records both process ids.
    let script = format!("sleep 30 & echo $$ $! > {pids}; wait");
    let execution = h
        .guest
        .exec(Exec::new(sh(&script), log.clone(), log))
        .await
        .unwrap();
    let control = execution.control();
    let pids = loop {
        match h.guest.read(&pids, 0, None).await {
            Ok(bytes) if bytes.ends_with(b"\n") => break String::from_utf8(bytes).unwrap(),
            _ => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    };
    drop(execution);

    for pid in pids.split_whitespace() {
        assert!(gone(pid).await, "{pid} still runs");
    }
    let ended = control.signal(Signal::Kill).await.unwrap_err();
    assert_eq!(ended.kind(), ErrorKind::Ended);
}

/// Whether a process is gone within a few seconds.
async fn gone(pid: &str) -> bool {
    for _ in 0..100 {
        let alive = tokio::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .unwrap()
            .success();
        if !alive {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn exec_in_a_terminal() {
    let h = Harness::new().await;
    let (out, unused) = (h.path("out"), h.path("unused"));
    let size = TtySize {
        rows: 30,
        cols: 100,
    };
    let command = Exec::new(
        sh("test -t 0 && test -t 1 && stty size"),
        out.clone(),
        unused,
    )
    .tty(size);
    let code = h.guest.exec(command).await.unwrap().wait().await.unwrap();
    assert_eq!(code, 0);
    assert_eq!(h.contents(&out).await.trim(), "30 100");
}

#[tokio::test]
async fn a_terminal_is_typed_into_and_resized() {
    let h = Harness::new().await;
    let (out, unused) = (h.path("out"), h.path("unused"));
    let size = TtySize { rows: 24, cols: 80 };
    let command = Exec::new(
        sh("read line; stty size; echo got $line"),
        out.clone(),
        unused,
    )
    .tty(size);
    let execution = h.guest.exec(command).await.unwrap();
    let control = execution.control();
    control
        .resize(TtySize {
            rows: 40,
            cols: 120,
        })
        .await
        .unwrap();
    control.stdin(b"typed\n").await.unwrap();
    assert_eq!(execution.wait().await.unwrap(), 0);
    let output = h.contents(&out).await;
    assert!(output.contains("40 120"), "{output:?}");
    assert!(output.contains("got typed"), "{output:?}");
}

#[tokio::test]
async fn exec_failures() {
    let h = Harness::new().await;
    let log = h.path("log");
    let missing = Exec::new(
        argv(&["no-such-program-anywhere"]),
        log.clone(),
        log.clone(),
    );
    assert_eq!(
        h.guest.exec(missing).await.unwrap_err().kind(),
        ErrorKind::NotFound
    );

    let execution = h
        .guest
        .exec(Exec::new(argv(&["true"]), log.clone(), log))
        .await
        .unwrap();
    let resize = execution
        .control()
        .resize(TtySize { rows: 1, cols: 1 })
        .await;
    assert_eq!(resize.unwrap_err().kind(), ErrorKind::InvalidArgument);
}

#[tokio::test]
async fn spawn_streams_both_ways() {
    let h = Harness::new().await;
    let mut spawned = h
        .guest
        .spawn(Spawn::new(sh("read line; echo \"<$line>\"; echo done >&2")))
        .await
        .unwrap();
    spawned.control().stdin(b"ping\n").await.unwrap();
    let mut events = Vec::new();
    while let Some(event) = spawned.next().await.unwrap() {
        events.push(event);
    }
    assert!(
        events.contains(&Event::Stdout(b"<ping>\n".to_vec())),
        "{events:?}"
    );
    assert!(
        events.contains(&Event::Stderr(b"done\n".to_vec())),
        "{events:?}"
    );
    assert_eq!(events.last(), Some(&Event::Exited(0)));
}

#[tokio::test]
async fn spawn_ends_when_stdin_closes() {
    let h = Harness::new().await;
    let mut spawned = h.guest.spawn(Spawn::new(argv(&["cat"]))).await.unwrap();
    let control = spawned.control();
    control.stdin(b"echo").await.unwrap();
    control.close_stdin().await.unwrap();
    let mut stdout = Vec::new();
    let code = loop {
        match spawned.next().await.unwrap() {
            Some(Event::Stdout(bytes)) => stdout.extend(bytes),
            Some(Event::Exited(code)) => break code,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!((code, stdout.as_slice()), (0, &b"echo"[..]));
}

#[tokio::test]
async fn files_are_written_read_and_listed() {
    let h = Harness::new().await;
    let file = h.path("a/b/file.txt");
    assert_eq!(h.guest.write(&file, b"0123456789").await.unwrap(), 10);
    assert_eq!(h.contents(&file).await, "0123456789");
    assert_eq!(h.guest.read(&file, 3, Some(4)).await.unwrap(), b"3456");
    assert_eq!(h.guest.read_tail(&file, 3).await.unwrap(), b"789");
    assert_eq!(h.guest.read_tail(&file, 100).await.unwrap(), b"0123456789");

    let stat = h.guest.stat(&file).await.unwrap().unwrap();
    assert_eq!((stat.kind, stat.len), (FileKind::File, 10));
    assert!(stat.modified.elapsed().unwrap() < Duration::from_secs(60));
    assert_eq!(
        h.guest.stat(&h.path("a/b")).await.unwrap().unwrap().kind,
        FileKind::Dir
    );
    assert_eq!(h.guest.stat(&h.path("missing")).await.unwrap(), None);

    std::os::unix::fs::symlink(file.as_path(), h.path("a/b/link").as_path()).unwrap();
    let mut entries = h.guest.list(&h.path("a/b")).await.unwrap();
    entries.sort_by(|x, y| x.name.cmp(&y.name));
    let entries: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.kind)).collect();
    assert_eq!(
        entries,
        [("file.txt", FileKind::File), ("link", FileKind::Symlink)]
    );
}

#[tokio::test]
async fn a_large_file_crosses_in_chunks() {
    let h = Harness::new().await;
    let file = h.path("large");
    let contents: Vec<u8> = (0..MAX_CHUNK * 3 + 11).map(|i| (i % 253) as u8).collect();
    h.guest.write(&file, &contents).await.unwrap();
    assert_eq!(h.guest.read(&file, 0, None).await.unwrap(), contents);
}

#[tokio::test]
async fn writing_keeps_a_file_s_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let h = Harness::new().await;
    let script = h.path("script.sh");
    h.guest.write(&script, b"#!/bin/sh\n").await.unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(script.as_path()), 0o644);
    std::fs::set_permissions(script.as_path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    h.guest.write(&script, b"#!/bin/sh\necho\n").await.unwrap();
    assert_eq!(mode(script.as_path()), 0o755);
}

#[tokio::test]
async fn files_are_removed() {
    let h = Harness::new().await;
    h.guest.write(&h.path("d/e/f"), b"x").await.unwrap();
    let not_empty = h.guest.remove(&h.path("d")).await.unwrap_err();
    assert_eq!(not_empty.kind(), ErrorKind::FailedPrecondition);
    h.guest.remove(&h.path("d/e/f")).await.unwrap();
    h.guest.remove(&h.path("d/e")).await.unwrap();
    h.guest.write(&h.path("d/g"), b"x").await.unwrap();
    h.guest.remove_all(&h.path("d")).await.unwrap();
    assert_eq!(h.guest.stat(&h.path("d")).await.unwrap(), None);
    let missing = h.guest.remove(&h.path("d")).await.unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn calls_the_guest_agent_does_not_have_yet_are_unimplemented() {
    let h = Harness::new().await;
    let channel = connect::unix(&h.dir.path().join("guest.sock"), &OPTIONS)
        .await
        .unwrap();
    let mut ports = v1::ports_client::PortsClient::new(channel);
    let status = ports.listening(v1::ListeningRequest {}).await.unwrap_err();
    assert_eq!(status.code(), tonic::Code::Unimplemented);
}

#[tokio::test]
async fn through_firecracker_s_vsock_handshake() {
    let dir = TempDir::new().unwrap();
    let uds = dir.path().join("v.sock");
    // Stands in for Firecracker: answers the handshake, then hands the stream to the guest.
    let listener = UnixListener::bind(&uds).unwrap();
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<UnixStream>>(4);
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut line = Vec::new();
            while stream.read_u8().await.unwrap() != b'\n' {
                line.push(0);
            }
            assert_eq!(line.len(), "CONNECT 1026".len());
            stream.write_all(b"OK 1073741824\n").await.unwrap();
            tx.send(Ok(stream)).await.unwrap();
        }
    });
    let guest = boxface_guest::Guest::new().unwrap();
    tokio::spawn(guest.serve(ReceiverStream::new(rx)));

    let channel = connect::firecracker(&uds, 1026, &OPTIONS).await.unwrap();
    let info = Guest::new(channel).info().await.unwrap();
    assert_eq!(info.revision, boxface_proto::REVISION);
}

#[tokio::test]
async fn a_refused_handshake_is_unavailable() {
    let dir = TempDir::new().unwrap();
    let uds = dir.path().join("v.sock");
    let listener = UnixListener::bind(&uds).unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        // Firecracker closes the socket when nothing listens on the port.
        drop(stream);
    });
    let err = connect::firecracker(&uds, 1026, &OPTIONS)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unavailable);
}

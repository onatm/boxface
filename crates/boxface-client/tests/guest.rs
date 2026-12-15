//! The client against a real guest agent, served on a Unix socket in a temporary directory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::path::Path;
use std::time::Duration;

use boxface_client::{
    Background, ErrorKind, Event, Exec, FileKind, Guest, ProcessInfo, Signal, Spawn, TtySize,
    connect,
};
use boxface_proto::{Argv, GuestPath, MAX_CHUNK, Port, ProcessName, Variable, v1};
use boxface_testing::GuestHarness;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio_stream::wrappers::ReceiverStream;

const OPTIONS: connect::Options = connect::Options {
    connect_timeout: Duration::from_secs(5),
    keepalive: Duration::from_secs(30),
};

/// A guest agent serving in a temporary directory, which the tests also use for files.
struct Harness {
    inner: GuestHarness,
    guest: Guest,
}

impl Harness {
    async fn new() -> Self {
        let inner = GuestHarness::start().await.unwrap();
        let guest = inner.guest().clone();
        Self { inner, guest }
    }

    /// The temporary directory, as the guest sees it.
    fn root(&self) -> GuestPath {
        self.inner.root().clone()
    }

    fn path(&self, name: &str) -> GuestPath {
        self.inner.path(name).unwrap()
    }

    async fn contents(&self, path: &GuestPath) -> String {
        String::from_utf8(self.guest.read(path, 0, None).await.unwrap().bytes).unwrap()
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
async fn a_signal_is_sent_without_waiting() {
    let h = Harness::new().await;
    let log = h.path("log");
    let execution = h
        .guest
        .exec(Exec::new(argv(&["sleep", "30"]), log.clone(), log))
        .await
        .unwrap();
    // Right after exec, as a synchronous kill would.
    let control = execution.control();
    control.try_signal(Signal::Kill).unwrap();
    assert_eq!(execution.wait().await.unwrap(), 128 + 9);
    assert_eq!(
        control.try_signal(Signal::Kill).unwrap_err().kind(),
        ErrorKind::Ended
    );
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
        match h.guest.read(&pids, 0, None).await.map(|c| c.bytes) {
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
async fn a_terminal_keeps_the_output_written_as_it_exits() {
    let h = Harness::new().await;
    let (out, unused) = (h.path("out"), h.path("unused"));
    for _ in 0..20 {
        let command = Exec::new(sh("seq 1 2000"), out.clone(), unused.clone())
            .tty(TtySize { rows: 24, cols: 80 });
        assert_eq!(
            h.guest.exec(command).await.unwrap().wait().await.unwrap(),
            0
        );
        let output = h.contents(&out).await;
        assert_eq!(output.lines().last().map(str::trim), Some("2000"));
    }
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
    assert_eq!(
        h.guest.read(&file, 3, Some(4)).await.unwrap().bytes,
        b"3456"
    );
    assert_eq!(h.guest.read_tail(&file, 3).await.unwrap().bytes, b"789");
    assert_eq!(
        h.guest.read_tail(&file, 100).await.unwrap().bytes,
        b"0123456789"
    );
    // Every read gives the whole file's length, however little of it was read.
    for contents in [
        h.guest.read(&file, 3, Some(4)).await.unwrap(),
        h.guest.read(&file, 20, None).await.unwrap(),
        h.guest.read_tail(&file, 3).await.unwrap(),
    ] {
        assert_eq!(contents.len, 10);
    }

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
    assert_eq!(h.guest.read(&file, 0, None).await.unwrap().bytes, contents);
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

fn name(name: &str) -> ProcessName {
    ProcessName::try_from(name.to_owned()).unwrap()
}

/// The background process `name` once `done` holds for it, within a few seconds.
async fn until(guest: &Guest, name: &str, done: impl Fn(&ProcessInfo) -> bool) -> ProcessInfo {
    for _ in 0..100 {
        let processes = guest.processes().await.unwrap();
        if let Some(info) = processes
            .into_iter()
            .find(|p| p.name.as_str() == name && done(p))
        {
            return info;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{name} never got there");
}

#[tokio::test]
async fn a_background_process_outlives_its_call_until_stopped() {
    let h = Harness::new().await;
    let log = h.path("server.log");
    let server = Background::new(
        name("server"),
        sh("echo listening; exec sleep 30"),
        log.clone(),
    )
    .cwd(h.root());
    let pid = h.guest.start(server.clone()).await.unwrap();

    let running = until(&h.guest, "server", |p| p.exited.is_none()).await;
    assert_eq!((running.pid, &running.log), (pid, &log));
    assert!(running.started.elapsed().unwrap() < Duration::from_secs(60));
    let again = h.guest.start(server.clone()).await.unwrap_err();
    assert_eq!(again.kind(), ErrorKind::AlreadyExists);

    // It has started once it says so.
    while h.guest.read(&log, 0, None).await.unwrap().bytes.is_empty() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h.guest
        .stop(&name("server"), Signal::Terminate)
        .await
        .unwrap();
    let stopped = until(&h.guest, "server", |p| p.exited.is_some()).await;
    assert_eq!(stopped.exited, Some(128 + 15));
    assert_eq!(h.contents(&log).await, "listening\n");
    let ended = h
        .guest
        .stop(&name("server"), Signal::Kill)
        .await
        .unwrap_err();
    assert_eq!(ended.kind(), ErrorKind::FailedPrecondition);

    // An ended process is replaced by starting its name again.
    let restarted = h.guest.start(server).await.unwrap();
    assert_ne!(restarted, pid);
    h.guest.stop(&name("server"), Signal::Kill).await.unwrap();
}

#[tokio::test]
async fn a_background_process_that_ends_keeps_its_exit_code() {
    let h = Harness::new().await;
    let job = Background::new(name("job"), sh("exit 7"), h.path("job.log"));
    h.guest.start(job).await.unwrap();
    let ended = until(&h.guest, "job", |p| p.exited.is_some()).await;
    assert_eq!(ended.exited, Some(7));
    let unknown = h
        .guest
        .stop(&name("other"), Signal::Kill)
        .await
        .unwrap_err();
    assert_eq!(unknown.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn a_port_is_forwarded_both_ways() {
    let h = Harness::new().await;
    // The "guest" is this machine: a server on its 127.0.0.1 answers in upper case.
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = Port::try_from(u32::from(server.local_addr().unwrap().port())).unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = server.accept().await.unwrap();
        let mut request = Vec::new();
        socket.read_to_end(&mut request).await.unwrap();
        socket
            .write_all(&request.to_ascii_uppercase())
            .await
            .unwrap();
    });

    let mut forwarded = h.guest.forward(port).await.unwrap();
    let request: Vec<u8> = (0..MAX_CHUNK * 2 + 5)
        .map(|i| b'a' + (i % 26) as u8)
        .collect();
    forwarded.write_all(&request).await.unwrap();
    forwarded.shutdown().await.unwrap();
    let mut response = Vec::new();
    forwarded.read_to_end(&mut response).await.unwrap();
    assert_eq!(response, request.to_ascii_uppercase());
}

#[tokio::test]
async fn forwarding_to_a_closed_port_is_not_found() {
    let h = Harness::new().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = Port::try_from(u32::from(listener.local_addr().unwrap().port())).unwrap();
    drop(listener);
    let err = h.guest.forward(port).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn listening_ports_name_their_program() {
    let h = Harness::new().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = u32::from(listener.local_addr().unwrap().port());
    let listening = h.guest.listening().await.unwrap();
    let found = listening
        .iter()
        .find(|p| u32::from(p.port) == port)
        .unwrap_or_else(|| panic!("{port} not in {listening:?}"));
    assert_eq!(found.address.to_string(), "127.0.0.1");
    assert_eq!(found.pid, Some(std::process::id()));
    assert!(found.program.is_some());
}

#[tokio::test]
#[cfg(not(target_os = "linux"))]
async fn listening_ports_need_linux() {
    let h = Harness::new().await;
    let err = h.guest.listening().await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unimplemented);
}

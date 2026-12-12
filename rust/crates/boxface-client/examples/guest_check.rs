//! Checks a guest agent in a running VM, call by call, and times each check.
//!
//! ```sh
//! cargo run --release --example guest_check -- /path/to/vsock.sock 1026
//! ```
//!
//! The first argument is the VM's Firecracker vsock socket (`uds_path`), the second the guest
//! agent's port. It needs `sh`, `cat`, `sleep` and `socat` in the guest. Exits non-zero when a
//! check fails.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // A check fails by panicking.

use std::future::Future;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use boxface_client::{
    Background, ErrorKind, Event, Exec, FileKind, Guest, Signal, Spawn, TtySize, connect,
};
use boxface_proto::{Argv, GuestPath, Port, ProcessName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type Check = Result<String, String>;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(uds), Some(port)) = (args.next(), args.next()) else {
        eprintln!("usage: guest_check <vsock.sock> <port>");
        return std::process::ExitCode::FAILURE;
    };
    let port: u32 = port.parse().expect("a port");
    let options = connect::Options {
        connect_timeout: Duration::from_secs(5),
        keepalive: Duration::from_secs(30),
    };

    let started = Instant::now();
    let guest = match connect::firecracker(&PathBuf::from(uds), port, &options).await {
        Ok(channel) => Guest::new(channel),
        Err(e) => {
            eprintln!("connect: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    println!("{:<34} {:>9}  ok", "connect", ms(started.elapsed()));

    let g = &guest;
    let mut failed = 0;
    failed += run("info", info(g)).await;
    failed += run("exec: output, exit code", exec(g)).await;
    failed += run("exec: cwd, variables, environment", exec_env(g)).await;
    failed += run("exec: stdin", exec_stdin(g)).await;
    failed += run("exec: terminal", exec_tty(g)).await;
    failed += run("exec: signal", exec_signal(g)).await;
    failed += run("exec: dropped handle kills the group", exec_dropped(g)).await;
    failed += run("exec: 20 in a row (mean)", exec_latency(g)).await;
    failed += run("spawn: pipes both ways", spawn(g)).await;
    failed += run("files: write, read, stat, list, remove", files(g)).await;
    failed += run("files: 8 MiB round trip", large_file(g)).await;
    failed += run("background: start, list, stop", background(g)).await;
    failed += run("ports: listening, forward", ports(g)).await;

    if failed == 0 {
        println!("all checks passed");
        std::process::ExitCode::SUCCESS
    } else {
        println!("{failed} checks failed");
        std::process::ExitCode::FAILURE
    }
}

async fn run(name: &str, check: impl Future<Output = Check>) -> usize {
    let started = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(60), check).await;
    let elapsed = ms(started.elapsed());
    match result {
        Ok(Ok(note)) => {
            println!("{name:<34} {elapsed:>9}  ok  {note}");
            0
        }
        Ok(Err(why)) => {
            println!("{name:<34} {elapsed:>9}  FAILED  {why}");
            1
        }
        Err(_) => {
            println!("{name:<34} {elapsed:>9}  FAILED  timed out");
            1
        }
    }
}

fn ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}

fn path(p: &str) -> GuestPath {
    GuestPath::try_from(p).unwrap()
}

fn sh(script: &str) -> Argv {
    Argv::try_from(vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()]).unwrap()
}

fn ensure(ok: bool, why: impl Into<String>) -> Result<(), String> {
    if ok { Ok(()) } else { Err(why.into()) }
}

/// Runs a script with its output in one file, and returns the exit code and output.
async fn output(g: &Guest, script: &str) -> Result<(i32, String), String> {
    let log = path("/tmp/check.out");
    let execution = g
        .exec(Exec::new(sh(script), log.clone(), log.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let code = execution.wait().await.map_err(|e| e.to_string())?;
    let out = g
        .read(&log, 0, None)
        .await
        .map_err(|e| e.to_string())?
        .bytes;
    Ok((code, String::from_utf8_lossy(&out).into_owned()))
}

async fn info(g: &Guest) -> Check {
    let info = g.info().await.map_err(|e| e.to_string())?;
    ensure(info.user == "dev", format!("user {}", info.user))?;
    ensure(info.home == "/home/dev", format!("home {}", info.home))?;
    Ok(format!("agent {} revision {}", info.agent, info.revision))
}

async fn exec(g: &Guest) -> Check {
    let (out, err) = (path("/tmp/check.stdout"), path("/tmp/check.stderr"));
    let command = Exec::new(
        sh("uname -r; id -un; echo oops >&2; exit 3"),
        out.clone(),
        err.clone(),
    );
    let code = g
        .exec(command)
        .await
        .map_err(|e| e.to_string())?
        .wait()
        .await
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(
        &g.read(&out, 0, None)
            .await
            .map_err(|e| e.to_string())?
            .bytes,
    )
    .into_owned();
    let stderr = g
        .read(&err, 0, None)
        .await
        .map_err(|e| e.to_string())?
        .bytes;
    ensure(code == 3, format!("exit {code}"))?;
    ensure(
        stdout.lines().nth(1) == Some("dev"),
        format!("stdout {stdout:?}"),
    )?;
    ensure(stderr == b"oops\n", "stderr")?;
    Ok(format!(
        "kernel {}",
        stdout.lines().next().unwrap_or_default()
    ))
}

async fn exec_env(g: &Guest) -> Check {
    let variable = boxface_proto::Variable::try_from(boxface_proto::v1::Variable {
        name: "CHECK".into(),
        value: "yes".into(),
    })
    .map_err(|e| e.to_string())?;
    let log = path("/tmp/check.env");
    let command = Exec::new(
        sh("pwd; echo $CHECK; echo $HOME; echo $PATH; echo $DOCKER_HOST"),
        log.clone(),
        log.clone(),
    )
    .cwd(path("/workspace"))
    .env(variable);
    g.exec(command)
        .await
        .map_err(|e| e.to_string())?
        .wait()
        .await
        .map_err(|e| e.to_string())?;
    let out = String::from_utf8_lossy(
        &g.read(&log, 0, None)
            .await
            .map_err(|e| e.to_string())?
            .bytes,
    )
    .into_owned();
    let lines: Vec<&str> = out.lines().collect();
    ensure(lines.first() == Some(&"/workspace"), format!("cwd {out:?}"))?;
    ensure(lines.get(1) == Some(&"yes"), "variable")?;
    ensure(lines.get(2) == Some(&"/home/dev"), "HOME")?;
    ensure(
        lines
            .get(3)
            .is_some_and(|p| p.contains("/opt/boxface/profile/bin")),
        format!("PATH {:?}", lines.get(3)),
    )?;
    ensure(
        lines.get(4).is_some_and(|d| d.starts_with("unix://")),
        "DOCKER_HOST",
    )?;
    Ok(String::new())
}

async fn exec_stdin(g: &Guest) -> Check {
    let log = path("/tmp/check.stdin");
    let execution = g
        .exec(
            Exec::new(
                Argv::try_from(vec!["cat".to_owned()]).unwrap(),
                log.clone(),
                log.clone(),
            )
            .stdin(),
        )
        .await
        .map_err(|e| e.to_string())?;
    let control = execution.control();
    control
        .stdin(b"through stdin")
        .await
        .map_err(|e| e.to_string())?;
    control.close_stdin().await.map_err(|e| e.to_string())?;
    execution.wait().await.map_err(|e| e.to_string())?;
    ensure(
        g.read(&log, 0, None)
            .await
            .map_err(|e| e.to_string())?
            .bytes
            == b"through stdin",
        "contents",
    )?;
    Ok(String::new())
}

async fn exec_tty(g: &Guest) -> Check {
    let (out, unused) = (path("/tmp/check.tty"), path("/tmp/check.unused"));
    let command = Exec::new(
        sh("read line; stty size; echo got $line"),
        out.clone(),
        unused,
    )
    .tty(TtySize { rows: 24, cols: 80 });
    let execution = g.exec(command).await.map_err(|e| e.to_string())?;
    let control = execution.control();
    control
        .resize(TtySize {
            rows: 50,
            cols: 160,
        })
        .await
        .map_err(|e| e.to_string())?;
    control.stdin(b"typed\n").await.map_err(|e| e.to_string())?;
    execution.wait().await.map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(
        &g.read(&out, 0, None)
            .await
            .map_err(|e| e.to_string())?
            .bytes,
    )
    .into_owned();
    ensure(
        text.contains("50 160") && text.contains("got typed"),
        format!("{text:?}"),
    )?;
    Ok(String::new())
}

async fn exec_signal(g: &Guest) -> Check {
    let log = path("/tmp/check.signal");
    let execution = g
        .exec(Exec::new(sh("exec sleep 60"), log.clone(), log))
        .await
        .map_err(|e| e.to_string())?;
    execution
        .control()
        .signal(Signal::Interrupt)
        .await
        .map_err(|e| e.to_string())?;
    let code = execution.wait().await.map_err(|e| e.to_string())?;
    ensure(code == 130, format!("exit {code}"))?;
    Ok(String::new())
}

async fn exec_dropped(g: &Guest) -> Check {
    let (log, pids) = (path("/tmp/check.dropped"), path("/tmp/check.pids"));
    let _ = g.remove(&pids).await;
    let script = "sleep 60 & echo $$ $! > /tmp/check.pids; wait";
    let execution = g
        .exec(Exec::new(sh(script), log.clone(), log))
        .await
        .map_err(|e| e.to_string())?;
    let recorded = loop {
        match g.read(&pids, 0, None).await.map(|c| c.bytes) {
            Ok(bytes) if bytes.ends_with(b"\n") => {
                break String::from_utf8_lossy(&bytes).into_owned();
            }
            _ => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    };
    drop(execution);
    for _ in 0..100 {
        let alive = format!(
            "for p in {}; do kill -0 $p 2>/dev/null && exit 0; done; exit 1",
            recorded.trim()
        );
        let (any, _) = output(g, &alive).await?;
        if any != 0 {
            return Ok(String::new());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!("{} still running", recorded.trim()))
}

async fn exec_latency(g: &Guest) -> Check {
    let log = path("/tmp/check.latency");
    let started = Instant::now();
    for _ in 0..20 {
        let execution = g
            .exec(Exec::new(
                Argv::try_from(vec!["true".to_owned()]).unwrap(),
                log.clone(),
                log.clone(),
            ))
            .await
            .map_err(|e| e.to_string())?;
        execution.wait().await.map_err(|e| e.to_string())?;
    }
    Ok(format!("{} per exec", ms(started.elapsed() / 20)))
}

async fn spawn(g: &Guest) -> Check {
    let mut spawned = g
        .spawn(Spawn::new(sh("read line; echo \"<$line>\"; echo done >&2")))
        .await
        .map_err(|e| e.to_string())?;
    spawned
        .control()
        .stdin(b"ping\n")
        .await
        .map_err(|e| e.to_string())?;
    let mut events = Vec::new();
    while let Some(event) = spawned.next().await.map_err(|e| e.to_string())? {
        events.push(event);
    }
    ensure(
        events.contains(&Event::Stdout(b"<ping>\n".to_vec())),
        format!("{events:?}"),
    )?;
    ensure(
        events.contains(&Event::Stderr(b"done\n".to_vec())),
        format!("{events:?}"),
    )?;
    ensure(
        events.last() == Some(&Event::Exited(0)),
        format!("{events:?}"),
    )?;
    Ok(String::new())
}

async fn files(g: &Guest) -> Check {
    let dir = path("/home/dev/check");
    let file = path("/home/dev/check/a/b.txt");
    let _ = g.remove_all(&dir).await;
    g.write(&file, b"0123456789")
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        g.read(&file, 3, Some(4))
            .await
            .map_err(|e| e.to_string())?
            .bytes
            == b"3456",
        "range",
    )?;
    ensure(
        g.read_tail(&file, 2)
            .await
            .map_err(|e| e.to_string())?
            .bytes
            == b"89",
        "tail",
    )?;
    let stat = g
        .stat(&file)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("no stat")?;
    ensure(stat.kind == FileKind::File && stat.len == 10, "stat")?;
    let entries = g
        .list(&path("/home/dev/check/a"))
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        entries.len() == 1 && entries[0].name == "b.txt",
        format!("{entries:?}"),
    )?;
    let refused = g.remove(&dir).await.map_err(|e| e.kind());
    ensure(
        refused == Err(ErrorKind::FailedPrecondition),
        format!("{refused:?}"),
    )?;
    let read_only = g.write(&path("/etc/check"), b"x").await;
    ensure(
        matches!(&read_only, Err(e) if e.kind() == ErrorKind::FailedPrecondition),
        format!("/etc: {read_only:?}"),
    )?;
    let root_only = g.write(&path("/root/check"), b"x").await;
    ensure(
        matches!(&root_only, Err(e) if e.kind() == ErrorKind::PermissionDenied),
        format!("/root: {root_only:?}"),
    )?;
    g.remove_all(&dir).await.map_err(|e| e.to_string())?;
    ensure(
        g.stat(&dir).await.map_err(|e| e.to_string())?.is_none(),
        "still there",
    )?;
    Ok(String::new())
}

async fn large_file(g: &Guest) -> Check {
    let file = path("/home/dev/check.large");
    let contents: Vec<u8> = (0..8 << 20).map(|i: u32| (i % 251) as u8).collect();
    let started = Instant::now();
    g.write(&file, &contents).await.map_err(|e| e.to_string())?;
    let written = started.elapsed();
    let started = Instant::now();
    let read = g
        .read(&file, 0, None)
        .await
        .map_err(|e| e.to_string())?
        .bytes;
    let read_in = started.elapsed();
    g.remove(&file).await.map_err(|e| e.to_string())?;
    ensure(read == contents, "contents differ")?;
    let rate = |d: Duration| 8.0 / d.as_secs_f64();
    Ok(format!(
        "write {:.0} MiB/s, read {:.0} MiB/s",
        rate(written),
        rate(read_in)
    ))
}

async fn background(g: &Guest) -> Check {
    let name = ProcessName::try_from("check".to_owned()).unwrap();
    let log = path("/tmp/check.background");
    let _ = g.stop(&name, Signal::Kill).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let pid = g
        .start(Background::new(
            name.clone(),
            sh("echo up; exec sleep 600"),
            log.clone(),
        ))
        .await
        .map_err(|e| e.to_string())?;
    let listed = g.processes().await.map_err(|e| e.to_string())?;
    ensure(
        listed
            .iter()
            .any(|p| p.name == name && p.pid == pid && p.exited.is_none()),
        format!("{listed:?}"),
    )?;
    g.stop(&name, Signal::Terminate)
        .await
        .map_err(|e| e.to_string())?;
    for _ in 0..100 {
        let listed = g.processes().await.map_err(|e| e.to_string())?;
        if let Some(code) = listed
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.exited)
        {
            ensure(code == 143, format!("exit {code}"))?;
            return Ok(String::new());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("never exited".into())
}

async fn ports(g: &Guest) -> Check {
    let name = ProcessName::try_from("echo-server".to_owned()).unwrap();
    let _ = g.stop(&name, Signal::Kill).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let argv = sh("exec socat TCP-LISTEN:7070,bind=127.0.0.1,fork,reuseaddr EXEC:cat");
    g.start(Background::new(
        name.clone(),
        argv,
        path("/tmp/check.socat"),
    ))
    .await
    .map_err(|e| e.to_string())?;

    let port = Port::try_from(7070).unwrap();
    let mut seen = None;
    for _ in 0..100 {
        let listening = g.listening().await.map_err(|e| e.to_string())?;
        if let Some(p) = listening.into_iter().find(|p| p.port == port) {
            seen = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let seen = seen.ok_or("7070 never listened")?;
    ensure(
        seen.program.as_deref() == Some("socat"),
        format!("{seen:?}"),
    )?;

    let started = Instant::now();
    let mut forwarded = g.forward(port).await.map_err(|e| e.to_string())?;
    let opened = started.elapsed();
    let request: Vec<u8> = (0..1 << 20).map(|i: u32| (i % 251) as u8).collect();
    let (mut reader, mut writer) = tokio::io::split(&mut forwarded);
    let send = async {
        writer.write_all(&request).await.unwrap();
        writer.shutdown().await.unwrap();
    };
    let receive = async {
        let mut response = Vec::new();
        reader.read_to_end(&mut response).await.unwrap();
        response
    };
    let ((), response) = tokio::join!(send, receive);
    g.stop(&name, Signal::Terminate)
        .await
        .map_err(|e| e.to_string())?;
    ensure(
        response == request,
        format!("echoed {} of {} bytes", response.len(), request.len()),
    )?;

    let closed = g
        .forward(Port::try_from(7071).unwrap())
        .await
        .map_err(|e| e.kind());
    ensure(
        closed.as_ref().err() == Some(&ErrorKind::NotFound),
        "7071 should be closed",
    )?;
    Ok(format!("opened in {}, 1 MiB echoed", ms(opened)))
}

//! Credentials delivered to a real guest agent, served on a Unix socket in a temporary
//! directory with its shims beside it, and the shims run by this package's own binary.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::collections::BTreeMap;
use std::time::Duration;

use boxface_client::{
    Attach, Exec, Guest, Terminal, TerminalEvent, TerminalProgram, TtySize, connect,
};
use boxface_proto::{
    Argv, CommandName, Delivery, GuestPath, Scrollback, TerminalName, Variable, v1,
};
use tokio_stream::wrappers::UnixListenerStream;

struct Served {
    guest: Guest,
    root: std::path::PathBuf,
    shims: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

async fn served() -> Served {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let shims = root.join("shims");
    let socket = root.join("guest.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let agent = boxface_guest::Guest::new()
        .unwrap()
        .shims(boxface_guest::Shims::prepare(&shims, env!("CARGO_BIN_EXE_boxface-guest")).unwrap());
    tokio::spawn(agent.serve(UnixListenerStream::new(listener)));
    let options = connect::Options {
        connect_timeout: Duration::from_secs(5),
        keepalive: Duration::from_secs(30),
    };
    // The guest agent makes its shims before it serves: wait until it answers.
    let guest = Guest::new(connect::unix(&socket, &options).await.unwrap());
    guest.info().await.unwrap();
    Served {
        guest,
        root,
        shims,
        _dir: dir,
    }
}

fn var(name: &str, value: &str) -> Variable {
    Variable::try_from((name.to_owned(), value.to_owned())).unwrap()
}

fn delivery(session: &[(&str, &str)], commands: &[(&str, &[(&str, &str)])]) -> Delivery {
    Delivery {
        session: session.iter().map(|(n, v)| var(n, v)).collect(),
        commands: commands
            .iter()
            .map(|(name, vars)| {
                (
                    CommandName::try_from(*name).unwrap(),
                    vars.iter().map(|(n, v)| var(n, v)).collect(),
                )
            })
            .collect::<BTreeMap<_, _>>(),
    }
}

impl Served {
    fn path(&self, name: &str) -> GuestPath {
        GuestPath::try_from(self.root.join(name).to_str().unwrap()).unwrap()
    }

    /// Runs `argv`, and returns its code and what it wrote.
    async fn run(&self, argv: &[&str], env: &[(&str, &str)]) -> (i32, String) {
        let out = self.path("out");
        let argv =
            Argv::try_from(argv.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>()).unwrap();
        let mut exec = Exec::new(argv, out.clone(), out.clone());
        for (name, value) in env {
            exec = exec.env(var(name, value));
        }
        let code = self.guest.exec(exec).await.unwrap().wait().await.unwrap();
        let bytes = self.guest.read(&out, 0, None).await.unwrap().bytes;
        (code, String::from_utf8(bytes).unwrap())
    }

    /// A program named `name` in a directory of its own, which prints its variables.
    fn fake(&self, name: &str) -> std::path::PathBuf {
        let dir = self.root.join("tools");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(
            &path,
            "#!/bin/sh\necho \"$(basename \"$0\") token=$TOKEN session=$SESSION args=$*\"\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir
    }
}

/// The lines of `env`'s output that set the variables these tests deliver.
fn ours(env: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = env
        .lines()
        .filter(|line| line.starts_with("SESSION=") || line.starts_with("TOKEN="))
        .collect();
    lines.sort_unstable();
    lines
}

#[tokio::test]
async fn every_program_gets_the_session_and_its_own_commands_variables_under_its_calls() {
    let served = served().await;
    served
        .guest
        .deliver(&delivery(
            &[("SESSION", "s1")],
            &[("env", &[("TOKEN", "for-env")])],
        ))
        .await
        .unwrap();
    // `env` is bound: it gets the session's and its own. Only these are compared: the rest
    // is this machine's environment.
    let (_, out) = served.run(&["env"], &[]).await;
    assert_eq!(ours(&out), ["SESSION=s1", "TOKEN=for-env"]);
    // `sh` isn't: the session's only.
    let (_, out) = served
        .run(&["sh", "-c", "echo session=$SESSION token=$TOKEN"], &[])
        .await;
    assert_eq!(out, "session=s1 token=\n");
    // What the call gives wins: `env` is started past its own shim, which would apply its
    // variables again over the call's.
    let (_, out) = served.run(&["env"], &[("TOKEN", "the-calls")]).await;
    assert_eq!(ours(&out), ["SESSION=s1", "TOKEN=the-calls"]);
    // The shims come first on PATH.
    let (_, out) = served.run(&["sh", "-c", "echo $PATH"], &[]).await;
    assert!(
        out.starts_with(&format!("{}:", served.shims.join("bin").display())),
        "{out}"
    );

    // A delivery replaces the last; an empty one clears it.
    served.guest.deliver(&Delivery::default()).await.unwrap();
    let (_, out) = served
        .run(&["sh", "-c", "echo session=$SESSION"], &[])
        .await;
    assert_eq!(out, "session=\n");
}

#[tokio::test]
async fn a_shim_runs_the_real_command_with_its_variables_and_follows_each_delivery() {
    let served = served().await;
    let tools = served.fake("fakegh");
    served
        .guest
        .deliver(&delivery(
            &[("SESSION", "s1")],
            &[("fakegh", &[("TOKEN", "t1")])],
        ))
        .await
        .unwrap();
    let shim = served.shims.join("bin/fakegh");
    assert!(shim.exists());
    // A shell finds the shim first, and the shim the real command past it.
    let script = format!("PATH=$PATH:{}; fakegh a b", tools.display());
    let (code, out) = served.run(&["sh", "-c", &script], &[]).await;
    assert_eq!(code, 0, "{out}");
    assert_eq!(out, "fakegh token=t1 session=s1 args=a b\n");

    // The next run gets the next delivery, without a new shell's environment.
    served
        .guest
        .deliver(&delivery(
            &[("SESSION", "s1")],
            &[("fakegh", &[("TOKEN", "t2")])],
        ))
        .await
        .unwrap();
    let (_, out) = served.run(&["sh", "-c", &script], &[]).await;
    assert_eq!(out, "fakegh token=t2 session=s1 args=a b\n");

    // Unbound, the shim goes and the command runs as it is.
    served.guest.deliver(&delivery(&[], &[])).await.unwrap();
    assert!(!shim.exists());
    let (_, out) = served.run(&["sh", "-c", &script], &[]).await;
    assert_eq!(out, "fakegh token= session= args=a b\n");
}

#[tokio::test]
async fn a_shim_that_cant_ask_doesnt_run_the_command() {
    let served = served().await;
    let tools = served.fake("fakegh");
    served
        .guest
        .deliver(&delivery(&[], &[("fakegh", &[("TOKEN", "t1")])]))
        .await
        .unwrap();
    std::fs::remove_file(served.shims.join("credentials.sock")).unwrap();
    let script = format!("PATH=$PATH:{}; fakegh", tools.display());
    let (code, out) = served.run(&["sh", "-c", &script], &[]).await;
    assert_eq!(code, 127);
    assert!(
        out.contains("fakegh was not run") && !out.contains("token="),
        "{out}"
    );
}

#[tokio::test]
async fn a_terminal_gets_the_session_and_its_shell_the_shims() {
    let served = served().await;
    let tools = served.fake("fakegh");
    let argv = Argv::try_from(vec!["sh".to_owned()]).unwrap();
    let program = TerminalProgram::new(argv, Scrollback::try_from(4096).unwrap());
    // Opened before anything is delivered.
    let mut terminal = served
        .guest
        .attach(
            Attach::new(
                TerminalName::try_from("main").unwrap(),
                TtySize { rows: 24, cols: 80 },
            )
            .or_open(program),
        )
        .await
        .unwrap();
    served
        .guest
        .deliver(&delivery(
            &[("SESSION", "s1")],
            &[("fakegh", &[("TOKEN", "t1")])],
        ))
        .await
        .unwrap();
    let typed = format!(
        "PATH=$PATH:{}; fakegh; echo DONE-$((1 + 1))\n",
        tools.display()
    );
    terminal.control().stdin(typed.as_bytes()).await.unwrap();
    let seen = until(&mut terminal, "DONE-2").await;
    // The shim reaches a shell opened before the delivery; the session's variables don't.
    assert!(seen.contains("fakegh token=t1 session= args="), "{seen}");
}

async fn until(terminal: &mut Terminal, needle: &str) -> String {
    let mut seen = String::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !seen.contains(needle) {
            match terminal.next().await.unwrap() {
                Some(TerminalEvent::Output(bytes)) => {
                    seen.push_str(&String::from_utf8_lossy(&bytes))
                }
                other => panic!("expected output, got {other:?} after {seen:?}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {needle:?} in {seen:?}"));
    seen
}

#[tokio::test]
async fn an_invalid_delivery_is_refused_whole() {
    let served = served().await;
    let mut credentials = v1::credentials_client::CredentialsClient::new(
        connect::unix(
            &served.root.join("guest.sock"),
            &connect::Options {
                connect_timeout: Duration::from_secs(5),
                keepalive: Duration::from_secs(30),
            },
        )
        .await
        .unwrap(),
    );
    for bad in ["../x", ".hidden", "Upper", "a/b"] {
        let status = credentials
            .deliver(v1::Delivery {
                session: vec![],
                commands: vec![v1::CommandCredentials {
                    command: bad.to_owned(),
                    variables: vec![],
                }],
            })
            .await
            .unwrap_err();
        assert_eq!(status.code(), tonic::Code::InvalidArgument, "{bad}");
    }
    let twice = v1::CommandCredentials {
        command: "gh".to_owned(),
        variables: vec![],
    };
    let status = credentials
        .deliver(v1::Delivery {
            session: vec![],
            commands: vec![twice.clone(), twice],
        })
        .await
        .unwrap_err();
    assert_eq!(status.code(), tonic::Code::InvalidArgument);
}

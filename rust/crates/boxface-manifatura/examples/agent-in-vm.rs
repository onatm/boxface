//! An agent on this machine fixes a failing test in a Boxface VM, and the model key is then
//! checked for in the VM.
//!
//! ```sh
//! MANIFATURA_MODEL=openrouter/<model> OPENROUTER_API_KEY=… \
//!   cargo run -p boxface-manifatura --example agent-in-vm -- SOCKET PORT
//! ```
//!
//! SOCKET is the VM's Firecracker vsock socket (on a Boxface host, or forwarded to this machine
//! with `ssh -L`), PORT the guest agent's. The model comes from `MANIFATURA_MODEL`, with any
//! provider manifatura's `providers::from_env` knows.
//!
//! 1. A small Rust crate with a failing test is written to a fresh workspace in the VM.
//! 2. An agent with manifatura's file tools and `exec_command` on `VmEnv` is asked to fix it.
//! 3. `cargo test` runs in the VM again, outside the agent, to confirm the fix.
//! 4. Every provider key set here is looked for in the VM: in the environment and command line
//!    of every process the guest agent's user can read, and in every file under its home and
//!    `/tmp`. What is searched is read back here and searched here, so the key never enters the
//!    VM for the search either.
//!
//! It exits non-zero when the test still fails or a key is found.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use boxface_client::{Exec as GuestExec, FileKind, Guest, connect};
use boxface_manifatura::VmEnv;
use boxface_proto::{Argv, GuestPath};
use manifatura::tools::exec::Exec;
use manifatura::{Agent, Env, Event, Runtime, SessionId, providers, tools};

type Error = Box<dyn std::error::Error>;

/// How many files the key check reads back at once.
const READS: usize = 16;

/// The variables `providers::from_env` reads keys from.
const KEY_VARIABLES: [&str; 3] = ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "OPENROUTER_API_KEY"];

const CARGO_TOML: &str = r#"[package]
name = "word-count"
version = "0.1.0"
edition = "2024"
"#;

const LIB_RS: &str = r#"/// Counts the words in `text`: runs of characters between whitespace.
pub fn count_words(text: &str) -> usize {
    text.split(' ').count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_words_between_any_whitespace() {
        assert_eq!(count_words("one two  three\tfour\n"), 4);
        assert_eq!(count_words(""), 0);
    }
}
"#;

const PROMPT: &str = "`cargo test` fails in this crate. Find out why and fix the code, not the \
                      test, then run `cargo test` to show it passes.";

#[tokio::main]
async fn main() -> Result<ExitCode, Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [socket, port] = args.as_slice() else {
        return Err("usage: agent-in-vm SOCKET PORT".into());
    };
    let options = connect::Options {
        connect_timeout: Duration::from_secs(10),
        keepalive: Duration::from_secs(30),
    };
    let guest = Guest::new(connect::firecracker(Path::new(socket), port.parse()?, &options).await?);
    let home = guest.info().await?.home;

    // 1. A fresh workspace with a failing test.
    let run = format!("{home}/agent-in-vm/{}", std::process::id());
    let workspace = GuestPath::try_from(format!("{run}/work"))?;
    let temp_dir = GuestPath::try_from(format!("{run}/tmp"))?;
    guest
        .write(&at(&workspace, "Cargo.toml")?, CARGO_TOML.as_bytes())
        .await?;
    guest
        .write(&at(&workspace, "src/lib.rs")?, LIB_RS.as_bytes())
        .await?;
    guest.write(&at(&temp_dir, ".keep")?, b"").await?;
    let (code, _) = cargo_test(&guest, &workspace, &temp_dir).await?;
    eprintln!("[workspace {workspace}: cargo test exits {code} before the agent]");

    // 2. The agent, here, working in the VM. Whatever it does, the key is checked for after it.
    let env = VmEnv::new(guest.clone(), workspace.clone(), temp_dir.clone()).await?;
    eprintln!("[{}]", env.describe());
    if let Err(error) = run_agent(env).await {
        eprintln!("[the agent failed: {error}]");
    }

    // 3. The fix, checked outside the agent.
    let (code, output) = cargo_test(&guest, &workspace, &temp_dir).await?;
    let fixed = code == 0;
    eprintln!("[cargo test exits {code} after the agent]");
    if !fixed {
        eprintln!("{output}");
    }

    // 4. The keys, looked for in the VM. Then the run's directory goes, so the next run
    // doesn't read it back again.
    let found = key_check(&guest, &home, &temp_dir).await;
    guest.remove_all(&GuestPath::try_from(run)?).await?;
    Ok(if fixed && !found? {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Looks for every provider key set here in the VM, and says whether one was found.
async fn key_check(guest: &Guest, home: &str, temp_dir: &GuestPath) -> Result<bool, Error> {
    let keys: Vec<(&str, String)> = KEY_VARIABLES
        .iter()
        .filter_map(|name| {
            let value = std::env::var(name).ok().filter(|v| !v.is_empty())?;
            Some((*name, value))
        })
        .collect();
    if keys.is_empty() {
        eprintln!("[key check: no provider key is set here, so there is nothing to look for]");
        return Ok(false);
    }
    eprintln!("[key check: reading the VM's processes, {home} and /tmp back here]");
    let started = Instant::now();
    let haystack = Haystack::gather(guest, home, temp_dir).await?;
    eprintln!(
        "[key check: {} processes and {} files ({} bytes) read back from the VM in {:.1} s]",
        haystack.processes,
        haystack.files.len(),
        haystack.bytes(),
        started.elapsed().as_secs_f64()
    );
    let mut found = false;
    for (name, value) in &keys {
        let places = haystack.find(value.as_bytes());
        if places.is_empty() {
            eprintln!("[key check: {name} is not in the VM]");
        } else {
            found = true;
            eprintln!("[key check: {name} FOUND in {}]", places.join(", "));
        }
    }
    Ok(found)
}

/// Asks an agent with manifatura's file tools and `exec_command` on `env` to fix the test, and
/// prints what it does and how long its calls took.
async fn run_agent(env: VmEnv) -> Result<(), Error> {
    // Exec picks its shell by looking at this machine, so name the VM's.
    let exec = Exec::new().shell("/bin/bash");
    // Without its workspace named, a model may go looking for the crate around the VM.
    let instructions = format!(
        "You are a coding agent working in a Linux VM. Your workspace, where commands start, \
         is {}.",
        env.cwd().display()
    );
    let agent = Agent::new(instructions)
        .tools(tools::file_tools())
        .tools(exec.tools())
        .hooks(exec.hooks());
    let runtime = Runtime::builder()
        .provider(providers::from_env()?)
        .env(env)
        .build();

    let started = Instant::now();
    let mut calls: BTreeMap<String, (u32, u64)> = BTreeMap::new();
    let mut turn = runtime
        .session(&agent, SessionId::new())
        .prompt(PROMPT)
        .await?;
    while let Some(event) = turn.next_event().await {
        match event {
            Event::TextDelta { text, .. } => {
                print!("{text}");
                io::stdout().flush()?;
            }
            Event::ActionStarted { name, input, .. } => eprintln!("\n[{name}] {input}"),
            Event::ActionResult {
                name, duration_ms, ..
            } => {
                let entry = calls.entry(name).or_default();
                entry.0 += 1;
                entry.1 += duration_ms;
            }
            _ => {}
        }
    }
    turn.wait().await?;
    println!();
    eprintln!("\n[agent: {:.1} s]", started.elapsed().as_secs_f64());
    for (name, (count, ms)) in &calls {
        eprintln!(
            "[{name}: {count} calls, {} ms each on average]",
            ms / u64::from(*count)
        );
    }
    Ok(())
}

/// Runs `cargo test` in the workspace, in the VM, and returns its exit code and output.
async fn cargo_test(
    guest: &Guest,
    workspace: &GuestPath,
    temp_dir: &GuestPath,
) -> Result<(i32, String), Error> {
    let log = at(temp_dir, "cargo-test.log")?;
    let argv = Argv::try_from(vec!["cargo".to_owned(), "test".to_owned(), "-q".to_owned()])?;
    let command = GuestExec::new(argv, log.clone(), log.clone()).cwd(workspace.clone());
    let code = guest.exec(command).await?.wait().await?;
    let output = guest.read(&log, 0, None).await?.bytes;
    Ok((code, String::from_utf8_lossy(&output).into_owned()))
}

/// What the key is looked for in, read back from the VM.
struct Haystack {
    processes: usize,
    files: Vec<(String, Vec<u8>)>,
}

impl Haystack {
    async fn gather(guest: &Guest, home: &str, temp_dir: &GuestPath) -> Result<Self, Error> {
        // The processes' environments and command lines, each one a line of its own.
        let dump = at(temp_dir, "processes")?;
        let script = r#"for p in /proc/[0-9]*; do
            printf '\n%s environ: ' "${p#/proc/}"; cat "$p/environ" 2>/dev/null
            printf '\n%s cmdline: ' "${p#/proc/}"; cat "$p/cmdline" 2>/dev/null
        done > "$1""#;
        let argv = Argv::try_from(vec![
            "sh".to_owned(),
            "-c".to_owned(),
            script.to_owned(),
            "sh".to_owned(),
            dump.to_string(),
        ])?;
        let log = at(temp_dir, "processes.log")?;
        guest
            .exec(GuestExec::new(argv, log.clone(), log))
            .await?
            .wait()
            .await?;
        let processes = guest.read(&dump, 0, None).await?.bytes;
        // Searched here already: the walk below needn't find it again.
        guest.remove(&dump).await?;
        let count = processes
            .split(|b| *b == b'\n')
            .filter(|line| line.windows(9).any(|w| w == b" environ:"))
            .count();

        let mut files = vec![(
            "process environments and command lines".to_owned(),
            processes,
        )];
        for root in [home, "/tmp"] {
            walk(guest, GuestPath::try_from(root)?, &mut files).await?;
        }
        Ok(Self {
            processes: count,
            files,
        })
    }

    fn bytes(&self) -> usize {
        self.files.iter().map(|(_, bytes)| bytes.len()).sum()
    }

    /// Where `needle` is.
    fn find(&self, needle: &[u8]) -> Vec<String> {
        self.files
            .iter()
            .filter(|(_, bytes)| bytes.windows(needle.len()).any(|w| w == needle))
            .map(|(name, _)| name.clone())
            .collect()
    }
}

/// Reads every file under `dir` back from the VM, without following links. Directories are
/// listed one at a time and files read [`READS`] at a time, since each is a round trip.
async fn walk(
    guest: &Guest,
    dir: GuestPath,
    files: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), Error> {
    let root = dir.to_string();
    let mut paths = Vec::new();
    let mut dirs = vec![dir];
    while let Some(dir) = dirs.pop() {
        // A directory the guest agent's user can't read is left out, as the key would be.
        let Ok(entries) = guest.list(&dir).await else {
            continue;
        };
        for entry in entries {
            let path = at(&dir, &entry.name)?;
            match entry.kind {
                FileKind::Dir => dirs.push(path),
                FileKind::File => paths.push(path),
                FileKind::Symlink | FileKind::Other => {}
            }
        }
    }
    eprintln!("[key check: reading {} files under {root}]", paths.len());
    let mut reads = tokio::task::JoinSet::new();
    let mut paths = paths.into_iter();
    loop {
        while reads.len() < READS {
            let Some(path) = paths.next() else { break };
            let guest = guest.clone();
            reads.spawn(async move {
                let contents = guest.read(&path, 0, None).await;
                (path, contents)
            });
        }
        let Some(read) = reads.join_next().await else {
            return Ok(());
        };
        // A file the guest agent's user can't read, or that went away, is left out.
        if let (path, Ok(contents)) = read? {
            files.push((path.to_string(), contents.bytes));
        }
    }
}

/// `name` in the VM's directory `dir`.
fn at(dir: &GuestPath, name: &str) -> Result<GuestPath, Error> {
    Ok(GuestPath::try_from(format!("{dir}/{name}"))?)
}

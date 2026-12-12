//! An agent on this machine fixes a failing test in a Boxface VM, and the model key is then
//! checked for in the VM.
//!
//! ```sh
//! # On a ChatGPT plan, with an app's saved sign-in (here rho's):
//! CHATGPT_SIGN_IN=rho MANIFATURA_MODEL=chatgpt/gpt-6.3-astra \
//!   cargo run -p boxface-manifatura --example agent-in-vm -- SOCKET PORT
//! # With an API key:
//! MANIFATURA_MODEL=anthropic/claude-sonnet-5-5 ANTHROPIC_API_KEY=… \
//!   cargo run -p boxface-manifatura --example agent-in-vm -- SOCKET PORT
//! ```
//!
//! SOCKET is the VM's Firecracker vsock socket (on a Boxface host, or forwarded to this machine
//! with `ssh -L`), PORT the guest agent's. The model comes from `MANIFATURA_MODEL`: `chatgpt/…`
//! runs on the plan of the account signed in for the app `CHATGPT_SIGN_IN` names (manifatura's
//! `auth::openai::SignIn`, at its default path); anything else from a provider manifatura's
//! `providers::from_env` knows.
//!
//! 1. A small Rust crate with a failing test is written to a fresh workspace in the VM.
//! 2. An agent with manifatura's file tools and `exec_command` on `VmEnv` is asked to fix it.
//! 3. `cargo test` runs in the VM again, outside the agent, to confirm the fix.
//! 4. Every provider key set here, and the sign-in's tokens, are looked for in the VM: in the environment and command line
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
use manifatura::auth::openai::SignIn;
use manifatura::providers::Models;
use manifatura::tools::exec::Exec;
use manifatura::{Agent, Env, Event, Runtime, SessionId, providers, serde_json, tools};

type Error = Box<dyn std::error::Error>;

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
    let sign_in = std::env::var("CHATGPT_SIGN_IN")
        .ok()
        .filter(|app| !app.is_empty())
        .map(|app| SignIn::new(app.clone(), SignIn::default_path(&app)));
    // The tokens before the run, in case they are refreshed during it.
    let mut secrets = sign_in.as_ref().map(tokens).unwrap_or_default();
    if let Err(error) = run_agent(env, sign_in.as_ref()).await {
        eprintln!("[the agent failed: {error}]");
    }

    // 3. The fix, checked outside the agent.
    let (code, output) = cargo_test(&guest, &workspace, &temp_dir).await?;
    let fixed = code == 0;
    eprintln!("[cargo test exits {code} after the agent]");
    if !fixed {
        eprintln!("{output}");
    }

    // 4. The keys, looked for in the VM.
    secrets.extend(sign_in.as_ref().map(tokens).unwrap_or_default());
    secrets.extend(KEY_VARIABLES.iter().filter_map(|name| {
        let value = std::env::var(name).ok().filter(|v| !v.is_empty())?;
        Some(((*name).to_owned(), value))
    }));
    secrets.sort();
    secrets.dedup();
    let keys = secrets;
    if keys.is_empty() {
        eprintln!(
            "[key check: no provider key or sign-in is set here, so there is nothing to look for]"
        );
        return Ok(if fixed {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    let haystack = Haystack::gather(&guest, &home, &temp_dir).await?;
    eprintln!(
        "[key check: {} processes and {} files ({} bytes) read back from the VM]",
        haystack.processes,
        haystack.files.len(),
        haystack.bytes()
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
    Ok(if fixed && !found {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Asks an agent with manifatura's file tools and `exec_command` on `env` to fix the test, and
/// prints what it does and how long its calls took.
async fn run_agent(env: VmEnv, sign_in: Option<&SignIn>) -> Result<(), Error> {
    // Exec picks its shell by looking at this machine, so name the VM's.
    let exec = Exec::new().shell("/bin/bash");
    let agent = Agent::new("You are a coding agent working in a Linux VM.")
        .tools(tools::file_tools())
        .tools(exec.tools())
        .hooks(exec.hooks());
    let runtime = Runtime::builder()
        .provider(models(sign_in)?)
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

/// The models: `chatgpt/…` on the sign-in's plan, anything else from `providers::from_env`.
fn models(sign_in: Option<&SignIn>) -> Result<Models, Error> {
    let model = std::env::var("MANIFATURA_MODEL").unwrap_or_default();
    if !model.starts_with("chatgpt/") {
        return Ok(providers::from_env()?);
    }
    let sign_in =
        sign_in.ok_or("a chatgpt/ model needs CHATGPT_SIGN_IN, the app whose sign-in to use")?;
    if sign_in.account().is_none() {
        return Err(format!("no one is signed in at {}", sign_in.path().display()).into());
    }
    let models = Models::new();
    models.set("chatgpt", sign_in.provider());
    models.set_default(Some(model));
    Ok(models)
}

/// The sign-in's tokens, named by their field: what must not reach the VM.
fn tokens(sign_in: &SignIn) -> Vec<(String, String)> {
    let Ok(text) = std::fs::read(sign_in.path()) else {
        return Vec::new();
    };
    let Ok(saved) = serde_json::from_slice::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    ["id_token", "access_token", "refresh_token"]
        .into_iter()
        .filter_map(|field| {
            let value = saved["session"][field].as_str().filter(|v| !v.is_empty())?;
            Some((format!("the ChatGPT sign-in's {field}"), value.to_owned()))
        })
        .collect()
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

/// Reads every file under `dir` back from the VM, without following links.
async fn walk(
    guest: &Guest,
    dir: GuestPath,
    files: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), Error> {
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
                FileKind::File => {
                    if let Ok(contents) = guest.read(&path, 0, None).await {
                        files.push((path.to_string(), contents.bytes));
                    }
                }
                FileKind::Symlink | FileKind::Other => {}
            }
        }
    }
    Ok(())
}

/// `name` in the VM's directory `dir`.
fn at(dir: &GuestPath, name: &str) -> Result<GuestPath, Error> {
    Ok(GuestPath::try_from(format!("{dir}/{name}"))?)
}

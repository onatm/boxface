//! `boxfacectl`: Boxface's command line. It speaks the API, over a Unix socket on the host or
//! HTTP(S) from anywhere, and reads `boxfacectl.toml` for where the API is and how terminals
//! behave: see `docs/boxfacectl.md`.

mod config;
mod connect;
mod copy;
mod detach;
mod exec;
mod ssh;

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use boxface_api::wire::{BuildView, EnvironmentView, OperationEvent, OperationView, RevisionView};
use boxface_api_client::{ApiClient, Endpoint, Imported, SavedProfile, Url};
use boxface_catalog::{
    Dotfiles, GitRef, Home, ImageAlias, ImageRef, ImportSource, Module, NixAttribute, Packages,
    ProfileChoice, ProfileName, ProfileSpec, Repository, Template, TemplateName, Unfree,
};
use boxface_core::{
    DiskDisposal, DiskGib, EnvironmentId, EnvironmentName, IdempotencyKey, ImageId, MemoryMib,
    ObservedState, OperationId, OperationState, Vcpus,
};
use boxface_secrets::{CommandName, Commands, Scope, Variable};
use clap::{Args, Parser, Subcommand};
use serde::Serialize;

use crate::config::{Config, Server};
use crate::connect::{Ended, Forward};

pub(crate) type Failure = Box<dyn std::error::Error>;

/// What a command ended with, past what it printed.
pub(crate) enum Outcome {
    Done,
    /// Ctrl-C stopped it following an operation, which goes on.
    Interrupted,
    /// A terminal's program exited with this code.
    Exited(i32),
}

#[derive(Parser)]
#[command(name = "boxfacectl", version, about = "Boxface's command line")]
struct Cli {
    /// The configuration file; else $BOXFACECTL_CONFIG, else ~/.config/boxface/boxfacectl.toml.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Print what a command returns as JSON.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write the configuration file, for the API at a socket or URL; never replaces one.
    Init {
        #[command(flatten)]
        server: ServerArgs,
    },
    /// Import a staged image, point an alias at it, and offer to save the default template.
    Setup {
        /// The directory in the worker's imports directory.
        source: ImportSource,
        /// The alias to point at it, such as main.
        alias: ImageAlias,
        #[command(flatten)]
        template: DefaultArgs,
    },
    /// Images on the host.
    #[command(subcommand)]
    Image(ImageCommand),
    /// Your secrets: listed, scoped and removed. Their values are entered on the server's
    /// secrets page, at /secrets in a browser, never here.
    #[command(subcommand)]
    Secret(SecretCommand),
    /// Your profiles: the tools and dotfiles an environment's home gets, built into a drive.
    #[command(subcommand)]
    Profile(ProfileCommand),
    /// Create an environment; what isn't given comes from the template, then `default`.
    Create {
        #[arg(value_parser = |name: &str| EnvironmentName::try_from(name))]
        name: EnvironmentName,
        /// A template, layered over `default`.
        #[arg(long)]
        template: Option<TemplateName>,
        /// An image id or alias.
        #[arg(long)]
        image: Option<ImageRef>,
        /// A profile, whose latest ready revision it gets.
        #[arg(long, conflicts_with = "no_profile")]
        profile: Option<ProfileName>,
        /// No profile, whatever the templates say.
        #[arg(long)]
        no_profile: bool,
        #[arg(long)]
        vcpus: Option<u32>,
        #[arg(long)]
        memory_mib: Option<u32>,
        #[arg(long)]
        disk_gib: Option<u32>,
        #[command(flatten)]
        wait: WaitArgs,
    },
    /// Attach to a terminal in an environment, starting it if stopped, with ports forwarded.
    Connect {
        /// The environment's name or id.
        environment: String,
        /// The terminal; else connect.terminal.
        #[arg(long)]
        terminal: Option<String>,
        /// Forward 127.0.0.1:PORT here to 127.0.0.1:GUESTPORT there, as PORT or
        /// PORT:GUESTPORT; repeatable.
        #[arg(long = "forward")]
        forwards: Vec<Forward>,
    },
    /// Run a command in an environment, starting it if stopped, and exit with its code.
    Exec {
        /// Pass stdin to it; else it gets none.
        #[arg(short = 'i', long)]
        stdin: bool,
        /// Where it runs; else the home. A relative one is in the home.
        #[arg(long)]
        cwd: Option<String>,
        /// A variable added to its environment, as NAME=VALUE; repeatable.
        #[arg(long = "env", value_parser = variable)]
        env: Vec<boxface_proto::Variable>,
        /// The environment's name or id.
        environment: String,
        /// The program and its arguments; no shell runs unless it is one.
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        argv: Vec<String>,
    },
    /// Copy a file to or from an environment, starting it if stopped. Run again, a copy that
    /// was cut short goes on from where it stopped.
    Cp {
        /// NAME:PATH in an environment, or a path here. A relative PATH is in the home.
        from: copy::Place,
        /// The other side; in it, when it is a directory.
        to: copy::Place,
    },
    /// Relay SSH to an environment's sshd, on stdin and stdout, starting it if stopped: the
    /// ProxyCommand `ssh-config` writes.
    SshProxy {
        /// The environment's name or id.
        environment: String,
    },
    /// Print a Host block for each environment, or those named, for ~/.ssh/config to Include.
    /// `ssh NAME.boxface` then reaches it through the API.
    SshConfig {
        /// The user to sign in as, the image's.
        #[arg(long)]
        user: String,
        /// Environments' names; else every one.
        environments: Vec<String>,
    },
    /// The environments.
    List,
    /// One environment.
    Inspect { environment: String },
    /// Start an environment.
    Start {
        environment: String,
        #[command(flatten)]
        wait: WaitArgs,
    },
    /// Stop an environment.
    Stop {
        environment: String,
        #[command(flatten)]
        wait: WaitArgs,
    },
    /// Delete an environment, keeping its data disk unless told to purge it.
    Delete {
        environment: String,
        /// Delete the data disk too.
        #[arg(long)]
        purge_data: bool,
        /// Don't ask to type the name.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        wait: WaitArgs,
    },
    /// The host's memory, and what is promised of it. For the host's admin.
    Memory,
    /// An operation; with --follow, until it ends.
    Operation {
        id: OperationId,
        #[arg(long)]
        follow: bool,
    },
}

#[derive(Args)]
#[group(required = true, multiple = false)]
struct ServerArgs {
    /// The API's Unix socket on this host.
    #[arg(long)]
    socket: Option<PathBuf>,
    /// The API's http:// or https:// URL.
    #[arg(long)]
    url: Option<Url>,
}

#[derive(Args)]
struct DefaultArgs {
    /// The default template's vCPUs; with --memory-mib and --disk-gib, saved without asking.
    #[arg(long, requires_all = ["memory_mib", "disk_gib"])]
    vcpus: Option<u32>,
    #[arg(long, requires_all = ["vcpus", "disk_gib"])]
    memory_mib: Option<u32>,
    #[arg(long, requires_all = ["vcpus", "memory_mib"])]
    disk_gib: Option<u32>,
    /// The default template's profile; none when left out.
    #[arg(long)]
    profile: Option<ProfileName>,
}

#[derive(Args)]
struct WaitArgs {
    /// Return once the operation is accepted.
    #[arg(long)]
    no_wait: bool,
}

#[derive(Subcommand)]
enum ImageCommand {
    /// Import a staged image from the worker's imports directory.
    Import {
        source: ImportSource,
        /// An alias to point at it.
        #[arg(long)]
        alias: Option<ImageAlias>,
    },
    /// The images, and the staged directories that can be imported.
    List,
    /// Remove an image no environment uses.
    Delete { id: ImageId },
}

#[derive(Subcommand)]
enum ProfileCommand {
    /// Your profiles, each with its latest revision and how its drive's build stands.
    List,
    /// A profile's revisions, newest first: what each lists, and its drive's build.
    Show { name: ProfileName },
    /// Save a revision of a profile, made if it is new, and follow its drive's build to the end.
    Save {
        name: ProfileName,
        #[command(flatten)]
        home: HomeArgs,
        /// Let nixpkgs build unfree packages, such as claude-code; else they are refused.
        #[arg(long)]
        unfree: bool,
        /// A public https repository of dotfiles, rendered into the home with chezmoi.
        #[arg(long, value_parser = |url: &str| Repository::try_from(url.to_owned()))]
        dotfiles: Option<Repository>,
        /// The dotfiles' branch, tag or commit; else the repository's default branch.
        #[arg(long, requires = "dotfiles", value_parser = |r: &str| GitRef::try_from(r.to_owned()))]
        dotfiles_ref: Option<GitRef>,
        #[command(flatten)]
        wait: WaitArgs,
    },
    /// Remove a profile, which no template may name; environments made with it keep it.
    Remove { name: ProfileName },
}

/// What the home holds: one of the two.
#[derive(Args)]
#[group(required = true, multiple = false)]
struct HomeArgs {
    /// A nixpkgs attribute name, such as ripgrep or python3Packages.requests; repeatable.
    #[arg(
        long = "package",
        value_name = "ATTRIBUTE",
        value_parser = |name: &str| NixAttribute::try_from(name.to_owned()),
    )]
    packages: Option<Vec<NixAttribute>>,
    /// A Home Manager module, which lists its own packages.
    #[arg(long, value_name = "FILE")]
    module: Option<PathBuf>,
}

impl HomeArgs {
    fn home(self) -> Result<Home, Failure> {
        Ok(match (self.packages, self.module) {
            (Some(packages), _) => Home::Packages(Packages::try_from(packages)?),
            (None, Some(path)) => {
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                Home::Module(
                    Module::try_from(text).map_err(|e| format!("{}: {e}", path.display()))?,
                )
            }
            (None, None) => return Err("give --package or --module".into()),
        })
    }
}

#[derive(Subcommand)]
enum SecretCommand {
    /// Your secrets, with who gets each; never their values.
    List,
    /// Replace who gets a secret, keeping its value.
    Scope {
        /// The secret's variable, such as GH_TOKEN.
        variable: Variable,
        #[command(flatten)]
        who: Who,
    },
    /// Remove a secret, with its value.
    Remove {
        /// The secret's variable, such as GH_TOKEN.
        variable: Variable,
        /// Don't ask to type the variable.
        #[arg(long)]
        yes: bool,
    },
}

/// Who gets a secret: one of the two.
#[derive(clap::Args)]
#[group(required = true, multiple = false)]
struct Who {
    /// Every program gets it.
    #[arg(long)]
    everywhere: bool,
    /// Only these commands get it, by their programs' file names, such as gh git.
    #[arg(long, num_args = 1.., value_name = "COMMAND")]
    only: Option<Vec<CommandName>>,
}

impl Who {
    fn scope(self) -> Result<Scope, Failure> {
        Ok(match self.only {
            Some(commands) => Scope::Only(Commands::try_from(commands)?),
            None => Scope::Everywhere,
        })
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(run(cli));
    // Reading stdin holds a blocking thread that only a keypress would end.
    runtime.shutdown_background();
    match result {
        Ok(Outcome::Done) => ExitCode::SUCCESS,
        Ok(Outcome::Interrupted) => ExitCode::from(130),
        Ok(Outcome::Exited(code)) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn variable(given: &str) -> Result<boxface_proto::Variable, String> {
    let (name, value) = given
        .split_once('=')
        .ok_or_else(|| format!("{given:?} isn't NAME=VALUE"))?;
    (name.to_owned(), value.to_owned())
        .try_into()
        .map_err(|e: boxface_proto::InvalidValue| e.to_string())
}

fn config_path(given: Option<PathBuf>) -> Result<PathBuf, Failure> {
    if let Some(path) = given {
        return Ok(path);
    }
    if let Some(path) = std::env::var_os("BOXFACECTL_CONFIG") {
        return Ok(path.into());
    }
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?).join(".config"),
    };
    Ok(base.join("boxface").join("boxfacectl.toml"))
}

async fn run(cli: Cli) -> Result<Outcome, Failure> {
    let path = config_path(cli.config)?;
    if let Command::Init { server } = cli.command {
        let server = match (server.socket, server.url) {
            (Some(socket), _) => Server::Socket(socket),
            (None, Some(url)) => Server::Url(url.to_string()),
            (None, None) => return Err("give --socket or --url".into()),
        };
        init(&path, &server)?;
        return Ok(Outcome::Done);
    }
    let config = Config::load(&path)?;
    let cli_out = Out { json: cli.json };
    let client = client(&config)?;
    match cli.command {
        Command::Init { .. } => Ok(Outcome::Done),
        Command::Setup {
            source,
            alias,
            template,
        } => setup(&client, &cli_out, source, alias, template).await,
        Command::Image(command) => image(&client, &cli_out, command).await,
        Command::Secret(command) => secret(&client, &cli_out, command).await,
        Command::Profile(command) => profile(&client, &cli_out, command).await,
        Command::Create {
            name,
            template,
            image,
            profile,
            no_profile,
            vcpus,
            memory_mib,
            disk_gib,
            wait,
        } => {
            let profile = match (profile, no_profile) {
                (Some(name), _) => Some(ProfileChoice::Named(name)),
                (None, true) => Some(ProfileChoice::Without),
                (None, false) => None,
            };
            let create = boxface_api::wire::CreateEnvironment {
                name,
                template,
                image,
                profile,
                vcpus: vcpus.map(Vcpus::try_from).transpose()?,
                memory_mib: memory_mib.map(MemoryMib::try_from).transpose()?,
                disk_gib: disk_gib.map(DiskGib::try_from).transpose()?,
            };
            let accepted = client.create(&create, Some(&key()?)).await?;
            finish(&client, &cli_out, accepted, wait).await
        }
        Command::Connect {
            environment,
            terminal,
            forwards,
        } => {
            let terminal = terminal.unwrap_or_else(|| config.connect.terminal.clone());
            connect(&client, &config, &environment, &terminal, &forwards).await
        }
        Command::Exec {
            stdin,
            cwd,
            env,
            environment,
            argv,
        } => {
            let run = exec::Run {
                argv,
                cwd,
                env,
                stdin,
            };
            exec::run(&client, &config, &environment, run).await
        }
        Command::Cp { from, to } => copy::copy(&client, &config, from, to).await,
        Command::SshProxy { environment } => ssh::proxy(&client, &environment).await,
        Command::SshConfig { user, environments } => {
            ssh::config(&client, &path, &user, &environments).await
        }
        Command::List => {
            let environments = client.environments().await?;
            cli_out.print(&environments, |w| {
                let mut rows = vec![row([
                    "NAME", "STATE", "DESIRED", "VCPUS", "MEMORY", "DISK", "ID",
                ])];
                for e in &environments {
                    rows.push(vec![
                        e.name.to_string(),
                        observed(&e.observed),
                        word(&e.desired),
                        e.vcpus.to_string(),
                        e.memory_mib.to_string(),
                        word(&e.disk.retention),
                        e.id.to_string(),
                    ]);
                }
                table(w, &rows)
            })
        }
        Command::Memory => {
            let memory = client.memory().await?;
            cli_out.print(&memory, |w| {
                let mib = |bytes: u64| format!("{} MiB", bytes >> 20);
                let rows = [
                    row(["total:", &mib(memory.total)]),
                    row(["kept for the host:", &mib(memory.reserve)]),
                    row([
                        "running environments:",
                        &format!("{} ({})", mib(memory.vms_promised), memory.vms),
                    ]),
                    row(["profile builds:", &mib(memory.builds_promised)]),
                    row([
                        "free for one more:",
                        &format!(
                            "{}, {} of it overhead",
                            mib(memory.free),
                            mib(memory.overhead)
                        ),
                    ]),
                ];
                table(w, &rows)
            })
        }
        Command::Inspect { environment } => {
            let environment = resolve(&client, &environment).await?;
            cli_out.print(&environment, |w| describe(w, &environment))
        }
        Command::Start { environment, wait } => {
            let environment = resolve(&client, &environment).await?;
            let accepted = client.start(environment.id, Some(&key()?)).await?;
            finish(&client, &cli_out, accepted, wait).await
        }
        Command::Stop { environment, wait } => {
            let environment = resolve(&client, &environment).await?;
            let accepted = client.stop(environment.id, Some(&key()?)).await?;
            finish(&client, &cli_out, accepted, wait).await
        }
        Command::Delete {
            environment,
            purge_data,
            yes,
            wait,
        } => {
            let environment = resolve(&client, &environment).await?;
            let disk = if purge_data {
                DiskDisposal::Purge
            } else {
                DiskDisposal::Retain
            };
            if !yes {
                let what = match disk {
                    DiskDisposal::Retain => "its data disk is kept",
                    DiskDisposal::Purge => "its data disk is deleted for good",
                };
                let typed = ask(&format!(
                    "Deleting {} stops it, and {what}. Type its name to go on: ",
                    environment.name
                ))
                .map_err(|e| format!("{e}; pass --yes to delete without asking"))?;
                if typed != environment.name.to_string() {
                    return Err("the name didn't match; nothing was deleted".into());
                }
            }
            let accepted = client.delete(environment.id, disk, Some(&key()?)).await?;
            finish(&client, &cli_out, accepted, wait).await
        }
        Command::Operation { id, follow } => {
            if follow {
                return follow_to_end(&client, id).await;
            }
            let operation = client.operation(id).await?;
            cli_out.print(&operation, |w| describe_operation(w, &operation))
        }
    }
}

fn init(path: &Path, server: &Server) -> Result<(), Failure> {
    let text = config::file(server);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                format!(
                    "{} is there already; init never replaces it",
                    path.display()
                )
            }
            _ => format!("{}: {e}", path.display()),
        })?;
    file.write_all(text.as_bytes())?;
    eprintln!("wrote {}", path.display());
    Ok(())
}

fn client(config: &Config) -> Result<ApiClient, Failure> {
    let endpoint = match &config.server {
        Server::Socket(path) => Endpoint::Unix(path.clone()),
        Server::Url(url) => Endpoint::Url(
            url.parse()
                .map_err(|e| format!("server.url {url:?}: {e}"))?,
        ),
    };
    let mut builder = ApiClient::builder(endpoint, config.connect_timeout);
    if let Some(path) = &config.root_certificate {
        let pem = std::fs::read(path)
            .map_err(|e| format!("server.root_certificate {}: {e}", path.display()))?;
        builder = builder.root_certificate(&pem)?;
    }
    Ok(builder.build()?)
}

/// A new idempotency key for a call that changes something.
fn key() -> Result<IdempotencyKey, Failure> {
    Ok(IdempotencyKey::try_from(uuid::Uuid::new_v4().to_string())?)
}

/// Asks a question on the terminal, and returns the line typed.
fn ask(question: &str) -> Result<String, Failure> {
    if !std::io::stdin().is_terminal() {
        return Err("an answer is needed, but stdin is not a terminal".into());
    }
    eprint!("{question}");
    std::io::stderr().flush()?;
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line)? == 0 {
        return Err("no answer came".into());
    }
    Ok(line.trim().to_owned())
}

/// How a command prints what it returns: JSON with `--json`, else for people.
struct Out {
    json: bool,
}

impl Out {
    fn print<T: Serialize>(
        &self,
        value: &T,
        human: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
    ) -> Result<Outcome, Failure> {
        let mut stdout = std::io::stdout().lock();
        if self.json {
            serde_json::to_writer_pretty(&mut stdout, value)?;
            writeln!(stdout)?;
        } else {
            human(&mut stdout)?;
        }
        Ok(Outcome::Done)
    }
}

/// A value's name as JSON spells it, such as `running` or `retained`.
fn word<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(word)) => word,
        Ok(other) => other.to_string(),
        Err(e) => e.to_string(),
    }
}

fn observed(state: &ObservedState) -> String {
    match state {
        ObservedState::Pending => "pending".to_owned(),
        ObservedState::Starting => "starting".to_owned(),
        ObservedState::Running => "running".to_owned(),
        ObservedState::Stopping => "stopping".to_owned(),
        ObservedState::Stopped { .. } => "stopped".to_owned(),
        ObservedState::Deleting => "deleting".to_owned(),
        ObservedState::Deleted => "deleted".to_owned(),
        ObservedState::Error { .. } => "error".to_owned(),
    }
}

fn row<const N: usize>(cells: [&str; N]) -> Vec<String> {
    cells.iter().map(|c| (*c).to_owned()).collect()
}

/// Rows in columns two spaces apart.
fn table(w: &mut dyn Write, rows: &[Vec<String>]) -> std::io::Result<()> {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns)
        .map(|c| {
            rows.iter()
                .filter_map(|r| r.get(c))
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    for row in rows {
        let mut line = String::new();
        for (c, cell) in row.iter().enumerate() {
            if c + 1 == row.len() {
                line.push_str(cell);
            } else {
                line.push_str(&format!("{cell:<width$}  ", width = widths[c]));
            }
        }
        writeln!(w, "{}", line.trim_end())?;
    }
    Ok(())
}

fn describe(w: &mut dyn Write, e: &EnvironmentView) -> std::io::Result<()> {
    let mut rows = vec![
        vec!["name:".to_owned(), e.name.to_string()],
        vec!["id:".to_owned(), e.id.to_string()],
        vec!["state:".to_owned(), observed(&e.observed)],
        vec!["desired:".to_owned(), word(&e.desired)],
        vec!["image:".to_owned(), e.image.to_string()],
        vec!["vcpus:".to_owned(), e.vcpus.to_string()],
        vec!["memory:".to_owned(), e.memory_mib.to_string()],
        vec![
            "disk:".to_owned(),
            format!(
                "{} {} ({})",
                e.disk.id,
                e.disk.size_gib,
                word(&e.disk.retention)
            ),
        ],
    ];
    if let Some(profile) = &e.profile {
        rows.push(vec!["profile drive:".to_owned(), profile.to_string()]);
    }
    match &e.observed {
        ObservedState::Error { message } => rows.push(vec!["error:".to_owned(), message.clone()]),
        ObservedState::Stopped { cause: Some(cause) } => {
            rows.push(vec!["stopped by:".to_owned(), word(cause)])
        }
        _ => {}
    }
    table(w, &rows)
}

fn describe_operation(w: &mut dyn Write, operation: &OperationView) -> std::io::Result<()> {
    let state = match &operation.state {
        OperationState::Failed { error } => format!("failed: {error}"),
        other => word(other),
    };
    writeln!(w, "{} {}: {state}", word(&operation.kind), operation.id)
}

/// The environment with this id, deleted or not, or the one named, which the list holds only if
/// it isn't deleted.
async fn resolve(client: &ApiClient, name_or_id: &str) -> Result<EnvironmentView, Failure> {
    if let Ok(id) = name_or_id.parse::<EnvironmentId>() {
        return Ok(client.environment(id).await?);
    }
    client
        .environments()
        .await?
        .into_iter()
        .find(|environment| environment.name.as_str() == name_or_id)
        .ok_or_else(|| format!("no environment named {name_or_id:?}").into())
}

/// Follows an operation to its end, printing its steps, unless told not to wait.
async fn finish(
    client: &ApiClient,
    out: &Out,
    accepted: OperationView,
    wait: WaitArgs,
) -> Result<Outcome, Failure> {
    if wait.no_wait {
        return out.print(&accepted, |w| {
            writeln!(w, "operation {} accepted", accepted.id)
        });
    }
    let outcome = follow_to_end(client, accepted.id).await?;
    if let Outcome::Done = outcome {
        let environment = client.environment(accepted.environment).await?;
        return out.print(&environment, |w| describe(w, &environment));
    }
    Ok(outcome)
}

/// Prints an operation's steps as they are done, and fails if it fails. Ctrl-C stops
/// following; the operation goes on.
async fn follow_to_end(client: &ApiClient, id: OperationId) -> Result<Outcome, Failure> {
    eprintln!("operation {id}");
    let follow = async {
        let mut events = client.events(id, 0).await?;
        while let Some(event) = events.next().await? {
            match event {
                OperationEvent::Step(done) => eprintln!("  done: {}", done.step),
                OperationEvent::Finished(operation) => return Ok(*operation),
            }
        }
        client.operation(id).await
    };
    let operation: OperationView = tokio::select! {
        operation = follow => operation?,
        _ = tokio::signal::ctrl_c() => {
            eprintln!(
                "stopped following; the operation goes on.\nfollow it again: boxfacectl \
                 operation {id} --follow"
            );
            return Ok(Outcome::Interrupted);
        }
    };
    match &operation.state {
        OperationState::Succeeded => Ok(Outcome::Done),
        OperationState::Failed { error } => Err(format!("operation {id} failed: {error}").into()),
        OperationState::Queued | OperationState::Running => {
            Err(format!("operation {id} is still {}", word(&operation.state)).into())
        }
    }
}

async fn secret(client: &ApiClient, out: &Out, command: SecretCommand) -> Result<Outcome, Failure> {
    match command {
        SecretCommand::List => {
            let secrets = client.secrets().await?;
            out.print(&secrets, |w| {
                let mut rows = vec![row(["VARIABLE", "GIVEN TO", "UPDATED"])];
                for secret in &secrets {
                    rows.push(vec![
                        secret.variable.to_string(),
                        secret.scope.to_string(),
                        secret.updated_at.to_string(),
                    ]);
                }
                table(w, &rows)
            })
        }
        SecretCommand::Scope { variable, who } => {
            let secret = client.scope_secret(&variable, &who.scope()?).await?;
            out.print(&secret, |w| {
                writeln!(w, "{variable}: given to {}", secret.scope)
            })
        }
        SecretCommand::Remove { variable, yes } => {
            if !yes {
                let typed = ask(&format!(
                    "Removing {variable} loses its value for good. Type it to go on: "
                ))
                .map_err(|e| format!("{e}; pass --yes to remove without asking"))?;
                if typed != variable.as_str() {
                    return Err("the variable didn't match; nothing was removed".into());
                }
            }
            client.remove_secret(&variable).await?;
            out.print(&serde_json::json!({ "removed": variable }), |w| {
                writeln!(w, "removed {variable}")
            })
        }
    }
}

async fn profile(
    client: &ApiClient,
    out: &Out,
    command: ProfileCommand,
) -> Result<Outcome, Failure> {
    match command {
        ProfileCommand::List => {
            let profiles = client.profiles().await?;
            out.print(&profiles, |w| {
                let mut rows = vec![row(["NAME", "REVISION", "BUILD", "UPDATED"])];
                for profile in &profiles {
                    rows.push(vec![
                        profile.name.to_string(),
                        profile.latest.number.to_string(),
                        build(&profile.latest.build),
                        profile.latest.updated_at.to_string(),
                    ]);
                }
                table(w, &rows)
            })
        }
        ProfileCommand::Show { name } => {
            let history = client.profile(&name).await?;
            out.print(&history, |w| {
                let mut rows = vec![row(["REVISION", "BUILD", "HOME", "UNFREE", "DOTFILES"])];
                for revision in &history.revisions {
                    rows.push(vec![
                        revision.number.to_string(),
                        build(&revision.build),
                        home(&revision.spec.home),
                        word(&revision.spec.unfree),
                        revision.spec.dotfiles.as_ref().map_or_else(
                            || "-".to_owned(),
                            |d| match &d.reference {
                                Some(r) => format!("{}@{r}", d.repository),
                                None => d.repository.to_string(),
                            },
                        ),
                    ]);
                }
                table(w, &rows)
            })
        }
        ProfileCommand::Save {
            name,
            home,
            unfree,
            dotfiles,
            dotfiles_ref,
            wait,
        } => {
            let spec = ProfileSpec {
                home: home.home()?,
                unfree: if unfree {
                    Unfree::Allowed
                } else {
                    Unfree::Refused
                },
                dotfiles: dotfiles.map(|repository| Dotfiles {
                    repository,
                    reference: dotfiles_ref,
                }),
            };
            let saved = match client.save_profile(&name, &spec).await? {
                SavedProfile::New(profile) => {
                    eprintln!("saved {name} as revision {}", profile.latest.number);
                    profile
                }
                SavedProfile::Unchanged(profile) => {
                    eprintln!(
                        "{name}'s latest revision, {}, has this already",
                        profile.latest.number
                    );
                    profile
                }
            };
            if wait.no_wait {
                return out.print(&saved, |w| writeln!(w, "{}", build(&saved.latest.build)));
            }
            let revision = built(client, &name, saved.latest.number).await?;
            let Some(revision) = revision else {
                return Ok(Outcome::Interrupted);
            };
            out.print(&revision, |w| writeln!(w, "{}", build(&revision.build)))?;
            match &revision.build {
                BuildView::Failed {
                    error, log_tail, ..
                } => {
                    eprintln!("{log_tail}");
                    Err(format!("{name}'s drive didn't build: {error}").into())
                }
                _ => Ok(Outcome::Done),
            }
        }
        ProfileCommand::Remove { name } => {
            client.remove_profile(&name).await?;
            out.print(&serde_json::json!({ "removed": name }), |w| {
                writeln!(w, "removed {name}")
            })
        }
    }
}

/// Follows a revision's build until it is ready, failed or pruned, printing why it waits
/// when that changes; `None` if Ctrl-C stopped it, while the build goes on.
async fn built(
    client: &ApiClient,
    name: &ProfileName,
    number: u32,
) -> Result<Option<RevisionView>, Failure> {
    let follow = async {
        let mut said = String::new();
        loop {
            let history = client.profile(name).await?;
            let revision = history
                .revisions
                .into_iter()
                .find(|r| r.number == number)
                .ok_or_else(|| format!("{name} has no revision {number}"))?;
            if !matches!(
                revision.build,
                BuildView::Pending { .. } | BuildView::Building
            ) {
                return Ok::<_, Failure>(revision);
            }
            let now = build(&revision.build);
            if now != said {
                eprintln!("  {now}");
                said = now;
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    };
    tokio::select! {
        revision = follow => Ok(Some(revision?)),
        _ = tokio::signal::ctrl_c() => {
            eprintln!("stopped following; the build goes on: boxfacectl profile show {name}");
            Ok(None)
        }
    }
}

/// How a drive's build stands, in a few words.
fn build(build: &BuildView) -> String {
    match build {
        BuildView::Pending { waiting: None } => "pending".to_owned(),
        BuildView::Pending {
            waiting: Some(reason),
        } => format!("waiting: {reason}"),
        BuildView::Building => "building".to_owned(),
        BuildView::Ready { closure_mib, .. } => format!("ready, {closure_mib} MiB"),
        BuildView::Failed { error, .. } => format!("failed: {error}"),
        BuildView::Pruned => "pruned".to_owned(),
    }
}

/// What a revision puts in the home, in a few words.
fn home(home: &Home) -> String {
    match home {
        Home::Packages(packages) => packages
            .as_slice()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" "),
        Home::Module(_) => "a module".to_owned(),
    }
}

async fn image(client: &ApiClient, out: &Out, command: ImageCommand) -> Result<Outcome, Failure> {
    match command {
        ImageCommand::Import { source, alias } => {
            let image = import(client, &source).await?;
            if let Some(alias) = alias {
                client.point_alias(&alias, &image).await?;
                eprintln!("pointed {alias} at {image}");
            }
            out.print(&image, |w| writeln!(w, "{image}"))
        }
        ImageCommand::List => {
            let images = client.images().await?;
            let staged = client.staged_images().await?;
            let both = serde_json::json!({ "images": images, "staged": staged });
            out.print(&both, |w| {
                let mut rows = vec![row(["ID", "ALIASES", "IMPORTED"])];
                for image in &images {
                    let aliases: Vec<String> =
                        image.aliases.iter().map(ToString::to_string).collect();
                    rows.push(vec![
                        image.id.to_string(),
                        aliases.join(","),
                        image.created_at.to_string(),
                    ]);
                }
                table(w, &rows)?;
                if !staged.is_empty() {
                    writeln!(w)?;
                    let mut rows = vec![row(["STAGED", "BYTES"])];
                    for image in &staged {
                        rows.push(vec![image.source.to_string(), image.bytes.to_string()]);
                    }
                    table(w, &rows)?;
                }
                Ok(())
            })
        }
        ImageCommand::Delete { id } => {
            client.remove_image(&id).await?;
            eprintln!("removed image {id}");
            Ok(Outcome::Done)
        }
    }
}

async fn import(client: &ApiClient, source: &ImportSource) -> Result<ImageId, Failure> {
    let image = match client.import_image(source).await? {
        Imported::New(image) => {
            eprintln!("imported {source} as {}", image.id);
            image
        }
        Imported::Existing(image) => {
            eprintln!("{source} is {}, which the host has already", image.id);
            image
        }
    };
    Ok(image.id)
}

/// `setup`: an image to boot and a `default` template, so `create NAME` works.
async fn setup(
    client: &ApiClient,
    out: &Out,
    source: ImportSource,
    alias: ImageAlias,
    template: DefaultArgs,
) -> Result<Outcome, Failure> {
    let image = import(client, &source).await?;
    client.point_alias(&alias, &image).await?;
    eprintln!("pointed {alias} at {image}");
    let default = TemplateName::default_template();
    match client.template(&default).await {
        Ok(saved) => {
            eprintln!("the default template is there already; it was left as it is");
            return out.print(&saved, |_| Ok(()));
        }
        Err(e) if e.code() == Some(boxface_api::wire::ErrorCode::NotFound) => {}
        Err(e) => return Err(e.into()),
    }
    let amounts = match (template.vcpus, template.memory_mib, template.disk_gib) {
        (Some(vcpus), Some(memory), Some(disk)) => Some((vcpus, memory, disk)),
        _ if std::io::stdin().is_terminal() => ask_amounts()?,
        _ => {
            eprintln!(
                "no default template was saved: pass --vcpus, --memory-mib and --disk-gib to \
                 save one, or create with them each time"
            );
            return Ok(Outcome::Done);
        }
    };
    let Some((vcpus, memory, disk)) = amounts else {
        eprintln!(
            "no default template was saved; create needs --vcpus, --memory-mib and --disk-gib"
        );
        return Ok(Outcome::Done);
    };
    let saved = client
        .save_template(
            &default,
            &Template {
                image: Some(ImageRef::Alias(alias)),
                vcpus: Some(Vcpus::try_from(vcpus)?),
                memory_mib: Some(MemoryMib::try_from(memory)?),
                disk_gib: Some(DiskGib::try_from(disk)?),
                profile: Some(
                    template
                        .profile
                        .map_or(ProfileChoice::Without, ProfileChoice::Named),
                ),
            },
        )
        .await?;
    eprintln!("saved the default template; `boxfacectl create NAME` makes an environment");
    out.print(&saved, |_| Ok(()))
}

/// Asks for the default template's amounts; `None` when the first is left empty.
fn ask_amounts() -> Result<Option<(u32, u32, u32)>, Failure> {
    eprintln!(
        "There is no default template, which fills in what a create leaves out. Give its \
         amounts to save one, or leave the first empty to skip."
    );
    let number = |question: &str, first: bool| -> Result<Option<u32>, Failure> {
        loop {
            let typed = ask(question)?;
            if typed.is_empty() && first {
                return Ok(None);
            }
            match typed.parse() {
                Ok(n) => return Ok(Some(n)),
                Err(_) => eprintln!("{typed:?} is not a whole number"),
            }
        }
    };
    let Some(vcpus) = number("vCPUs: ", true)? else {
        return Ok(None);
    };
    let memory = number("memory in MiB: ", false)?.ok_or("no memory given")?;
    let disk = number("data disk in GiB: ", false)?.ok_or("no disk given")?;
    Ok(Some((vcpus, memory, disk)))
}

/// An environment, started first when it isn't running; `None` when Ctrl-C stopped following
/// the start, which goes on. What it says goes to stderr.
pub(crate) async fn running(
    client: &ApiClient,
    name: &str,
) -> Result<Option<EnvironmentView>, Failure> {
    let environment = resolve(client, name).await?;
    match environment.observed {
        ObservedState::Running => {}
        ObservedState::Deleted => return Err(format!("{} is deleted", environment.name).into()),
        ref other => {
            eprintln!("{} is {}; starting it", environment.name, observed(other));
            let accepted = client.start(environment.id, Some(&key()?)).await?;
            if let Outcome::Interrupted = follow_to_end(client, accepted.id).await? {
                return Ok(None);
            }
        }
    }
    Ok(Some(environment))
}

async fn connect(
    client: &ApiClient,
    config: &Config,
    name: &str,
    terminal: &str,
    forwards: &[Forward],
) -> Result<Outcome, Failure> {
    let Some(environment) = running(client, name).await? else {
        return Ok(Outcome::Interrupted);
    };
    let mut forwarding =
        connect::forward(client, environment.id, forwards, &config.connect.forwards).await?;
    let ended = connect::attach(client, environment.id, terminal, &config.terminal).await;
    forwarding.abort_all();
    match ended? {
        Ended::Detached => {
            eprintln!(
                "detached; terminal {terminal} goes on. Attach again: boxfacectl connect {} \
                 --terminal {terminal}",
                environment.name
            );
            Ok(Outcome::Done)
        }
        Ended::Exited(code) => {
            eprintln!("terminal {terminal} exited with {code}");
            Ok(Outcome::Exited(code))
        }
    }
}

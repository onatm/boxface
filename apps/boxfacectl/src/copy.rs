//! `cp`: a file copied to or from an environment. What has arrived is kept beside the
//! destination, in a file named for the content's digest, so a copy that was cut short goes on
//! from there; the destination is replaced once the digest matches.

use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use boxface_api_client::ApiClient;
use boxface_client::{ErrorKind, Event, FileKind, Guest, Spawn};
use boxface_proto::{Argv, GuestPath};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::exec::{guest, guest_path};
use crate::{Failure, Outcome};

/// The unit `dd` seeks in: a copy goes on from a multiple of it.
const BLOCK: u64 = 64 * 1024;
/// How much one read from the guest asks for.
const PIECE: u64 = 1024 * 1024;
/// How many times in a row a broken copy is tried again without getting further.
const ATTEMPTS: u32 = 5;
const RETRY_AFTER: Duration = Duration::from_secs(2);

/// One side of a copy: `NAME:PATH` in an environment, or a path here. A path here with a
/// colon in its first part is written `./a:b`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Here(PathBuf),
    Guest { environment: String, path: String },
}

impl FromStr for Place {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.split_once(':') {
            Some((environment, path)) if !environment.is_empty() && !environment.contains('/') => {
                if path.is_empty() {
                    return Err(format!("{value:?} names no path in {environment}"));
                }
                Ok(Self::Guest {
                    environment: environment.to_owned(),
                    path: path.to_owned(),
                })
            }
            _ => Ok(Self::Here(value.into())),
        }
    }
}

/// Why an attempt stopped.
enum Stopped {
    /// The connection broke, with this many bytes there: trying again may go on.
    Broken(boxface_client::Error, u64),
    Failed(Failure),
}

impl<E: Into<Failure>> From<E> for Stopped {
    fn from(e: E) -> Self {
        Self::Failed(e.into())
    }
}

pub async fn copy(
    client: &ApiClient,
    config: &Config,
    from: Place,
    to: Place,
) -> Result<Outcome, Failure> {
    let (name, copied) = match (from, to) {
        (Place::Here(from), Place::Guest { environment, path }) => {
            let Some(guest) = guest(client, config, &environment).await? else {
                return Ok(Outcome::Interrupted);
            };
            let to = guest_path(&guest, &path).await?;
            let to = guest_destination(&guest, &to, &path, &from).await?;
            (to.to_string(), upload(&guest, &from, &to).await?)
        }
        (Place::Guest { environment, path }, Place::Here(to)) => {
            let Some(guest) = guest(client, config, &environment).await? else {
                return Ok(Outcome::Interrupted);
            };
            let from = guest_path(&guest, &path).await?;
            let to = destination(&to, file_name(from.as_path())?)?;
            let copied = download(&guest, &from, &to).await?;
            (to.display().to_string(), copied)
        }
        _ => return Err("one side is NAME:PATH, in an environment, and the other is here".into()),
    };
    eprintln!("copied {copied} bytes to {name}");
    Ok(Outcome::Done)
}

fn file_name(path: &Path) -> Result<&str, Failure> {
    path.file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("{}: not a file's name", path.display()).into())
}

/// The file `to` names here: in it, when it is a directory.
fn destination(to: &Path, name: &str) -> Result<PathBuf, Failure> {
    if to.is_dir() {
        return Ok(to.join(name));
    }
    if to.to_string_lossy().ends_with('/') {
        return Err(format!("{}: not a directory", to.display()).into());
    }
    Ok(to.to_owned())
}

/// The file `to`, given as `given`, names in the guest: in it, when it is a directory.
async fn guest_destination(
    guest: &Guest,
    to: &GuestPath,
    given: &str,
    from: &Path,
) -> Result<GuestPath, Failure> {
    let there = guest.stat(to).await?;
    if there.is_some_and(|stat| stat.kind == FileKind::Dir) {
        return Ok(format!("{to}/{}", file_name(from)?).parse()?);
    }
    if given.ends_with('/') {
        return Err(format!("{to}: not a directory").into());
    }
    Ok(to.clone())
}

/// Where a copy to `to` gathers: beside it, so that it can be renamed into place.
fn partial(to: &Path, digest: &str) -> Result<PathBuf, Failure> {
    let short = digest.get(..16).unwrap_or(digest);
    Ok(to.with_file_name(format!(".{}.{short}.partial", file_name(to)?)))
}

async fn digest(path: &Path) -> Result<String, Failure> {
    let path = path.to_owned();
    let digest = tokio::task::spawn_blocking(move || {
        let failed = |e: std::io::Error| format!("{}: {e}", path.display());
        let mut file = std::fs::File::open(&path).map_err(failed)?;
        if !file.metadata().map_err(failed)?.is_file() {
            return Err(format!(
                "{}: not a file; cp copies one file",
                path.display()
            ));
        }
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 1024 * 1024];
        loop {
            match file.read(&mut buffer).map_err(failed)? {
                0 => break,
                read => hasher.update(&buffer[..read]),
            }
        }
        let bytes = hasher.finalize();
        Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    });
    Ok(digest.await??)
}

async fn guest_digest(guest: &Guest, path: &GuestPath) -> Result<String, Stopped> {
    let ran = program(guest, &["sha256sum", &path.to_string()]).await?;
    let line = String::from_utf8_lossy(&ran.succeeded()?).into_owned();
    // GNU's puts a backslash before the digest of a file whose name it escapes.
    let digest = line.trim_start_matches('\\').split_whitespace().next();
    Ok(digest.ok_or("sha256sum printed nothing")?.to_owned())
}

/// A program that ran to its end.
struct Ran {
    program: String,
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Ran {
    fn succeeded(self) -> Result<Vec<u8>, Failure> {
        if self.code == 0 {
            return Ok(self.stdout);
        }
        let said = String::from_utf8_lossy(&self.stderr);
        Err(format!(
            "{} exited with {}: {}",
            self.program,
            self.code,
            said.trim()
        )
        .into())
    }
}

/// Whether the connection broke, rather than the guest agent refusing.
fn broken(e: boxface_client::Error, there: u64) -> Stopped {
    match e.kind() {
        ErrorKind::Unavailable | ErrorKind::Ended | ErrorKind::Internal => {
            Stopped::Broken(e, there)
        }
        _ => Stopped::Failed(e.into()),
    }
}

async fn program(guest: &Guest, argv: &[&str]) -> Result<Ran, Stopped> {
    feed(guest, argv, None, 0).await
}

/// Runs a program in the guest, with a file from where it is as its stdin.
async fn feed(
    guest: &Guest,
    argv: &[&str],
    input: Option<std::fs::File>,
    there: u64,
) -> Result<Ran, Stopped> {
    let owned: Vec<String> = argv.iter().map(|arg| (*arg).to_owned()).collect();
    let mut ran = Ran {
        program: argv.first().copied().unwrap_or_default().to_owned(),
        code: 0,
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    let mut spawned = guest
        .spawn(Spawn::new(Argv::try_from(owned)?))
        .await
        .map_err(|e| broken(e, there))?;
    let control = spawned.control();
    let sending = async {
        if let Some(mut file) = input {
            let mut buffer = vec![0; BLOCK as usize];
            loop {
                let read = file.read(&mut buffer)?;
                // One that has ended takes no more; its exit or the broken call says why.
                if read == 0 || control.stdin(&buffer[..read]).await.is_err() {
                    break;
                }
            }
        }
        let _ = control.close_stdin().await;
        Ok::<_, std::io::Error>(())
    };
    let receiving = async move {
        loop {
            match spawned.next().await.map_err(|e| broken(e, there))? {
                Some(Event::Stdout(bytes)) => ran.stdout.extend(bytes),
                Some(Event::Stderr(bytes)) => ran.stderr.extend(bytes),
                Some(Event::Exited(code)) => {
                    ran.code = code;
                    return Ok::<_, Stopped>(ran);
                }
                None => return Err(format!("{} ended without an exit code", ran.program).into()),
            }
        }
    };
    tokio::pin!(sending, receiving);
    let mut sent = false;
    loop {
        tokio::select! {
            done = &mut sending, if !sent => { done?; sent = true; }
            ran = &mut receiving => return ran,
        }
    }
}

/// Tries until it is done, as long as each try that breaks gets further than the one before,
/// or for a few that don't.
async fn until_done(attempt: impl AsyncFn() -> Result<u64, Stopped>) -> Result<u64, Failure> {
    let mut furthest = 0;
    let mut left = ATTEMPTS;
    loop {
        let (e, there) = match attempt().await {
            Ok(copied) => return Ok(copied),
            Err(Stopped::Failed(e)) => return Err(e),
            Err(Stopped::Broken(e, there)) => (e, there),
        };
        if there > furthest {
            furthest = there;
            left = ATTEMPTS;
        }
        left -= 1;
        if left == 0 {
            return Err(format!("{e}; run it again to go on from there").into());
        }
        eprintln!("the connection broke ({e}); trying again");
        tokio::time::sleep(RETRY_AFTER).await;
    }
}

async fn upload(guest: &Guest, from: &Path, to: &GuestPath) -> Result<u64, Failure> {
    let digest = digest(from).await?;
    let gathering = partial(to.as_path(), &digest)?;
    let gathering: GuestPath = gathering.to_str().ok_or("the path isn't UTF-8")?.parse()?;
    until_done(async || send(guest, from, to, &digest, &gathering).await).await
}

async fn send(
    guest: &Guest,
    from: &Path,
    to: &GuestPath,
    digest: &str,
    gathering: &GuestPath,
) -> Result<u64, Stopped> {
    let mut file = std::fs::File::open(from)?;
    let meta = file.metadata()?;
    let there = guest.stat(gathering).await.map_err(|e| broken(e, 0))?;
    let there = there.map_or(0, |stat| stat.len);
    let blocks = there / BLOCK;
    if blocks > 0 {
        eprintln!("going on from {} of {} bytes", blocks * BLOCK, meta.len());
    }
    file.seek(SeekFrom::Start(blocks * BLOCK))?;
    // Each write lands at its own offset, so one still arriving from a broken call writes
    // what is there already.
    let of = format!("of={gathering}");
    let (bs, seek) = (format!("bs={BLOCK}"), format!("seek={blocks}"));
    let dd = ["dd", &of, &bs, &seek, "conv=notrunc"];
    feed(guest, &dd, Some(file), there).await?.succeeded()?;

    let written = guest_digest(guest, gathering).await?;
    if written != digest {
        guest.remove(gathering).await?;
        return Err(format!("{to}: what arrived isn't what was sent; copy it again").into());
    }
    let mode = format!("{:o}", meta.permissions().mode() & 0o777);
    let (gathering, to) = (gathering.to_string(), to.to_string());
    let chmod = program(guest, &["chmod", &mode, &gathering]).await?;
    chmod.succeeded()?;
    let mv = program(guest, &["mv", "-f", &gathering, &to]).await?;
    mv.succeeded()?;
    Ok(meta.len())
}

async fn download(guest: &Guest, from: &GuestPath, to: &Path) -> Result<u64, Failure> {
    match guest.stat(from).await? {
        None => return Err(format!("{from}: not found").into()),
        Some(stat) if stat.kind != FileKind::File => {
            return Err(format!("{from}: not a file; cp copies one file").into());
        }
        Some(_) => {}
    }
    until_done(async || receive(guest, from, to).await).await
}

async fn receive(guest: &Guest, from: &GuestPath, to: &Path) -> Result<u64, Stopped> {
    let expected = guest_digest(guest, from).await?;
    let gathering = partial(to, &expected)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&gathering)
        .map_err(|e| format!("{}: {e}", gathering.display()))?;
    let mut there = file.metadata()?.len();
    if there > 0 {
        eprintln!("going on from {there} bytes");
    }
    loop {
        let piece = guest.read(from, there, Some(PIECE)).await;
        let piece = piece.map_err(|e| broken(e, there))?;
        if piece.bytes.is_empty() {
            break;
        }
        file.write_all(&piece.bytes)?;
        there += piece.bytes.len() as u64;
    }
    drop(file);
    if digest(&gathering).await? != expected {
        std::fs::remove_file(&gathering)?;
        return Err(format!("{from}: it changed while it was copied; copy it again").into());
    }
    if program(guest, &["test", "-x", &from.to_string()])
        .await?
        .code
        == 0
    {
        std::fs::set_permissions(&gathering, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&gathering, to)?;
    Ok(there)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_in_an_environment_when_a_name_comes_before_its_first_colon() {
        let guest = |environment: &str, path: &str| {
            Ok(Place::Guest {
                environment: environment.into(),
                path: path.into(),
            })
        };
        let here = |path: &str| Ok(Place::Here(path.into()));
        assert_eq!("dev:/tmp/a:b".parse(), guest("dev", "/tmp/a:b"));
        assert_eq!("dev:notes".parse(), guest("dev", "notes"));
        assert_eq!("./a:b".parse(), here("./a:b"));
        assert_eq!("/tmp/a".parse(), here("/tmp/a"));
        assert!("dev:".parse::<Place>().is_err());
    }
}

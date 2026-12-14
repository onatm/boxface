//! Running things in a guest, through the API's tunnel.

use std::net::IpAddr;

use boxface_client::{Exec, Guest};
use boxface_proto::{Argv, GuestPath};

use crate::Fallible;
use crate::report::failure;

/// How a shell script ended.
#[derive(Debug)]
pub struct Output {
    /// Its exit code.
    pub code: i32,
    /// What it wrote, stdout and stderr together.
    pub text: String,
}

/// Runs a script with `sh -c` and waits for it.
pub async fn sh(guest: &Guest, script: &str) -> Fallible<Output> {
    let log = GuestPath::try_from("/tmp/boxface-acceptance.log")?;
    let argv = Argv::try_from(vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()])?;
    let code = guest
        .exec(Exec::new(argv, log.clone(), log.clone()))
        .await?
        .wait()
        .await?;
    let text = String::from_utf8_lossy(&guest.read(&log, 0, None).await?.bytes).into_owned();
    Ok(Output { code, text })
}

/// Whether a connection from the guest to `address:port` is dropped: it times out, rather
/// than being refused, so a firewall stopped it, not a closed port.
pub async fn dropped(guest: &Guest, address: IpAddr, port: u16) -> Fallible<bool> {
    let script = format!("timeout 5 bash -c '</dev/tcp/{address}/{port}' 2>/dev/null; echo rc=$?");
    Ok(sh(guest, &script).await?.text.contains("rc=124"))
}

/// The guest's own address and its gateway, the host's end of its tap.
pub async fn addresses(guest: &Guest) -> Fallible<(IpAddr, IpAddr)> {
    let route = sh(guest, "ip -4 route get 1.1.1.1").await?.text;
    let after = |word: &str| -> Fallible<IpAddr> {
        let mut words = route.split_whitespace();
        words.find(|w| *w == word);
        let value = words
            .next()
            .ok_or_else(|| failure(format!("no `{word}` in the guest's route: {route}")))?;
        Ok(value.parse()?)
    };
    Ok((after("src")?, after("via")?))
}

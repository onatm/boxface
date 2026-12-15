//! `boxface tailscale <config>`: sets the server up to be reached over the tailnet, on the
//! host, as root. It adds a listener for this host's Tailscale login to the configuration,
//! unless there is one, and points `tailscale serve` at its socket. The server listens on it
//! once it is restarted.

use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use boxface_tailscale::{Login, State, Tailscaled};

use crate::Failure;
use crate::config::{Config, IdentityConfig, TransportConfig};

pub(crate) async fn tailscale(path: &Path) -> Result<(), Failure> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let config: Config = text.parse()?;
    let Some(settings) = &config.tailscale else {
        return Err(format!(
            "{}: no [tailscale] table says where tailscaled's local API is; add it as \
             docs/configuration.md shows",
            path.display()
        )
        .into());
    };
    let status = Tailscaled::new(&settings.socket, settings.timeout)
        .status()
        .await?;
    match status.state {
        State::Running => {}
        state => {
            return Err(format!(
                "tailscaled is {state}: sign this host in to your tailnet with `tailscale up` first"
            )
            .into());
        }
    }
    if !status.https {
        return Err(
            "the tailnet issues this host no HTTPS certificates, which `tailscale \
                    serve` needs: turn on MagicDNS and HTTPS on \
                    https://login.tailscale.com/admin/dns"
                .into(),
        );
    }
    let Some(login) = status.login else {
        return Err(
            "this host is signed in as no user (a tagged device, say): add the \
                    listener by hand, with the login to let in"
                .into(),
        );
    };

    let socket = match tailnet_socket(&config) {
        Some((socket, configured)) => {
            if configured != &login {
                tracing::warn!(
                    "the listener lets in {configured}; this host is signed in as {login}"
                );
            }
            socket.to_owned()
        }
        None => {
            // tailscaled connects as the user its socket belongs to.
            let uid = std::fs::metadata(&settings.socket)
                .map_err(|e| format!("{}: {e}", settings.socket.display()))?
                .uid();
            let (text, socket) = with_listener(&text, &config, &login, uid)?;
            std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))?;
            tracing::info!(
                config = %path.display(),
                "added a listener on {} for {login}",
                socket.display()
            );
            socket
        }
    };

    let proxy = format!("unix:{}", socket.display());
    let served = std::process::Command::new("tailscale")
        .args(["serve", "--bg", &proxy])
        .status()
        .map_err(|e| format!("running `tailscale serve`: {e}"))?;
    if !served.success() {
        return Err(format!("`tailscale serve --bg {proxy}` failed: {served}").into());
    }
    let url = status
        .name
        .map(|name| format!("https://{name}"))
        .unwrap_or_else(|| "this host's tailnet name".into());
    tracing::info!(
        "serving {url} on the tailnet; restart the server to listen (`systemctl restart \
         boxface`), then, on another device, `boxfacectl init --url {url}`"
    );
    Ok(())
}

/// The socket of the configuration's Tailscale listener, and the login it lets in.
fn tailnet_socket(config: &Config) -> Option<(&Path, &Login)> {
    config
        .listeners
        .iter()
        .find_map(|listener| match (&listener.transport, &listener.identity) {
            (TransportConfig::Unix { path, .. }, IdentityConfig::Tailscale { login, .. }) => {
                Some((path.as_path(), login))
            }
            _ => None,
        })
}

/// `text` with a Tailscale listener for `login` added: its socket beside the host's, in the
/// same group, and its owner the one the other listeners have. Refused where the
/// configuration doesn't say these, and checked by reading it back.
fn with_listener(
    text: &str,
    config: &Config,
    login: &Login,
    tailscaled_uid: u32,
) -> Result<(String, PathBuf), String> {
    let owners: BTreeSet<&str> = config
        .listeners
        .iter()
        .map(|listener| match &listener.identity {
            IdentityConfig::Local { owner } | IdentityConfig::Tailscale { owner, .. } => {
                owner.as_str()
            }
        })
        .collect();
    let [owner] = owners.into_iter().collect::<Vec<_>>()[..] else {
        return Err(
            "the listeners name more than one owner: add the Tailscale listener by \
                    hand, with the owner to let in"
                .into(),
        );
    };
    let Some((dir, group)) =
        config
            .listeners
            .iter()
            .find_map(|listener| match &listener.transport {
                TransportConfig::Unix { path, group, .. } => Some((path.parent()?, group)),
                _ => None,
            })
    else {
        return Err(
            "no Unix socket listener to put the Tailscale one beside: add it by \
                    hand"
                .into(),
        );
    };
    let socket = dir.join("tailscale.sock");
    let block = format!(
        "\n# Added by `boxface tailscale`: requests `tailscale serve` passes on from \
         tailscaled,\n# from this login's devices, are the owner's.\n[[listeners]]\n\
         unix = {{ path = {}, mode = \"0600\", group = {} }}\n\
         identity = {{ tailscale = {{ tailscaled_uid = {tailscaled_uid}, login = {}, owner = {} }} }}\n",
        quoted(&socket.display().to_string()),
        quoted(group),
        quoted(login.as_str()),
        quoted(owner),
    );
    let text = format!("{}\n{block}", text.trim_end());
    let added: Config = text
        .parse()
        .map_err(|e| format!("the listener made the configuration invalid: {e}"))?;
    if tailnet_socket(&added).map(|(path, _)| path) != Some(socket.as_path()) {
        return Err("the listener added wasn't read back".into());
    }
    Ok((text, socket))
}

/// `text` as a TOML basic string.
fn quoted(text: &str) -> String {
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            c if c.is_control() => quoted.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use boxface_core::OwnerId;

    use super::*;

    #[test]
    fn the_listener_goes_beside_the_hosts_socket_for_its_owner() {
        let text = crate::init::file(&OwnerId::try_from("me").unwrap());
        let config: Config = text.parse().unwrap();
        assert!(tailnet_socket(&config).is_none());
        let login = Login::try_from("me@github").unwrap();
        let (text, socket) = with_listener(&text, &config, &login, 0).unwrap();
        assert_eq!(socket, Path::new("/run/boxface/tailscale.sock"));
        let config: Config = text.parse().unwrap();
        let listener = &config.listeners[1];
        assert!(matches!(
            &listener.transport,
            TransportConfig::Unix { mode: 0o600, group, .. } if group == "boxface"
        ));
        assert!(matches!(
            &listener.identity,
            IdentityConfig::Tailscale { tailscaled_uid: 0, login, owner }
                if login.as_str() == "me@github" && owner.as_str() == "me"
        ));
    }

    #[test]
    fn a_login_is_quoted_as_toml() {
        assert_eq!(quoted(r#"a"b\c"#), r#""a\"b\\c""#);
        let text = crate::init::file(&OwnerId::try_from("me").unwrap());
        let config: Config = text.parse().unwrap();
        let odd = Login::try_from(r#"me"x@github"#).unwrap();
        let (text, _) = with_listener(&text, &config, &odd, 0).unwrap();
        let config: Config = text.parse().unwrap();
        assert!(matches!(
            &config.listeners[1].identity,
            IdentityConfig::Tailscale { login, .. } if login.as_str() == r#"me"x@github"#
        ));
    }
}

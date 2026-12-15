//! The ways in the access page names: Tailscale, from this server's configuration and
//! tailscaled's state; and an SSH tunnel to the host's socket.

use std::path::{Path, PathBuf};

use boxface_api::{Access, Caller, Step, Way};
use boxface_core::async_trait;
use boxface_tailscale::{Login, Served, State, Status, Tailscaled, TailscaledError};

use crate::config::{Config, IdentityConfig, TransportConfig};

/// What the page is built from: facts from the configuration, and tailscaled to ask.
pub(crate) struct Ways {
    config: PathBuf,
    tailscaled: Option<Tailscaled>,
    tailnet: Option<TailnetListener>,
    host: Option<HostSocket>,
}

/// The listener `tailscale serve` connects to.
struct TailnetListener {
    socket: PathBuf,
    login: Login,
}

/// The host's own socket, which an SSH tunnel reaches.
struct HostSocket {
    path: PathBuf,
    group: String,
}

impl Ways {
    /// The ways for the server configured by `config`, read from `path`.
    pub(crate) fn new(path: &Path, config: &Config) -> Self {
        let mut tailnet = None;
        let mut host = None;
        for listener in &config.listeners {
            let TransportConfig::Unix { path, group, .. } = &listener.transport else {
                continue;
            };
            match &listener.identity {
                IdentityConfig::Tailscale { login, .. } if tailnet.is_none() => {
                    tailnet = Some(TailnetListener {
                        socket: path.clone(),
                        login: login.clone(),
                    });
                }
                IdentityConfig::Local { .. } if host.is_none() => {
                    host = Some(HostSocket {
                        path: path.clone(),
                        group: group.clone(),
                    });
                }
                _ => {}
            }
        }
        Self {
            config: path.to_owned(),
            tailscaled: config
                .tailscale
                .as_ref()
                .map(|t| Tailscaled::new(&t.socket, t.timeout)),
            tailnet,
            host,
        }
    }
}

#[async_trait]
impl Access for Ways {
    async fn ways(&self, _: &Caller) -> Vec<Way> {
        let mut ways = Vec::new();
        if let Some(tailscaled) = &self.tailscaled {
            let status = tailscaled.status().await;
            let served = match &status {
                Ok(status) if status.state == State::Running => tailscaled.served().await,
                _ => Ok(Vec::new()),
            };
            ways.push(tailscale(
                &self.config,
                self.tailnet.as_ref(),
                status,
                served,
            ));
        }
        if let Some(host) = &self.host {
            ways.push(ssh(host));
        }
        ways
    }
}

fn step(text: impl Into<String>, command: Option<String>) -> Step {
    Step {
        text: text.into(),
        command,
    }
}

/// Tailscale: what stands between this host and being served on the tailnet, or how to use it.
fn tailscale(
    config: &Path,
    listener: Option<&TailnetListener>,
    status: Result<Status, TailscaledError>,
    served: Result<Vec<Served>, TailscaledError>,
) -> Way {
    let set_up = step(
        "On the host, set Boxface up for it: this adds a listener for this host's login, \
         serves it on the tailnet, and restarts the server to listen.",
        Some(format!(
            "sudo boxface tailscale {} && sudo systemctl restart boxface",
            config.display()
        )),
    );
    let way = |state: String, url: Option<String>, steps: Vec<Step>| Way {
        name: "Tailscale".into(),
        state,
        url,
        steps,
    };
    let status = match status {
        Ok(status) => status,
        Err(error) => {
            return way(
                format!("This host isn't on a tailnet: {error}."),
                None,
                vec![
                    step(
                        "Install Tailscale on the host, and sign it in to your tailnet.",
                        Some(
                            "curl -fsSL https://tailscale.com/install.sh | sh && sudo tailscale up"
                                .into(),
                        ),
                    ),
                    set_up,
                ],
            );
        }
    };
    match status.state {
        State::Running => {}
        State::NeedsMachineAuth => {
            return way(
                "This host is signed in, and waits for an admin to approve it in the \
                 Tailscale admin console."
                    .into(),
                None,
                vec![
                    step(
                        "Approve it on the admin console's Machines page: \
                         https://login.tailscale.com/admin/machines",
                        None,
                    ),
                    set_up,
                ],
            );
        }
        state => {
            return way(
                format!("tailscaled is {state}: this host isn't connected to a tailnet."),
                None,
                vec![
                    step(
                        "Sign the host in to your tailnet.",
                        Some("sudo tailscale up".into()),
                    ),
                    set_up,
                ],
            );
        }
    }
    let name = status.name.as_deref().unwrap_or("this host");
    if !status.https {
        return way(
            format!(
                "This host is on your tailnet as {name}, but the tailnet doesn't issue it \
                 HTTPS certificates, which `tailscale serve` needs."
            ),
            None,
            vec![
                step(
                    "Turn on MagicDNS and HTTPS certificates on the admin console's DNS page: \
                     https://login.tailscale.com/admin/dns",
                    None,
                ),
                set_up,
            ],
        );
    }
    let Some(listener) = listener else {
        let signed_in = status
            .login
            .map(|login| format!(", signed in as {login}"))
            .unwrap_or_default();
        return way(
            format!(
                "This host is on your tailnet as {name}{signed_in}. Boxface doesn't listen for \
                 Tailscale yet."
            ),
            None,
            vec![set_up],
        );
    };
    let proxy = format!("unix:{}", listener.socket.display());
    let serve = step(
        "On the host, serve it on the tailnet.",
        Some(format!("sudo tailscale serve --bg {proxy}")),
    );
    let served = match served {
        Ok(served) => served,
        Err(error) => {
            return way(
                format!(
                    "Boxface listens for Tailscale on {}, but what `tailscale serve` sends \
                     there couldn't be read: {error}.",
                    listener.socket.display()
                ),
                None,
                vec![serve],
            );
        }
    };
    let Some(url) = served
        .into_iter()
        .find(|served| served.proxy == proxy)
        .map(|served| served.url)
    else {
        return way(
            format!(
                "Boxface listens for Tailscale on {}, but `tailscale serve` doesn't send \
                 requests to it.",
                listener.socket.display()
            ),
            None,
            vec![serve],
        );
    };
    way(
        format!(
            "Served on your tailnet: only {} gets in, from any of their devices.",
            listener.login
        ),
        Some(url.clone()),
        vec![
            step(
                "On another device on the tailnet, point boxfacectl at it.",
                Some(format!("boxfacectl init --url {url}")),
            ),
            step("Or open this page there, in a browser.", None),
        ],
    )
}

/// An SSH tunnel to the host's socket, from any computer that can SSH to the host.
fn ssh(host: &HostSocket) -> Way {
    let socket = host.path.display();
    Way {
        name: "SSH tunnel".into(),
        state: format!(
            "From any computer that can SSH to this host, as root or a user in the {} group, \
             who may open {socket}.",
            host.group
        ),
        url: None,
        steps: vec![
            step(
                "On that computer, forward a local port to the socket.",
                Some(format!("ssh -N -L 8080:{socket} <user>@<this host>")),
            ),
            step(
                "Then open http://localhost:8080/access there, or point boxfacectl at it.",
                Some("boxfacectl init --url http://localhost:8080".into()),
            ),
        ],
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const CONFIG: &str = "/etc/boxface/boxface.toml";

    fn listener() -> TailnetListener {
        TailnetListener {
            socket: "/run/boxface/tailscale.sock".into(),
            login: Login::try_from("alice@github").unwrap(),
        }
    }

    fn running(https: bool) -> Status {
        Status {
            state: State::Running,
            login: Some(Login::try_from("alice@github").unwrap()),
            name: Some("box.example.ts.net".into()),
            https,
        }
    }

    fn signed_out() -> Status {
        Status {
            state: State::NeedsLogin,
            login: None,
            name: None,
            https: false,
        }
    }

    fn served(proxy: &str) -> Vec<Served> {
        vec![Served {
            url: "https://box.example.ts.net".into(),
            proxy: proxy.into(),
        }]
    }

    fn commands(way: &Way) -> Vec<&str> {
        way.steps
            .iter()
            .filter_map(|step| step.command.as_deref())
            .collect()
    }

    #[test]
    fn without_tailscaled_it_says_to_install_it_then_set_boxface_up() {
        let error = TailscaledError::Unreachable(std::io::ErrorKind::NotFound.into());
        let way = tailscale(Path::new(CONFIG), None, Err(error), Ok(vec![]));
        assert!(way.state.starts_with("This host isn't on a tailnet"));
        assert_eq!(
            commands(&way),
            [
                "curl -fsSL https://tailscale.com/install.sh | sh && sudo tailscale up",
                "sudo boxface tailscale /etc/boxface/boxface.toml && sudo systemctl restart boxface",
            ]
        );
    }

    #[test]
    fn each_thing_left_to_do_is_named_in_turn() {
        let way = tailscale(Path::new(CONFIG), None, Ok(signed_out()), Ok(vec![]));
        assert_eq!(commands(&way)[0], "sudo tailscale up");

        let way = tailscale(Path::new(CONFIG), None, Ok(running(false)), Ok(vec![]));
        assert!(way.state.contains("HTTPS certificates"), "{}", way.state);

        let way = tailscale(Path::new(CONFIG), None, Ok(running(true)), Ok(vec![]));
        assert!(
            way.state.contains("signed in as alice@github"),
            "{}",
            way.state
        );
        assert!(commands(&way)[0].starts_with("sudo boxface tailscale"));

        let elsewhere = served("http://127.0.0.1:3000");
        let way = tailscale(
            Path::new(CONFIG),
            Some(&listener()),
            Ok(running(true)),
            Ok(elsewhere),
        );
        assert_eq!(
            commands(&way),
            ["sudo tailscale serve --bg unix:/run/boxface/tailscale.sock"]
        );
        assert_eq!(way.url, None);
    }

    #[test]
    fn once_served_it_gives_the_url_and_how_to_use_it() {
        let way = tailscale(
            Path::new(CONFIG),
            Some(&listener()),
            Ok(running(true)),
            Ok(served("unix:/run/boxface/tailscale.sock")),
        );
        assert_eq!(way.url.as_deref(), Some("https://box.example.ts.net"));
        assert!(
            way.state.contains("only alice@github gets in"),
            "{}",
            way.state
        );
        assert_eq!(
            commands(&way),
            ["boxfacectl init --url https://box.example.ts.net"]
        );
    }

    #[test]
    fn the_tunnel_goes_to_the_hosts_socket() {
        let way = ssh(&HostSocket {
            path: "/run/boxface/api.sock".into(),
            group: "boxface".into(),
        });
        assert_eq!(
            commands(&way)[0],
            "ssh -N -L 8080:/run/boxface/api.sock <user>@<this host>"
        );
    }
}

//! Tailscale for Boxface: the identity for requests `tailscale serve` passes on, and
//! [`Tailscaled`], which reads tailscaled's state for a page to show.
//!
//! `tailscale serve` proxies requests from the tailnet to a local socket. It removes any
//! `Tailscale-User-*` headers a client sent and, for a request from a device a user owns,
//! sets `Tailscale-User-Login` to that user's login. A request from a tagged device carries no
//! login.
//!
//! [`Tailscale`] goes on the Unix socket `tailscale serve` connects to, as that listener's one
//! identity, and trusts the header only from tailscaled itself: a peer with tailscaled's user
//! id. A request with the login it names is the owner's; any other login, none (a tagged
//! device, or a shared device's user who isn't the owner), or another peer, is `401`.
//!
//! [`Tailscaled`] reads tailscaled's local API: whether this host is on a tailnet, as whom
//! and under what name, and where `tailscale serve` sends requests. It changes nothing.
//!
//! Tailscale is another product, not a standard, so it has a crate of its own.

mod tailscaled;

use async_trait::async_trait;
use boxface_api::{Authority, Caller, Identity, IdentityError, Peer, Via};
use boxface_core::{OwnerId, Principal};
use http::request::Parts;

pub use tailscaled::{Served, State, Status, Tailscaled, TailscaledError};

/// The header `tailscale serve` sets to the login of the user whose device sent the request.
pub const LOGIN_HEADER: &str = "tailscale-user-login";

/// A Tailscale login, such as `alice@example.com` or `alice@github`: compared exactly.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Login(String);

impl Login {
    /// The login as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::str::FromStr for Login {
    type Err = InvalidLogin;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value)
    }
}

impl TryFrom<&str> for Login {
    type Error = InvalidLogin;

    fn try_from(login: &str) -> Result<Self, InvalidLogin> {
        let valid = !login.is_empty()
            && login.len() <= 256
            && !login.chars().any(|c| c.is_whitespace() || c.is_control());
        if valid {
            Ok(Self(login.to_owned()))
        } else {
            Err(InvalidLogin)
        }
    }
}

impl std::fmt::Display for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A login that is empty, longer than 256 bytes, or has spaces or control characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a Tailscale login is 1 to 256 bytes with no spaces or control characters")]
pub struct InvalidLogin;

/// One user over the tailnet: requests `tailscale serve` passes on from tailscaled's user id
/// are `owner`'s if they carry `login`, and no one's otherwise.
#[derive(Clone, Debug)]
pub struct Tailscale {
    tailscaled_uid: u32,
    login: Login,
    owner: OwnerId,
}

impl Tailscale {
    /// Trusts the login header from a Unix socket peer with `tailscaled_uid` (root's, 0, where
    /// tailscaled runs as root), and lets `login` in as `owner`.
    pub fn new(tailscaled_uid: u32, login: Login, owner: OwnerId) -> Self {
        Self {
            tailscaled_uid,
            login,
            owner,
        }
    }
}

#[async_trait]
impl Identity for Tailscale {
    async fn caller(&self, request: &Parts) -> Result<Option<Caller>, IdentityError> {
        match request.extensions.get::<Peer>() {
            Some(Peer::Unix { uid }) if *uid == self.tailscaled_uid => {}
            // Anyone but tailscaled could have set the header.
            _ => return Ok(None),
        }
        let mut logins = request.headers.get_all(LOGIN_HEADER).iter();
        let (Some(login), None) = (logins.next(), logins.next()) else {
            // None, from a tagged device; or several, which `tailscale serve` never sends.
            return Ok(None);
        };
        if login.to_str().ok() != Some(self.login.as_str()) {
            return Ok(None);
        }
        Ok(Some(Caller {
            principal: Principal {
                owner: self.owner.clone(),
            },
            // The one user is the host's admin.
            authority: Authority::Admin,
            via: Via::Network {
                network: "Tailscale".into(),
                login: self.login.to_string(),
            },
        }))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const TAILSCALED: u32 = 0;

    fn tailscale() -> Tailscale {
        Tailscale::new(
            TAILSCALED,
            Login::try_from("alice@example.com").unwrap(),
            OwnerId::try_from("alice").unwrap(),
        )
    }

    fn request(peer: Peer, logins: &[&str]) -> Parts {
        let mut request = http::Request::new(());
        request.extensions_mut().insert(peer);
        for login in logins {
            request
                .headers_mut()
                .append(LOGIN_HEADER, login.parse().unwrap());
        }
        request.into_parts().0
    }

    async fn judge(peer: Peer, logins: &[&str]) -> Option<Caller> {
        tailscale().caller(&request(peer, logins)).await.unwrap()
    }

    #[tokio::test]
    async fn the_named_login_from_tailscaled_is_the_owner() {
        let Some(caller) = judge(Peer::Unix { uid: TAILSCALED }, &["alice@example.com"]).await
        else {
            panic!("expected the owner");
        };
        assert_eq!(caller.principal.owner.as_str(), "alice");
    }

    #[tokio::test]
    async fn no_other_login_from_tailscaled_gets_in() {
        let tailscaled = Peer::Unix { uid: TAILSCALED };
        assert_eq!(judge(tailscaled, &["bob@example.com"]).await, None);
        assert_eq!(judge(tailscaled, &["Alice@example.com"]).await, None);
        // A tagged device carries no login.
        assert_eq!(judge(tailscaled, &[]).await, None);
        assert_eq!(
            judge(tailscaled, &["alice@example.com", "alice@example.com"]).await,
            None
        );
    }

    #[tokio::test]
    async fn the_header_from_any_other_peer_isnt_tailscales() {
        // A local process, or a client over TCP, forging the header.
        assert_eq!(
            judge(Peer::Unix { uid: 1000 }, &["alice@example.com"]).await,
            None
        );
        let tcp = Peer::Tcp {
            address: "127.0.0.1:50000".parse().unwrap(),
        };
        assert_eq!(judge(tcp, &["alice@example.com"]).await, None);
    }

    #[test]
    fn logins_are_checked() {
        assert!(Login::try_from("alice@github").is_ok());
        assert!(Login::try_from("").is_err());
        assert!(Login::try_from("alice example").is_err());
        assert!(Login::try_from("alice\n").is_err());
        assert!(Login::try_from("a".repeat(257).as_str()).is_err());
    }
}

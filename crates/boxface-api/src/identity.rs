//! Who sent a request.

use std::net::SocketAddr;

use async_trait::async_trait;
use boxface_catalog::Admin;
use boxface_core::Principal;
use http::request::Parts;

/// How a request reached the server, put in its extensions by the listener before any identity
/// sees it. A client can't set it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Peer {
    /// Over a Unix socket, from a process of this user id.
    Unix {
        /// The calling process's user id, from the socket's credentials.
        uid: u32,
    },
    /// Over TCP, with or without TLS, from this address.
    Tcp {
        /// The caller's address.
        address: SocketAddr,
    },
}

/// Who called, as an [`Identity`] found it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Caller {
    /// Who core sees.
    pub principal: Principal,
    /// What they may change beyond their own resources.
    pub authority: Authority,
    /// How they came, as the identity that recognised them says.
    pub via: Via,
}

impl Caller {
    /// The caller as an [`Admin`], if their authority is [`Authority::Admin`].
    pub fn admin(&self) -> Option<Admin> {
        match self.authority {
            Authority::Admin => Some(Admin::new(self.principal.clone())),
            Authority::Owner => None,
        }
    }
}

/// How a caller came, as the identity that recognised them says: for a page to tell them,
/// never to decide what they may do.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Via {
    /// From this host: a process here, or a tunnel to it, such as SSH's.
    Host,
    /// Over a network that vouched for the user, such as a tailnet.
    Network {
        /// The network, such as `Tailscale`.
        network: String,
        /// The login it vouched for.
        login: String,
    },
}

/// What a caller may change beyond their own environments and templates. An identity says it:
/// `Local` and `Tailscale` have one user, who is the host's admin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Authority {
    /// Nothing more: their own resources only.
    Owner,
    /// The host too: its images and aliases.
    Admin,
}

/// Says who sent a request. Boxface signs no one in: an identity checks what the request
/// carries, or how it came ([`Peer`]), and nothing else.
///
/// Each listener has one identity (`Listener::new`), so an identity judges only the requests
/// of its own listener: one that trusts a proxy's headers goes on the socket the proxy connects
/// to, and nowhere else.
#[async_trait]
pub trait Identity: Send + Sync {
    /// Who sent `request`, or `None` if this identity doesn't recognise it, which is `401`.
    async fn caller(&self, request: &Parts) -> Result<Option<Caller>, IdentityError>;
}

/// An identity that couldn't answer, as opposed to one that didn't recognise the request.
#[derive(Debug, thiserror::Error)]
#[error("finding who called: {message}")]
pub struct IdentityError {
    message: String,
}

impl IdentityError {
    /// An error saying what failed.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

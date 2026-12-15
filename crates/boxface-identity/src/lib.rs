//! Identities for Boxface's API, built on standards. Each implements
//! [`boxface_api::Identity`], and each listener has one.
//!
//! - [`Local`]: no users. Every caller on the host is the one principal.
//!
//! `Oidc`, which verifies an auth server's tokens, comes with many users. An identity for
//! another product, such as Tailscale's, lives in a crate of its own.

use async_trait::async_trait;
use boxface_api::{Authority, Caller, Identity, IdentityError, Peer, Via};
use boxface_core::{OwnerId, Principal};
use http::request::Parts;

/// No users: every request from the host is `owner`'s. A request over a Unix socket, or over
/// TCP from a loopback address, is recognised; any other isn't, so a listener on another
/// address answers `401` even if the server is started with one.
///
/// Who may open a Unix socket is the socket's permissions, which the app sets. A proxy on the
/// host, such as `tailscale serve`, connects as a local caller too, so its socket has an
/// identity of its own, not `Local`.
#[derive(Clone, Debug)]
pub struct Local {
    owner: OwnerId,
}

impl Local {
    /// Every local caller is `owner`.
    pub fn new(owner: OwnerId) -> Self {
        Self { owner }
    }
}

#[async_trait]
impl Identity for Local {
    async fn caller(&self, request: &Parts) -> Result<Option<Caller>, IdentityError> {
        let local = match request.extensions.get::<Peer>() {
            Some(Peer::Unix { .. }) => true,
            Some(Peer::Tcp { address }) => address.ip().to_canonical().is_loopback(),
            _ => false,
        };
        Ok(local.then(|| Caller {
            principal: Principal {
                owner: self.owner.clone(),
            },
            // The one user is the host's admin.
            authority: Authority::Admin,
            via: Via::Host,
        }))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn request(peer: Option<Peer>) -> Parts {
        let mut request = http::Request::new(());
        if let Some(peer) = peer {
            request.extensions_mut().insert(peer);
        }
        request.into_parts().0
    }

    async fn recognised(peer: Option<Peer>) -> bool {
        Local::new(OwnerId::try_from("me").unwrap())
            .caller(&request(peer))
            .await
            .unwrap()
            .is_some()
    }

    #[tokio::test]
    async fn only_callers_on_the_host_are_recognised() {
        let tcp = |address: &str| Peer::Tcp {
            address: address.parse().unwrap(),
        };
        assert!(recognised(Some(Peer::Unix { uid: 1000 })).await);
        assert!(recognised(Some(tcp("127.0.0.1:50000"))).await);
        assert!(recognised(Some(tcp("[::1]:50000"))).await);
        assert!(recognised(Some(tcp("[::ffff:127.0.0.1]:50000"))).await);
        assert!(!recognised(Some(tcp("192.168.1.20:50000"))).await);
        assert!(!recognised(Some(tcp("[2001:db8::1]:50000"))).await);
        // No peer: not from a listener this crate knows.
        assert!(!recognised(None).await);
    }
}

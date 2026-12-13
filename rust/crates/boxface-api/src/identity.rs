//! Who sent a request.

use std::net::SocketAddr;

use async_trait::async_trait;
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
}

/// Says who sent a request. Boxface signs no one in: an identity checks what the request
/// carries, or how it came ([`Peer`]), and nothing else.
#[async_trait]
pub trait Identity: Send + Sync {
    /// Who sent `request`, or `None` if this identity doesn't recognise it.
    async fn caller(&self, request: &Parts) -> Result<Option<Caller>, IdentityError>;

    /// This identity, then `other` for a request this one doesn't recognise.
    fn or<B: Identity>(self, other: B) -> Or<Self, B>
    where
        Self: Sized,
    {
        Or {
            first: self,
            second: other,
        }
    }
}

/// Two identities, tried in order: from [`Identity::or`].
#[derive(Clone, Debug)]
pub struct Or<A, B> {
    first: A,
    second: B,
}

#[async_trait]
impl<A: Identity, B: Identity> Identity for Or<A, B> {
    async fn caller(&self, request: &Parts) -> Result<Option<Caller>, IdentityError> {
        match self.first.caller(request).await? {
            Some(caller) => Ok(Some(caller)),
            None => self.second.caller(request).await,
        }
    }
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

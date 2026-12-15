//! Boxface's HTTP API.
//!
//! The routes are routers an app composes: `environments` over a
//! [`Boxface`](boxface_core::Boxface) and a [`Catalog`](boxface_catalog::Catalog), `guests`
//! over a `Guests` that reaches each environment's guest agent, `catalog`, `secrets` over
//! [`Secrets`](boxface_secrets::Secrets), and `host`; and two pages for a browser,
//! `secrets_page` and `access_page`, the second over an `Access` that names the ways in. An app nests the ones it has, next to its
//! own, and serves them with `serve` on `Listener`s: Unix sockets and TCP, with TLS from
//! certificate files. Each listener has one [`Identity`], which every route but `GET /health`
//! asks who called; a request it doesn't recognise is `401`. Before that, each refuses (`403`) a
//! request a browser says another site's page sent, a WebSocket handshake included, since
//! the identities trust how a request came, not which page sent it.
//!
//! Without the `server` feature, this crate is the types on the wire ([`wire`]) and
//! [`Identity`], for a client or an identity that doesn't need the server.

mod identity;
pub mod wire;

#[cfg(feature = "server")]
mod server;

pub use identity::{Authority, Caller, Identity, IdentityError, Peer, Via};
#[cfg(feature = "server")]
pub use server::{
    Access, GuestConnection, GuestError, GuestStream, Guests, Listener, ListenerIdentity,
    ServeError, Step, Tls, TlsError, Transport, Way, access_page, catalog, environments, guests,
    host, secrets, secrets_page, serve,
};

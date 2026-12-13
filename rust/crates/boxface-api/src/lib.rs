//! Boxface's HTTP API.
//!
//! The routes are routers an app composes: [`Api::environments`] over a
//! [`Boxface`](boxface_core::Boxface), and [`Api::host`]. An app nests the ones it has, next
//! to its own, and serves them with [`serve`], on Unix sockets and TCP, with TLS from
//! certificate files. Every route but `GET /health` asks the [`Identity`] the app gives
//! [`Api::new`] who called; a request it doesn't recognise is `401`.
//!
//! Without the `server` feature, this crate is the types on the wire ([`wire`]) and
//! [`Identity`], for a client or an identity that doesn't need the server.

mod identity;
pub mod wire;

#[cfg(feature = "server")]
mod server;

pub use identity::{Caller, Identity, IdentityError, Or, Peer};
#[cfg(feature = "server")]
pub use server::{Api, Listener, ServeError, Tls, TlsError, serve};

//! The protocol between Boxface's host and the guest agent in each VM: gRPC services over
//! vsock, defined in protobuf. The guest agent (`boxface-guest`) serves them, and the host's
//! client (`boxface-client`) calls them.
//!
//! [The guest protocol](https://github.com/onatm/boxface/blob/main/rust/docs/guest-protocol.md)
//! says what each call means; [`v1`] is the code generated from its `.proto` file.
//!
//! | Item | What it is |
//! | --- | --- |
//! | [`v1`] | The messages, the clients (`v1::agent_client::AgentClient`, …) and the servers (`v1::agent_server::AgentServer`, …) |
//! | [`GuestPath`], [`Argv`], [`Variable`], [`Port`], [`ProcessName`], [`TerminalName`], [`Scrollback`], [`CommandName`], [`Delivery`] | Values checked as they come off the wire, so the guest agent never acts on an invalid one |
//! | [`REVISION`], [`MAX_CHUNK`], [`MAX_MESSAGE`], [`MAX_SCROLLBACK`] | The protocol's revision and size limits |
//!
//! A checked value converts from what a message carries, and an invalid one becomes an
//! `INVALID_ARGUMENT` status:
//!
//! ```
//! use boxface_proto::{Argv, GuestPath, v1};
//!
//! fn check(start: v1::ExecStart) -> Result<(Argv, GuestPath), tonic::Status> {
//!     Ok((Argv::try_from(start.argv)?, GuestPath::try_from(start.stdout)?))
//! }
//! ```

mod value;

pub use value::{
    Argv, CommandName, Delivery, GuestPath, InvalidValue, Port, ProcessName, Scrollback,
    TerminalName, Variable,
};

/// The generated code for `boxface.guest.v1`.
#[allow(
    missing_docs,
    missing_debug_implementations,
    clippy::all,
    clippy::pedantic
)]
pub mod v1 {
    tonic::include_proto!("boxface.guest.v1");

    impl std::fmt::Debug for Variable {
        // A variable's value may be a secret: it never reaches a log.
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}=…", self.name)
        }
    }
}

/// The protocol revision within v1 that this crate speaks. Each additive change raises it.
pub const REVISION: u32 = 3;

/// The most bytes a chunk of file contents, output or a port stream may hold.
pub const MAX_CHUNK: usize = 256 * 1024;

/// The most bytes any message may take, encoded.
pub const MAX_MESSAGE: usize = 1024 * 1024;

/// The most bytes of output a terminal may keep for the clients that attach to it.
pub const MAX_SCROLLBACK: usize = 4 * 1024 * 1024;

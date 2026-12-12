//! The protocol between Boxface's host and the guest agent in each VM: how a connection
//! starts, how messages are framed, and what each request and reply carries.
//!
//! [The specification](https://github.com/onatm/boxface/blob/main/rust/docs/guest-protocol.md)
//! is the contract. This crate will hold its types, shared by the guest agent
//! (`boxface-guest`) and the host's client (`boxface-client`), so the two can't disagree
//! about a message.

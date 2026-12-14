//! Each owner's secrets for Boxface environments: values such as a token, encrypted before
//! they are stored, each the environment variable a program reads it as.
//!
//! - **A secret** is its owner's [`Variable`], such as `GH_TOKEN`: one value per variable.
//!   Its value ([`SecretValue`]) is written and replaced, never read back through
//!   [`Secrets`]: it is sealed by a [`Keeper`], bound to its owner and variable, and only the
//!   sealed bytes are stored. Variables a program's environment depends on, such as `PATH`
//!   or `LD_PRELOAD`, are never secrets.
//! - **Its [`Scope`]** says who gets it: every program, or only the [`Commands`] named, such
//!   as `gh`, by their programs' file names.
//! - **[`KeyFile`]** is the keeper with a 32-byte key in a file only its owner may read; a
//!   keeper backed by a key management service implements [`Keeper`] the same way.
//!
//! [`Secrets`] keeps them in a [`SecretStore`], which `boxface-store` implements on the same
//! database as the lifecycle. [`Secrets::opened`] opens an owner's secrets for whoever gives
//! them to the owner's programs, and [`Secrets::changes`] says when to open them again.

mod keeper;
mod secrets;
mod store;
mod value;

pub use keeper::{KEY_BYTES, Keeper, KeeperError, KeyFile, KeyFileError, Sealed};
pub use secrets::{Given, Opened, Saved, Secrets, SecretsError};
pub use store::{SealedSecret, Secret, SecretStore, Stored};
pub use value::{
    CommandName, Commands, MOST_VALUE_BYTES, RESERVED_VARIABLES, Scope, SecretValue, Variable,
};

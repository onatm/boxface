//! Each owner's secrets for Boxface environments: values such as a token, encrypted before
//! they are stored, and the variables each is given as.
//!
//! - **A secret** is its owner's, by [`SecretName`]. Its value ([`SecretValue`]) is written
//!   and replaced, never read back through [`Secrets`]: it is sealed by a [`Keeper`], bound
//!   to its owner and name, and only the sealed bytes are stored.
//! - **Bindings** say what a secret is given to: a command, such as `gh`, or every program in
//!   a `session`, as a [`Variable`], such as `GH_TOKEN`. Each owner's consumer and variable is
//!   bound by one secret at most, and variables a program's environment depends on, such as
//!   `PATH` or `LD_PRELOAD`, are never bound.
//! - **[`KeyFile`]** is the keeper with a 32-byte key in a file only its owner may read; a
//!   keeper backed by a key management service implements [`Keeper`] the same way.
//!
//! [`Secrets`] keeps them in a [`SecretStore`], which `boxface-store` implements on the same
//! database as the lifecycle. Giving secrets to an environment's programs comes later.

mod keeper;
mod secrets;
mod store;
mod value;

pub use keeper::{KEY_BYTES, Keeper, KeeperError, KeyFile, KeyFileError, Sealed};
pub use secrets::{Saved, Secrets, SecretsError};
pub use store::{Bound, Secret, SecretStore, Stored, Taken};
pub use value::{
    Binding, Bindings, CommandName, Consumer, MOST_VALUE_BYTES, RESERVED_VARIABLES, SecretName,
    SecretValue, Variable,
};

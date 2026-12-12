//! Boxface's store backends, for `boxface-core`'s store traits. Each is a feature:
//!
//! - `sqlite`: [`SqliteStore`], one file and one connection, for Boxface on its own.
//!
//! A backend passes `boxface-testing`'s `StoreChecks`, the same checks every backend runs.

#[cfg(feature = "sqlite")]
mod sqlite;

#[cfg(feature = "sqlite")]
pub use sqlite::SqliteStore;

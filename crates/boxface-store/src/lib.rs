//! Boxface's store backends, for `boxface-core`'s `LifecycleStore`, `boxface-catalog`'s
//! `CatalogStore` and `boxface-secrets`' `SecretStore`, on one database. Each is a feature:
//!
//! - `sqlite`: [`SqliteStore`], one file and one connection, for Boxface on its own.
//!
//! A backend passes `boxface-testing`'s `StoreChecks`, `CatalogChecks` and `SecretChecks`, the same checks every
//! backend runs.

#[cfg(feature = "sqlite")]
mod sqlite;

#[cfg(feature = "sqlite")]
pub use sqlite::SqliteStore;

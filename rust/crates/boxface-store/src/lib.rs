//! Boxface's store backends, for `boxface-core`'s `LifecycleStore` and `boxface-catalog`'s
//! `CatalogStore`, on one database. Each is a feature:
//!
//! - `sqlite`: [`SqliteStore`], one file and one connection, for Boxface on its own.
//!
//! A backend passes `boxface-testing`'s `StoreChecks` and `CatalogChecks`, the same checks every
//! backend runs.

#[cfg(feature = "sqlite")]
mod sqlite;

#[cfg(feature = "sqlite")]
pub use sqlite::SqliteStore;

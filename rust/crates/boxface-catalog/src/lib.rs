//! What Boxface environments are made from: the host's images and their aliases, and each
//! owner's templates.
//!
//! Core takes ids as given; the catalog is what an app asks before [`Boxface::create`]
//! (`boxface_core::Boxface::create`), to turn a request's choices into them:
//!
//! - **Images** are the host's, changed by an [`Admin`], each named by its digest: one is
//!   imported from a directory staged in the worker's imports directory, and importing the same
//!   files again is the same image. One that an alias points to, or that an environment not
//!   deleted uses, is kept.
//! - **Aliases**, such as `main`, name an image and can be moved to another without changing
//!   the environments made through them.
//! - **Templates** are each owner's, by name. [`Catalog::resolve`] takes each field from the
//!   request, then from the template it names, then from the owner's `default`: nothing is
//!   filled in that the owner didn't save, and a field still missing is an error naming every
//!   one.
//!
//! The catalog keeps them in a [`CatalogStore`], which `boxface-store` implements on the same
//! database as the lifecycle, and moves images through an [`ImageWorker`], since the worker
//! owns the images directory.
//!
//! [`Boxface::create`]: boxface_core::Boxface::create

mod catalog;
mod name;
mod store;
mod worker;

pub use catalog::{Admin, Catalog, CatalogError, Choice, Field};
pub use name::{ImageAlias, ImageRef, ImportSource, TemplateName};
pub use store::{Added, CatalogStore, Image, NamedTemplate, Pointed, Removal, Template};
pub use worker::{ImageWorker, StagedImage};

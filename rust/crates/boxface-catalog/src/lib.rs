//! What Boxface environments are made from: the host's images and their aliases, and each
//! owner's profiles and templates.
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
//! - **Profiles** are each owner's, by name: a spec of packages or a Home Manager module, plus
//!   dotfiles, saved as numbered revisions. Each revision builds a profile drive whose id is
//!   the hash of what it is built from, so revisions that would build the same drive share it.
//!   The [`Builder`] builds drives one at a time and prunes the ones nothing keeps.
//! - **Templates** are each owner's, by name. [`Catalog::resolve`] takes each field from the
//!   request, then from the template it names, then from the owner's `default`: nothing is
//!   filled in that the owner didn't save, and a field still missing is an error naming every
//!   one.
//!
//! The catalog keeps them in a [`CatalogStore`], which `boxface-store` implements on the same
//! database as the lifecycle, and moves images and builds drives through a [`CatalogWorker`],
//! since the worker owns images, drives and build caches.
//!
//! [`Boxface::create`]: boxface_core::Boxface::create

mod build;
mod builder;
mod catalog;
mod name;
mod profile;
mod store;
mod worker;

pub use build::{BuildFailure, BuildLimits, BuildReport, BuildSpec, BuildState, Storage};
pub use builder::{BuildStep, Builder};
pub use catalog::{Admin, Catalog, CatalogError, Choice, DefaultTemplate, Field};
pub use name::{ImageAlias, ImageRef, ImportSource, ProfileName, TemplateName};
pub use profile::{
    BuildInputs, Dotfiles, Flake, FlakeLock, GitRef, Home, Module, NixAttribute, Packages,
    ProfileSpec, REQUIRED_PACKAGES, Repository, Unfree,
};
pub use store::{
    Added, CatalogStore, Drive, DriveState, Image, NamedTemplate, PendingBuild, Pointed, Profile,
    ProfileChoice, ProfileRemoval, Removal, Revision, RevisionNumber, Saved, Template,
};
pub use worker::{CatalogWorker, StagedImage};

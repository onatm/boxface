//! `CatalogStore`: where the catalog keeps images, aliases and templates, beside the lifecycle's
//! records, so that removing an image can check the environments that use it.

use async_trait::async_trait;
use boxface_core::{
    DiskGib, EnvironmentName, ImageId, MemoryMib, OwnerId, StoreError, Timestamp, Vcpus,
};
use serde::{Deserialize, Serialize};

use crate::{ImageAlias, ImageDigest, ImageRef, TemplateName};

/// An image the host has: a kernel and a root filesystem in the worker's images directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// Its id, which environments record.
    pub id: ImageId,
    /// What it holds.
    pub digest: ImageDigest,
    /// When it was imported.
    pub created_at: Timestamp,
    /// The aliases that point to it, in order.
    pub aliases: Vec<ImageAlias>,
}

/// What adding an image did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Added {
    /// It is new.
    New(Image),
    /// The host has an image with that digest already: this one.
    Existing(Image),
}

/// What removing an image did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    /// It is removed, now or before.
    Removed,
    /// The host never had it.
    NotFound,
    /// It is kept: these point to it or use it.
    InUse {
        /// The aliases that point to it.
        aliases: Vec<ImageAlias>,
        /// The environments, not deleted, made from it.
        environments: Vec<EnvironmentName>,
    },
}

/// What pointing an alias did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointed {
    /// The alias points to the image.
    Pointed,
    /// The host has no such image, or it was removed: the alias is as it was.
    NoSuchImage,
}

/// What a template fills in for a create, field by field: anything it leaves out comes from
/// elsewhere ([`Template::or`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    /// The image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageRef>,
    /// The vCPUs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcpus: Option<Vcpus>,
    /// The memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mib: Option<MemoryMib>,
    /// The data disk's size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_gib: Option<DiskGib>,
}

impl Template {
    /// Each field from `self`, or from `other` where `self` leaves it out.
    pub fn or(self, other: Template) -> Template {
        Template {
            image: self.image.or(other.image),
            vcpus: self.vcpus.or(other.vcpus),
            memory_mib: self.memory_mib.or(other.memory_mib),
            disk_gib: self.disk_gib.or(other.disk_gib),
        }
    }
}

/// A template and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedTemplate {
    /// Its name.
    pub name: TemplateName,
    /// What it fills in.
    pub template: Template,
}

/// Where the catalog keeps what it has. Each method is one transaction. Images and aliases are
/// the host's; templates are their owner's, and no owner sees another's.
///
/// `boxface-store` implements it on the same database as the lifecycle, and
/// `boxface_testing::CatalogChecks` checks a backend.
#[async_trait]
pub trait CatalogStore: Send + Sync {
    /// The images not removed, oldest first.
    async fn images(&self) -> Result<Vec<Image>, StoreError>;

    /// The image with this id, if it isn't removed.
    async fn image(&self, id: ImageId) -> Result<Option<Image>, StoreError>;

    /// Adds an image with `id` and `digest`, unless an image not removed has that digest.
    async fn add_image(
        &self,
        id: ImageId,
        digest: &ImageDigest,
        at: Timestamp,
    ) -> Result<Added, StoreError>;

    /// Removes an image, unless an alias points to it or an environment that isn't deleted uses
    /// it. Removing one removed before is [`Removal::Removed`] again.
    async fn remove_image(&self, id: ImageId, at: Timestamp) -> Result<Removal, StoreError>;

    /// Points `alias` to the image, made or moved.
    async fn point_alias(
        &self,
        alias: &ImageAlias,
        image: ImageId,
        at: Timestamp,
    ) -> Result<Pointed, StoreError>;

    /// Removes `alias`, and says which image it pointed to, if it was there.
    async fn remove_alias(&self, alias: &ImageAlias) -> Result<Option<ImageId>, StoreError>;

    /// The image `alias` points to, if it is there.
    async fn alias(&self, alias: &ImageAlias) -> Result<Option<ImageId>, StoreError>;

    /// The owner's templates, by name.
    async fn templates(&self, owner: &OwnerId) -> Result<Vec<NamedTemplate>, StoreError>;

    /// The owner's template of this name, if it is saved.
    async fn template(
        &self,
        owner: &OwnerId,
        name: &TemplateName,
    ) -> Result<Option<Template>, StoreError>;

    /// Saves the owner's template of this name, made or replaced.
    async fn save_template(
        &self,
        owner: &OwnerId,
        template: &NamedTemplate,
        at: Timestamp,
    ) -> Result<(), StoreError>;

    /// Removes the owner's template of this name, and returns it, if it was there.
    async fn remove_template(
        &self,
        owner: &OwnerId,
        name: &TemplateName,
    ) -> Result<Option<Template>, StoreError>;
}

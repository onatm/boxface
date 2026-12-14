//! `CatalogStore`: where the catalog keeps images, aliases, profiles and templates, beside the
//! lifecycle's records, so that removing an image, or pruning a drive, can check the
//! environments that use it.

use std::collections::BTreeSet;
use std::num::NonZeroU32;

use async_trait::async_trait;
use boxface_core::{
    DiskGib, EnvironmentName, ImageId, MemoryMib, OwnerId, ProfileDriveId, StoreError, Timestamp,
    Vcpus,
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    BuildFailure, BuildInputs, BuildReport, ImageAlias, ImageRef, ProfileName, ProfileSpec,
    TemplateName,
};

/// An image the host has: a kernel and a root filesystem in the worker's images directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// Its id, which is its digest, and which environments record.
    pub id: ImageId,
    /// When it was imported.
    pub created_at: Timestamp,
    /// The aliases that point to it, in order.
    pub aliases: Vec<ImageAlias>,
}

/// What adding an image did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Added {
    /// It is new, or back after it was removed.
    New(Image),
    /// The host has it already.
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
    /// The profile, or none: `null` says none, which a template it is layered over can't fill
    /// in.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "given"
    )]
    pub profile: Option<ProfileChoice>,
}

/// A field that is there, even as `null`: `Some`, so `null` and leaving the field out differ.
fn given<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// The profile an environment is made with, or none. As JSON, a profile's name, or `null`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "Option<ProfileName>", into = "Option<ProfileName>")]
pub enum ProfileChoice {
    /// The latest revision of this profile whose drive is ready, when the environment is made.
    Named(ProfileName),
    /// No profile drive.
    Without,
}

impl From<Option<ProfileName>> for ProfileChoice {
    fn from(name: Option<ProfileName>) -> Self {
        name.map_or(Self::Without, Self::Named)
    }
}

impl From<ProfileChoice> for Option<ProfileName> {
    fn from(choice: ProfileChoice) -> Self {
        match choice {
            ProfileChoice::Named(name) => Some(name),
            ProfileChoice::Without => None,
        }
    }
}

impl Template {
    /// Each field from `self`, or from `other` where `self` leaves it out.
    pub fn or(self, other: Template) -> Template {
        Template {
            image: self.image.or(other.image),
            vcpus: self.vcpus.or(other.vcpus),
            memory_mib: self.memory_mib.or(other.memory_mib),
            disk_gib: self.disk_gib.or(other.disk_gib),
            profile: self.profile.or(other.profile),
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

/// A profile: its name and its latest revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// Its name.
    pub name: ProfileName,
    /// When it was made.
    pub created_at: Timestamp,
    /// Its latest revision.
    pub latest: Revision,
}

/// A spec a profile was saved with: revisions are numbered from 1 and never change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    /// Its number.
    pub number: RevisionNumber,
    /// What it asks for.
    pub spec: ProfileSpec,
    /// The drive it builds, which other revisions may share.
    pub drive: Drive,
    /// When it was saved.
    pub created_at: Timestamp,
}

/// A revision's number among its profile's, from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RevisionNumber(NonZeroU32);

impl RevisionNumber {
    /// The number `n`.
    pub fn new(n: NonZeroU32) -> Self {
        Self(n)
    }

    /// The number.
    pub fn get(self) -> u32 {
        self.0.get()
    }
}

/// A profile drive, as the catalog records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    /// Its id, the hash of what it is built from.
    pub id: ProfileDriveId,
    /// Where its build is.
    pub state: DriveState,
    /// When its state last changed, or a revision was saved with it.
    pub updated_at: Timestamp,
}

/// Where a drive's build is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriveState {
    /// Waiting for the builder.
    Pending,
    /// Waiting for the builder, which the worker refused to start the build for: why, such
    /// as too little free space. The builder tries again at each step, and records the
    /// reason again only when it changes.
    Waiting(String),
    /// Being built.
    Building,
    /// Built, on the worker.
    Ready(BuildReport),
    /// The build failed. Saving a revision with the drive again builds it again.
    Failed(BuildFailure),
    /// Built, then removed from the worker as nothing kept it. Saving a revision with the drive
    /// again builds it again.
    Pruned,
}

/// A drive the builder should build next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingBuild {
    /// The drive.
    pub drive: ProfileDriveId,
    /// What it is built from.
    pub inputs: BuildInputs,
    /// Why the worker refused to start its build last time, if it did.
    pub refused: Option<String>,
}

/// What saving a profile did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saved {
    /// A new revision, and the profile too if it is new.
    New(Profile),
    /// The latest revision builds the same drive already: no new revision. A drive that failed
    /// or was pruned is built again.
    Unchanged(Profile),
}

/// What removing a profile did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileRemoval {
    /// It is removed, with its revisions. Drives environments use stay until nothing does.
    Removed,
    /// The owner has no such profile.
    NotFound,
    /// It is kept: these templates name it.
    InUse {
        /// The templates.
        templates: Vec<TemplateName>,
    },
}

/// Where the catalog keeps what it has. Each method is one transaction. Images and aliases are
/// the host's; profiles and templates are their owner's, and no owner sees another's. Drives
/// are shared by the revisions that build them.
///
/// `boxface-store` implements it on the same database as the lifecycle, and
/// `boxface_testing::CatalogChecks` checks a backend.
#[async_trait]
pub trait CatalogStore: Send + Sync {
    /// The images not removed, oldest first.
    async fn images(&self) -> Result<Vec<Image>, StoreError>;

    /// The image with this id, if it isn't removed.
    async fn image(&self, id: &ImageId) -> Result<Option<Image>, StoreError>;

    /// Adds an image, unless the host has it. One removed before comes back, imported `at`.
    async fn add_image(&self, id: &ImageId, at: Timestamp) -> Result<Added, StoreError>;

    /// Removes an image, unless an alias points to it or an environment that isn't deleted uses
    /// it. Removing one removed before is [`Removal::Removed`] again.
    async fn remove_image(&self, id: &ImageId, at: Timestamp) -> Result<Removal, StoreError>;

    /// Points `alias` to the image, made or moved.
    async fn point_alias(
        &self,
        alias: &ImageAlias,
        image: &ImageId,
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

    /// The owner's profiles, by name.
    async fn profiles(&self, owner: &OwnerId) -> Result<Vec<Profile>, StoreError>;

    /// The owner's profile of this name, if there is one.
    async fn profile(
        &self,
        owner: &OwnerId,
        name: &ProfileName,
    ) -> Result<Option<Profile>, StoreError>;

    /// The revisions of the owner's profile of this name, newest first, if there is one.
    async fn revisions(
        &self,
        owner: &OwnerId,
        name: &ProfileName,
    ) -> Result<Option<Vec<Revision>>, StoreError>;

    /// Saves a revision of the owner's profile, made if it is new, that builds `inputs`'s
    /// drive, recorded as [`DriveState::Pending`] if it is new, failed, or pruned. If the latest
    /// revision builds that drive already, no revision is added ([`Saved::Unchanged`]).
    async fn save_profile(
        &self,
        owner: &OwnerId,
        name: &ProfileName,
        spec: &ProfileSpec,
        inputs: &BuildInputs,
        at: Timestamp,
    ) -> Result<Saved, StoreError>;

    /// Removes the owner's profile and its revisions, unless a template names it.
    async fn remove_profile(
        &self,
        owner: &OwnerId,
        name: &ProfileName,
    ) -> Result<ProfileRemoval, StoreError>;

    /// The drives being built.
    async fn building(&self) -> Result<Vec<ProfileDriveId>, StoreError>;

    /// The pending drive a revision has waited for longest, if any.
    async fn next_pending(&self) -> Result<Option<PendingBuild>, StoreError>;

    /// Records where a drive's build is.
    async fn set_drive_state(
        &self,
        drive: &ProfileDriveId,
        state: &DriveState,
        at: Timestamp,
    ) -> Result<(), StoreError>;

    /// The drives to keep on the worker: each profile's latest ready drive, the drives of
    /// environments that aren't deleted, pending and building ones, and any changed after
    /// `since`.
    async fn kept_drives(&self, since: Timestamp) -> Result<BTreeSet<ProfileDriveId>, StoreError>;

    /// Records that the worker removed a drive: [`DriveState::Pruned`] if a revision builds it,
    /// and forgotten if none does.
    async fn drive_pruned(&self, drive: &ProfileDriveId, at: Timestamp) -> Result<(), StoreError>;
}

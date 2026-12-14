//! `Catalog`: images, aliases, profiles and templates, over a store and the worker, and what
//! turns a create's choices into the parameters core takes.

use std::fmt;
use std::sync::Arc;

use boxface_core::{
    CreateParams, EnvironmentName, ImageId, Principal, ProfileDriveId, Resources, StoreError,
    Timestamp, WorkerError,
};

use crate::{
    Added, BuildInputs, BuildLimits, Builder, CatalogStore, CatalogWorker, DriveState, FlakeLock,
    Image, ImageAlias, ImageRef, ImportSource, NamedTemplate, Pointed, Profile, ProfileChoice,
    ProfileName, ProfileRemoval, ProfileSpec, Removal, Revision, Saved, StagedImage, Storage,
    Template, TemplateName,
};

/// What environments are made from: the host's images and their aliases, and each owner's
/// profiles and templates.
///
/// ```no_run
/// # use boxface_catalog::{Catalog, CatalogStore, CatalogWorker, Choice, FlakeLock, Template};
/// # async fn create(
/// #     store: impl CatalogStore + 'static,
/// #     worker: impl CatalogWorker + 'static,
/// #     lock: FlakeLock,
/// #     boxface: boxface_core::Boxface,
/// #     principal: boxface_core::Principal,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// let catalog = Catalog::new(store, worker, lock);
/// let choice = Choice {
///     name: "work".try_into()?,
///     template: None,
///     given: Template::default(),
/// };
/// // What the request leaves out comes from the owner's `default` template.
/// let params = catalog.resolve(&principal, choice).await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Catalog {
    store: Arc<dyn CatalogStore>,
    worker: Arc<dyn CatalogWorker>,
    lock: Arc<FlakeLock>,
}

impl fmt::Debug for Catalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Catalog").finish_non_exhaustive()
    }
}

/// Someone who may change what the whole host has: its images and aliases. An app makes one
/// for a caller it trusts with that, as `boxface-api` does for a caller whose authority is
/// `Admin`; the methods that change the host take one, so a call to them can't be written
/// without deciding that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admin {
    principal: Principal,
}

impl Admin {
    /// `principal`, trusted with the host's images and aliases.
    pub fn new(principal: Principal) -> Self {
        Self { principal }
    }

    /// Who they are.
    pub fn principal(&self) -> &Principal {
        &self.principal
    }
}

/// Whether an owner has a `default` template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultTemplate {
    /// They saved one.
    Saved,
    /// They have none.
    Unsaved,
}

/// What a create asks for, before the catalog fills in the rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The environment's name.
    pub name: EnvironmentName,
    /// The template that fills in what `given` leaves out, before the owner's `default`.
    pub template: Option<TemplateName>,
    /// What the request states itself.
    pub given: Template,
}

/// A field a create needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Field {
    /// `image`.
    Image,
    /// `vcpus`.
    Vcpus,
    /// `memory_mib`.
    MemoryMib,
    /// `disk_gib`.
    DiskGib,
}

impl Field {
    /// Its name, as the API has it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Vcpus => "vcpus",
            Self::MemoryMib => "memory_mib",
            Self::DiskGib => "disk_gib",
        }
    }
}

/// What the catalog couldn't do.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CatalogError {
    /// No image is named that: no image with the id, or no alias of the name.
    #[error("no image is {0}")]
    NoSuchImage(ImageRef),
    /// No alias has the name.
    #[error("no alias is named {0}")]
    NoSuchAlias(ImageAlias),
    /// The owner has no template of the name.
    #[error("no template is named {0}")]
    NoSuchTemplate(TemplateName),
    /// The owner has no profile of the name.
    #[error("no profile is named {0}")]
    NoSuchProfile(ProfileName),
    /// The profile has no revision whose drive is ready.
    #[error("profile {0} has no revision whose drive is ready yet")]
    ProfileNotReady(ProfileName),
    /// The profile is kept: templates name it.
    #[error("the profile is in use: templates {} name it; change them first", list(.templates))]
    ProfileInUse {
        /// The templates.
        templates: Vec<TemplateName>,
    },
    /// The image is kept: aliases point to it, or environments use it.
    #[error("{}", in_use(.aliases, .environments))]
    ImageInUse {
        /// The aliases that point to it.
        aliases: Vec<ImageAlias>,
        /// The environments, not deleted, made from it.
        environments: Vec<EnvironmentName>,
    },
    /// The request, the template it names and the owner's `default` leave these out.
    #[error(
        "{} must be given: in the request, in the template it names, or in the default \
         template{}",
        names(.fields),
        match .default {
            DefaultTemplate::Saved => "",
            DefaultTemplate::Unsaved => ", which isn't saved",
        }
    )]
    Missing {
        /// The fields left out.
        fields: Vec<Field>,
        /// Whether the owner has a `default` template, which a client can offer to save.
        default: DefaultTemplate,
    },
    /// A prune's grace reaches before the earliest time there is.
    #[error("a grace of {0:?} reaches before the earliest time")]
    GraceTooLong(std::time::Duration),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The worker failed, or didn't answer.
    #[error(transparent)]
    Worker(#[from] WorkerError),
}

fn names(fields: &[Field]) -> String {
    fields
        .iter()
        .map(|field| field.name())
        .collect::<Vec<_>>()
        .join(", ")
}

fn list(templates: &[TemplateName]) -> String {
    templates
        .iter()
        .map(TemplateName::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

fn in_use(aliases: &[ImageAlias], environments: &[EnvironmentName]) -> String {
    let list = |items: Vec<&str>| items.join(", ");
    let mut reasons = Vec::new();
    if !aliases.is_empty() {
        reasons.push(format!(
            "aliases {} point to it; move them first",
            list(aliases.iter().map(ImageAlias::as_str).collect())
        ));
    }
    if !environments.is_empty() {
        reasons.push(format!(
            "environments {} use it",
            list(environments.iter().map(EnvironmentName::as_str).collect())
        ));
    }
    format!("the image is in use: {}", reasons.join("; "))
}

impl Catalog {
    /// A catalog kept in `store`, with `worker` moving images in and out and building drives,
    /// and profiles' flakes pinned by `lock`.
    pub fn new(
        store: impl CatalogStore + 'static,
        worker: impl CatalogWorker + 'static,
        lock: FlakeLock,
    ) -> Self {
        Self {
            store: Arc::new(store),
            worker: Arc::new(worker),
            lock: Arc::new(lock),
        }
    }

    /// The builder of this catalog's drives, whose builder VMs get `limits`.
    pub fn builder(&self, limits: BuildLimits) -> Builder {
        Builder::new(self.store.clone(), self.worker.clone(), limits)
    }

    /// The host's images, oldest first. Anyone may see them.
    pub async fn images(&self) -> Result<Vec<Image>, CatalogError> {
        Ok(self.store.images().await?)
    }

    /// The images staged in the worker's imports directory.
    pub async fn staged(&self, _admin: &Admin) -> Result<Vec<StagedImage>, CatalogError> {
        Ok(self.worker.staged_images().await?)
    }

    /// Imports the image staged at `source`, which is left in the imports directory, as
    /// `docker load` leaves its file. Importing files the host has is [`Added::Existing`]; if
    /// the store failed after the worker copied them in, importing them again records them.
    pub async fn import(
        &self,
        admin: &Admin,
        source: &ImportSource,
    ) -> Result<Added, CatalogError> {
        let id = self.worker.import_image(source).await?;
        let added = self.store.add_image(&id, Timestamp::now()).await?;
        tracing::info!(admin = %admin.principal.owner, %source, image = %id, "image imported");
        Ok(added)
    }

    /// Removes an image, unless an alias points to it or an environment that isn't deleted
    /// uses it. Removing it again, after the worker failed to, removes its files.
    pub async fn remove_image(&self, admin: &Admin, id: &ImageId) -> Result<(), CatalogError> {
        match self.store.remove_image(id, Timestamp::now()).await? {
            Removal::Removed => {
                self.worker.remove_image(id).await?;
                tracing::info!(admin = %admin.principal.owner, image = %id, "image removed");
                Ok(())
            }
            Removal::NotFound => Err(CatalogError::NoSuchImage(ImageRef::Id(id.clone()))),
            Removal::InUse {
                aliases,
                environments,
            } => Err(CatalogError::ImageInUse {
                aliases,
                environments,
            }),
        }
    }

    /// Points `alias` to an image, made or moved. Environments made through the alias before
    /// keep the image they were made with.
    pub async fn point_alias(
        &self,
        admin: &Admin,
        alias: &ImageAlias,
        image: &ImageId,
    ) -> Result<(), CatalogError> {
        match self
            .store
            .point_alias(alias, image, Timestamp::now())
            .await?
        {
            Pointed::Pointed => {
                tracing::info!(admin = %admin.principal.owner, %alias, %image, "alias pointed");
                Ok(())
            }
            Pointed::NoSuchImage => Err(CatalogError::NoSuchImage(ImageRef::Id(image.clone()))),
        }
    }

    /// Removes `alias`.
    pub async fn remove_alias(
        &self,
        admin: &Admin,
        alias: &ImageAlias,
    ) -> Result<(), CatalogError> {
        match self.store.remove_alias(alias).await? {
            Some(image) => {
                tracing::info!(admin = %admin.principal.owner, %alias, %image, "alias removed");
                Ok(())
            }
            None => Err(CatalogError::NoSuchAlias(alias.clone())),
        }
    }

    /// The principal's profiles, by name, each with its latest revision.
    pub async fn profiles(&self, principal: &Principal) -> Result<Vec<Profile>, CatalogError> {
        Ok(self.store.profiles(&principal.owner).await?)
    }

    /// The principal's profile of this name, with its revisions, newest first.
    pub async fn profile(
        &self,
        principal: &Principal,
        name: &ProfileName,
    ) -> Result<(Profile, Vec<Revision>), CatalogError> {
        let missing = || CatalogError::NoSuchProfile(name.clone());
        let profile = self
            .store
            .profile(&principal.owner, name)
            .await?
            .ok_or_else(missing)?;
        let revisions = self
            .store
            .revisions(&principal.owner, name)
            .await?
            .ok_or_else(missing)?;
        Ok((profile, revisions))
    }

    /// Saves a revision of one of the principal's profiles, made if it is new. Its drive is
    /// built by the [`Builder`], unless a revision built it already: saving a spec again, or an
    /// earlier one, is ready at once. If the latest revision builds the same drive, nothing is
    /// added, and a drive that failed or was pruned is built again.
    pub async fn save_profile(
        &self,
        principal: &Principal,
        name: &ProfileName,
        spec: &ProfileSpec,
    ) -> Result<Saved, CatalogError> {
        let inputs = BuildInputs {
            owner: principal.owner.clone(),
            flake: self.lock.flake(spec),
            dotfiles: spec.dotfiles.clone(),
        };
        Ok(self
            .store
            .save_profile(&principal.owner, name, spec, &inputs, Timestamp::now())
            .await?)
    }

    /// Removes one of the principal's profiles and its revisions, unless a template names it.
    /// Environments made with it keep their drive.
    pub async fn remove_profile(
        &self,
        principal: &Principal,
        name: &ProfileName,
    ) -> Result<(), CatalogError> {
        match self.store.remove_profile(&principal.owner, name).await? {
            ProfileRemoval::Removed => Ok(()),
            ProfileRemoval::NotFound => Err(CatalogError::NoSuchProfile(name.clone())),
            ProfileRemoval::InUse { templates } => Err(CatalogError::ProfileInUse { templates }),
        }
    }

    /// How the worker's state directory's filesystem is used.
    pub async fn storage(&self, _admin: &Admin) -> Result<Storage, CatalogError> {
        Ok(self.worker.storage().await?)
    }

    /// Removes the principal's build cache, which their next build fills again. Fails while a
    /// build is running.
    pub async fn remove_build_cache(&self, principal: &Principal) -> Result<(), CatalogError> {
        self.worker.remove_build_cache(&principal.owner).await?;
        tracing::info!(owner = %principal.owner, "build cache removed");
        Ok(())
    }

    /// The principal's templates, by name.
    pub async fn templates(
        &self,
        principal: &Principal,
    ) -> Result<Vec<NamedTemplate>, CatalogError> {
        Ok(self.store.templates(&principal.owner).await?)
    }

    /// The principal's template of this name.
    pub async fn template(
        &self,
        principal: &Principal,
        name: &TemplateName,
    ) -> Result<Template, CatalogError> {
        self.store
            .template(&principal.owner, name)
            .await?
            .ok_or_else(|| CatalogError::NoSuchTemplate(name.clone()))
    }

    /// Saves one of the principal's templates, made or replaced. The image and profile it
    /// names must be there now; an alias, and a profile's ready revision, are looked up again
    /// at each create.
    pub async fn save_template(
        &self,
        principal: &Principal,
        template: &NamedTemplate,
    ) -> Result<(), CatalogError> {
        if let Some(image) = &template.template.image {
            self.image_id(image).await?;
        }
        if let Some(ProfileChoice::Named(name)) = &template.template.profile
            && self.store.profile(&principal.owner, name).await?.is_none()
        {
            return Err(CatalogError::NoSuchProfile(name.clone()));
        }
        Ok(self
            .store
            .save_template(&principal.owner, template, Timestamp::now())
            .await?)
    }

    /// Removes one of the principal's templates.
    pub async fn remove_template(
        &self,
        principal: &Principal,
        name: &TemplateName,
    ) -> Result<(), CatalogError> {
        match self.store.remove_template(&principal.owner, name).await? {
            Some(_) => Ok(()),
            None => Err(CatalogError::NoSuchTemplate(name.clone())),
        }
    }

    /// What core creates from `choice`: each field from the choice, then from the template it
    /// names, then from the owner's `default` if they saved one, with the image's alias looked
    /// up, and the profile's latest revision whose drive is ready. A field still missing is
    /// [`CatalogError::Missing`], naming every one; a profile left out everywhere is none.
    /// Nothing is filled in that the owner didn't save.
    pub async fn resolve(
        &self,
        principal: &Principal,
        choice: Choice,
    ) -> Result<CreateParams, CatalogError> {
        let owner = &principal.owner;
        let named = match &choice.template {
            Some(name) => self
                .store
                .template(owner, name)
                .await?
                .ok_or_else(|| CatalogError::NoSuchTemplate(name.clone()))?,
            None => Template::default(),
        };
        let (default, saved) = match self
            .store
            .template(owner, &TemplateName::default_template())
            .await?
        {
            Some(default) => (default, DefaultTemplate::Saved),
            None => (Template::default(), DefaultTemplate::Unsaved),
        };
        let template = choice.given.or(named).or(default);

        let mut missing = Vec::new();
        if template.image.is_none() {
            missing.push(Field::Image);
        }
        if template.vcpus.is_none() {
            missing.push(Field::Vcpus);
        }
        if template.memory_mib.is_none() {
            missing.push(Field::MemoryMib);
        }
        if template.disk_gib.is_none() {
            missing.push(Field::DiskGib);
        }
        let (Some(image), Some(vcpus), Some(memory), Some(disk)) = (
            template.image,
            template.vcpus,
            template.memory_mib,
            template.disk_gib,
        ) else {
            return Err(CatalogError::Missing {
                fields: missing,
                default: saved,
            });
        };
        let profile = match template.profile {
            Some(ProfileChoice::Named(name)) => Some(self.ready_drive(principal, name).await?),
            Some(ProfileChoice::Without) | None => None,
        };
        Ok(CreateParams {
            name: choice.name,
            image: self.image_id(&image).await?,
            profile,
            resources: Resources {
                vcpus,
                memory,
                disk,
            },
        })
    }

    /// The drive of the profile's latest revision whose drive is ready.
    async fn ready_drive(
        &self,
        principal: &Principal,
        name: ProfileName,
    ) -> Result<ProfileDriveId, CatalogError> {
        let Some(revisions) = self.store.revisions(&principal.owner, &name).await? else {
            return Err(CatalogError::NoSuchProfile(name));
        };
        revisions
            .into_iter()
            .find(|revision| matches!(revision.drive.state, DriveState::Ready(_)))
            .map(|revision| revision.drive.id)
            .ok_or(CatalogError::ProfileNotReady(name))
    }

    /// The id of the image `image` names now.
    async fn image_id(&self, image: &ImageRef) -> Result<ImageId, CatalogError> {
        let found = match image {
            ImageRef::Id(id) => self.store.image(id).await?.map(|image| image.id),
            ImageRef::Alias(alias) => self.store.alias(alias).await?,
        };
        found.ok_or_else(|| CatalogError::NoSuchImage(image.clone()))
    }
}

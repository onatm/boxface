//! `Catalog`: images, aliases and templates, over a store and the worker, and what turns a
//! create's choices into the parameters core takes.

use std::fmt;
use std::sync::Arc;

use boxface_core::{
    CreateParams, EnvironmentName, ImageId, Principal, ProfileRevisionId, Resources, StoreError,
    Timestamp, WorkerError,
};

use crate::{
    Added, CatalogStore, Image, ImageAlias, ImageRef, ImageWorker, ImportSource, NamedTemplate,
    Pointed, Removal, StagedImage, Template, TemplateName,
};

/// What environments are made from: the host's images and their aliases, and each owner's
/// templates.
///
/// ```no_run
/// # use boxface_catalog::{Catalog, CatalogStore, Choice, ImageWorker, Template};
/// # async fn create(
/// #     store: impl CatalogStore + 'static,
/// #     worker: impl ImageWorker + 'static,
/// #     boxface: boxface_core::Boxface,
/// #     principal: boxface_core::Principal,
/// # ) -> Result<(), Box<dyn std::error::Error>> {
/// let catalog = Catalog::new(store, worker);
/// let choice = Choice {
///     name: "work".try_into()?,
///     template: None,
///     given: Template::default(),
///     profile: None,
/// };
/// // What the request leaves out comes from the owner's `default` template.
/// let params = catalog.resolve(&principal, choice).await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Catalog {
    store: Arc<dyn CatalogStore>,
    worker: Arc<dyn ImageWorker>,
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

/// What a create asks for, before the catalog fills in the rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The environment's name.
    pub name: EnvironmentName,
    /// The template that fills in what `given` leaves out, before the owner's `default`.
    pub template: Option<TemplateName>,
    /// What the request states itself.
    pub given: Template,
    /// The profile revision, if any.
    pub profile: Option<ProfileRevisionId>,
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
        "{} must be given: in the request, in the template it names, or in the default template",
        names(.0)
    )]
    Missing(Vec<Field>),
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
    /// A catalog kept in `store`, with `worker` moving images in and out.
    pub fn new(store: impl CatalogStore + 'static, worker: impl ImageWorker + 'static) -> Self {
        Self {
            store: Arc::new(store),
            worker: Arc::new(worker),
        }
    }

    /// The host's images, oldest first. Anyone may see them.
    pub async fn images(&self) -> Result<Vec<Image>, CatalogError> {
        Ok(self.store.images().await?)
    }

    /// The images staged in the worker's imports directory.
    pub async fn staged(&self, _admin: &Admin) -> Result<Vec<StagedImage>, CatalogError> {
        Ok(self.worker.staged_images().await?)
    }

    /// Imports the image staged at `source`. The staged directory is moved into the images
    /// directory either way: if the host has an image with its digest already, that one is
    /// returned, as [`Added::Existing`], and the copy is removed.
    pub async fn import(
        &self,
        admin: &Admin,
        source: &ImportSource,
    ) -> Result<Added, CatalogError> {
        let id = ImageId::new();
        let digest = self.worker.import_image(source, id).await?;
        let added = match self.store.add_image(id, &digest, Timestamp::now()).await {
            Ok(added) => added,
            Err(error) => {
                tracing::error!(image = %id, %error, "an imported image wasn't recorded; its directory is left");
                return Err(error.into());
            }
        };
        if let Added::Existing(_) = &added {
            self.worker.remove_image(id).await?;
        }
        tracing::info!(admin = %admin.principal.owner, %source, %digest, "image imported");
        Ok(added)
    }

    /// Removes an image, unless an alias points to it or an environment that isn't deleted
    /// uses it. Removing it again, after the worker failed to, removes its files.
    pub async fn remove_image(&self, admin: &Admin, id: ImageId) -> Result<(), CatalogError> {
        match self.store.remove_image(id, Timestamp::now()).await? {
            Removal::Removed => {
                self.worker.remove_image(id).await?;
                tracing::info!(admin = %admin.principal.owner, image = %id, "image removed");
                Ok(())
            }
            Removal::NotFound => Err(CatalogError::NoSuchImage(ImageRef::Id(id))),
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
        image: ImageId,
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
            Pointed::NoSuchImage => Err(CatalogError::NoSuchImage(ImageRef::Id(image))),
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

    /// Saves one of the principal's templates, made or replaced. The image it names must be
    /// there now; an alias is looked up again at each create.
    pub async fn save_template(
        &self,
        principal: &Principal,
        template: &NamedTemplate,
    ) -> Result<(), CatalogError> {
        if let Some(image) = &template.template.image {
            self.image_id(image).await?;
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
    /// up. A field still missing is [`CatalogError::Missing`], naming every one. Nothing is
    /// filled in that the owner didn't save.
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
        let default = self
            .store
            .template(owner, &TemplateName::default_template())
            .await?
            .unwrap_or_default();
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
            return Err(CatalogError::Missing(missing));
        };
        Ok(CreateParams {
            name: choice.name,
            image: self.image_id(&image).await?,
            profile: choice.profile,
            resources: Resources {
                vcpus,
                memory,
                disk,
            },
        })
    }

    /// The id of the image `image` names now.
    async fn image_id(&self, image: &ImageRef) -> Result<ImageId, CatalogError> {
        let found = match image {
            ImageRef::Id(id) => self.store.image(*id).await?.map(|image| image.id),
            ImageRef::Alias(alias) => self.store.alias(alias).await?,
        };
        found.ok_or_else(|| CatalogError::NoSuchImage(image.clone()))
    }
}

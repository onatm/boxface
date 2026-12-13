//! The types on the wire: request bodies, responses, operation events and errors, shared by
//! the server and its clients.
//!
//! The shapes are the API's own, made from core's types at the edge, so core can change
//! without changing what clients see.

use boxface_catalog::{
    Image, ImageAlias, ImageDigest, ImageRef, ImportSource, NamedTemplate, StagedImage, Template,
    TemplateName,
};
use boxface_core::{
    DataDisk, DesiredState, DiskDisposal, DiskGib, DiskId, Environment, EnvironmentId,
    EnvironmentName, IdempotencyKey, ImageId, Limits, MemoryMib, ObservedState, Operation,
    OperationId, OperationKind, OperationState, OwnerId, ProfileRevisionId, Retention, Role, Step,
    Timestamp, Vcpus,
};
use serde::{Deserialize, Serialize};

/// The header that carries an [`IdempotencyKey`].
pub const IDEMPOTENCY_KEY: &str = "idempotency-key";

/// `POST /v1/environments`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateEnvironment {
    /// Its name, unique among the owner's environments that aren't deleted.
    pub name: EnvironmentName,
    /// The template that fills in what the request leaves out, before the owner's `default`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<TemplateName>,
    /// The image it boots: an id, or an alias looked up now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageRef>,
    /// The profile drive it has, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileRevisionId>,
    /// Its vCPUs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcpus: Option<Vcpus>,
    /// Its memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mib: Option<MemoryMib>,
    /// Its data disk's size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_gib: Option<DiskGib>,
}

/// An image the host has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageView {
    /// Its id.
    pub id: ImageId,
    /// What it holds.
    pub digest: ImageDigest,
    /// When it was imported.
    pub created_at: Timestamp,
    /// The aliases that point to it.
    pub aliases: Vec<ImageAlias>,
}

impl From<Image> for ImageView {
    fn from(image: Image) -> Self {
        Self {
            id: image.id,
            digest: image.digest,
            created_at: image.created_at,
            aliases: image.aliases,
        }
    }
}

/// `POST /v1/images`: the staged image to import.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportImage {
    /// Its directory in the worker's imports directory.
    pub source: ImportSource,
}

/// An image staged in the worker's imports directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedImageView {
    /// Its directory there.
    pub source: ImportSource,
    /// The size of its files, in bytes.
    pub bytes: u64,
}

impl From<StagedImage> for StagedImageView {
    fn from(image: StagedImage) -> Self {
        Self {
            source: image.source,
            bytes: image.bytes,
        }
    }
}

/// `PUT /v1/image-aliases/{name}`: the image the alias points to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PointAlias {
    /// The image.
    pub image: ImageId,
}

/// A template and what it fills in. `PUT /v1/templates/{name}` takes the fields without the
/// name, as a [`Template`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateView {
    /// Its name.
    pub name: TemplateName,
    /// The image, by id or alias.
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

impl From<NamedTemplate> for TemplateView {
    fn from(named: NamedTemplate) -> Self {
        let NamedTemplate { name, template } = named;
        Self {
            name,
            image: template.image,
            vcpus: template.vcpus,
            memory_mib: template.memory_mib,
            disk_gib: template.disk_gib,
        }
    }
}

impl TemplateView {
    /// What it fills in, without its name.
    pub fn template(&self) -> Template {
        Template {
            image: self.image.clone(),
            vcpus: self.vcpus,
            memory_mib: self.memory_mib,
            disk_gib: self.disk_gib,
        }
    }
}

/// `DELETE /v1/environments/{id}`'s query: what to do with the data disk, always stated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteQuery {
    /// Keep the disk, or purge it.
    pub disk: DiskDisposal,
}

/// An environment, and what the caller may do with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentView {
    /// Its id.
    pub id: EnvironmentId,
    /// Whose it is.
    pub owner: OwnerId,
    /// Its name.
    pub name: EnvironmentName,
    /// The image it boots.
    pub image: ImageId,
    /// Its profile drive, if any.
    pub profile: Option<ProfileRevisionId>,
    /// Its vCPUs.
    pub vcpus: Vcpus,
    /// Its memory.
    pub memory_mib: MemoryMib,
    /// Its data disk.
    pub disk: DiskView,
    /// What it was last asked to be.
    pub desired: DesiredState,
    /// What it is.
    pub observed: ObservedState,
    /// What the caller may do with it.
    pub role: Role,
    /// When it was created.
    pub created_at: Timestamp,
    /// When it last changed.
    pub updated_at: Timestamp,
}

impl EnvironmentView {
    /// The view of `environment` for a caller with `role`.
    pub fn new(environment: Environment, role: Role) -> Self {
        Self {
            id: environment.id,
            owner: environment.owner,
            name: environment.name,
            image: environment.image,
            profile: environment.profile,
            vcpus: environment.resources.vcpus,
            memory_mib: environment.resources.memory,
            disk: environment.disk.into(),
            desired: environment.desired,
            observed: environment.observed,
            role,
            created_at: environment.created_at,
            updated_at: environment.updated_at,
        }
    }
}

/// An environment's data disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskView {
    /// Its id.
    pub id: DiskId,
    /// Its size.
    pub size_gib: DiskGib,
    /// Whether it is attached, retained after a delete, or purged.
    pub retention: Retention,
}

impl From<DataDisk> for DiskView {
    fn from(disk: DataDisk) -> Self {
        Self {
            id: disk.id,
            size_gib: disk.size,
            retention: disk.retention,
        }
    }
}

/// An operation: a request kept, and how far it has got.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationView {
    /// Its id.
    pub id: OperationId,
    /// The environment it changes.
    pub environment: EnvironmentId,
    /// What it does.
    #[serde(flatten)]
    pub kind: OperationKindView,
    /// The key it was sent with, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<IdempotencyKey>,
    /// Queued, running, succeeded, or failed with why.
    #[serde(flatten)]
    pub state: OperationState,
    /// When it was kept.
    pub created_at: Timestamp,
    /// When it last changed.
    pub updated_at: Timestamp,
}

impl From<Operation> for OperationView {
    fn from(operation: Operation) -> Self {
        Self {
            id: operation.id,
            environment: operation.target,
            kind: (&operation.kind).into(),
            idempotency_key: operation.idempotency_key,
            state: operation.state,
            created_at: operation.created_at,
            updated_at: operation.updated_at,
        }
    }
}

/// What an operation does. A create's parameters are the environment's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
#[non_exhaustive]
pub enum OperationKindView {
    /// Creates the environment and starts it.
    Create,
    /// Starts it.
    Start,
    /// Stops it.
    Stop,
    /// Deletes it, keeping or purging its disk.
    Delete {
        /// What happens to the disk.
        disk: DiskDisposal,
    },
}

impl From<&OperationKind> for OperationKindView {
    fn from(kind: &OperationKind) -> Self {
        match kind {
            OperationKind::Create(_) => Self::Create,
            OperationKind::Start => Self::Start,
            OperationKind::Stop => Self::Stop,
            OperationKind::Delete { disk } => Self::Delete { disk: *disk },
        }
    }
}

/// One event of `GET /v1/operations/{id}/events`: each step done, then the operation once it
/// ends. As server-sent events, a step is `event: step` with its number as the event's id, and
/// the end is `event: finished`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationEvent {
    /// The `number`th step was done, counting from 1.
    Step(StepDone),
    /// The operation ended.
    Finished(Box<OperationView>),
}

/// A step done, as an operation event carries it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepDone {
    /// Its place among the operation's steps done, from 1.
    pub number: usize,
    /// The step.
    pub step: Step,
}

/// `GET /v1/capabilities`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// The server's version.
    pub version: String,
    /// The host's limits, across every environment.
    pub limits: LimitsView,
}

/// The host's limits; a limit not stated is absent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitsView {
    /// Environments that aren't deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environments: Option<u64>,
    /// Their vCPUs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcpus: Option<u64>,
    /// Their memory, in MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mib: Option<u64>,
    /// Data disks not purged, in GiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_gib: Option<u64>,
}

impl From<Limits> for LimitsView {
    fn from(limits: Limits) -> Self {
        Self {
            environments: limits.environments,
            vcpus: limits.vcpus,
            memory_mib: limits.memory_mib,
            disk_gib: limits.disk_gib,
        }
    }
}

/// Every error's body: `{"error": {"code", "message", "retryable"}}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// The error.
    pub error: ApiError,
}

/// What went wrong.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ApiError {
    /// What kind of error, for a program.
    pub code: ErrorCode,
    /// What happened, for a person.
    pub message: String,
    /// Whether the same request may work later.
    pub retryable: bool,
}

impl ApiError {
    /// An error of `code`, retryable as the code is.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: code.retryable(),
        }
    }
}

/// What kind of error, each with its HTTP status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorCode {
    /// `400`: the request isn't valid.
    InvalidRequest,
    /// `401`: the identity didn't recognise the request.
    Unauthorized,
    /// `403`: the caller may see the resource, but not do this to it.
    Forbidden,
    /// `404`: nothing the caller may see has that id.
    NotFound,
    /// `409`: the owner has an environment of that name.
    NameTaken,
    /// `409`: the environment is deleted.
    EnvironmentDeleted,
    /// `409`: the idempotency key was used with another request.
    IdempotencyConflict,
    /// `409`: a create would go over one of the host's limits.
    CapacityExceeded,
    /// `409`: the image is kept, since aliases point to it or environments use it.
    ImageInUse,
    /// `502`: the worker failed.
    WorkerFailed,
    /// `503`: the worker didn't answer.
    WorkerUnavailable,
    /// `500`: something failed on the server.
    Internal,
}

impl ErrorCode {
    /// Its HTTP status.
    pub fn status(self) -> http::StatusCode {
        use http::StatusCode;
        match self {
            Self::InvalidRequest => StatusCode::BAD_REQUEST,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::NameTaken
            | Self::EnvironmentDeleted
            | Self::IdempotencyConflict
            | Self::CapacityExceeded
            | Self::ImageInUse => StatusCode::CONFLICT,
            Self::WorkerFailed => StatusCode::BAD_GATEWAY,
            Self::WorkerUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Whether the same request may work later: only when the worker didn't answer.
    pub fn retryable(self) -> bool {
        matches!(self, Self::WorkerUnavailable)
    }
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidRequest => "invalid_request",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::NameTaken => "name_taken",
            Self::EnvironmentDeleted => "environment_deleted",
            Self::IdempotencyConflict => "idempotency_conflict",
            Self::CapacityExceeded => "capacity_exceeded",
            Self::ImageInUse => "image_in_use",
            Self::WorkerFailed => "worker_failed",
            Self::WorkerUnavailable => "worker_unavailable",
            Self::Internal => "internal",
        })
    }
}

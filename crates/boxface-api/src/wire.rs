//! The types on the wire: request bodies, responses, operation events and errors, shared by
//! the server and its clients.
//!
//! The shapes are the API's own, made from core's types at the edge, so core can change
//! without changing what clients see.

use boxface_catalog::{
    DriveState, Image, ImageAlias, ImageRef, ImportSource, NamedTemplate, Profile, ProfileChoice,
    ProfileName, ProfileSpec, Revision, StagedImage, Storage, Template, TemplateName,
};
use boxface_core::{
    DataDisk, DesiredState, DiskDisposal, DiskGib, DiskId, Environment, EnvironmentId,
    EnvironmentName, HostMemory, IdempotencyKey, ImageId, Limits, MemoryMib, ObservedState,
    Operation, OperationId, OperationKind, OperationState, OwnerId, ProfileDriveId, Retention,
    Role, Step, Timestamp, Usage, Vcpus,
};
use boxface_secrets::{Scope, Secret, SecretValue, Variable};
use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

/// A field that is there, even as `null`: `Some`, so `null` and leaving the field out differ.
fn given<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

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
    /// Its profile, whose latest revision with a ready drive it gets, or `null` for none.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "given"
    )]
    pub profile: Option<ProfileChoice>,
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
    /// Its id, which is its digest.
    pub id: ImageId,
    /// When it was imported.
    pub created_at: Timestamp,
    /// The aliases that point to it.
    pub aliases: Vec<ImageAlias>,
}

impl From<Image> for ImageView {
    fn from(image: Image) -> Self {
        Self {
            id: image.id,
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The profile, or `null` for none.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "given"
    )]
    pub profile: Option<ProfileChoice>,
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
            profile: template.profile,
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
            profile: self.profile.clone(),
        }
    }
}

/// A profile and its latest revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileView {
    /// Its name.
    pub name: ProfileName,
    /// When it was made.
    pub created_at: Timestamp,
    /// Its latest revision.
    pub latest: RevisionView,
}

impl From<Profile> for ProfileView {
    fn from(profile: Profile) -> Self {
        Self {
            name: profile.name,
            created_at: profile.created_at,
            latest: profile.latest.into(),
        }
    }
}

/// `GET /v1/profiles/{name}`: a profile and every revision, newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileHistory {
    /// Its name.
    pub name: ProfileName,
    /// When it was made.
    pub created_at: Timestamp,
    /// Its revisions, newest first.
    pub revisions: Vec<RevisionView>,
}

/// A revision of a profile: its spec, and the drive it builds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionView {
    /// Its number, from 1.
    pub number: u32,
    /// What it asks for.
    pub spec: ProfileSpec,
    /// The drive it builds, which other revisions may share: what an environment made with it
    /// records.
    pub drive: ProfileDriveId,
    /// Where the drive's build is.
    pub build: BuildView,
    /// When it was saved.
    pub created_at: Timestamp,
    /// When the drive's build last changed.
    pub updated_at: Timestamp,
}

impl From<Revision> for RevisionView {
    fn from(revision: Revision) -> Self {
        Self {
            number: revision.number.get(),
            spec: revision.spec,
            drive: revision.drive.id,
            build: revision.drive.state.into(),
            created_at: revision.created_at,
            updated_at: revision.drive.updated_at,
        }
    }
}

/// Where a drive's build is, with what it reported.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BuildView {
    /// Waiting for the builder.
    Pending {
        /// Why the worker refused to start its build, if it did, such as too little free
        /// space: it is tried again at each of the builder's steps.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        waiting: Option<String>,
    },
    /// Being built.
    Building,
    /// Built.
    Ready {
        /// The size of what the drive holds, in MiB.
        closure_mib: u64,
        /// The dotfiles commit it used, if it had dotfiles.
        dotfiles_commit: Option<String>,
        /// The end of its log.
        log_tail: String,
    },
    /// The build failed; saving the spec again builds it again.
    Failed {
        /// What went wrong.
        error: String,
        /// The end of its log.
        log_tail: String,
        /// The dotfiles commit it used, if it got that far.
        dotfiles_commit: Option<String>,
    },
    /// Built, then removed as nothing kept it; saving the spec again builds it again.
    Pruned,
}

impl From<DriveState> for BuildView {
    fn from(state: DriveState) -> Self {
        match state {
            DriveState::Pending => Self::Pending { waiting: None },
            DriveState::Waiting(reason) => Self::Pending {
                waiting: Some(reason),
            },
            DriveState::Building => Self::Building,
            DriveState::Ready(report) => Self::Ready {
                closure_mib: report.closure_mib,
                dotfiles_commit: report.dotfiles_commit,
                log_tail: report.log_tail,
            },
            DriveState::Failed(failure) => Self::Failed {
                error: failure.error,
                log_tail: failure.log_tail,
                dotfiles_commit: failure.dotfiles_commit,
            },
            DriveState::Pruned => Self::Pruned,
        }
    }
}

/// `GET /v1/storage`: how the worker's state directory's filesystem is used, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageView {
    /// The filesystem's size.
    pub total: u64,
    /// What is free on it.
    pub free: u64,
    /// Taken by images.
    pub images: u64,
    /// Taken by profile drives.
    pub profile_drives: u64,
    /// Taken by build caches.
    pub build_caches: u64,
    /// Taken by data disks.
    pub data_disks: u64,
    /// What the data disks may come to take, each full. Absent if the worker doesn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_disks_full: Option<u64>,
    /// The largest data disk that could be made now, with every disk and build cache full.
    /// Absent if the worker doesn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub largest_disk: Option<u64>,
}

impl From<Storage> for StorageView {
    fn from(storage: Storage) -> Self {
        Self {
            total: storage.total,
            free: storage.free,
            images: storage.images,
            profile_drives: storage.profile_drives,
            build_caches: storage.build_caches,
            data_disks: storage.data_disks,
            data_disks_full: storage.data_disks_full,
            largest_disk: storage.largest_disk,
        }
    }
}

/// `GET /v1/memory`: the host's memory and what is promised of it, in bytes but for the count of
/// VMs. What is running is promised the most it may use, whether or not it uses it yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryView {
    /// What the host has.
    pub total: u64,
    /// The most one more environment may use, `overhead` included.
    pub free: u64,
    /// What the host could give out now, whoever took the rest.
    pub available: u64,
    /// Kept for the host itself.
    pub reserve: u64,
    /// What a VM may use beyond its environment's memory.
    pub overhead: u64,
    /// The environments running.
    pub vms: u64,
    /// Promised to them.
    pub vms_promised: u64,
    /// Promised to profile builds.
    pub builds_promised: u64,
}

impl From<HostMemory> for MemoryView {
    fn from(memory: HostMemory) -> Self {
        Self {
            total: memory.total,
            free: memory.free(),
            available: memory.available,
            reserve: memory.reserve,
            overhead: memory.overhead,
            vms: memory.vms,
            vms_promised: memory.vms_promised,
            builds_promised: memory.builds_promised,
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
    pub profile: Option<ProfileDriveId>,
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

/// `GET /v1/disks`: a data disk kept when its environment was deleted. Deleting the environment
/// again with `disk=purge` removes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetainedDiskView {
    /// The deleted environment's id.
    pub environment: EnvironmentId,
    /// The name it had.
    pub name: EnvironmentName,
    /// The disk's size.
    pub size_gib: DiskGib,
    /// When the environment was deleted.
    pub deleted_at: Timestamp,
}

impl From<Environment> for RetainedDiskView {
    fn from(environment: Environment) -> Self {
        Self {
            environment: environment.id,
            name: environment.name,
            size_gib: environment.disk.size,
            deleted_at: environment.updated_at,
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

/// `GET /v1/usage`: what is in use across every owner, counted as the host's limits count it,
/// and what could start now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageView {
    /// Environments that aren't deleted.
    pub environments: u64,
    /// Their vCPUs.
    pub vcpus: u64,
    /// Their memory, in MiB.
    pub memory_mib: u64,
    /// Data disks not purged, in GiB.
    pub disk_gib: u64,
    /// The most memory an environment may have to start now, in MiB: what the host itself has
    /// free, whatever the limits say. Absent if the worker can't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub largest_start_mib: Option<u64>,
}

impl UsageView {
    /// `usage`, and what `memory` leaves for one more, if the worker said.
    pub fn new(usage: Usage, memory: Option<HostMemory>) -> Self {
        Self {
            environments: usage.environments,
            vcpus: usage.vcpus,
            memory_mib: usage.memory_mib,
            disk_gib: usage.disk_gib,
            largest_start_mib: memory.map(|memory| memory.largest_guest_mib()),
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

/// A secret as it is shown: its variable and who gets it, never its value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretView {
    /// The environment variable it is, which names it.
    pub variable: Variable,
    /// Who gets it: `"everywhere"`, or `{"only": ["gh", "git"]}`.
    pub scope: Scope,
    /// When it was made.
    pub created_at: Timestamp,
    /// When its value or scope last changed.
    pub updated_at: Timestamp,
}

impl From<boxface_secrets::Saved> for SecretView {
    fn from(saved: boxface_secrets::Saved) -> Self {
        match saved {
            boxface_secrets::Saved::New(secret) | boxface_secrets::Saved::Replaced(secret) => {
                secret.into()
            }
        }
    }
}

impl From<Secret> for SecretView {
    fn from(secret: Secret) -> Self {
        Self {
            variable: secret.variable,
            scope: secret.scope,
            created_at: secret.created_at,
            updated_at: secret.updated_at,
        }
    }
}

/// `POST /v1/secrets`: a new secret. Its value is only ever sent this way, never returned,
/// so this is read by the server and never written.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSecret {
    /// The environment variable it is, which names it.
    pub variable: Variable,
    /// Its value.
    pub value: SecretValue,
    /// Who gets it.
    pub scope: Scope,
}

/// `PUT /v1/secrets/{variable}/value`: a secret's new value; who gets it is kept. Never
/// returned.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSecretValue {
    /// The value.
    pub value: SecretValue,
}

/// `GET /v1/caller`: who the server takes the caller to be, and how they came.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerView {
    /// The owner they act as.
    pub owner: OwnerId,
    /// What they may change beyond their own resources.
    pub authority: crate::Authority,
    /// How they came.
    pub via: ViaView,
}

/// How a caller came: `{"kind": "host"}`, or `{"kind": "network", "network": "Tailscale",
/// "login": "..."}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ViaView {
    /// Through this host, such as its Unix socket.
    Host,
    /// Over a network, signed in to it.
    Network {
        /// The network, such as `Tailscale`.
        network: String,
        /// Their login on it.
        login: String,
    },
}

impl From<&crate::Via> for ViaView {
    fn from(via: &crate::Via) -> Self {
        match via {
            crate::Via::Host => Self::Host,
            crate::Via::Network { network, login } => Self::Network {
                network: network.clone(),
                login: login.clone(),
            },
        }
    }
}

/// `GET /v1/access`: the ways to reach this host's API from elsewhere, as the app says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessView {
    /// The ways, each with where it stands.
    pub ways: Vec<WayView>,
}

/// One way to reach the API, such as a tailnet or an SSH tunnel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WayView {
    /// Its name, such as `Tailscale`.
    pub name: String,
    /// Where it stands, in a sentence.
    pub state: String,
    /// Where the API is reached this way, once it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// What to do next, in order.
    pub steps: Vec<StepView>,
}

/// One thing to do, with the command that does it, if there is one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepView {
    /// What to do.
    pub text: String,
    /// The command to run, as it is typed, but for what only its reader knows: `<user>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// `PUT /v1/secrets/{variable}/scope`: who gets a secret, replacing who did; its value is
/// kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopeSecret {
    /// Who gets it.
    pub scope: Scope,
}

/// A terminal's window, in characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSize {
    /// Rows.
    pub rows: u16,
    /// Columns.
    pub cols: u16,
}

/// A terminal open in an environment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalView {
    /// Its name.
    pub name: String,
    /// Its program's process id in the guest.
    pub pid: u32,
    /// Its program and arguments.
    pub argv: Vec<String>,
    /// When it was opened.
    pub started_at: Timestamp,
    /// How many clients are attached.
    pub clients: u32,
    /// Its window.
    pub size: TerminalSize,
}

/// What a terminal runs, when an attach opens it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOpen {
    /// Program and arguments; never empty. No shell runs unless the program is one.
    pub argv: Vec<String>,
    /// Where it runs: absolute; the guest user's home when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Variables added to its environment, such as `TERM`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// How many bytes of its latest output it keeps for clients that attach: 1 to 4 MiB.
    pub scrollback: u32,
}

/// What a client sends on a terminal's WebSocket, as text. What it types goes as binary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalRequest {
    /// The first message: this client's window, and how to open the terminal if it isn't
    /// open. Without `open`, a terminal that isn't open closes the WebSocket with `4404`.
    Attach {
        /// This client's window.
        size: TerminalSize,
        /// What to run if the terminal isn't open.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        open: Option<TerminalOpen>,
    },
    /// This client's window changed.
    Resize {
        /// Its size now.
        size: TerminalSize,
    },
}

/// How an attach found its terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Attachment {
    /// It opened it.
    Opened,
    /// It was open already.
    Joined,
}

/// What the server sends on a terminal's WebSocket, as text. What the program writes comes as
/// binary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalReply {
    /// The first message, once attached: then comes what the terminal kept.
    Attached {
        /// Whether this attach opened it.
        attachment: Attachment,
        /// Its program's process id in the guest.
        pid: u32,
    },
    /// Its program exited, or the terminal was closed. The server closes the WebSocket next.
    Exited {
        /// The exit code: `128 + n` when signal `n` ended it.
        code: i32,
    },
}

/// The close codes of a terminal's or a port's WebSocket, past the handshake: `4000` and the
/// HTTP status the failure would have had.
pub mod close {
    /// The first message wasn't an attach, or a message or value isn't valid.
    pub const INVALID: u16 = 4400;
    /// The terminal isn't open, and the attach didn't say how to open it; or the program to
    /// open it with isn't there.
    pub const NOT_FOUND: u16 = 4404;
    /// The guest agent detached this client, which read too slowly; it may attach again.
    pub const DETACHED: u16 = 4410;
    /// The guest agent failed.
    pub const GUEST_FAILED: u16 = 4502;
}

/// A TCP port something listens on in an environment's guest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListeningPortView {
    /// The port.
    pub port: u16,
    /// The address it listens on, such as `0.0.0.0` or `127.0.0.1`.
    pub address: std::net::IpAddr,
    /// The process listening, when it is the guest user's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Its program's name, when it is the guest user's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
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
    /// `409`: a create would go over one of the host's limits, or the host hasn't the memory to
    /// create or start the environment now.
    CapacityExceeded,
    /// `409`: the image is kept, since aliases point to it or environments use it.
    ImageInUse,
    /// `409`: the profile is kept, since templates name it.
    ProfileInUse,
    /// `409`: the profile has no revision whose drive is ready yet.
    ProfileNotReady,
    /// `409`: the environment's VM isn't running, so its guest can't be reached.
    EnvironmentNotRunning,
    /// `502`: the worker failed.
    WorkerFailed,
    /// `502`: the environment's guest agent couldn't be reached, or failed.
    GuestFailed,
    /// `503`: the worker didn't answer.
    WorkerUnavailable,
    /// `409`: the caller has a secret of that variable already.
    SecretExists,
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
            | Self::ImageInUse
            | Self::ProfileInUse
            | Self::ProfileNotReady
            | Self::EnvironmentNotRunning
            | Self::SecretExists => StatusCode::CONFLICT,
            Self::WorkerFailed | Self::GuestFailed => StatusCode::BAD_GATEWAY,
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
            Self::ProfileInUse => "profile_in_use",
            Self::ProfileNotReady => "profile_not_ready",
            Self::EnvironmentNotRunning => "environment_not_running",
            Self::WorkerFailed => "worker_failed",
            Self::GuestFailed => "guest_failed",
            Self::WorkerUnavailable => "worker_unavailable",
            Self::SecretExists => "secret_exists",
            Self::Internal => "internal",
        })
    }
}

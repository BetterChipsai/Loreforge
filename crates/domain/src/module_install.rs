//! What the module manager shows of a module's install (ADR-152, ADR-153, ADR-155, ADR-158): the
//! install's state, its job and steps, the parts modules share, and what an install needs. The
//! same views serve every module the manager installs, in every build, the ones a release lists
//! included (ADR-163). DM only: a handler needs an [`AdminGrant`], which only a DM's own session
//! gets (never a player, never a DM viewing as one).
//!
//! The views mirror the manager's answers in camelCase. The server converts them field by field,
//! so nothing the manager adds can pass through.

use serde::Serialize;
use time::OffsetDateTime;

use crate::admin::AdminGrant;
use crate::visibility::Projected;

mod sealed {
    pub trait Sealed {}
}

/// The install views: the only ones [`project_module_install`] accepts. Sealed.
pub trait ModuleInstallView: sealed::Sealed {}

macro_rules! install_views {
    ($($ty:ty),* $(,)?) => {
        $(
            impl sealed::Sealed for $ty {}
            impl ModuleInstallView for $ty {}
        )*
    };
}

install_views!(
    ModuleInstallerView,
    ModulePreflightView,
    ListedModulesView,
    ModuleCheckView,
);

/// An install view, for the DM holding the grant.
pub fn project_module_install<T: ModuleInstallView>(_grant: &AdminGrant, view: T) -> Projected<T> {
    Projected::new(view)
}

/// What the module manager shows of a module's install: Sourcebooks's, the Assistant's model
/// server's, or that of a module a release lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModuleInstallerView {
    /// Whether the manager answered. When it didn't, nothing below is known.
    pub reachable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<ModuleInstallState>,
    /// The books and their index.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library: Option<ModuleStoredView>,
    /// The downloaded models, the language model included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<ModuleStoredView>,
    /// The install, update or uninstall running now, or the last one since the manager started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<ModuleInstallJobView>,
    /// The shared parts the module needs, such as the language model server, and who else uses
    /// them. Empty when the manager says nothing of them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<ModuleComponentView>,
    /// Its versions, for a module that comes with the releases (ADR-163).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listed: Option<ListedModuleView>,
}

/// The modules that come with the releases and that this Loreforge has pages for (ADR-163).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ListedModulesView {
    /// Their keys, such as `sourcebooks`.
    pub modules: Vec<String>,
}

/// The versions of a module that comes with the releases: the one that is installed, and the one
/// in the newest module list the manager accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ListedModuleView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    /// The version an install or update brings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listed_version: Option<String>,
    pub update_available: bool,
    /// Why it can't be installed or updated, when that is known already.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<ModuleProblem>,
    /// It isn't published: whoever runs the server is trying it.
    pub trial: bool,
    /// The manager's module list is older than the Loreforge that runs, so there may be a newer
    /// version. The check before an install or update fetches the current list.
    pub list_outdated: bool,
    /// Whether Loreforge uses the module as it is installed. When not (its data folder is newer
    /// than the module, say), installing the module again fixes that.
    pub in_use: bool,
}

/// Why a module that comes with the releases can't be installed or updated here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum ModuleProblem {
    /// The module needs a newer module manager.
    ManagerTooOld,
    /// The release has no image for this server's processor.
    NoImage,
    /// The release doesn't list the module.
    NotListed,
    /// Loreforge has no signed module list for the version that runs, and `UPDATE_CHECK=off` keeps
    /// it from asking GitHub.
    ChecksOff,
    /// The Loreforge that runs isn't a published release, so there is no module list for it.
    NoRelease,
    /// A reason this version doesn't know.
    Other,
}

/// The check before an install or update of a module that comes with the releases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModuleCheckView {
    /// Why it can't be installed or updated. Without one, `needs` says what it takes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<ModuleProblem>,
    /// The version an install or update brings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Whether that differs from what is installed. False when nothing is.
    pub update_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs: Option<ModulePreflightView>,
}

/// A part several modules share, as Docker shows it: the language model server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModuleComponentView {
    pub key: String,
    /// Its container exists.
    pub present: bool,
    pub running: bool,
    /// The image it was created from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Its image is older than the default language model needs (Ollama 0.40.18, ADR-159).
    pub outdated: bool,
    /// It was created with a GPU.
    pub gpu: bool,
    /// It is reachable by the alias `ollama` on the Assistant's network.
    pub on_gateway: bool,
    /// The other installed modules that need it.
    pub used_by: Vec<String>,
}

impl ModuleInstallerView {
    /// The manager didn't answer.
    pub fn unreachable() -> Self {
        Self {
            reachable: false,
            state: None,
            library: None,
            models: None,
            job: None,
            components: Vec::new(),
            listed: None,
        }
    }
}

/// The install as Docker shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum ModuleInstallState {
    NotInstalled,
    Installing,
    Updating,
    Uninstalling,
    /// Running, while its health check hasn't passed yet.
    Starting,
    Installed,
    /// Some of its containers are missing, stopped or unhealthy.
    Failed,
}

/// Data the module keeps on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModuleStoredView {
    /// Whether it is there.
    pub present: bool,
    /// Whether it is a folder on the host (`RAG_PDF_DIR`, `RAG_MODELS_DIR`), which an uninstall
    /// never deletes.
    pub host_folder: bool,
}

/// An install, update or uninstall, with its steps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModuleInstallJobView {
    pub action: ModuleInstallAction,
    pub state: ModuleInstallJobState,
    pub steps: Vec<ModuleInstallStepView>,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub finished_at: Option<OffsetDateTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ModuleInstallErrorView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum ModuleInstallAction {
    Install,
    Update,
    Uninstall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum ModuleInstallJobState {
    Running,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModuleInstallStepView {
    pub name: ModuleInstallStep,
    pub state: ModuleInstallStepState,
    /// How far a download or build is, where Docker says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    /// Why it was skipped, or what it left in place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<ModuleInstallNote>,
}

/// The steps of an install (`check` … `start`) and of an uninstall (`stop` … `images`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum ModuleInstallStep {
    Check,
    Build,
    Pull,
    Create,
    Models,
    LanguageModel,
    Start,
    Stop,
    Library,
    Images,
    /// A step this version doesn't know.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum ModuleInstallStepState {
    Pending,
    Running,
    Done,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum ModuleInstallNote {
    /// Nothing to do.
    NotNeeded,
    /// Kept, as asked.
    Kept,
    /// Kept, because another module still uses it.
    Shared,
    /// The image stays: other containers use it.
    ImageKept,
    /// A folder on the host, which is never deleted.
    HostFolderKept,
    /// An existing model server whose version couldn't be read from its tag.
    ImageUnverified,
    /// Docker is older than 28, so the module can reach other services on the server.
    NetworkNotIsolated,
    Other,
}

/// Why an install, update or uninstall failed, with the last lines Docker printed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModuleInstallErrorView {
    pub code: ModuleInstallError,
    pub step: ModuleInstallStep,
    pub detail: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum ModuleInstallError {
    BuildFailed,
    PullFailed,
    ModelsFailed,
    LanguageModelFailed,
    StartFailed,
    RemoveFailed,
    InsufficientDisk,
    DockerUnavailable,
    /// The manager can't tell its Compose project (`MODMAN_PROJECT`).
    ProjectUnknown,
    /// The model server that is there is older than the Assistant needs (0.8.0).
    OllamaOutdated,
    /// The model server that is there isn't on the Assistant's network under the alias `ollama`.
    OllamaNetwork,
    /// `MODULE_FOLDERS` names a data folder the module doesn't have.
    FolderUnknown,
    /// The new version didn't start properly, and the one before runs again.
    UpdateRolledBack,
    /// The new version didn't start properly, and the one before couldn't be brought back.
    RollbackFailed,
    Other,
}

/// What an install needs, checked before it starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModulePreflightView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker_version: Option<String>,
    /// Whether the module's containers get the NVIDIA GPU.
    pub gpu: bool,
    /// Free space where Docker keeps images and volumes, where it can be told.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    /// About how much the install downloads and builds.
    pub needed_bytes: u64,
    /// Whether that fits; also true when the free space can't be told.
    pub enough_space: bool,
    /// What the install would take over as it is instead of fetching again.
    pub existing: ModuleExistingView,
    /// The shared parts the module needs, and who else uses them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<ModuleComponentView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModuleExistingView {
    pub containers: bool,
    pub image: bool,
    pub library: bool,
    pub models: bool,
}

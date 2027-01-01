//! The module manager's client (ADR-152) and the one-click installs it serves (ADR-153,
//! ADR-155, ADR-158): the Assistant's model server in every build, and Sourcebooks in a build
//! with the module (feature `rag`), and in every build the modules that come with the releases
//! (ADR-163, [`listed`]). [`follow`] settles a module's row when the manager's install, update or
//! uninstall ends.
//!
//! The manager answers on the internal network `modman` with a bearer token it keeps in a file on
//! the volume both containers mount (`MODMAN_TOKEN_FILE`). The file is read for every call, since
//! the manager makes it on its own first start. Its answers are read up to 1 MiB and converted
//! field by field into the module's views; anything unknown becomes `other`.
//!
//! The row is the module's switch ([`crate::chat::module`], `rag::module`): an install sets it to
//! `installing`, an update too, and an uninstall to `uninstalling` (both off), in the same write
//! as the manager accepts the job. The follower then asks the manager until the job has ended and sets
//! `installed`, `failed` or `not_installed`. It runs once per server, starts with the job and
//! again at startup, and gives way to a DM's own change of the row. The manager runs one job at a
//! time, so one follower serves every module.
//!
//! For the Assistant the follower also tells the chat whether the manager has the model server
//! set up (`Chat::set_managed_installed`) and has the chat choose its model again. That is false
//! until the manager has answered once: "set up" is never assumed.

pub mod config;
mod follow;
pub mod listed;
pub mod token;

pub use follow::{follow, settle};

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::StatusCode;
use loreforge_domain::module_install::{
    ModuleComponentView, ModuleExistingView, ModuleInstallAction, ModuleInstallError, ModuleInstallErrorView,
    ModuleInstallJobState, ModuleInstallJobView, ModuleInstallNote, ModuleInstallState, ModuleInstallStep,
    ModuleInstallStepState, ModuleInstallStepView, ModuleInstallerView, ModulePreflightView,
    ModuleStoredView,
};
use reqwest::{Method, RequestBuilder};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use url::Url;

use self::config::InstallerSettings;
use self::listed::Listed;
use crate::app::AppState;
use crate::http::ApiError;
use crate::repo::modules;

/// A module's row while the manager installs it.
pub const INSTALLING: &str = "installing";
/// A module's row while the manager removes it.
pub const UNINSTALLING: &str = "uninstalling";

/// Whether a module's row says the manager is at work.
pub fn waiting(stored: Option<&str>) -> bool {
    matches!(stored, Some(INSTALLING | UNINSTALLING))
}

const MIB: u64 = 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
/// The pre-check asks Docker for its version, the free space and the images.
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(60);
/// Starting a job: the manager only records it and answers.
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// The most lines of Docker's output passed on with a failure, and their longest.
const MAX_DETAIL_LINES: usize = 20;
const MAX_DETAIL_CHARS: usize = 500;

/// Why a call to the module manager failed. Logged, never sent.
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("the module manager's token can't be read from {path}: {reason} ({hint})")]
    NoToken {
        path: String,
        reason: String,
        hint: &'static str,
    },
    #[error("could not reach the module manager: {0}")]
    Transport(reqwest::Error),
    #[error("the module manager did not answer in time")]
    Timeout,
    #[error("the module manager refused its token: is MODMAN_TOKEN_FILE the file the manager writes?")]
    Unauthorized,
    #[error("another install or uninstall is running")]
    Busy,
    #[error("the module manager answered {status} ({code}): {message}")]
    Refused {
        status: StatusCode,
        code: String,
        message: String,
    },
    #[error("the module manager's answer isn't understood: {0}")]
    Malformed(String),
}

/// What to look at when the token file can't be read, for the log.
fn token_hint(kind: std::io::ErrorKind) -> &'static str {
    match kind {
        std::io::ErrorKind::NotFound => "the manager makes it on its first start: is it running?",
        // The file is mode 0640 for group 10001, which the compose file's loreforge service joins.
        std::io::ErrorKind::PermissionDenied => {
            "Loreforge must be in the file's group: group_add 10001 on the loreforge service"
        }
        _ => "is the manager running?",
    }
}

impl Failure {
    fn transport(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            Self::Timeout
        } else {
            Self::Transport(err.without_url())
        }
    }

    /// The error this API answers with: `busy` while another job runs, otherwise the manager is
    /// unavailable (logged with the reason).
    pub fn into_api(self) -> ApiError {
        match self {
            Self::Busy => busy(),
            Self::Refused { code, .. } if code == "unknown_module" => {
                tracing::error!("the module manager doesn't know this module: is it older than Loreforge?");
                manager_too_old()
            }
            // A manager from before ADR-161 refuses the field that names the model.
            Self::Refused { code, message, .. }
                if code == "bad_request" && message.contains("unknown field") =>
            {
                tracing::error!(%message, "the module manager can't download a chosen model: is it older than Loreforge?");
                manager_too_old()
            }
            Self::Refused { code, message, .. } if code == "invalid_model" => {
                tracing::error!(%message, "the module manager refused the model's name");
                ApiError::assistant_local_model_invalid()
            }
            other => {
                tracing::error!(error = %other, "the module manager is unavailable");
                manager_unavailable()
            }
        }
    }
}

/// An install or uninstall is running.
pub fn busy() -> ApiError {
    ApiError::conflict(
        "busy",
        "A module is being installed or removed. Wait until that has finished.",
    )
}

/// The manager is older than this server and doesn't know the module.
fn manager_too_old() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
        "The module manager is too old to install this module. Rebuild the module manager image.",
    )
}

/// The modules the manager installs for Loreforge: the Assistant's model server in every build,
/// Sourcebooks in a build with the module, and the ones that come with the releases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Managed {
    #[cfg(feature = "rag")]
    Sourcebooks,
    Assistant,
    Listed(Listed),
}

impl Managed {
    #[cfg(feature = "rag")]
    const BUILT_IN: [Self; 2] = [Self::Sourcebooks, Self::Assistant];
    #[cfg(not(feature = "rag"))]
    const BUILT_IN: [Self; 1] = [Self::Assistant];

    /// Every module this server knows.
    pub fn all(state: &AppState) -> Vec<Self> {
        let listed = listed::known(state).into_iter().map(Self::Listed);
        Self::BUILT_IN.into_iter().chain(listed).collect()
    }

    /// The module's key at the manager.
    pub const fn key(self) -> &'static str {
        match self {
            #[cfg(feature = "rag")]
            Self::Sourcebooks => crate::rag::module::KEY,
            Self::Assistant => crate::chat::module::KEY,
            Self::Listed(listed) => listed.key(),
        }
    }

    /// The row of the `modules` table that is its switch. The same word as the key.
    pub const fn row(self) -> &'static str {
        self.key()
    }
}

/// Whether the manager is at work on any module: it runs one job at a time.
pub async fn any_waiting(state: &AppState, conn: &mut sqlx::SqliteConnection) -> Result<bool, sqlx::Error> {
    for managed in Managed::all(state) {
        if waiting(modules::find_state(&mut *conn, managed.row()).await?.as_deref()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The module manager, or 503 when this server has none.
pub fn installer(state: &AppState) -> Result<&Installer, ApiError> {
    state.installer().ok_or_else(manager_unavailable)
}

/// What the manager shows of a module, with its row settled if its job has ended;
/// `reachable: false` when it doesn't answer. A job still running gets a follower, should none
/// run (after a restart).
pub async fn observe(
    state: &AppState,
    installer: &Installer,
    managed: Managed,
) -> Result<ModuleInstallerView, ApiError> {
    Ok(ask(state, installer, managed)
        .await?
        .map_or_else(ModuleInstallerView::unreachable, shown))
}

/// The manager's status of a module, with its row settled; `None` when it doesn't answer.
async fn ask(state: &AppState, installer: &Installer, managed: Managed) -> Result<Option<Status>, ApiError> {
    // Asking and settling are one turn, so an answer is never applied after a newer one.
    let turn = installer.turn().await;
    let status = match installer.status(managed).await {
        Ok(status) => status,
        Err(err) => {
            drop(turn);
            tracing::warn!(error = %err, "the module manager is unavailable");
            return Ok(None);
        }
    };
    let waits = settle(state, managed, &status).await;
    drop(turn);
    if waits? {
        follow(state);
    }
    Ok(Some(status))
}

fn shown(status: Status) -> ModuleInstallerView {
    status.into_view().unwrap_or_else(|err| {
        tracing::warn!(error = %err, "the module manager's status isn't understood");
        ModuleInstallerView::unreachable()
    })
}

/// The installer as a job has just started.
pub fn started(job: Job, state: ModuleInstallState) -> ModuleInstallerView {
    match job.into_view() {
        Ok(job) => ModuleInstallerView {
            reachable: true,
            state: Some(state),
            library: None,
            models: None,
            job: Some(job),
            components: Vec::new(),
            listed: None,
        },
        Err(err) => {
            tracing::warn!(error = %err, "the module manager's job isn't understood");
            ModuleInstallerView::unreachable()
        }
    }
}

/// This server has no module manager, or it doesn't answer.
pub fn manager_unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
        "Loreforge can't reach the module manager on this server.",
    )
}

// ---- what the manager sends ---------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    state: String,
    library: Stored,
    models: Stored,
    job: Option<Job>,
    #[serde(default)]
    components: Vec<Component>,
    /// Only for a module that comes with the releases.
    listed: Option<listed::ListedStatus>,
}

/// A shared part (the model server) as the manager shows it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Component {
    key: String,
    #[serde(default)]
    present: bool,
    #[serde(default)]
    running: bool,
    image: Option<String>,
    #[serde(default)]
    outdated: bool,
    #[serde(default)]
    gpu: bool,
    #[serde(default)]
    on_gateway: bool,
    #[serde(default)]
    used_by: Vec<String>,
}

const MAX_COMPONENTS: usize = 8;

fn components(components: Vec<Component>) -> Vec<ModuleComponentView> {
    components
        .into_iter()
        .take(MAX_COMPONENTS)
        .map(|part| ModuleComponentView {
            key: part.key.chars().take(40).collect(),
            present: part.present,
            running: part.running,
            image: part.image.map(|image| image.chars().take(200).collect()),
            outdated: part.outdated,
            gpu: part.gpu,
            on_gateway: part.on_gateway,
            used_by: part
                .used_by
                .into_iter()
                .take(MAX_COMPONENTS)
                .map(|key| key.chars().take(40).collect())
                .collect(),
        })
        .collect()
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    present: bool,
    host_folder: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    action: String,
    state: String,
    #[serde(default)]
    steps: Vec<Step>,
    started_at: u64,
    finished_at: Option<u64>,
    error: Option<JobError>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    name: String,
    state: String,
    percent: Option<u8>,
    note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobError {
    code: String,
    step: String,
    #[serde(default)]
    detail: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preflight {
    docker_version: Option<String>,
    gpu: bool,
    free_bytes: Option<u64>,
    needed_bytes: u64,
    enough_space: bool,
    existing: Existing,
    #[serde(default)]
    components: Vec<Component>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Existing {
    containers: bool,
    image: bool,
    library: bool,
    models: bool,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    code: String,
    #[serde(default)]
    message: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InstallRequest<'a> {
    /// The Assistant's install has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<&'a str>,
    /// The language model to download instead of the module's own (the Assistant's, ADR-161).
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
    /// Its size, when it isn't on the model server yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    model_bytes: Option<u64>,
}

/// The model an install downloads (ADR-161): the DM's pick or the host's `ASSISTANT_MODEL`, which
/// the Assistant and Sourcebooks share, and its size when Loreforge knows it is missing.
#[derive(Debug, Clone, Copy)]
pub struct ModelDownload<'a> {
    pub name: &'a str,
    pub bytes: Option<u64>,
}

/// The model an install downloads (ADR-161): the DM's pick, or the host's `ASSISTANT_MODEL`, and
/// its size from the model list while the module manager's model server doesn't list it yet.
pub async fn model_download(state: &AppState) -> Result<(String, Option<u64>), ApiError> {
    let model = crate::chat::module::load_inputs(state).await?.tuning_now().model;
    let size = loreforge_domain::local_models::by_tag(&model).map(|entry| entry.download_bytes);
    let managed = state.chat.managed_url();
    let there = crate::chat::ollama::list_models(&managed)
        .await
        .is_some_and(|names| {
            names
                .iter()
                .any(|name| crate::chat::ollama::same_model(name, &model))
        });
    Ok((model, size.filter(|_| !there)))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UninstallRequest {
    delete_library: bool,
    delete_models: bool,
}

fn malformed(what: &str, value: &str) -> Failure {
    Failure::Malformed(format!(
        "unknown {what} {:?}",
        value.chars().take(40).collect::<String>()
    ))
}

fn install_state(state: &str) -> Result<ModuleInstallState, Failure> {
    Ok(match state {
        "not_installed" => ModuleInstallState::NotInstalled,
        "installing" => ModuleInstallState::Installing,
        "updating" => ModuleInstallState::Updating,
        "uninstalling" => ModuleInstallState::Uninstalling,
        "starting" => ModuleInstallState::Starting,
        "installed" => ModuleInstallState::Installed,
        "failed" => ModuleInstallState::Failed,
        other => return Err(malformed("state", other)),
    })
}

fn step_name(name: &str) -> ModuleInstallStep {
    match name {
        "check" => ModuleInstallStep::Check,
        "build" => ModuleInstallStep::Build,
        "pull" => ModuleInstallStep::Pull,
        "create" => ModuleInstallStep::Create,
        "models" => ModuleInstallStep::Models,
        "language_model" => ModuleInstallStep::LanguageModel,
        "start" => ModuleInstallStep::Start,
        "stop" => ModuleInstallStep::Stop,
        "library" => ModuleInstallStep::Library,
        "images" => ModuleInstallStep::Images,
        _ => ModuleInstallStep::Other,
    }
}

fn step_state(state: &str) -> Result<ModuleInstallStepState, Failure> {
    Ok(match state {
        "pending" => ModuleInstallStepState::Pending,
        "running" => ModuleInstallStepState::Running,
        "done" => ModuleInstallStepState::Done,
        "skipped" => ModuleInstallStepState::Skipped,
        "failed" => ModuleInstallStepState::Failed,
        other => return Err(malformed("step state", other)),
    })
}

fn note(note: &str) -> ModuleInstallNote {
    match note {
        "not_needed" => ModuleInstallNote::NotNeeded,
        "kept" => ModuleInstallNote::Kept,
        "shared" => ModuleInstallNote::Shared,
        "image_unverified" => ModuleInstallNote::ImageUnverified,
        "image_kept" => ModuleInstallNote::ImageKept,
        "host_folder_kept" => ModuleInstallNote::HostFolderKept,
        "network_not_isolated" => ModuleInstallNote::NetworkNotIsolated,
        _ => ModuleInstallNote::Other,
    }
}

fn error_code(code: &str) -> ModuleInstallError {
    match code {
        "build_failed" => ModuleInstallError::BuildFailed,
        "pull_failed" => ModuleInstallError::PullFailed,
        "models_failed" => ModuleInstallError::ModelsFailed,
        "language_model_failed" => ModuleInstallError::LanguageModelFailed,
        "start_failed" => ModuleInstallError::StartFailed,
        "remove_failed" => ModuleInstallError::RemoveFailed,
        "insufficient_disk" => ModuleInstallError::InsufficientDisk,
        "docker_unavailable" => ModuleInstallError::DockerUnavailable,
        "project_unknown" => ModuleInstallError::ProjectUnknown,
        "ollama_outdated" => ModuleInstallError::OllamaOutdated,
        "ollama_network" => ModuleInstallError::OllamaNetwork,
        "folder_unknown" => ModuleInstallError::FolderUnknown,
        "update_rolled_back" => ModuleInstallError::UpdateRolledBack,
        "rollback_failed" => ModuleInstallError::RollbackFailed,
        _ => ModuleInstallError::Other,
    }
}

fn instant(ms: u64) -> Result<OffsetDateTime, Failure> {
    i64::try_from(ms)
        .ok()
        .and_then(|ms| OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok())
        .ok_or_else(|| Failure::Malformed(format!("bad time {ms}")))
}

impl Job {
    fn action(&self) -> Option<ModuleInstallAction> {
        match self.action.as_str() {
            "install" => Some(ModuleInstallAction::Install),
            "update" => Some(ModuleInstallAction::Update),
            "uninstall" => Some(ModuleInstallAction::Uninstall),
            _ => None,
        }
    }

    fn job_state(&self) -> Option<ModuleInstallJobState> {
        match self.state.as_str() {
            "running" => Some(ModuleInstallJobState::Running),
            "succeeded" => Some(ModuleInstallJobState::Succeeded),
            "failed" => Some(ModuleInstallJobState::Failed),
            _ => None,
        }
    }

    pub fn into_view(self) -> Result<ModuleInstallJobView, Failure> {
        let action = self.action().ok_or_else(|| malformed("action", &self.action))?;
        let state = self
            .job_state()
            .ok_or_else(|| malformed("job state", &self.state))?;
        let steps = self
            .steps
            .iter()
            .map(|step| {
                Ok(ModuleInstallStepView {
                    name: step_name(&step.name),
                    state: step_state(&step.state)?,
                    percent: step.percent.map(|percent| percent.min(100)),
                    note: step.note.as_deref().map(note),
                })
            })
            .collect::<Result<_, Failure>>()?;
        let error = self.error.map(|error| ModuleInstallErrorView {
            code: error_code(&error.code),
            step: step_name(&error.step),
            detail: error
                .detail
                .iter()
                .rev()
                .take(MAX_DETAIL_LINES)
                .rev()
                .map(|line| line.chars().take(MAX_DETAIL_CHARS).collect())
                .collect(),
        });
        Ok(ModuleInstallJobView {
            action,
            state,
            steps,
            started_at: instant(self.started_at)?,
            finished_at: self.finished_at.map(instant).transpose()?,
            error,
        })
    }
}

impl Stored {
    fn view(self) -> ModuleStoredView {
        ModuleStoredView {
            present: self.present,
            host_folder: self.host_folder,
        }
    }
}

impl Status {
    /// Whether `module` also uses the language model server (ADR-161: its models stay).
    /// Whether the module manager's model server is there, whichever module it was installed for.
    pub fn model_server_present(&self) -> bool {
        self.components
            .iter()
            .any(|component| component.key == "ollama" && component.present)
    }

    pub fn shares_model_server_with(&self, module: &str) -> bool {
        self.components
            .iter()
            .any(|component| component.key == "ollama" && component.used_by.iter().any(|m| m == module))
    }

    pub fn into_view(self) -> Result<ModuleInstallerView, Failure> {
        Ok(ModuleInstallerView {
            reachable: true,
            state: Some(install_state(&self.state)?),
            library: Some(self.library.view()),
            models: Some(self.models.view()),
            job: self.job.map(Job::into_view).transpose()?,
            components: components(self.components),
            // It needs more than the status: see `listed::observe`.
            listed: None,
        })
    }

    /// Whether the module runs: installed, or starting until its health check passes.
    pub fn runs(&self) -> bool {
        matches!(self.state.as_str(), "installed" | "starting")
    }

    fn job_running(&self) -> bool {
        self.job.as_ref().is_some_and(|job| job.state == "running")
    }
}

impl Preflight {
    pub fn into_view(self) -> ModulePreflightView {
        ModulePreflightView {
            docker_version: self
                .docker_version
                .map(|version| version.chars().take(40).collect()),
            gpu: self.gpu,
            free_bytes: self.free_bytes,
            needed_bytes: self.needed_bytes,
            enough_space: self.enough_space,
            existing: ModuleExistingView {
                containers: self.existing.containers,
                image: self.existing.image,
                library: self.existing.library,
                models: self.existing.models,
            },
            components: components(self.components),
        }
    }
}

/// What the row becomes once the manager's job has ended: `None` while it runs, and for a row
/// that isn't waiting for one. A job the manager no longer knows (it was restarted) is judged by
/// what Docker shows. `keep_on` (the Assistant was on when the job started, and the
/// cloud model powers it) leaves the Assistant on after a removal that worked and after a failed
/// install or uninstall: the row stays `installed` and the failure shows in the installer view's
/// job. Started while off, a failure ends `failed` and a removal `not_installed`; an install that
/// worked ends `installed` either way. A module that comes with the releases may still run after a
/// job that failed (the manager brings the version before back): it is `installed` then.
pub fn settled_for(managed: Managed, row: &str, status: &Status, keep_on: bool) -> Option<&'static str> {
    if status.job_running() {
        return None;
    }
    let last = status
        .job
        .as_ref()
        .and_then(|job| Some((job.action()?, job.job_state()?)));
    let listed = matches!(managed, Managed::Listed(_));
    match row {
        INSTALLING => Some(match last {
            Some((
                ModuleInstallAction::Install | ModuleInstallAction::Update,
                ModuleInstallJobState::Succeeded,
            )) => "installed",
            Some((ModuleInstallAction::Install, ModuleInstallJobState::Failed)) if !listed => {
                failed(managed, keep_on)
            }
            _ if status.runs() => "installed",
            _ => failed(managed, keep_on),
        }),
        UNINSTALLING => Some(if removal_worked(status) {
            removed(managed, keep_on)
        } else if listed && status.runs() {
            "installed"
        } else {
            failed(managed, keep_on)
        }),
        _ => None,
    }
}

/// Whether the uninstall that the row waits for removed the model server: the last job is an
/// uninstall that succeeded, or (no such job, say the manager was restarted) Docker shows nothing.
pub fn removal_worked(status: &Status) -> bool {
    match status
        .job
        .as_ref()
        .and_then(|job| Some((job.action()?, job.job_state()?)))
    {
        Some((ModuleInstallAction::Uninstall, ModuleInstallJobState::Succeeded)) => true,
        Some((ModuleInstallAction::Uninstall, ModuleInstallJobState::Failed)) => false,
        _ => status.state == "not_installed",
    }
}

/// The row after a job that failed: the Assistant stays on when `keep_on`.
fn failed(managed: Managed, keep_on: bool) -> &'static str {
    if managed == Managed::Assistant && keep_on {
        "installed"
    } else {
        "failed"
    }
}

/// The row after a removal that worked.
fn removed(managed: Managed, keep_on: bool) -> &'static str {
    if managed == Managed::Assistant && keep_on {
        "installed"
    } else {
        "not_installed"
    }
}

// ---- the client ---------------------------------------------------------------------------------

/// Loreforge's client for the module manager.
pub struct Installer {
    http: reqwest::Client,
    base: Url,
    token_file: std::path::PathBuf,
    /// Whether a follower runs.
    following: Arc<AtomicBool>,
    /// Whether the manager has answered about the Assistant's model server since the start.
    managed_known: AtomicBool,
    /// Whether an unanswered passive probe was logged already.
    probe_logged: AtomicBool,
    follow_every: std::sync::Mutex<Duration>,
    /// Wakes a follower that sleeps, so a job that starts meanwhile is followed at once.
    wake: tokio::sync::Notify,
    /// Held while one answer is fetched and settled (see [`Installer::turn`]).
    turn: tokio::sync::Mutex<()>,
    /// The modules that come with the releases and that this Loreforge has pages for.
    listed: std::sync::Mutex<Vec<Listed>>,
    /// Whether the running version's module list may still have to go to the manager.
    list_due: AtomicBool,
    /// The listed modules the manager was asked about since the start: the question has it put
    /// Loreforge's container, which may be a new one, on the module's network again.
    joined: std::sync::Mutex<Vec<Listed>>,
}

impl fmt::Debug for Installer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Installer")
            .field("base", &self.base.as_str())
            .finish_non_exhaustive()
    }
}

impl Installer {
    pub fn new(settings: &InstallerSettings) -> Self {
        let http = crate::net::client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .connect_timeout(CONNECT_TIMEOUT)
            .pool_idle_timeout(Duration::from_secs(30))
            .user_agent(format!("loreforge-installer/{}", crate::version::current()))
            .build()
            .expect("the installer's client always builds");
        let listed = Listed::known();
        Self {
            http,
            list_due: AtomicBool::new(!listed.is_empty()),
            listed: std::sync::Mutex::new(listed),
            joined: std::sync::Mutex::new(Vec::new()),
            base: settings.url.clone(),
            token_file: settings.token_file.clone(),
            following: Arc::new(AtomicBool::new(false)),
            managed_known: AtomicBool::new(false),
            probe_logged: AtomicBool::new(false),
            follow_every: std::sync::Mutex::new(follow::FOLLOW_EVERY),
            wake: tokio::sync::Notify::new(),
            turn: tokio::sync::Mutex::new(()),
        }
    }

    /// The turn to ask the manager about a module and settle the row from the answer. Without it
    /// two callers (the follower and a DM's view) could apply their answers in the other order
    /// than the manager gave them, and an older one (`uninstalling`) would overwrite a newer one.
    /// Held across the manager's answer (which has its own timeout) and the settling, never
    /// across anything else: take no database write lock before it.
    async fn turn(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.turn.lock().await
    }

    /// How often the follower asks while a job runs (tests: shorter).
    pub fn set_follow_interval(&self, every: Duration) {
        *self
            .follow_every
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = every;
    }

    fn follow_every(&self) -> Duration {
        *self
            .follow_every
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether the manager was asked about `listed` since the start.
    fn has_joined(&self, listed: Listed) -> bool {
        self.joined
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&listed)
    }

    fn note_joined(&self, listed: Listed) {
        let mut joined = self
            .joined
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !joined.contains(&listed) {
            joined.push(listed);
        }
    }

    /// The address of `/v1/<path>`.
    fn endpoint(&self, path: &[&str]) -> Url {
        let mut url = self.base.clone();
        if let Ok(mut segments) = url.path_segments_mut() {
            segments.pop_if_empty().push("v1").extend(path);
        }
        url
    }

    fn url(&self, managed: Managed, tail: &[&str]) -> Url {
        let mut path = vec!["modules", managed.key()];
        path.extend(tail);
        self.endpoint(&path)
    }

    async fn token(&self) -> Result<String, Failure> {
        let no_token = |reason: String, hint: &'static str| Failure::NoToken {
            path: self.token_file.display().to_string(),
            reason,
            hint,
        };
        let text = tokio::fs::read_to_string(&self.token_file)
            .await
            .map_err(|err| no_token(err.to_string(), token_hint(err.kind())))?;
        let token = text.trim();
        if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(token.to_owned())
        } else {
            Err(no_token(
                "it doesn't hold a token".to_owned(),
                "the manager makes it on its first start",
            ))
        }
    }

    async fn request(
        &self,
        method: Method,
        managed: Managed,
        tail: &[&str],
    ) -> Result<RequestBuilder, Failure> {
        self.authorized(method, self.url(managed, tail)).await
    }

    async fn authorized(&self, method: Method, url: Url) -> Result<RequestBuilder, Failure> {
        let token = self.token().await?;
        Ok(self.http.request(method, url).bearer_auth(token))
    }

    /// Sends a request and reads its JSON answer within `timeout`.
    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        request: RequestBuilder,
        timeout: Duration,
    ) -> Result<T, Failure> {
        let bytes = tokio::time::timeout(timeout, async {
            let response = request.send().await.map_err(Failure::transport)?;
            let status = response.status();
            let bytes = read_capped(response).await?;
            if status.is_success() {
                return Ok(bytes);
            }
            if status == StatusCode::UNAUTHORIZED {
                return Err(Failure::Unauthorized);
            }
            let (code, message) = serde_json::from_slice::<ErrorBody>(&bytes)
                .map(|body| {
                    (
                        body.error.code.chars().take(64).collect(),
                        body.error.message.chars().take(300).collect(),
                    )
                })
                .unwrap_or_default();
            if status == StatusCode::CONFLICT && code == "busy" {
                return Err(Failure::Busy);
            }
            Err(Failure::Refused {
                status,
                code,
                message,
            })
        })
        .await
        .map_err(|_| Failure::Timeout)??;
        serde_json::from_slice(&bytes).map_err(|err| Failure::Malformed(err.to_string()))
    }

    /// What the manager shows of a module. One that comes with the releases and that it doesn't
    /// know, because its list doesn't name it, isn't installed.
    pub async fn status(&self, managed: Managed) -> Result<Status, Failure> {
        let request = self.request(Method::GET, managed, &[]).await?;
        match self.call(request, STATUS_TIMEOUT).await {
            Err(Failure::Refused { code, .. })
                if code == "unknown_module" && matches!(managed, Managed::Listed(_)) =>
            {
                Ok(Status::absent())
            }
            answer => answer,
        }
    }

    /// What an install needs and would take over.
    pub async fn preflight(&self, managed: Managed) -> Result<Preflight, Failure> {
        self.preflight_for(managed, None).await
    }

    /// What an install needs when the model it downloads takes `model_bytes` (ADR-161).
    pub async fn preflight_for(
        &self,
        managed: Managed,
        model_bytes: Option<u64>,
    ) -> Result<Preflight, Failure> {
        let mut url = self.url(managed, &["preflight"]);
        if let Some(bytes) = model_bytes {
            url.query_pairs_mut()
                .append_pair("modelBytes", &bytes.to_string());
        }
        let request = self.authorized(Method::GET, url).await?;
        self.call(request, PREFLIGHT_TIMEOUT).await
    }

    /// Starts an install. Sourcebooks gets the service's token; the Assistant has none.
    pub async fn install(&self, managed: Managed, token: Option<&str>) -> Result<Job, Failure> {
        self.install_with(managed, token, None).await
    }

    /// Starts an install that downloads `model` (the Assistant's, ADR-161).
    pub async fn install_with(
        &self,
        managed: Managed,
        token: Option<&str>,
        model: Option<ModelDownload<'_>>,
    ) -> Result<Job, Failure> {
        let body = InstallRequest {
            token,
            model: model.map(|model| model.name),
            model_bytes: model.and_then(|model| model.bytes),
        };
        let request = self.request(Method::POST, managed, &["install"]).await?;
        self.call(with_json(request, &body)?, START_TIMEOUT).await
    }

    /// Starts an update of a module that comes with the releases, which keeps its token.
    pub async fn update(&self, listed: Listed, token: &str) -> Result<Job, Failure> {
        #[derive(Serialize)]
        struct UpdateRequest<'a> {
            token: &'a str,
        }
        let request = self
            .request(Method::POST, Managed::Listed(listed), &["update"])
            .await?;
        self.call(with_json(request, &UpdateRequest { token })?, START_TIMEOUT)
            .await
    }

    /// Starts an uninstall. The library and the models stay unless asked for.
    pub async fn uninstall(
        &self,
        managed: Managed,
        delete_library: bool,
        delete_models: bool,
    ) -> Result<Job, Failure> {
        let body = UninstallRequest {
            delete_library,
            delete_models,
        };
        let request = self.request(Method::POST, managed, &["uninstall"]).await?;
        self.call(with_json(request, &body)?, START_TIMEOUT).await
    }
}

fn with_json(request: RequestBuilder, body: &impl Serialize) -> Result<RequestBuilder, Failure> {
    let body = serde_json::to_vec(body).map_err(|err| Failure::Malformed(err.to_string()))?;
    Ok(request
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(body))
}

/// Reads a whole answer of at most 1 MiB.
async fn read_capped(mut response: reqwest::Response) -> Result<Bytes, Failure> {
    let too_large = || Failure::Malformed("the answer is too large".to_owned());
    if response.content_length().is_some_and(|length| length > MIB) {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(Failure::transport)? {
        if (body.len() + chunk.len()) as u64 > MIB {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(body))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The log says what to fix: a missing file means no manager yet, an unreadable one the group.
    #[test]
    fn a_token_that_cannot_be_read_names_the_likely_cause() {
        assert!(token_hint(std::io::ErrorKind::NotFound).contains("is it running"));
        let denied = Failure::NoToken {
            path: "/run/modman/token".to_owned(),
            reason: "Permission denied (os error 13)".to_owned(),
            hint: token_hint(std::io::ErrorKind::PermissionDenied),
        }
        .to_string();
        assert!(denied.contains("group_add 10001"), "{denied}");
        assert!(!denied.contains("is the manager running"), "{denied}");
    }

    /// Settles for a module without the cloud (what Sourcebooks always is).
    fn settled(row: &str, status: &Status) -> Option<&'static str> {
        settled_for(Managed::Assistant, row, status, false)
    }

    fn status(state: &str, job: Option<(&str, &str)>) -> Status {
        let job = job.map(|(action, state)| {
            json!({"id": 1, "module": "sourcebooks", "action": action, "state": state, "steps": [], "startedAt": 1})
        });
        serde_json::from_value(json!({
            "key": "sourcebooks",
            "state": state,
            "containers": [],
            "library": {"present": true, "hostFolder": false},
            "models": {"present": false, "hostFolder": false},
            "job": job,
        }))
        .expect("a status")
    }

    #[test]
    fn a_running_job_settles_nothing() {
        for row in ["installing", "uninstalling", "installed"] {
            assert_eq!(
                settled(row, &status("installing", Some(("install", "running")))),
                None
            );
            assert_eq!(
                settled(row, &status("uninstalling", Some(("uninstall", "running")))),
                None
            );
        }
    }

    #[test]
    fn an_install_ends_installed_or_failed() {
        let row = "installing";
        assert_eq!(
            settled(row, &status("starting", Some(("install", "succeeded")))),
            Some("installed")
        );
        assert_eq!(
            settled(row, &status("failed", Some(("install", "failed")))),
            Some("failed")
        );
        // The manager was restarted and forgot the job: Docker tells.
        assert_eq!(settled(row, &status("installed", None)), Some("installed"));
        assert_eq!(settled(row, &status("starting", None)), Some("installed"));
        assert_eq!(settled(row, &status("not_installed", None)), Some("failed"));
        assert_eq!(settled(row, &status("failed", None)), Some("failed"));
        // The last job was another one.
        assert_eq!(
            settled(row, &status("not_installed", Some(("uninstall", "succeeded")))),
            Some("failed")
        );
    }

    #[test]
    fn an_uninstall_ends_not_installed_or_failed() {
        let row = "uninstalling";
        assert_eq!(
            settled(row, &status("not_installed", Some(("uninstall", "succeeded")))),
            Some("not_installed")
        );
        assert_eq!(
            settled(row, &status("failed", Some(("uninstall", "failed")))),
            Some("failed")
        );
        assert_eq!(
            settled(row, &status("not_installed", None)),
            Some("not_installed")
        );
        assert_eq!(settled(row, &status("installed", None)), Some("failed"));
    }

    #[test]
    fn a_failed_assistant_job_leaves_a_cloud_assistant_installed() {
        let install = status("failed", Some(("install", "failed")));
        let uninstall = status("failed", Some(("uninstall", "failed")));
        for (keep_on, wanted) in [(true, "installed"), (false, "failed")] {
            assert_eq!(
                settled_for(Managed::Assistant, "installing", &install, keep_on),
                Some(wanted)
            );
            assert_eq!(
                settled_for(Managed::Assistant, "uninstalling", &uninstall, keep_on),
                Some(wanted)
            );
            // A job the manager forgot, and Docker shows nothing running.
            assert_eq!(
                settled_for(Managed::Assistant, "installing", &status("failed", None), keep_on),
                Some(wanted)
            );
            assert_eq!(
                settled_for(
                    Managed::Assistant,
                    "uninstalling",
                    &status("installed", None),
                    keep_on
                ),
                Some(wanted)
            );
        }
        // Sourcebooks has no cloud: a failure is a failure.
        #[cfg(feature = "rag")]
        assert_eq!(
            settled_for(Managed::Sourcebooks, "installing", &install, true),
            Some("failed")
        );
    }

    #[test]
    fn a_removal_that_worked_ends_not_installed_unless_the_assistant_stays_on() {
        let done = status("not_installed", Some(("uninstall", "succeeded")));
        let forgotten = status("not_installed", None);
        for status in [&done, &forgotten] {
            assert!(removal_worked(status));
            assert_eq!(
                settled_for(Managed::Assistant, "uninstalling", status, false),
                Some("not_installed")
            );
            assert_eq!(
                settled_for(Managed::Assistant, "uninstalling", status, true),
                Some("installed")
            );
        }
        let failed = status("installed", Some(("uninstall", "failed")));
        assert!(!removal_worked(&failed));
        assert!(!removal_worked(&status("installed", None)));
        // An install that worked is on whatever was before.
        let install = status("installed", Some(("install", "succeeded")));
        for keep_on in [true, false] {
            assert_eq!(
                settled_for(Managed::Assistant, "installing", &install, keep_on),
                Some("installed")
            );
        }
    }

    #[test]
    fn rows_that_wait_for_nothing_stay() {
        for row in ["installed", "not_installed", "failed"] {
            assert_eq!(
                settled(row, &status("installed", Some(("install", "succeeded")))),
                None
            );
            assert_eq!(settled(row, &status("not_installed", None)), None);
        }
    }

    #[test]
    fn views_are_converted_field_by_field() {
        let status: Status = serde_json::from_value(json!({
            "key": "sourcebooks",
            "state": "failed",
            "containers": [{"service": "rag", "state": "exited"}],
            "library": {"present": true, "hostFolder": true},
            "models": {"present": true, "hostFolder": false},
            "secret": "never passed on",
            "job": {
                "id": 7, "module": "sourcebooks", "action": "install", "state": "failed",
                "steps": [
                    {"name": "check", "state": "done"},
                    {"name": "build", "state": "failed", "percent": 140},
                    {"name": "teleport", "state": "pending", "note": "whatever"},
                ],
                "startedAt": 1_700_000_000_000_u64,
                "finishedAt": 1_700_000_060_000_u64,
                "error": {"code": "build_failed", "step": "build", "detail": (0..30).map(|n| format!("line {n}")).collect::<Vec<_>>()},
            },
        }))
        .expect("a status");
        let view = status.into_view().expect("understood");
        let sent = serde_json::to_string(&view).expect("serializes");
        assert!(
            !sent.contains("never passed on") && !sent.contains("exited"),
            "{sent}"
        );
        assert_eq!(view.state, Some(ModuleInstallState::Failed));
        assert_eq!(
            view.library,
            Some(ModuleStoredView {
                present: true,
                host_folder: true
            })
        );
        let job = view.job.expect("a job");
        assert_eq!(job.action, ModuleInstallAction::Install);
        assert_eq!(job.steps[1].percent, Some(100));
        assert_eq!(job.steps[2].name, ModuleInstallStep::Other);
        assert_eq!(job.steps[2].note, Some(ModuleInstallNote::Other));
        let error = job.error.expect("an error");
        assert_eq!(error.code, ModuleInstallError::BuildFailed);
        assert_eq!(error.detail.len(), MAX_DETAIL_LINES);
        assert_eq!(error.detail.last().map(String::as_str), Some("line 29"));

        let unknown: Status = serde_json::from_value(json!({
            "state": "teleported",
            "library": {"present": false, "hostFolder": false},
            "models": {"present": false, "hostFolder": false},
        }))
        .expect("a status");
        assert!(unknown.into_view().is_err());
    }
}

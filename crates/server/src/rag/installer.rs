//! The one-click install of Sourcebooks (ADR-153) and of the Assistant's model server (ADR-155):
//! Loreforge's client for the module manager (ADR-152, `crates/modman`), and the follower that
//! settles the `sourcebooks` and `assistant` rows when the manager's install or uninstall ends.
//!
//! The manager answers on the internal network `modman` with a bearer token it keeps in a file on
//! the volume both containers mount (`MODMAN_TOKEN_FILE`). The file is read for every call, since
//! the manager makes it on its own first start. Its answers are read up to 1 MiB and converted
//! field by field into the module's views; anything unknown becomes `other`.
//!
//! The row is the module's switch ([`super::module`], [`crate::chat::module`]): an install sets it
//! to `installing` and an uninstall to `uninstalling` (both off), in the same write as the manager
//! accepts the job. The follower then asks the manager until the job has ended and sets
//! `installed`, `failed` or `not_installed`. It runs once per server, starts with the job and
//! again at startup, and gives way to a DM's own change of the row.
//!
//! For the Assistant the follower also tells the chat whether the manager has the model server
//! set up (`Chat::set_managed_installed`) and has the chat choose its model again. That is false
//! until the manager has answered once: "set up" is never assumed.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::StatusCode;
use loreforge_domain::rag::{
    RagComponentView, RagExistingView, RagInstallAction, RagInstallError, RagInstallErrorView,
    RagInstallJobState, RagInstallJobView, RagInstallNote, RagInstallState, RagInstallStep,
    RagInstallStepState, RagInstallStepView, RagInstallerView, RagPreflightView, RagStoredView,
};
use reqwest::{Method, RequestBuilder};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use url::Url;

use super::config::{InstallerSettings, RagToken};
use super::module::{INSTALLING, UNINSTALLING};
use crate::app::AppState;
use crate::http::ApiError;
use crate::repo::modules;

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
/// How often the follower asks while a job runs, and at most while the manager doesn't answer.
const FOLLOW_EVERY: Duration = Duration::from_secs(2);
const FOLLOW_BACKOFF_MAX: Duration = Duration::from_secs(60);

/// Why a call to the module manager failed. Logged, never sent.
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("the module manager's token can't be read from {path}: {reason} (is the manager running?)")]
    NoToken { path: String, reason: String },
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

/// The modules the manager installs for Loreforge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Managed {
    Sourcebooks,
    Assistant,
}

impl Managed {
    pub const ALL: [Self; 2] = [Self::Sourcebooks, Self::Assistant];

    /// The module's key at the manager.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Sourcebooks => super::module::KEY,
            Self::Assistant => crate::chat::module::KEY,
        }
    }

    /// The row of the `modules` table that is its switch. The same word as the key.
    pub const fn row(self) -> &'static str {
        self.key()
    }
}

/// This server has no module manager, or it doesn't answer.
pub fn manager_unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
        "The module manager isn't running on this server.",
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

fn components(components: Vec<Component>) -> Vec<RagComponentView> {
    components
        .into_iter()
        .take(MAX_COMPONENTS)
        .map(|part| RagComponentView {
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
struct InstallRequest<'a> {
    /// The Assistant's install has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<&'a str>,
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

fn install_state(state: &str) -> Result<RagInstallState, Failure> {
    Ok(match state {
        "not_installed" => RagInstallState::NotInstalled,
        "installing" => RagInstallState::Installing,
        "uninstalling" => RagInstallState::Uninstalling,
        "starting" => RagInstallState::Starting,
        "installed" => RagInstallState::Installed,
        "failed" => RagInstallState::Failed,
        other => return Err(malformed("state", other)),
    })
}

fn step_name(name: &str) -> RagInstallStep {
    match name {
        "check" => RagInstallStep::Check,
        "build" => RagInstallStep::Build,
        "pull" => RagInstallStep::Pull,
        "create" => RagInstallStep::Create,
        "models" => RagInstallStep::Models,
        "language_model" => RagInstallStep::LanguageModel,
        "start" => RagInstallStep::Start,
        "stop" => RagInstallStep::Stop,
        "library" => RagInstallStep::Library,
        "images" => RagInstallStep::Images,
        _ => RagInstallStep::Other,
    }
}

fn step_state(state: &str) -> Result<RagInstallStepState, Failure> {
    Ok(match state {
        "pending" => RagInstallStepState::Pending,
        "running" => RagInstallStepState::Running,
        "done" => RagInstallStepState::Done,
        "skipped" => RagInstallStepState::Skipped,
        "failed" => RagInstallStepState::Failed,
        other => return Err(malformed("step state", other)),
    })
}

fn note(note: &str) -> RagInstallNote {
    match note {
        "not_needed" => RagInstallNote::NotNeeded,
        "kept" => RagInstallNote::Kept,
        "shared" => RagInstallNote::Shared,
        "image_unverified" => RagInstallNote::ImageUnverified,
        "image_kept" => RagInstallNote::ImageKept,
        "host_folder_kept" => RagInstallNote::HostFolderKept,
        _ => RagInstallNote::Other,
    }
}

fn error_code(code: &str) -> RagInstallError {
    match code {
        "build_failed" => RagInstallError::BuildFailed,
        "pull_failed" => RagInstallError::PullFailed,
        "models_failed" => RagInstallError::ModelsFailed,
        "language_model_failed" => RagInstallError::LanguageModelFailed,
        "start_failed" => RagInstallError::StartFailed,
        "remove_failed" => RagInstallError::RemoveFailed,
        "insufficient_disk" => RagInstallError::InsufficientDisk,
        "docker_unavailable" => RagInstallError::DockerUnavailable,
        "project_unknown" => RagInstallError::ProjectUnknown,
        "ollama_outdated" => RagInstallError::OllamaOutdated,
        "ollama_network" => RagInstallError::OllamaNetwork,
        _ => RagInstallError::Other,
    }
}

fn instant(ms: u64) -> Result<OffsetDateTime, Failure> {
    i64::try_from(ms)
        .ok()
        .and_then(|ms| OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok())
        .ok_or_else(|| Failure::Malformed(format!("bad time {ms}")))
}

impl Job {
    fn action(&self) -> Option<RagInstallAction> {
        match self.action.as_str() {
            "install" => Some(RagInstallAction::Install),
            "uninstall" => Some(RagInstallAction::Uninstall),
            _ => None,
        }
    }

    fn job_state(&self) -> Option<RagInstallJobState> {
        match self.state.as_str() {
            "running" => Some(RagInstallJobState::Running),
            "succeeded" => Some(RagInstallJobState::Succeeded),
            "failed" => Some(RagInstallJobState::Failed),
            _ => None,
        }
    }

    pub fn into_view(self) -> Result<RagInstallJobView, Failure> {
        let action = self.action().ok_or_else(|| malformed("action", &self.action))?;
        let state = self
            .job_state()
            .ok_or_else(|| malformed("job state", &self.state))?;
        let steps = self
            .steps
            .iter()
            .map(|step| {
                Ok(RagInstallStepView {
                    name: step_name(&step.name),
                    state: step_state(&step.state)?,
                    percent: step.percent.map(|percent| percent.min(100)),
                    note: step.note.as_deref().map(note),
                })
            })
            .collect::<Result<_, Failure>>()?;
        let error = self.error.map(|error| RagInstallErrorView {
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
        Ok(RagInstallJobView {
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
    fn view(self) -> RagStoredView {
        RagStoredView {
            present: self.present,
            host_folder: self.host_folder,
        }
    }
}

impl Status {
    pub fn into_view(self) -> Result<RagInstallerView, Failure> {
        Ok(RagInstallerView {
            reachable: true,
            state: Some(install_state(&self.state)?),
            library: Some(self.library.view()),
            models: Some(self.models.view()),
            job: self.job.map(Job::into_view).transpose()?,
            components: components(self.components),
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
    pub fn into_view(self) -> RagPreflightView {
        RagPreflightView {
            docker_version: self
                .docker_version
                .map(|version| version.chars().take(40).collect()),
            gpu: self.gpu,
            free_bytes: self.free_bytes,
            needed_bytes: self.needed_bytes,
            enough_space: self.enough_space,
            existing: RagExistingView {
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
/// what Docker shows.
pub fn settled(row: &str, status: &Status) -> Option<&'static str> {
    settled_for(Managed::Sourcebooks, row, status, false)
}

/// As [`settled`], for either module. `keep_on` (the Assistant was on when the job started, and the
/// cloud model powers it) leaves the Assistant on after a removal that worked and after a failed
/// install or uninstall: the row stays `installed` and the failure shows in the installer view's
/// job. Started while off, a failure ends `failed` and a removal `not_installed`; an install that
/// worked ends `installed` either way.
pub fn settled_for(managed: Managed, row: &str, status: &Status, keep_on: bool) -> Option<&'static str> {
    if status.job_running() {
        return None;
    }
    let last = status
        .job
        .as_ref()
        .and_then(|job| Some((job.action()?, job.job_state()?)));
    match row {
        INSTALLING => Some(match last {
            Some((RagInstallAction::Install, RagInstallJobState::Succeeded)) => "installed",
            Some((RagInstallAction::Install, RagInstallJobState::Failed)) => failed(managed, keep_on),
            _ if status.runs() => "installed",
            _ => failed(managed, keep_on),
        }),
        UNINSTALLING => Some(if removal_worked(status) {
            removed(managed, keep_on)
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
        Some((RagInstallAction::Uninstall, RagInstallJobState::Succeeded)) => true,
        Some((RagInstallAction::Uninstall, RagInstallJobState::Failed)) => false,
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
        Self {
            http,
            base: settings.url.clone(),
            token_file: settings.token_file.clone(),
            following: Arc::new(AtomicBool::new(false)),
            managed_known: AtomicBool::new(false),
            probe_logged: AtomicBool::new(false),
            follow_every: std::sync::Mutex::new(FOLLOW_EVERY),
            wake: tokio::sync::Notify::new(),
        }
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

    fn url(&self, managed: Managed, tail: &[&str]) -> Url {
        let mut url = self.base.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty()
                .extend(["v1", "modules", managed.key()])
                .extend(tail);
        }
        url
    }

    async fn token(&self) -> Result<String, Failure> {
        let no_token = |reason: String| Failure::NoToken {
            path: self.token_file.display().to_string(),
            reason,
        };
        let text = tokio::fs::read_to_string(&self.token_file)
            .await
            .map_err(|err| no_token(err.to_string()))?;
        let token = text.trim();
        if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(token.to_owned())
        } else {
            Err(no_token("it doesn't hold a token".to_owned()))
        }
    }

    async fn request(
        &self,
        method: Method,
        managed: Managed,
        tail: &[&str],
    ) -> Result<RequestBuilder, Failure> {
        let token = self.token().await?;
        Ok(self
            .http
            .request(method, self.url(managed, tail))
            .bearer_auth(token))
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

    /// What the manager shows of a module.
    pub async fn status(&self, managed: Managed) -> Result<Status, Failure> {
        let request = self.request(Method::GET, managed, &[]).await?;
        self.call(request, STATUS_TIMEOUT).await
    }

    /// What an install needs and would take over.
    pub async fn preflight(&self, managed: Managed) -> Result<Preflight, Failure> {
        let request = self.request(Method::GET, managed, &["preflight"]).await?;
        self.call(request, PREFLIGHT_TIMEOUT).await
    }

    /// Starts an install. Sourcebooks gets the service's token; the Assistant has none.
    pub async fn install(&self, managed: Managed, token: Option<&RagToken>) -> Result<Job, Failure> {
        let body = InstallRequest {
            token: token.map(RagToken::expose),
        };
        let request = self.request(Method::POST, managed, &["install"]).await?;
        self.call(with_json(request, &body)?, START_TIMEOUT).await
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

// ---- settling the row ---------------------------------------------------------------------------

/// Sets the module's row to what the manager's `status` says, if it waits for a job that has
/// ended. Returns whether it still waits. For the Assistant it also records whether the manager
/// has the model server set up, and has the chat choose its model again.
pub async fn settle(state: &AppState, managed: Managed, status: &Status) -> Result<bool, sqlx::Error> {
    let row = modules::find_state(&state.db.reader, managed.row()).await?;
    let mut waits = super::module::waiting(row.as_deref());
    let mut removed = false;
    if let Some(row) = row.as_deref()
        && waits
    {
        let keep_on = managed == Managed::Assistant && {
            let inputs = crate::chat::module::load_inputs(state).await?;
            inputs.on_before_job && inputs.cloud_on().is_some()
        };
        if let Some(next) = settled_for(managed, row, status, keep_on) {
            let mut tx = state.db.write().await?;
            // Unless a DM changed it meanwhile.
            if modules::find_state(&mut *tx, managed.row()).await?.as_deref() == Some(row) {
                modules::set_state(&mut tx, managed.row(), next, crate::clock::now_ms()).await?;
                tx.commit().await?;
                tracing::info!(module = managed.key(), from = %row, to = next, "the module manager's job ended");
                removed = row == UNINSTALLING && removal_worked(status);
            }
            waits = false;
        }
    }
    if managed == Managed::Assistant {
        // A removal that worked leaves nothing, whatever a stale answer shows.
        let installed = status.runs() && !removed;
        if state.chat.managed_installed() != installed {
            state.chat.set_managed_installed(installed);
        }
        if let Some(installer) = state.rag.installer() {
            installer.managed_known.store(true, Ordering::Release);
        }
        // Always, not only on a change: another caller (the follower) may have made the change
        // and still be waiting for its turn, and an answer must not outrun the chat's choice.
        // It is one read; the refresh gate orders the callers.
        crate::chat::module::refresh(state).await;
    }
    Ok(waits)
}

/// Whether a module's row waits for the manager, or (the Assistant's) the manager's word on the
/// model server is still needed to decide whether it is set up.
async fn wanted(state: &AppState, managed: Managed) -> Result<bool, sqlx::Error> {
    let row = modules::find_state(&state.db.reader, managed.row()).await?;
    if super::module::waiting(row.as_deref()) {
        return Ok(true);
    }
    // A hand-set `OLLAMA_URL` always wins in the chat, so the manager's word is not needed.
    Ok(managed == Managed::Assistant
        && row.as_deref() == Some("installed")
        && state.config.assistant.is_none()
        && state.config.assistant_managed_possible
        && state
            .rag
            .installer()
            .is_some_and(|installer| !installer.managed_known.load(Ordering::Acquire)))
}

async fn wanted_any(state: &AppState) -> Result<bool, sqlx::Error> {
    for managed in Managed::ALL {
        if wanted(state, managed).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What one look at the manager found.
#[derive(Debug, Default)]
struct Pass {
    /// A module's row still waits for a job.
    job_waits: bool,
    /// The manager didn't answer for a module whose row waits for a job.
    job_failure: Option<String>,
    /// Only the passive question about the Assistant's model server went unanswered.
    probe_failed: bool,
}

/// One look at the manager for every module that needs it.
async fn follow_once(state: &AppState, installer: &Installer) -> Result<Pass, String> {
    let mut pass = Pass::default();
    for managed in Managed::ALL {
        if !wanted(state, managed).await.map_err(|err| err.to_string())? {
            continue;
        }
        // Whether a job is what the row waits for, or only the passive question about the
        // Assistant's model server.
        let job = super::module::waiting(
            modules::find_state(&state.db.reader, managed.row())
                .await
                .map_err(|err| err.to_string())?
                .as_deref(),
        );
        let outcome = match installer.status(managed).await {
            Ok(status) => settle(state, managed, &status)
                .await
                .map_err(|err| err.to_string()),
            Err(err) => Err(err.to_string()),
        };
        match outcome {
            Ok(waits) => pass.job_waits |= waits,
            Err(err) if job => {
                // The row still waits: keep it followed, and back off.
                pass.job_waits = true;
                pass.job_failure = Some(err);
            }
            Err(err) => {
                pass.probe_failed = true;
                if !installer.probe_logged.swap(true, Ordering::AcqRel) {
                    tracing::debug!(module = managed.key(), error = %err, "the module manager doesn't answer about the model server yet");
                }
            }
        }
    }
    Ok(pass)
}

/// Starts following the manager's jobs until the rows are settled, unless a follower runs already.
/// Called when a job starts, at startup, and whenever a DM sees a job running. At startup it also
/// asks once whether the Assistant's model server is set up.
pub fn follow(state: &AppState) {
    let Some(installer) = state.rag.installer() else {
        return;
    };
    if installer.following.swap(true, Ordering::AcqRel) {
        // A follower runs, maybe in a long pause: have it look now.
        installer.wake.notify_one();
        return;
    }
    let following = Arc::clone(&installer.following);
    let state = state.clone();
    tokio::spawn(async move {
        // Clears the flag however the task ends.
        struct Running(Arc<AtomicBool>);
        impl Drop for Running {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let running = Running(following);
        // Whether to stop: a job that started while this one was finishing found the flag set and
        // left its following to this one.
        let stop = async || {
            running.0.store(false, Ordering::Release);
            !(wanted_any(&state).await.unwrap_or(false) && !running.0.swap(true, Ordering::AcqRel))
        };
        // The pause after failed job lookups, and the one after an unanswered passive probe.
        let mut backoff = None::<Duration>;
        let mut probe_backoff = None::<Duration>;
        loop {
            let Some(installer) = state.rag.installer() else {
                return;
            };
            let every = installer.follow_every();
            let pass = match wanted_any(&state).await {
                Ok(false) => Ok(Pass::default()),
                Ok(true) => follow_once(&state, installer).await,
                Err(err) => Err(err.to_string()),
            };
            let pause = match pass {
                Ok(Pass {
                    job_failure: Some(err),
                    ..
                })
                | Err(err) => {
                    let next = backoff.map_or(every, |last| (last * 2).min(FOLLOW_BACKOFF_MAX));
                    tracing::warn!(error = %err, "can't follow the module manager's job yet");
                    backoff = Some(next);
                    next
                }
                Ok(pass) if pass.job_waits => {
                    backoff = None;
                    probe_backoff = None;
                    every
                }
                Ok(pass) if pass.probe_failed => {
                    // Nothing waits for a job, and the manager doesn't answer: ask less and less
                    // often (a job started meanwhile wakes this follower).
                    backoff = None;
                    let next = probe_backoff.map_or(every, |last| (last * 2).min(FOLLOW_BACKOFF_MAX));
                    probe_backoff = Some(next);
                    next
                }
                Ok(_) => {
                    backoff = None;
                    probe_backoff = None;
                    if stop().await {
                        return;
                    }
                    every
                }
            };
            tokio::select! {
                () = state.shutdown.cancelled() => return,
                () = installer.wake.notified() => {}
                () = tokio::time::sleep(pause) => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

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
        assert_eq!(view.state, Some(RagInstallState::Failed));
        assert_eq!(
            view.library,
            Some(RagStoredView {
                present: true,
                host_folder: true
            })
        );
        let job = view.job.expect("a job");
        assert_eq!(job.action, RagInstallAction::Install);
        assert_eq!(job.steps[1].percent, Some(100));
        assert_eq!(job.steps[2].name, RagInstallStep::Other);
        assert_eq!(job.steps[2].note, Some(RagInstallNote::Other));
        let error = job.error.expect("an error");
        assert_eq!(error.code, RagInstallError::BuildFailed);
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

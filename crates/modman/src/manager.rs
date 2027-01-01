//! What the manager keeps and shows (ADR-152, ADR-163): its settings, its errors, the state of a
//! module and the job that runs. [`crate::listed`] installs, updates and uninstalls.
//!
//! One job runs at a time; it lives in memory and its progress is polled.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use loreforge_release::manifest::Target;
use serde::Serialize;
use tokio::sync::OnceCell;

use crate::docker::{Output, Project, RunError, Runner, Secret};
use crate::listed::{ListedView, Patience};
use crate::parse;
use crate::rules::{Folder, Op};
use crate::store::Store;

/// Whether the modules that run faster with a GPU get one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gpu {
    /// When `docker info` shows an NVIDIA runtime or CDI GPU.
    Auto,
    On,
    Off,
}

/// The manager's settings, read once at start.
pub struct Settings {
    /// `MODMAN_PROJECT`, else the compose project of the container named `hostname`.
    pub project: Option<Project>,
    pub hostname: Option<String>,
    pub gpu: Gpu,
    /// The free space where Docker keeps images and volumes, when it can be told.
    pub free_space: Box<dyn Fn() -> Option<u64> + Send + Sync>,
    /// The accepted release, whose list says which modules there are (ADR-163).
    pub store: Store,
    /// The owner's folders in place of modules' volumes (`MODULE_FOLDERS`).
    pub folders: Vec<Folder>,
    /// The platform whose images run here; `None` where a release has none.
    pub target: Option<Target>,
    /// How long a module may take to get healthy.
    pub patience: Patience,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("there is no module with that key")]
    UnknownModule,
    #[error("another install or uninstall is running")]
    Busy,
    #[error("this module needs a token, and the manager has none")]
    TokenRequired,
    #[error("the token must be 32 to 256 characters from A-Z, a-z, 0-9, '.', '_', '~' and '-'")]
    InvalidToken,
    #[error("Docker can't be reached: {0}")]
    Docker(String),
    #[error("the compose project of this container can't be told; set MODMAN_PROJECT")]
    ProjectUnknown,
    #[error("this module uses no language model")]
    ModelNotAllowed,
    #[error(
        "the model must be a name from the Ollama library, such as gemma4:12b-it-q4_K_M, and its size at most 1 TiB"
    )]
    InvalidModel,
    #[error("this module isn't installed")]
    NotInstalled,
    #[error("this module is up to date")]
    UpToDate,
    #[error("this module can't be installed: {0}")]
    Unavailable(Problem),
}

/// Why a module can't be installed or updated here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    #[error("it needs a newer module manager")]
    ManagerTooOld,
    #[error("the release has no image for this server's processor")]
    NoImage,
    #[error("the release accepted last doesn't list it, or not everything it needs")]
    NotListed,
}

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownModule => "unknown_module",
            Self::Busy => "busy",
            Self::TokenRequired => "token_required",
            Self::InvalidToken => "invalid_token",
            Self::Docker(_) => "docker_unavailable",
            Self::ProjectUnknown => "project_unknown",
            Self::ModelNotAllowed => "model_not_allowed",
            Self::InvalidModel => "invalid_model",
            Self::NotInstalled => "not_installed",
            Self::UpToDate => "up_to_date",
            Self::Unavailable(Problem::ManagerTooOld) => "manager_too_old",
            Self::Unavailable(Problem::NoImage) => "no_image",
            Self::Unavailable(Problem::NotListed) => "not_listed",
        }
    }
}

/// The most a request may say a model takes on disk.
pub const MAX_MODEL_BYTES: u64 = 1024 * 1024 * 1024 * 1024;

/// The language model an install brings (ADR-161), and the space its download takes when Loreforge
/// knows it is not there yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRequest {
    name: String,
    pub(crate) bytes: Option<u64>,
}

impl ModelRequest {
    /// A checked request: a library name ([`parse::model_name`]) and at most [`MAX_MODEL_BYTES`].
    pub fn new(name: &str, bytes: Option<u64>) -> Result<Self, Error> {
        let name = parse::model_name(name).ok_or(Error::InvalidModel)?;
        if bytes.is_some_and(|bytes| bytes > MAX_MODEL_BYTES) {
            return Err(Error::InvalidModel);
        }
        Ok(Self {
            name: name.to_owned(),
            bytes,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Install,
    /// The newer version in place of the one that runs.
    Update,
    Uninstall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Pending,
    Running,
    Done,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub name: &'static str,
    pub state: StepState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    /// Why it was skipped or what it left in place: `not_needed`, `kept`, `host_folder_kept`,
    /// `shared` (another module uses the model server), `image_kept`, or `network_not_isolated` (a
    /// Docker before 28: a module could reach what listens on the server).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobError {
    pub code: &'static str,
    pub step: &'static str,
    /// The last lines Docker printed.
    pub detail: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: u64,
    pub module: String,
    pub action: Action,
    pub state: JobState,
    pub steps: Vec<Step>,
    pub started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JobError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleState {
    NotInstalled,
    Installing,
    Updating,
    Uninstalling,
    /// Running, while a health check hasn't passed yet.
    Starting,
    Installed,
    /// Some of its containers are missing, stopped or unhealthy.
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerView {
    pub service: String,
    pub state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub health: String,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataView {
    /// A volume exists, or a host folder is set.
    pub present: bool,
    /// A host folder replaces a volume; the manager never deletes it.
    pub host_folder: bool,
}

/// A shared part: the language model server, as Docker shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentView {
    pub key: String,
    /// Its container exists.
    pub present: bool,
    pub running: bool,
    /// It was started with a GPU.
    pub gpu: bool,
    /// The other installed modules that need it.
    pub used_by: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleStatus {
    pub key: String,
    pub state: ModuleState,
    pub containers: Vec<ContainerView>,
    pub library: DataView,
    pub models: DataView,
    /// The shared parts it needs, and who else uses them.
    pub components: Vec<ComponentView>,
    /// Its version and where it runs.
    pub listed: ListedView,
    /// The running job, or the last one, for this module.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<Job>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preflight {
    pub key: String,
    /// Why it can't be installed here at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    pub docker_version: Option<String>,
    pub gpu: bool,
    /// `None` where the space can't be told; the install then doesn't refuse.
    pub free_bytes: Option<u64>,
    pub needed_bytes: u64,
    pub enough_space: bool,
    /// What an install would adopt instead of fetching again.
    pub existing: Existing,
    /// The shared parts it needs, and who else uses them.
    pub components: Vec<ComponentView>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Existing {
    pub containers: bool,
    pub image: bool,
    pub library: bool,
    pub models: bool,
}

impl Preflight {
    /// The `check` step's look at the free space.
    pub(crate) fn refuse_without_space(&self) -> Result<(), StepFailure> {
        if self.enough_space {
            return Ok(());
        }
        let gib = |bytes: u64| bytes.div_ceil(1024 * 1024 * 1024);
        Err(StepFailure {
            code: "insufficient_disk",
            detail: vec![format!(
                "needs about {} GiB, {} GiB free",
                gib(self.needed_bytes),
                gib(self.free_bytes.unwrap_or_default())
            )],
        })
    }
}

/// What a failed step reports.
pub(crate) fn failure_code(action: Action, step: &str) -> &'static str {
    match (action, step) {
        (Action::Uninstall, _) => "remove_failed",
        (_, "pull") => "pull_failed",
        (_, "models") => "models_failed",
        (_, "language_model") => "language_model_failed",
        _ => "start_failed",
    }
}

/// A step that failed, with the code and lines to report.
pub(crate) struct StepFailure {
    pub(crate) code: &'static str,
    pub(crate) detail: Vec<String>,
}

impl StepFailure {
    pub(crate) fn of(code: &'static str, result: Result<Output, RunError>) -> Result<Output, Self> {
        match result {
            Ok(output) if output.success() => Ok(output),
            Ok(output) => Err(Self {
                code,
                detail: output.tail,
            }),
            Err(err) => Err(Self {
                code,
                detail: vec![err.to_string()],
            }),
        }
    }
}

pub struct Manager<R> {
    pub(crate) runner: R,
    pub(crate) settings: Settings,
    project: OnceCell<Project>,
    job: Mutex<Option<Job>>,
    next_id: AtomicU64,
    /// Held by whoever changes a module: a job, or the settling at the start.
    pub(crate) turn: tokio::sync::Mutex<()>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or_default()
}

pub(crate) fn ignore_lines(_: &str) {}

impl<R: Runner> Manager<R> {
    pub fn new(runner: R, settings: Settings) -> Arc<Self> {
        Arc::new(Self {
            runner,
            settings,
            project: OnceCell::new(),
            job: Mutex::new(None),
            next_id: AtomicU64::new(1),
            turn: tokio::sync::Mutex::new(()),
        })
    }

    pub fn runner(&self) -> &R {
        &self.runner
    }

    /// The accepted release and the modules being tried.
    pub fn store(&self) -> &Store {
        &self.settings.store
    }

    /// The compose project, found once.
    pub async fn project(&self) -> Result<Project, Error> {
        self.project
            .get_or_try_init(|| async {
                if let Some(project) = &self.settings.project {
                    return Ok(project.clone());
                }
                let host = self
                    .settings
                    .hostname
                    .as_deref()
                    .filter(|h| valid_container_ref(h))
                    .ok_or(Error::ProjectUnknown)?;
                let op = Op::Labels {
                    container: host.to_owned(),
                };
                let output = self
                    .runner
                    .run(&op.invocation(), &ignore_lines)
                    .await
                    .map_err(|err| Error::Docker(err.to_string()))?;
                if !output.success() {
                    return Err(Error::ProjectUnknown);
                }
                let project = parse::project_label(&output.stdout)
                    .and_then(|name| Project::new(&name))
                    .ok_or(Error::ProjectUnknown)?;
                tracing::info!(%project, "managing modules of the compose project");
                Ok(project)
            })
            .await
            .cloned()
    }

    pub(crate) fn job_for(&self, key: &str) -> Option<Job> {
        self.job
            .lock()
            .ok()
            .and_then(|job| job.as_ref().filter(|job| job.module == key).cloned())
    }

    pub(crate) fn busy(&self) -> bool {
        self.job
            .lock()
            .is_ok_and(|job| job.as_ref().is_some_and(|job| job.state == JobState::Running))
    }

    /// What `docker info` says.
    pub(crate) async fn info(&self) -> Result<parse::Info, Error> {
        parse::info(&self.look(&Op::Info).await?)
            .ok_or_else(|| Error::Docker("docker info printed something unexpected".into()))
    }

    pub(crate) fn gpu(&self, info: &parse::Info) -> bool {
        match self.settings.gpu {
            Gpu::Auto => info.gpu,
            Gpu::On => true,
            Gpu::Off => false,
        }
    }

    /// Takes the one job slot, or answers [`Error::Busy`].
    pub(crate) fn begin(&self, module: &str, action: Action, steps: &[&'static str]) -> Result<Job, Error> {
        let mut slot = self.job.lock().map_err(|_| Error::Busy)?;
        if slot.as_ref().is_some_and(|job| job.state == JobState::Running) {
            return Err(Error::Busy);
        }
        let job = Job {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            module: module.to_owned(),
            action,
            state: JobState::Running,
            steps: steps
                .iter()
                .map(|name| Step {
                    name,
                    state: StepState::Pending,
                    percent: None,
                    note: None,
                })
                .collect(),
            started_at: now_ms(),
            finished_at: None,
            error: None,
        };
        *slot = Some(job.clone());
        Ok(job)
    }

    fn change_job(&self, id: u64, change: impl FnOnce(&mut Job)) {
        if let Ok(mut slot) = self.job.lock()
            && let Some(job) = slot.as_mut().filter(|job| job.id == id)
        {
            change(job);
        }
    }

    pub(crate) fn set_step(&self, id: u64, name: &str, state: StepState, note: Option<&'static str>) {
        self.change_job(id, |job| {
            if let Some(step) = job.steps.iter_mut().find(|s| s.name == name) {
                step.state = state;
                if state == StepState::Done {
                    step.percent = None;
                }
                if note.is_some() {
                    step.note = note;
                }
            }
        });
    }

    pub(crate) fn set_percent(&self, id: u64, name: &str, percent: u8) {
        self.change_job(id, |job| {
            if let Some(step) = job.steps.iter_mut().find(|s| s.name == name) {
                step.percent = Some(percent);
            }
        });
    }

    pub(crate) fn finish(
        &self,
        id: u64,
        failure: Option<(&'static str, StepFailure)>,
        secret: Option<&Secret>,
    ) {
        self.change_job(id, |job| {
            job.finished_at = Some(now_ms());
            match failure {
                None => job.state = JobState::Succeeded,
                Some((step, failure)) => {
                    job.state = JobState::Failed;
                    if let Some(s) = job.steps.iter_mut().find(|s| s.name == step) {
                        s.state = StepState::Failed;
                    }
                    let detail = failure
                        .detail
                        .into_iter()
                        .map(|line| match secret {
                            Some(secret) => line.replace(secret.expose(), "[token]"),
                            None => line,
                        })
                        .collect();
                    job.error = Some(JobError {
                        code: failure.code,
                        step,
                        detail,
                    });
                }
            }
        });
    }

    /// The running job, if any, or the last one.
    pub fn job(&self) -> Option<Job> {
        self.job.lock().ok().and_then(|job| job.clone())
    }
}

/// A container ID or name, as Docker accepts them.
fn valid_container_ref(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        && name.len() <= 128
}

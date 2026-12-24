//! Status, pre-checks, install and uninstall (ADR-152).
//!
//! The state of a module is read from Docker every time, never stored: a module is installed when
//! its containers run in the compose project, so an install made by hand with `--profile rag` is
//! adopted as it is. One job runs at a time; it lives in memory and its progress is polled.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use loreforge_release::manifest::Target;
use serde::Serialize;
use tokio::sync::OnceCell;

use crate::docker::{Context, Invocation, LineSink, Op, Output, Project, RunError, Runner, Secret};
use crate::listed::{ListedView, Patience};
use crate::manifest::{
    Component, DISK_MARGIN, MIN_OLLAMA, Manifest, Module, OLLAMA_ALIAS, OLLAMA_NETWORK, Volume,
};
use crate::parse::{self, Container, OllamaTag};
use crate::rules::Folder;
use crate::store::Store;

/// Whether containers get the GPU override (`modules/dnd-rag/compose.gpu.yml`).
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
    pub ctx: Context,
    /// Module secrets from the manager's own environment (`RAG_TOKEN`), used when a request
    /// brings none.
    pub tokens: Vec<(&'static str, Secret)>,
    /// The free space where Docker keeps images and volumes, when it can be told.
    pub free_space: Box<dyn Fn() -> Option<u64> + Send + Sync>,
    /// The accepted release, whose list says which other modules there are (ADR-163).
    pub store: Store,
    /// The owner's folders in place of listed modules' volumes (`MODULE_FOLDERS`).
    pub folders: Vec<Folder>,
    /// The platform whose images run here; `None` where a release has none.
    pub target: Option<Target>,
    /// How long a listed module may take to get healthy.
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
    #[error("this module downloads no language model")]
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

/// Why a listed module can't be installed or updated here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    #[error("it needs a newer module manager")]
    ManagerTooOld,
    #[error("the release has no image for this server's processor")]
    NoImage,
    #[error("the release accepted last doesn't list it")]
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

/// The model an install names instead of the module's own (ADR-161), and the space its download
/// takes when Loreforge knows it is not there yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRequest {
    name: String,
    bytes: Option<u64>,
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
    /// A listed module's newer version in place of the one that runs.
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
    /// Why it was skipped or what it left in place: `kept`, `host_folder_kept`, `shared`,
    /// `image_kept`, `image_unverified` (an existing model server whose version the check couldn't
    /// read from its tag), or `network_not_isolated` (a Docker before 28: a listed module could
    /// reach what listens on the server).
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

/// A shared part such as the language model server, as Docker shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentView {
    pub key: &'static str,
    /// Its container exists.
    pub present: bool,
    pub running: bool,
    /// The image reference it was created from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Its image tag is a version below the oldest the Assistant accepts. A digest pin or
    /// `latest` is never outdated here: Loreforge's own probe decides.
    pub outdated: bool,
    /// It was created with GPU device requests.
    pub gpu: bool,
    /// It is on `ollama-gateway` with the alias `ollama`.
    pub on_gateway: bool,
    /// The other installed modules that need it.
    pub used_by: Vec<&'static str>,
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
    /// Its version and where it runs, for a module that isn't built in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listed: Option<ListedView>,
    /// The running job, or the last one, for this module.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<Job>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preflight {
    pub key: String,
    /// Why a listed module can't be installed here at all.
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

const INSTALL_STEPS: [&str; 7] = [
    "check",
    "build",
    "pull",
    "create",
    "models",
    "language_model",
    "start",
];
const UNINSTALL_STEPS: [&str; 4] = ["stop", "library", "models", "images"];

/// What a failed step reports.
pub(crate) fn failure_code(action: Action, step: &str) -> &'static str {
    match (action, step) {
        (Action::Uninstall, _) => "remove_failed",
        (_, "build") => "build_failed",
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

/// What Docker shows of the project.
struct World {
    containers: Vec<Container>,
    volumes: Vec<String>,
}

pub struct Manager<R> {
    pub(crate) runner: R,
    manifest: &'static Manifest,
    pub(crate) settings: Settings,
    project: OnceCell<Project>,
    job: Mutex<Option<Job>>,
    next_id: AtomicU64,
    /// Held by whoever changes a listed module: a job, or the settling at the start.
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
    pub fn new(runner: R, manifest: &'static Manifest, settings: Settings) -> Arc<Self> {
        Arc::new(Self {
            runner,
            manifest,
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

    pub fn manifest(&self) -> &'static Manifest {
        self.manifest
    }

    /// Whether `key` is a module compiled into the manager. Those win over a listed one.
    pub fn is_built_in(&self, key: &str) -> bool {
        self.manifest.module(key).is_some()
    }

    /// The accepted release and the modules being tried.
    pub fn store(&self) -> &Store {
        &self.settings.store
    }

    fn module(&self, key: &str) -> Result<&'static Module, Error> {
        self.manifest.module(key).ok_or(Error::UnknownModule)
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
                // The labels command names no project.
                let placeholder = Project::new("modman").ok_or(Error::ProjectUnknown)?;
                let op = Op::Labels {
                    container: host.to_owned(),
                };
                let output = self
                    .runner
                    .run(
                        &Invocation::new(&op, &placeholder, &self.settings.ctx),
                        &ignore_lines,
                    )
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

    async fn run(&self, op: &Op, on_line: LineSink<'_>) -> Result<Output, RunError> {
        let project = match self.project().await {
            Ok(project) => project,
            Err(err) => {
                return Ok(Output {
                    code: Some(1),
                    stdout: String::new(),
                    tail: vec![err.to_string()],
                });
            }
        };
        self.runner
            .run(&Invocation::new(op, &project, &self.settings.ctx), on_line)
            .await
    }

    /// Runs a read-only command and returns its output, or why Docker couldn't answer.
    async fn ask(&self, op: &Op) -> Result<String, Error> {
        self.project().await?;
        let output = self
            .run(op, &ignore_lines)
            .await
            .map_err(|err| Error::Docker(err.to_string()))?;
        if output.success() {
            Ok(output.stdout)
        } else {
            Err(Error::Docker(output.tail.join(" / ")))
        }
    }

    async fn image_exists(&self, image: &'static str) -> bool {
        self.run(&Op::ImageExists { image }, &ignore_lines)
            .await
            .is_ok_and(|output| output.success())
    }

    async fn world(&self) -> Result<World, Error> {
        let ps = self
            .ask(&Op::Ps {
                profiles: self.manifest.profiles(),
            })
            .await?;
        let containers = parse::containers(&ps)
            .ok_or_else(|| Error::Docker("docker compose ps printed something unexpected".into()))?;
        let volumes = self
            .ask(&Op::Volumes)
            .await?
            .lines()
            .map(|line| line.trim().to_owned())
            .filter(|line| !line.is_empty())
            .collect();
        Ok(World { containers, volumes })
    }

    fn volume_present(&self, project: &Project, world: &World, volume: &Volume) -> bool {
        self.settings.ctx.host_dir(volume).is_some() || world.volumes.contains(&project.volume(volume))
    }

    fn data_view(&self, project: &Project, world: &World, volumes: &[&Volume]) -> DataView {
        DataView {
            present: volumes.iter().any(|v| self.volume_present(project, world, v)),
            host_folder: volumes.iter().any(|v| self.settings.ctx.host_dir(v).is_some()),
        }
    }

    /// What Docker shows of the shared parts `module` needs. `docker inspect` reads the image, the
    /// GPU request and the networks of a container that exists; where it can't answer, those
    /// show as unknown.
    async fn components(
        &self,
        module: &'static Module,
        project: &Project,
        world: &World,
    ) -> Vec<ComponentView> {
        let present = self.present(world);
        let mut views = Vec::new();
        for component in self.manifest.needed_by(module) {
            let container = world.containers.iter().find(|c| c.service == component.service);
            let inspected = match container {
                Some(container) => self.inspect(project, container).await,
                None => None,
            };
            let used_by = self
                .manifest
                .modules
                .iter()
                .filter(|other| {
                    other.key != module.key
                        && present.contains(&other.key)
                        && other.needs.contains(&component.key)
                })
                .map(|other| other.key)
                .collect();
            views.push(ComponentView {
                key: component.key,
                present: container.is_some(),
                running: container.is_some_and(|c| c.state == "running"),
                outdated: inspected
                    .as_ref()
                    .is_some_and(|i| parse::ollama_tag(&i.image) == OllamaTag::Outdated),
                gpu: inspected.as_ref().is_some_and(|i| i.gpu),
                on_gateway: inspected
                    .as_ref()
                    .is_some_and(|i| i.has_alias(&project.network(OLLAMA_NETWORK), OLLAMA_ALIAS)),
                image: inspected.map(|i| i.image),
                used_by,
            });
        }
        views
    }

    async fn inspect(&self, project: &Project, container: &Container) -> Option<parse::Inspected> {
        let name = if container.name.is_empty() {
            // Compose's own naming, for a `ps` that printed none.
            format!("{}-{}-1", project, container.service)
        } else {
            container.name.clone()
        };
        if !valid_container_ref(&name) {
            return None;
        }
        let output = self
            .run(&Op::Inspect { container: name }, &ignore_lines)
            .await
            .ok()?;
        output
            .success()
            .then(|| parse::inspected(&output.stdout))
            .flatten()
    }

    /// Every service the module runs: its own and its components'.
    fn services(&self, module: &'static Module) -> Vec<&'static str> {
        let mut services: Vec<&'static str> = module.services.to_vec();
        services.extend(self.manifest.needed_by(module).map(|c| c.service));
        services
    }

    fn state(&self, module: &'static Module, world: &World) -> ModuleState {
        let find = |service: &str| world.containers.iter().find(|c| c.service == service);
        if !module.services.iter().any(|s| find(s).is_some()) {
            return ModuleState::NotInstalled;
        }
        let mut starting = false;
        for service in self.services(module) {
            let Some(container) = find(service) else {
                return ModuleState::Failed;
            };
            match (container.state.as_str(), container.health.as_str()) {
                ("running", "" | "healthy") => {}
                ("running", "starting") => starting = true,
                _ => return ModuleState::Failed,
            }
        }
        if starting {
            ModuleState::Starting
        } else {
            ModuleState::Installed
        }
    }

    pub(crate) fn job_for(&self, key: &str) -> Option<Job> {
        self.job
            .lock()
            .ok()
            .and_then(|job| job.as_ref().filter(|job| job.module == key).cloned())
    }

    /// The modules whose own containers exist, for the components they keep.
    fn present(&self, world: &World) -> Vec<&'static str> {
        self.manifest
            .modules
            .iter()
            .filter(|m| self.state(m, world) != ModuleState::NotInstalled)
            .map(|m| m.key)
            .collect()
    }

    pub(crate) fn busy(&self) -> bool {
        self.job
            .lock()
            .is_ok_and(|job| job.as_ref().is_some_and(|job| job.state == JobState::Running))
    }

    pub async fn status(&self, key: &str) -> Result<ModuleStatus, Error> {
        let Ok(module) = self.module(key) else {
            return self.listed_status(key).await;
        };
        let project = self.project().await?;
        let world = self.world().await?;
        let job = self.job_for(key);
        let state = match &job {
            Some(job) if job.state == JobState::Running => match job.action {
                Action::Install | Action::Update => ModuleState::Installing,
                Action::Uninstall => ModuleState::Uninstalling,
            },
            _ => self.state(module, &world),
        };
        let services = self.services(module);
        let containers = world
            .containers
            .iter()
            .filter(|c| services.contains(&c.service.as_str()))
            .map(|c| ContainerView {
                service: c.service.clone(),
                state: c.state.clone(),
                health: c.health.clone(),
            })
            .collect();
        let mut models: Vec<&Volume> = module.models.to_vec();
        models.extend(
            self.manifest
                .needed_by(module)
                .flat_map(|c| c.models.iter().copied()),
        );
        Ok(ModuleStatus {
            key: module.key.to_owned(),
            state,
            containers,
            library: self.data_view(&project, &world, module.library),
            models: self.data_view(&project, &world, &models),
            components: self.components(module, &project, &world).await,
            listed: None,
            job,
        })
    }

    pub async fn statuses(&self) -> Result<Vec<ModuleStatus>, Error> {
        let mut all = Vec::new();
        for module in self.manifest.modules {
            all.push(self.status(module.key).await?);
        }
        all.extend(self.listed_statuses().await?);
        Ok(all)
    }

    /// What `docker info` says.
    pub(crate) async fn info(&self) -> Result<parse::Info, Error> {
        parse::info(&self.ask(&Op::Info).await?)
            .ok_or_else(|| Error::Docker("docker info printed something unexpected".into()))
    }

    pub(crate) fn gpu(&self, info: &parse::Info) -> bool {
        match self.settings.gpu {
            Gpu::Auto => info.gpu,
            Gpu::On => true,
            Gpu::Off => false,
        }
    }

    pub async fn preflight(&self, key: &str) -> Result<Preflight, Error> {
        self.preflight_for(key, None).await
    }

    /// What an install of `key` needs, when the model to download takes `model_bytes` (ADR-161):
    /// a size Loreforge sends only for a model it found missing, so it is counted even when the
    /// model volume exists. Only a module with a language model takes one.
    pub async fn preflight_for(&self, key: &str, model_bytes: Option<u64>) -> Result<Preflight, Error> {
        let Ok(module) = self.module(key) else {
            return match model_bytes {
                None => self.listed_preflight(key).await,
                Some(_) => Err(Error::ModelNotAllowed),
            };
        };
        if model_bytes.is_some() && module.language_model.is_none() {
            return Err(Error::ModelNotAllowed);
        }
        if model_bytes.is_some_and(|bytes| bytes > MAX_MODEL_BYTES) {
            return Err(Error::InvalidModel);
        }
        let project = self.project().await?;
        let info = self.info().await?;
        let world = self.world().await?;
        let image = match module.image {
            Some(image) => self.image_exists(image).await,
            None => false,
        };
        let mut needed = DISK_MARGIN;
        if module.image.is_some() && !image {
            needed += module.disk.image;
        }
        if module.fetch.is_some()
            && !module
                .models
                .iter()
                .any(|v| self.volume_present(&project, &world, v))
        {
            needed += module.disk.models;
        }
        for component in self.manifest.needed_by(module) {
            if !self.image_exists(component.image).await {
                needed += component.disk.image;
            }
            if component.model_target.is_none() {
                continue;
            }
            match model_bytes {
                Some(bytes) => needed += bytes,
                None if !component
                    .models
                    .iter()
                    .any(|v| self.volume_present(&project, &world, v)) =>
                {
                    needed += component.disk.models;
                }
                None => {}
            }
        }
        let free = (self.settings.free_space)();
        let services = self.services(module);
        Ok(Preflight {
            key: module.key.to_owned(),
            problem: None,
            docker_version: info.server_version.clone(),
            gpu: self.gpu(&info),
            free_bytes: free,
            needed_bytes: needed,
            enough_space: free.is_none_or(|free| free >= needed),
            existing: Existing {
                containers: world
                    .containers
                    .iter()
                    .any(|c| services.contains(&c.service.as_str())),
                image,
                library: self.data_view(&project, &world, module.library).present,
                models: self.data_view(&project, &world, module.models).present,
            },
            components: self.components(module, &project, &world).await,
        })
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

    pub(crate) fn update(&self, id: u64, change: impl FnOnce(&mut Job)) {
        if let Ok(mut slot) = self.job.lock()
            && let Some(job) = slot.as_mut().filter(|job| job.id == id)
        {
            change(job);
        }
    }

    pub(crate) fn set_step(&self, id: u64, name: &str, state: StepState, note: Option<&'static str>) {
        self.update(id, |job| {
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
        self.update(id, |job| {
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
        self.update(id, |job| {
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

    /// Runs one command of a step, with its progress going to the step.
    async fn step_op(
        &self,
        id: u64,
        action: Action,
        step: &'static str,
        op: &Op,
    ) -> Result<Output, StepFailure> {
        let on_line = |line: &str| {
            tracing::debug!(step, "{line}");
            if let Some(percent) = parse::percent(line) {
                self.set_percent(id, step, percent);
            }
        };
        StepFailure::of(failure_code(action, step), self.run(op, &on_line).await)
    }

    async fn remove_helpers(&self, module: &'static Module) {
        let Ok(project) = self.project().await else {
            return;
        };
        let mut names = vec![project.helper(&format!("{}-models", module.key))];
        names.extend(
            self.manifest
                .needed_by(module)
                .map(|c| project.helper(&format!("{}-model", c.key))),
        );
        for name in names {
            // A missing container is the usual case: the answer doesn't matter.
            let _ = self.run(&Op::RemoveHelper { name }, &ignore_lines).await;
        }
    }

    /// Starts installing `key`. `token` is the module's secret; without it the manager's own
    /// (`RAG_TOKEN`) is used. A module without a `token_env` takes none, and ignores one.
    pub fn install(self: &Arc<Self>, key: &str, token: Option<&str>) -> Result<Job, Error> {
        self.install_with(key, token, None)
    }

    /// Starts installing `key` with `model` in place of the module's own language model (ADR-161).
    /// Only a module with a model choice takes one.
    pub fn install_with(
        self: &Arc<Self>,
        key: &str,
        token: Option<&str>,
        model: Option<ModelRequest>,
    ) -> Result<Job, Error> {
        let module = self.module(key)?;
        if model.is_some() && module.language_model.is_none() {
            return Err(Error::ModelNotAllowed);
        }
        let token = match module.token_env {
            None => None,
            Some(var) => Some(match token {
                Some(token) => Secret::new(token).ok_or(Error::InvalidToken)?,
                None => self
                    .settings
                    .tokens
                    .iter()
                    .find(|(name, _)| *name == var)
                    .map(|(_, secret)| secret.clone())
                    .ok_or(Error::TokenRequired)?,
            }),
        };
        let job = self.begin(module.key, Action::Install, &INSTALL_STEPS)?;
        let this = Arc::clone(self);
        let id = job.id;
        tokio::spawn(async move {
            let failure = this
                .run_install(id, module, token.as_ref(), model.as_ref())
                .await
                .err();
            // A download stopped halfway leaves its temporary container behind.
            if failure.as_ref().is_some_and(|(step, _)| *step != "check") {
                this.remove_helpers(module).await;
            }
            this.finish(id, failure, token.as_ref());
        });
        Ok(job)
    }

    /// The `check` step's look at the shared parts that must already be current: an existing
    /// container of the component is inspected, and an install that would not work is refused
    /// before anything is created. Returns the note for a tag that couldn't be read.
    async fn check_current(&self, module: &'static Module) -> Result<Option<&'static str>, StepFailure> {
        let project = self.project().await.map_err(|err| StepFailure {
            code: err.code(),
            detail: vec![err.to_string()],
        })?;
        let world = self.world().await.map_err(|err| StepFailure {
            code: err.code(),
            detail: vec![err.to_string()],
        })?;
        let mut note = None;
        for component in self.manifest.needed_by(module) {
            if !module.requires_current.contains(&component.key) {
                continue;
            }
            let Some(container) = world.containers.iter().find(|c| c.service == component.service) else {
                continue;
            };
            let Some(inspected) = self.inspect(&project, container).await else {
                return Err(StepFailure {
                    code: "docker_unavailable",
                    detail: vec![format!("could not inspect the {} container", component.service)],
                });
            };
            match parse::ollama_tag(&inspected.image) {
                OllamaTag::Outdated => {
                    return Err(StepFailure {
                        code: "ollama_outdated",
                        detail: vec![format!(
                            "{} runs {}, which is older than Ollama {}.{}.{}",
                            component.service, inspected.image, MIN_OLLAMA.0, MIN_OLLAMA.1, MIN_OLLAMA.2
                        )],
                    });
                }
                OllamaTag::Unknown => note = Some("image_unverified"),
                OllamaTag::Current => {}
            }
            if !inspected.has_alias(&project.network(OLLAMA_NETWORK), OLLAMA_ALIAS) {
                return Err(StepFailure {
                    code: "ollama_network",
                    detail: vec![format!(
                        "{} isn't on the network {OLLAMA_NETWORK} as {OLLAMA_ALIAS}",
                        component.service
                    )],
                });
            }
        }
        Ok(note)
    }

    async fn run_install(
        &self,
        id: u64,
        module: &'static Module,
        token: Option<&Secret>,
        model: Option<&ModelRequest>,
    ) -> Result<(), (&'static str, StepFailure)> {
        // check: Docker answers, and there is room.
        self.set_step(id, "check", StepState::Running, None);
        let model_bytes = model.and_then(|model| model.bytes);
        let preflight = self.preflight_for(module.key, model_bytes).await.map_err(|err| {
            (
                "check",
                StepFailure {
                    code: err.code(),
                    detail: vec![err.to_string()],
                },
            )
        })?;
        preflight
            .refuse_without_space()
            .map_err(|failure| ("check", failure))?;
        let note = self
            .check_current(module)
            .await
            .map_err(|failure| ("check", failure))?;
        let gpu = preflight.gpu;
        self.remove_helpers(module).await;
        self.set_step(id, "check", StepState::Done, note);

        let components: Vec<&'static Component> = self.manifest.needed_by(module).collect();
        let services = self.services(module);

        let step = async |name: &'static str, op: Option<Op>| {
            let Some(op) = op else {
                self.set_step(id, name, StepState::Skipped, Some("not_needed"));
                return Ok(());
            };
            self.set_step(id, name, StepState::Running, None);
            self.step_op(id, Action::Install, name, &op)
                .await
                .map_err(|failure| (name, failure))?;
            self.set_step(id, name, StepState::Done, None);
            Ok(())
        };
        step(
            "build",
            (!module.build.is_empty()).then_some(Op::Build { module }),
        )
        .await?;
        step(
            "pull",
            (!components.is_empty()).then(|| Op::Pull {
                module,
                components: components.clone(),
            }),
        )
        .await?;
        step(
            "create",
            Some(Op::Create {
                module,
                services: services.clone(),
                gpu,
                token: token.cloned(),
            }),
        )
        .await?;
        step(
            "models",
            module.fetch.as_ref().map(|_| Op::FetchModels { module }),
        )
        .await?;
        let pulls: Vec<Op> = model
            .map(ModelRequest::name)
            .or(module.language_model)
            .map(|model| {
                components
                    .iter()
                    .filter(|c| c.model_target.is_some())
                    .map(|&component| Op::PullModel {
                        component,
                        model: model.to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        if pulls.is_empty() {
            self.set_step(id, "language_model", StepState::Skipped, Some("not_needed"));
        } else {
            self.set_step(id, "language_model", StepState::Running, None);
            for op in &pulls {
                self.step_op(id, Action::Install, "language_model", op)
                    .await
                    .map_err(|failure| ("language_model", failure))?;
            }
            self.set_step(id, "language_model", StepState::Done, None);
        }
        step(
            "start",
            Some(Op::Up {
                module,
                services,
                gpu,
                token: token.cloned(),
            }),
        )
        .await?;
        tracing::info!(module = module.key, "installed");
        Ok(())
    }

    /// Starts uninstalling `key`. The library and the models stay unless asked for; host folders
    /// always stay, and so do components another module still uses.
    pub fn uninstall(
        self: &Arc<Self>,
        key: &str,
        delete_library: bool,
        delete_models: bool,
    ) -> Result<Job, Error> {
        let module = self.module(key)?;
        let job = self.begin(module.key, Action::Uninstall, &UNINSTALL_STEPS)?;
        let this = Arc::clone(self);
        let id = job.id;
        tokio::spawn(async move {
            let failure = this
                .run_uninstall(id, module, delete_library, delete_models)
                .await
                .err();
            this.finish(id, failure, None);
        });
        Ok(job)
    }

    async fn run_uninstall(
        &self,
        id: u64,
        module: &'static Module,
        delete_library: bool,
        delete_models: bool,
    ) -> Result<(), (&'static str, StepFailure)> {
        let as_step = |step: &'static str| {
            move |err: Error| {
                (
                    step,
                    StepFailure {
                        code: err.code(),
                        detail: vec![err.to_string()],
                    },
                )
            }
        };
        self.set_step(id, "stop", StepState::Running, None);
        let project = self.project().await.map_err(as_step("stop"))?;
        let world = self.world().await.map_err(as_step("stop"))?;
        let present = self.present(&world);
        let freed = self.manifest.freed_by(module, &present);
        let kept_shared = self.manifest.needed_by(module).count() > freed.len();
        let mut services: Vec<&'static str> = module.services.to_vec();
        services.extend(freed.iter().map(|c| c.service));
        self.step_op(id, Action::Uninstall, "stop", &Op::Remove { module, services })
            .await
            .map_err(|failure| ("stop", failure))?;
        self.remove_helpers(module).await;
        self.set_step(id, "stop", StepState::Done, kept_shared.then_some("shared"));

        let world = self.world().await.map_err(as_step("library"))?;
        self.delete_volumes(
            id,
            "library",
            delete_library,
            &project,
            &world,
            module.library.to_vec(),
        )
        .await?;
        let mut models: Vec<&'static Volume> = module.models.to_vec();
        models.extend(freed.iter().flat_map(|c| c.models.iter().copied()));
        let note = (kept_shared && delete_models).then_some("shared");
        self.delete_volumes(id, "models", delete_models, &project, &world, models)
            .await?;
        if note.is_some() {
            self.set_step(id, "models", StepState::Done, note);
        }

        self.set_step(id, "images", StepState::Running, None);
        let mut images: Vec<&'static str> = module.image.into_iter().collect();
        images.extend(freed.iter().map(|c| c.image));
        let mut kept = false;
        for image in images {
            if self.image_exists(image).await {
                let removed = self
                    .run(&Op::RemoveImage { image }, &ignore_lines)
                    .await
                    .is_ok_and(|output| output.success());
                // Another container may still use it; the module is gone either way.
                kept |= !removed;
            }
        }
        self.set_step(id, "images", StepState::Done, kept.then_some("image_kept"));
        tracing::info!(module = module.key, delete_library, delete_models, "uninstalled");
        Ok(())
    }

    async fn delete_volumes(
        &self,
        id: u64,
        step: &'static str,
        wanted: bool,
        project: &Project,
        world: &World,
        volumes: Vec<&'static Volume>,
    ) -> Result<(), (&'static str, StepFailure)> {
        if !wanted {
            self.set_step(id, step, StepState::Skipped, Some("kept"));
            return Ok(());
        }
        self.set_step(id, step, StepState::Running, None);
        let mut host_folder = false;
        for volume in volumes {
            if self.settings.ctx.host_dir(volume).is_some() {
                host_folder = true;
                continue;
            }
            let name = project.volume(volume);
            if world.volumes.contains(&name) {
                self.step_op(id, Action::Uninstall, step, &Op::RemoveVolume { name })
                    .await
                    .map_err(|failure| (step, failure))?;
            }
        }
        self.set_step(
            id,
            step,
            StepState::Done,
            host_folder.then_some("host_folder_kept"),
        );
        Ok(())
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

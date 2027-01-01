//! The modules a release lists (ADR-163): what can be installed, what is, and the jobs that
//! install, update and uninstall one.
//!
//! The state of a module is read from Docker every time, never stored. The containers, networks
//! and volumes carry labels, so a module can still be uninstalled when no release lists it any
//! more.
//!
//! **The shared model server.** A module may need the language model server, which is no module of
//! its own: it is installed with the first module that needs it, updated with any of them, and
//! removed with the last. Who needs it is read from the labels of what is installed. What is there
//! and as the release wants it stays as it is, since another module may be using it.
//!
//! **A way back.** The container that an update replaces is renamed and stopped, and removed only
//! once the new one is healthy. When the new one doesn't get there, or the manager is stopped
//! halfway, the old one is put back as it was (`settle`).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use loreforge_release::manifest::Target;
use loreforge_release::modules::{Entry, Holds, Key, Kind, Module};
use semver::Version;
use serde::Serialize;

use crate::docker::{LineSink, Output, Project, RunError, Runner, Secret};
use crate::manager::{
    Action, ComponentView, ContainerView, DataView, Error, Existing, Job, JobState, MAX_MODEL_BYTES, Manager,
    ModelRequest, ModuleState, ModuleStatus, Preflight, Problem, StepFailure, StepState, failure_code,
    ignore_lines,
};
use crate::parse::{self, Placed, PullProgress, Stored, StoredVolume};
use crate::rules::{Names, OLD_NETWORKS, Op, Placement};

/// The steps of an install or update; `language_model` only where the model server is needed.
const APPLY_STEPS: [&str; 5] = ["check", "pull", "create", "models", "start"];
const APPLY_STEPS_WITH_MODEL: [&str; 6] = ["check", "pull", "create", "models", "language_model", "start"];
const REMOVE_STEPS: [&str; 4] = ["stop", "library", "models", "images"];

const GIB: u64 = 1024 * 1024 * 1024;
/// Room left over after an install, so the host doesn't run full.
pub const DISK_MARGIN: u64 = 2 * GIB;
/// What a language model of unknown size is taken to need while the model server has none yet:
/// Loreforge names the size of those on its own list.
pub const UNKNOWN_MODEL_BYTES: u64 = 22 * GIB;

/// How often a module may restart before it counts as failed.
const MAX_RESTARTS: u64 = 3;

/// How long a new container may take until its health check passes.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    pub every: Duration,
    pub at_most: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            every: Duration::from_secs(2),
            at_most: Duration::from_secs(600),
        }
    }
}

/// The platform whose images run here.
pub fn host_target() -> Option<Target> {
    match std::env::consts::ARCH {
        "x86_64" => Some(Target::X86_64LinuxGnu),
        "aarch64" => Some(Target::Aarch64LinuxGnu),
        _ => None,
    }
}

/// What a status says of a module's versions. A part of Loreforge itself has the versions of the
/// model server it needs: its own are Loreforge's.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedView {
    /// The version that is installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    /// The version an install or update brings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listed_version: Option<String>,
    /// The release lists it, or the model server it needs, in another version than what runs.
    pub update_available: bool,
    /// Why it can't be installed or updated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    /// It isn't published: whoever runs the server is trying it.
    pub trial: bool,
    /// Where Loreforge reaches it, once it is installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Loreforge is on its network.
    pub connected: bool,
}

/// What the manager may run as a module now.
struct Offer {
    names: Names,
    version: Option<Version>,
    trial: bool,
    /// The shared parts it needs.
    needs: Vec<Key>,
    plan: Result<Plan, Problem>,
}

/// What an install of a module brings.
#[derive(Debug, Clone)]
struct Plan {
    names: Names,
    needs: Vec<Key>,
    /// Its own container. A part of Loreforge itself has none.
    own: Option<Box<Placement>>,
    /// The shared parts it needs.
    servers: Vec<Placement>,
}

impl Plan {
    /// Everything that runs for it: the shared parts first, since the module uses them.
    fn placements(&self) -> impl Iterator<Item = &Placement> {
        self.servers.iter().chain(self.own.as_deref())
    }
}

/// One entry the manager knows: of the accepted release, or being tried.
struct Known {
    key: Key,
    trial: bool,
    /// `None` for an entry in a format this manager can't read.
    module: Option<Module>,
    /// The image on this server a trial runs.
    image: Option<String>,
}

impl Known {
    fn is_model_server(&self) -> bool {
        self.module
            .as_ref()
            .is_some_and(|module| module.kind == Kind::ModelServer)
    }
}

/// What Docker shows of the modules.
struct Scene {
    containers: Vec<Placed>,
    volumes: Vec<StoredVolume>,
}

impl Scene {
    fn container(&self, name: &str) -> Option<&Placed> {
        self.containers.iter().find(|c| c.name() == name)
    }

    fn volumes_of<'a>(&'a self, key: &'a Key) -> impl Iterator<Item = &'a StoredVolume> {
        self.volumes
            .iter()
            .filter(move |volume| volume.module == key.as_str() && volume.holds != Stored::Nothing)
    }

    /// The volume that says this part of Loreforge is installed.
    fn marker(&self, key: &Key) -> Option<&StoredVolume> {
        self.volumes
            .iter()
            .find(|volume| volume.module == key.as_str() && volume.holds == Stored::Nothing)
    }

    /// The modules something is there of, without the shared parts. What isn't a key was not made
    /// by the manager.
    fn keys(&self) -> BTreeSet<Key> {
        let containers = self
            .containers
            .iter()
            .filter(|container| !container.is_model_server())
            .filter_map(Placed::module);
        let volumes = self
            .volumes
            .iter()
            .filter(|volume| !volume.model_server)
            .map(|volume| volume.module.as_str());
        containers.chain(volumes).filter_map(Key::parse).collect()
    }

    /// The shared parts that have a container.
    fn servers(&self) -> BTreeSet<Key> {
        self.containers
            .iter()
            .filter(|container| container.is_model_server())
            .filter_map(Placed::module)
            .filter_map(Key::parse)
            .collect()
    }

    /// What the module that is installed needs; `None` when it isn't installed.
    fn needs(&self, names: &Names) -> Option<Vec<Key>> {
        self.container(&names.container())
            .or_else(|| self.container(&names.previous()))
            .map(Placed::needs)
            .or_else(|| self.marker(&names.key).map(|marker| marker.needs.clone()))
    }

    /// The installed modules that need the shared part `server`.
    fn users(&self, project: &Project, server: &Key) -> BTreeSet<Key> {
        self.keys()
            .into_iter()
            .filter(|key| {
                self.needs(&Names::new(project, key))
                    .is_some_and(|needs| needs.contains(server))
            })
            .collect()
    }
}

fn state(current: Option<&Placed>, previous: Option<&Placed>) -> ModuleState {
    match current {
        // An update that was cut off, until it is settled.
        None if previous.is_some() => ModuleState::Failed,
        None => ModuleState::NotInstalled,
        Some(c) if c.healthy() => ModuleState::Installed,
        Some(c) if c.state() == "running" && c.health() == "starting" => ModuleState::Starting,
        Some(_) => ModuleState::Failed,
    }
}

/// An image by digest came from a registry and can be fetched again; any other was built here.
fn is_published(image: &str) -> bool {
    image.contains("@sha256:")
}

/// What [`Manager::settle`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settled {
    /// No update was under way.
    Nothing,
    /// The new container is healthy: the update is done.
    Forward,
    /// The container that ran before runs again.
    Back,
}

/// A job that installs or updates, for the functions that run its steps.
struct Applying<'a> {
    id: u64,
    action: Action,
    plan: &'a Plan,
    token: Option<&'a Secret>,
    model: Option<&'a ModelRequest>,
}

type StepFailed = (&'static str, StepFailure);

fn failed(code: &'static str, detail: impl Into<String>) -> StepFailure {
    StepFailure {
        code,
        detail: vec![detail.into()],
    }
}

fn unanswered(err: &Error) -> StepFailure {
    failed(err.code(), err.to_string())
}

impl<R: Runner> Manager<R> {
    async fn docker(&self, op: &Op, on_line: LineSink<'_>) -> Result<Output, RunError> {
        self.runner.run(&op.invocation(), on_line).await
    }

    /// Runs a command whose failure doesn't matter to the caller, and tells whether it worked.
    async fn tried(&self, op: &Op) -> bool {
        self.docker(op, &ignore_lines)
            .await
            .is_ok_and(|output| output.success())
    }

    /// Runs a read-only command and returns its output, or why Docker couldn't answer.
    pub(crate) async fn look(&self, op: &Op) -> Result<String, Error> {
        let output = self
            .docker(op, &ignore_lines)
            .await
            .map_err(|err| Error::Docker(err.to_string()))?;
        if output.success() {
            Ok(output.stdout)
        } else {
            Err(Error::Docker(output.tail.join(" / ")))
        }
    }

    /// The containers `list` names. One that is removed between the two commands fails the second,
    /// so they are asked again.
    async fn placed(&self, list: &Op) -> Result<Vec<Placed>, Error> {
        let mut tries = 0;
        loop {
            let containers: Vec<String> = self.look(list).await?.lines().map(str::to_owned).collect();
            if containers.is_empty() {
                return Ok(Vec::new());
            }
            match self.look(&Op::Inspect { containers }).await {
                Ok(text) => {
                    return parse::placed(&text).ok_or_else(|| {
                        Error::Docker("docker container inspect printed something unexpected".into())
                    });
                }
                Err(_) if tries < 2 => tries += 1,
                Err(err) => return Err(err),
            }
        }
    }

    async fn scene(&self, project: &Project) -> Result<Scene, Error> {
        let containers = self
            .placed(&Op::Containers {
                project: project.clone(),
            })
            .await?;
        let volumes = self
            .look(&Op::Volumes {
                project: project.clone(),
            })
            .await?;
        Ok(Scene {
            containers,
            volumes: parse::stored_volumes(&volumes),
        })
    }

    /// Everything that is listed or being tried. A trial wins over the release.
    fn known(&self) -> Vec<Known> {
        let listed = self.store().accepted().map(|release| release.modules);
        let mut known: Vec<Known> = listed
            .iter()
            .flat_map(|list| list.entries())
            .map(|entry| Known {
                key: entry.key().clone(),
                trial: false,
                module: match entry {
                    Entry::Module(module) => Some((**module).clone()),
                    Entry::Newer { .. } => None,
                },
                image: None,
            })
            .collect();
        for trial in self.store().trials() {
            known.retain(|entry| entry.key != trial.module.key);
            known.push(Known {
                key: trial.module.key.clone(),
                trial: true,
                module: Some(trial.module),
                image: trial.image,
            });
        }
        known
    }

    /// Where the container of `module` goes, and from which image.
    fn place(
        &self,
        project: &Project,
        module: &Module,
        tried: Option<&String>,
    ) -> Result<Placement, Problem> {
        let image = match tried {
            Some(image) => image.clone(),
            None => self
                .settings
                .target
                .and_then(|target| module.image(target))
                .ok_or(Problem::NoImage)?
                .image
                .to_string(),
        };
        Ok(Placement {
            names: Names::new(project, &module.key),
            image,
            folders: self
                .settings
                .folders
                .iter()
                .filter(|folder| folder.module == module.key)
                .cloned()
                .collect(),
            module: module.clone(),
        })
    }

    fn plan(&self, project: &Project, entry: &Known, known: &[Known]) -> Result<Plan, Problem> {
        let module = entry.module.as_ref().ok_or(Problem::ManagerTooOld)?;
        let servers = module
            .needs
            .iter()
            .map(|need| {
                let server = known
                    .iter()
                    .find(|other| other.key == *need)
                    .ok_or(Problem::NotListed)?;
                match &server.module {
                    Some(part) if part.kind == Kind::ModelServer => {
                        self.place(project, part, server.image.as_ref())
                    }
                    Some(_) => Err(Problem::NotListed),
                    None => Err(Problem::ManagerTooOld),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        let own = match module.kind {
            Kind::Service => Some(Box::new(self.place(project, module, entry.image.as_ref())?)),
            Kind::Feature | Kind::ModelServer => None,
        };
        Ok(Plan {
            names: Names::new(project, &module.key),
            needs: module.needs.clone(),
            own,
            servers,
        })
    }

    /// Every module that is listed or being tried. The model server isn't one: it comes with the
    /// modules that need it.
    fn offers(&self, project: &Project) -> Vec<Offer> {
        let known = self.known();
        known
            .iter()
            .filter(|entry| !entry.is_model_server())
            .map(|entry| {
                let plan = self.plan(project, entry, &known);
                let version = match &plan {
                    Ok(Plan {
                        own: None, servers, ..
                    }) => servers.first().map(|server| server.module.version.clone()),
                    _ => entry.module.as_ref().map(|module| module.version.clone()),
                };
                Offer {
                    names: Names::new(project, &entry.key),
                    version,
                    trial: entry.trial,
                    needs: entry
                        .module
                        .as_ref()
                        .map(|module| module.needs.clone())
                        .unwrap_or_default(),
                    plan,
                }
            })
            .collect()
    }

    /// The offer for `key`. A module that is only there still, without a release that lists it, has
    /// one that says so; with nothing of it left there is no such module.
    fn offer(&self, project: &Project, scene: &Scene, key: &str) -> Result<Offer, Error> {
        if let Some(offer) = self
            .offers(project)
            .into_iter()
            .find(|offer| offer.names.key.as_str() == key)
        {
            return Ok(offer);
        }
        scene
            .keys()
            .into_iter()
            .find(|found| found.as_str() == key)
            .map(|key| not_listed(project, &key))
            .ok_or(Error::UnknownModule)
    }

    /// The state of every listed module, of every one being tried, and of every one that is still
    /// there. Loreforge asks when it starts and when a DM looks, so this is also where its
    /// container, which compose may have replaced, is joined to the modules' networks again.
    pub async fn statuses(&self) -> Result<Vec<ModuleStatus>, Error> {
        let project = self.project().await?;
        // Read before Docker is: a job seen as done has left everything that is seen next.
        let job = self.job();
        let scene = self.scene(&project).await?;
        let mut offers = self.offers(&project);
        for key in scene.keys() {
            if !offers.iter().any(|offer| offer.names.key == key) {
                offers.push(not_listed(&project, &key));
            }
        }
        let connected = self.connect(&project, &scene).await;
        Ok(offers
            .iter()
            .map(|offer| {
                let job = job.clone().filter(|job| job.module == offer.names.key.as_str());
                self.view(&project, &scene, &connected, offer, job)
            })
            .collect())
    }

    /// The state of one. A module that was just uninstalled for good, and that no release lists,
    /// is answered for as long as its job is the last one: whoever follows the job sees it end.
    pub async fn status(&self, key: &str) -> Result<ModuleStatus, Error> {
        let statuses = self.statuses().await?;
        if let Some(status) = statuses.into_iter().find(|status| status.key == key) {
            return Ok(status);
        }
        let job = self.job_for(key).ok_or(Error::UnknownModule)?;
        let key = Key::parse(key).ok_or(Error::UnknownModule)?;
        let nothing = Scene {
            containers: Vec::new(),
            volumes: Vec::new(),
        };
        let project = self.project().await?;
        Ok(self.view(&project, &nothing, &[], &not_listed(&project, &key), Some(job)))
    }

    /// What is there of the data of a module, or of the model server.
    fn data(&self, scene: &Scene, key: &Key, placement: Option<&Placement>, holds: Holds) -> DataView {
        let stored = match holds {
            Holds::Library => Stored::Library,
            Holds::Models => Stored::Models,
        };
        let host_folder = placement.is_some_and(|placement| {
            placement
                .module
                .volumes
                .iter()
                .any(|volume| volume.holds == holds && placement.folder(&volume.name).is_some())
        });
        DataView {
            present: host_folder || scene.volumes_of(key).any(|volume| volume.holds == stored),
            host_folder,
        }
    }

    /// The same of a module with the shared parts it needs, whose models count as its own.
    fn all_data(&self, scene: &Scene, offer: &Offer, holds: Holds) -> DataView {
        let plan = offer.plan.as_ref().ok();
        let own = self.data(
            scene,
            &offer.names.key,
            plan.and_then(|plan| plan.own.as_deref()),
            holds,
        );
        offer.needs.iter().fold(own, |all, need| {
            let server = plan.and_then(|plan| plan.servers.iter().find(|server| server.names.key == *need));
            let data = self.data(scene, need, server, holds);
            DataView {
                present: all.present || data.present,
                host_folder: all.host_folder || data.host_folder,
            }
        })
    }

    /// The shared parts a module needs, as Docker shows them.
    fn components(
        &self,
        project: &Project,
        scene: &Scene,
        offer: &Offer,
        needs: &[Key],
    ) -> Vec<ComponentView> {
        needs
            .iter()
            .map(|need| {
                let container = scene.container(&Names::new(project, need).container());
                ComponentView {
                    key: need.to_string(),
                    present: container.is_some(),
                    running: container.is_some_and(|c| c.state() == "running"),
                    gpu: container.is_some_and(|c| c.gpu),
                    used_by: scene
                        .users(project, need)
                        .into_iter()
                        .filter(|user| *user != offer.names.key)
                        .map(|user| user.to_string())
                        .collect(),
                }
            })
            .collect()
    }

    fn view(
        &self,
        project: &Project,
        scene: &Scene,
        connected: &[Key],
        offer: &Offer,
        job: Option<Job>,
    ) -> ModuleStatus {
        let names = &offer.names;
        let current = scene.container(&names.container());
        let installed_needs = scene.needs(names);
        let needs = installed_needs.as_ref().unwrap_or(&offer.needs);
        let servers: Vec<(Names, Option<&Placed>)> = needs
            .iter()
            .map(|need| {
                let names = Names::new(project, need);
                let container = scene.container(&names.container());
                (names, container)
            })
            .collect();
        let without_container = scene.marker(&names.key).is_some();
        let state = match &job {
            Some(job) if job.state == JobState::Running => match job.action {
                Action::Install => ModuleState::Installing,
                Action::Update => ModuleState::Updating,
                Action::Uninstall => ModuleState::Uninstalling,
            },
            _ => {
                let own = if without_container {
                    ModuleState::Installed
                } else {
                    state(current, scene.container(&names.previous()))
                };
                // It works only as long as what it needs does.
                servers
                    .iter()
                    .fold(own, |all, (names, container)| match (all, container) {
                        (ModuleState::NotInstalled | ModuleState::Failed, _) => all,
                        (_, None) => ModuleState::Failed,
                        (all, Some(_)) => match state(*container, scene.container(&names.previous())) {
                            ModuleState::Installed => all,
                            other => other,
                        },
                    })
            }
        };
        let changed = |placement: &Placement| {
            scene
                .container(&placement.names.container())
                .is_some_and(|running| running.fingerprint() != Some(placement.fingerprint().as_str()))
        };
        let update_available = installed_needs.is_some()
            && offer
                .plan
                .as_ref()
                .is_ok_and(|plan| plan.placements().any(changed));
        let installed_version = if without_container {
            servers.iter().find_map(|(_, container)| container.as_ref())
        } else {
            current.as_ref()
        }
        .and_then(|container| container.version())
        .map(str::to_owned);
        ModuleStatus {
            key: names.key.to_string(),
            state,
            containers: current
                .into_iter()
                .chain(servers.iter().filter_map(|(_, container)| *container))
                .map(|c| ContainerView {
                    service: c.name().to_owned(),
                    state: c.state().to_owned(),
                    health: c.health().to_owned(),
                })
                .collect(),
            library: self.all_data(scene, offer, Holds::Library),
            models: self.all_data(scene, offer, Holds::Models),
            components: self.components(project, scene, offer, needs),
            listed: ListedView {
                installed_version,
                listed_version: offer.version.as_ref().map(Version::to_string),
                update_available,
                problem: offer.plan.as_ref().err().copied(),
                trial: offer.trial,
                address: current.map(|_| names.address()),
                connected: if without_container {
                    needs.iter().all(|need| connected.contains(need))
                } else {
                    connected.contains(&names.key)
                },
            },
            job,
        }
    }

    /// Joins Loreforge's container to the network of everything that runs for a module, and the
    /// model server to the networks of the modules that need it. Returns what Loreforge is on the
    /// network of. While a job runs, which may be removing a network, it only looks.
    async fn connect(&self, project: &Project, scene: &Scene) -> Vec<Key> {
        let idle = !self.busy();
        if idle {
            self.connect_servers(project, scene).await;
        }
        let running: Vec<Names> = scene
            .keys()
            .iter()
            .chain(&scene.servers())
            .map(|key| Names::new(project, key))
            .filter(|names| scene.container(&names.container()).is_some())
            .collect();
        if running.is_empty() {
            return Vec::new();
        }
        let loreforge = self.loreforge(project).await;
        let mut connected = Vec::new();
        for names in running {
            let network = names.network();
            let mut joined = !loreforge.is_empty();
            for container in &loreforge {
                if container.on_network(&network) {
                    continue;
                }
                joined &= idle && self.join(&network, container, None).await;
            }
            if joined {
                connected.push(names.key);
            }
        }
        connected
    }

    /// Joins each shared part to the networks of the modules that need it.
    async fn connect_servers(&self, project: &Project, scene: &Scene) {
        for key in scene.servers() {
            let server = Names::new(project, &key);
            let Some(container) = scene.container(&server.container()) else {
                continue;
            };
            for user in scene.users(project, &key) {
                let user = Names::new(project, &user);
                if scene.container(&user.container()).is_some() && !container.on_network(&user.network()) {
                    self.join(&user.network(), container, Some(server.host())).await;
                }
            }
        }
    }

    /// What installing or updating `key` needs. `model_bytes` is the size of the language model it
    /// brings (ADR-161), which Loreforge sends only for one it found missing.
    pub async fn preflight(&self, key: &str, model_bytes: Option<u64>) -> Result<Preflight, Error> {
        let project = self.project().await?;
        let scene = self.scene(&project).await?;
        let offer = self.offer(&project, &scene, key)?;
        if model_bytes.is_some() && offer.needs.is_empty() {
            return Err(Error::ModelNotAllowed);
        }
        if model_bytes.is_some_and(|bytes| bytes > MAX_MODEL_BYTES) {
            return Err(Error::InvalidModel);
        }
        let info = self.info().await?;
        let mut image = true;
        let mut needed = DISK_MARGIN;
        if let Ok(plan) = &offer.plan {
            for placement in plan.placements() {
                let (there, bytes) = self.needed(&scene, placement).await;
                needed = needed.saturating_add(bytes);
                image &= there;
            }
            let models_there = plan.servers.iter().all(|server| {
                self.data(&scene, &server.names.key, Some(server), Holds::Models)
                    .present
            });
            needed = needed.saturating_add(match model_bytes {
                Some(bytes) => bytes,
                None if models_there => 0,
                None => UNKNOWN_MODEL_BYTES,
            });
        }
        let free = (self.settings.free_space)();
        Ok(Preflight {
            key: offer.names.key.to_string(),
            problem: offer.plan.as_ref().err().copied(),
            docker_version: info.server_version.clone(),
            gpu: self.gpu(&info),
            free_bytes: free,
            needed_bytes: needed,
            enough_space: free.is_none_or(|free| free >= needed),
            existing: Existing {
                containers: scene.needs(&offer.names).is_some(),
                image: image && offer.plan.is_ok(),
                library: self.all_data(&scene, &offer, Holds::Library).present,
                models: self.all_data(&scene, &offer, Holds::Models).present,
            },
            components: self.components(&project, &scene, &offer, &offer.needs),
        })
    }

    /// Whether the image of `placement` is there, and the space its image and its own download
    /// still need.
    async fn needed(&self, scene: &Scene, placement: &Placement) -> (bool, u64) {
        let module = &placement.module;
        let mut needed: u64 = 0;
        let image = self
            .tried(&Op::ImageExists {
                image: placement.image.clone(),
            })
            .await;
        if !image
            && is_published(&placement.image)
            && let Some(listed) = self.settings.target.and_then(|target| module.image(target))
        {
            // Docker may keep the compressed layers besides the unpacked ones.
            needed = listed.download_size.saturating_add(listed.disk_size);
        }
        if let Some(download) = &module.download {
            let there = placement.folder(&download.volume).is_some()
                || scene
                    .volumes_of(&placement.names.key)
                    .any(|volume| volume.volume == download.volume);
            let new = scene
                .container(&placement.names.container())
                .and_then(Placed::fingerprint)
                .is_some_and(|ran| !placement.same_download(ran));
            if !there || new {
                needed = needed.saturating_add(download.size);
            }
        }
        (image, needed)
    }

    /// Starts installing `key` as the release lists it. An installed one is started anew, with the
    /// same way back as an update. `token` is what Loreforge will send a module's service with
    /// every request; a part of Loreforge itself has no service and takes none. `model` is the
    /// language model to download, for a module that uses one.
    pub async fn install(
        self: &Arc<Self>,
        key: &str,
        token: Option<&str>,
        model: Option<ModelRequest>,
    ) -> Result<Job, Error> {
        self.apply(key, token, model, Action::Install).await
    }

    /// Starts updating `key`, and the model server it needs, to what the release lists.
    pub async fn update(
        self: &Arc<Self>,
        key: &str,
        token: Option<&str>,
        model: Option<ModelRequest>,
    ) -> Result<Job, Error> {
        self.apply(key, token, model, Action::Update).await
    }

    async fn apply(
        self: &Arc<Self>,
        key: &str,
        token: Option<&str>,
        model: Option<ModelRequest>,
        action: Action,
    ) -> Result<Job, Error> {
        let project = self.project().await?;
        let scene = self.scene(&project).await?;
        let offer = self.offer(&project, &scene, key)?;
        if model.is_some() && offer.needs.is_empty() {
            return Err(Error::ModelNotAllowed);
        }
        if action == Action::Update && offer.plan.is_ok() {
            let status = self.view(&project, &scene, &[], &offer, None);
            if scene.needs(&offer.names).is_none() {
                return Err(Error::NotInstalled);
            }
            if !status.listed.update_available {
                return Err(Error::UpToDate);
            }
        }
        let plan = offer.plan.map_err(Error::Unavailable)?;
        let token = match (&plan.own, token) {
            (Some(_), Some(token)) => Some(Secret::new(token).ok_or(Error::InvalidToken)?),
            (Some(_), None) => return Err(Error::TokenRequired),
            (None, _) => None,
        };
        let steps: &[&str] = if plan.servers.is_empty() {
            &APPLY_STEPS
        } else {
            &APPLY_STEPS_WITH_MODEL
        };
        let job = self.begin(key, action, steps)?;
        let this = Arc::clone(self);
        let id = job.id;
        tokio::spawn(async move {
            let _turn = this.turn.lock().await;
            let applying = Applying {
                id,
                action,
                plan: &plan,
                token: token.as_ref(),
                model: model.as_ref(),
            };
            let failure = this.run_apply(&applying).await.err();
            if failure.is_some() {
                // A model server that came with a module that isn't there after all goes too. What
                // it downloaded stays for the next try.
                this.remove_unused_servers(&plan.names.project).await;
            }
            this.finish(id, failure, token.as_ref());
        });
        Ok(job)
    }

    /// Runs one command of a step, with its progress going to the step. `part` counts the commands
    /// of a step that has several of the kind: this one's number, from 0, and how many there are.
    async fn step_op(
        &self,
        id: u64,
        action: Action,
        step: &'static str,
        op: &Op,
        part: (usize, usize),
    ) -> Result<Output, StepFailed> {
        let pulled = std::sync::Mutex::new(PullProgress::default());
        let on_line = |line: &str| {
            tracing::debug!(step, "{line}");
            let percent = match op {
                Op::Pull { .. } => pulled.lock().ok().and_then(|mut pulled| pulled.line(line)),
                Op::Download { .. } | Op::PullModel { .. } => parse::percent(line),
                _ => None,
            };
            if let Some(percent) = percent {
                let all = (part.0 * 100 + usize::from(percent)) / part.1.max(1);
                self.set_percent(id, step, u8::try_from(all).unwrap_or(100));
            }
        };
        StepFailure::of(failure_code(action, step), self.docker(op, &on_line).await)
            .map_err(|failure| (step, failure))
    }

    async fn run_apply(&self, job: &Applying<'_>) -> Result<(), StepFailed> {
        let &Applying { id, action, plan, .. } = job;
        let key = plan.names.key.as_str();

        self.set_step(id, "check", StepState::Running, None);
        // What an update that was cut off left behind.
        for placement in plan.placements() {
            self.settle(&placement.names)
                .await
                .map_err(|failure| ("check", failure))?;
        }
        let gpu = self.check(job).await.map_err(|failure| ("check", failure))?;
        self.set_step(id, "check", StepState::Done, None);

        self.set_step(id, "pull", StepState::Running, None);
        let mut missing = Vec::new();
        for placement in plan.placements() {
            let image = placement.image.clone();
            if self.tried(&Op::ImageExists { image: image.clone() }).await {
                continue;
            }
            if !is_published(&image) {
                let code = failure_code(action, "pull");
                return Err((
                    "pull",
                    failed(code, format!("there is no image {image} on this server")),
                ));
            }
            missing.push(image);
        }
        let count = missing.len();
        for (index, image) in missing.into_iter().enumerate() {
            self.step_op(id, action, "pull", &Op::Pull { image }, (index, count))
                .await?;
        }
        self.set_step(id, "pull", StepState::Done, None);

        self.set_step(id, "create", StepState::Running, None);
        let mut note = None;
        for placement in plan.placements() {
            note = self.create(id, action, placement).await?.or(note);
        }
        self.set_step(id, "create", StepState::Done, note);

        let download = plan
            .own
            .as_ref()
            .filter(|own| own.module.download.is_some())
            .map(|own| Op::Download {
                placement: own.clone(),
            });
        self.download(job, "models", &plan.names, download).await?;
        if let Some(server) = plan.servers.first() {
            let pull = job.model.map(|model| Op::PullModel {
                placement: Box::new(server.clone()),
                model: model.name().to_owned(),
            });
            self.download(job, "language_model", &server.names, pull).await?;
        }

        self.set_step(id, "start", StepState::Running, None);
        for server in &plan.servers {
            self.serve(job, server, gpu && server.module.gpu).await?;
        }
        if let Some(own) = &plan.own {
            self.replace(job, own, gpu && own.module.gpu, &[]).await?;
        } else {
            let mark = Op::Mark {
                names: plan.names.clone(),
                needs: plan.needs.clone(),
            };
            self.step_op(id, action, "start", &mark, (0, 1)).await?;
        }
        self.set_step(id, "start", StepState::Done, None);
        tracing::info!(module = key, "installed");
        Ok(())
    }

    /// A step that downloads something in a temporary container, or is skipped without one.
    async fn download(
        &self,
        job: &Applying<'_>,
        step: &'static str,
        names: &Names,
        op: Option<Op>,
    ) -> Result<(), StepFailed> {
        let Some(op) = op else {
            self.set_step(job.id, step, StepState::Skipped, Some("not_needed"));
            return Ok(());
        };
        self.set_step(job.id, step, StepState::Running, None);
        let downloaded = self.step_op(job.id, job.action, step, &op, (0, 1)).await;
        if downloaded.is_err() {
            // One that was stopped halfway leaves its container behind.
            self.remove_container(&names.download()).await;
        }
        downloaded?;
        self.set_step(job.id, step, StepState::Done, None);
        Ok(())
    }

    /// The `check` step: the folders are the module's, Docker answers, and there is room. Returns
    /// whether this server has a GPU for it.
    async fn check(&self, job: &Applying<'_>) -> Result<bool, StepFailure> {
        for placement in job.plan.placements() {
            for folder in &placement.folders {
                if !placement
                    .module
                    .volumes
                    .iter()
                    .any(|volume| volume.name == folder.volume)
                {
                    return Err(failed(
                        "folder_unknown",
                        format!(
                            "MODULE_FOLDERS names {}/{}, which this module doesn't have",
                            folder.module, folder.volume
                        ),
                    ));
                }
            }
        }
        let preflight = self
            .preflight(
                job.plan.names.key.as_str(),
                job.model.and_then(|model| model.bytes),
            )
            .await
            .map_err(|err| unanswered(&err))?;
        preflight.refuse_without_space()?;
        Ok(preflight.gpu)
    }

    /// The `create` step: the network and the volumes, unless they are there. Returns the note for a
    /// Docker that can't isolate the network from the server.
    async fn create(
        &self,
        id: u64,
        action: Action,
        placement: &Placement,
    ) -> Result<Option<&'static str>, StepFailed> {
        let mut note = None;
        let names = &placement.names;
        let network = Op::Network { names: names.clone() };
        match self.look(&network).await {
            Ok(found) if found.trim() == format!("true {} {}", names.project, names.key) => {}
            Ok(_) => {
                return Err((
                    "create",
                    failed(
                        failure_code(action, "create"),
                        format!("there is another network named {}", names.network()),
                    ),
                ));
            }
            Err(_) => {
                let create = |isolated: bool| Op::CreateNetwork {
                    placement: Box::new(placement.clone()),
                    isolated,
                };
                if !self.tried(&create(true)).await {
                    self.step_op(id, action, "create", &create(false), (0, 1)).await?;
                    tracing::warn!(
                        module = %names.key,
                        "this Docker can't isolate a network from the server; Docker 28 or later does"
                    );
                    note = Some("network_not_isolated");
                }
            }
        }
        for volume in placement.volumes() {
            let op = Op::CreateVolume {
                placement: Box::new(placement.clone()),
                volume: volume.clone(),
            };
            self.step_op(id, action, "create", &op, (0, 1)).await?;
        }
        Ok(note)
    }

    /// The `start` step for the model server: what runs already as the release wants it stays, and
    /// anything else is replaced. Then it is on the network of every module that needs it.
    async fn serve(&self, job: &Applying<'_>, server: &Placement, gpu: bool) -> Result<(), StepFailed> {
        let project = &server.names.project;
        let scene = self
            .scene(project)
            .await
            .map_err(|err| ("start", unanswered(&err)))?;
        let running = scene.container(&server.names.container());
        let fits = running.is_some_and(|running| {
            running.healthy()
                && running.gpu == gpu
                && running.fingerprint() == Some(server.fingerprint().as_str())
        });
        let mut networks: Vec<String> = scene
            .users(project, &server.names.key)
            .iter()
            .map(|user| Names::new(project, user))
            .filter(|user| scene.container(&user.container()).is_some())
            .map(|user| user.network())
            .collect();
        if let Some(own) = &job.plan.own {
            let network = own.names.network();
            if !networks.contains(&network) {
                networks.push(network);
            }
        }
        if !fits {
            return self.replace(job, server, gpu, &networks).await;
        }
        for network in networks {
            if running.is_some_and(|running| !running.on_network(&network)) {
                self.join_server(job, server, &network).await?;
            }
        }
        Ok(())
    }

    /// Joins the running model server to a module's network. Unlike Loreforge, which joins at the
    /// next status too, a module that starts without its model server wouldn't work.
    async fn join_server(
        &self,
        job: &Applying<'_>,
        server: &Placement,
        network: &str,
    ) -> Result<(), StepFailed> {
        let connect = Op::Connect {
            network: network.to_owned(),
            container: server.names.container(),
            alias: Some(server.names.host()),
        };
        self.step_op(job.id, job.action, "start", &connect, (0, 1))
            .await
            .map(|_| ())
    }

    /// The `start` step: the new container in place of the one that runs, if there is one, which
    /// comes back when the new one doesn't get healthy. `networks` are the other ones it joins.
    async fn replace(
        &self,
        job: &Applying<'_>,
        placement: &Placement,
        gpu: bool,
        networks: &[String],
    ) -> Result<(), StepFailed> {
        let &Applying { id, action, .. } = job;
        let names = &placement.names;
        let old = self
            .scene(&names.project)
            .await
            .map_err(|err| ("start", unanswered(&err)))?
            .container(&names.container())
            .cloned();
        let started = async {
            if old.is_some() {
                // Renamed before it stops: whatever happens from here on, its name tells that it is
                // the one to go back to.
                let rename = Op::Rename {
                    container: names.container(),
                    to: names.previous(),
                };
                self.step_op(id, action, "start", &rename, (0, 1)).await?;
                let stop = Op::Stop {
                    container: names.previous(),
                };
                self.step_op(id, action, "start", &stop, (0, 1)).await?;
            }
            let run = Op::Run {
                placement: Box::new(placement.clone()),
                gpu,
                token: match placement.module.kind {
                    Kind::Service => job.token.cloned(),
                    Kind::ModelServer | Kind::Feature => None,
                },
            };
            self.step_op(id, action, "start", &run, (0, 1)).await?;
            for network in networks {
                self.join_server(job, placement, network).await?;
            }
            self.healthy(names).await.map_err(|failure| ("start", failure))
        }
        .await;
        let settled = self.settle(names).await;
        match (started, settled) {
            (Ok(()), Err(failure)) => {
                // The new one runs. The old one is removed at the next chance.
                tracing::warn!(module = %names.key, detail = ?failure.detail, "could not remove the old container");
            }
            (Ok(()), Ok(Settled::Nothing | Settled::Forward)) | (Err(_), Ok(Settled::Forward)) => {}
            (started, Ok(Settled::Back)) => {
                if let Some(old) = &old {
                    self.drop_image(&placement.image, &old.image).await;
                }
                let detail = match started {
                    Err((_, failure)) => failure.detail,
                    Ok(()) => vec!["it was healthy only for a moment".to_owned()],
                };
                return Err((
                    "start",
                    StepFailure {
                        code: "update_rolled_back",
                        detail,
                    },
                ));
            }
            (Err((step, failure)), Ok(Settled::Nothing)) => {
                // Nothing ran before, or the running one couldn't even be renamed and still runs.
                if old.is_none() {
                    self.remove_container(&names.container()).await;
                    self.remove_network(names).await;
                }
                return Err((step, failure));
            }
            (Err((step, mut failure)), Err(back)) => {
                failure.code = "rollback_failed";
                failure.detail.extend(back.detail);
                return Err((step, failure));
            }
        }
        let network = names.network();
        for container in self.loreforge(&names.project).await {
            if !container.on_network(&network) {
                self.join(&network, &container, None).await;
            }
        }
        Ok(())
    }

    /// Loreforge's own container. Not finding it stops nothing: the module works, and the next
    /// status tries again.
    async fn loreforge(&self, project: &Project) -> Vec<Placed> {
        let list = Op::Loreforge {
            project: project.clone(),
        };
        self.placed(&list).await.unwrap_or_else(|err| {
            tracing::warn!(error = %err, "could not look for Loreforge's container");
            Vec::new()
        })
    }

    /// Joins `container`, which is Loreforge's or the model server's, to a module's network.
    async fn join(&self, network: &str, container: &Placed, alias: Option<String>) -> bool {
        let connect = Op::Connect {
            network: network.to_owned(),
            container: container.id.clone(),
            alias,
        };
        let connected = StepFailure::of("", self.docker(&connect, &ignore_lines).await);
        if let Err(failure) = &connected {
            tracing::warn!(
                network,
                container = container.name(),
                detail = ?failure.detail,
                "could not join a container to a module's network"
            );
        }
        connected.is_ok()
    }

    /// Waits until the module's container is healthy, or says why it won't be.
    async fn healthy(&self, names: &Names) -> Result<(), StepFailure> {
        let patience = self.settings.patience;
        let since = Instant::now();
        let reason = loop {
            let scene = self.scene(&names.project).await.map_err(|err| unanswered(&err))?;
            let Some(container) = scene.container(&names.container()) else {
                break "the container is gone".to_owned();
            };
            if container.healthy() {
                return Ok(());
            }
            if container.state() == "running" && container.health().is_empty() {
                break "its image has no health check, so nothing tells whether it works".to_owned();
            }
            if container.health() == "unhealthy" {
                break "its health check failed".to_owned();
            }
            if container.restarts >= MAX_RESTARTS || matches!(container.state(), "exited" | "dead") {
                break format!("it stopped by itself ({})", container.state());
            }
            if since.elapsed() >= patience.at_most {
                break format!("it wasn't healthy after {} s", patience.at_most.as_secs());
            }
            tokio::time::sleep(patience.every).await;
        };
        let logs = Op::Logs {
            container: names.container(),
        };
        let mut detail = vec![reason];
        if let Ok(output) = self.docker(&logs, &ignore_lines).await {
            detail.extend(output.tail);
        }
        Err(StepFailure {
            code: "start_failed",
            detail,
        })
    }

    /// Ends an update that is over or was cut off: with a healthy new container the old one goes,
    /// else the old one comes back. The image of the one that goes is removed with it. Also removes
    /// the container of a download that was cut off.
    async fn settle(&self, names: &Names) -> Result<Settled, StepFailure> {
        let scene = self.scene(&names.project).await.map_err(|err| unanswered(&err))?;
        if scene.container(&names.download()).is_some() {
            self.remove_container(&names.download()).await;
        }
        let Some(previous) = scene.container(&names.previous()) else {
            return Ok(Settled::Nothing);
        };
        let run = async |op: Op| StepFailure::of("rollback_failed", self.docker(&op, &ignore_lines).await);
        if let Some(current) = scene.container(&names.container()) {
            let forward = current.healthy();
            let (goes, stays) = if forward {
                (previous, current)
            } else {
                (current, previous)
            };
            run(Op::RemoveContainer {
                container: goes.name().to_owned(),
            })
            .await?;
            self.drop_image(&goes.image, &stays.image).await;
            if forward {
                return Ok(Settled::Forward);
            }
        }
        run(Op::Rename {
            container: names.previous(),
            to: names.container(),
        })
        .await?;
        run(Op::Start {
            container: names.container(),
        })
        .await?;
        tracing::warn!(module = %names.key, "went back to the version that ran before");
        Ok(Settled::Back)
    }

    /// Settles what an update that was cut off left, removes what nothing needs any more, and joins
    /// Loreforge and the model server to the modules' networks: once, when the manager starts.
    pub async fn tidy(&self) -> Result<(), Error> {
        let _turn = self.turn.lock().await;
        let project = self.project().await?;
        self.remove_old_way(&project).await?;
        let scene = self.scene(&project).await?;
        for key in scene.keys().iter().chain(&scene.servers()) {
            self.settle(&Names::new(&project, key))
                .await
                .map_err(|failure| Error::Docker(failure.detail.join(" / ")))?;
        }
        self.remove_unused_servers(&project).await;
        let scene = self.scene(&project).await?;
        self.connect(&project, &scene).await;
        Ok(())
    }

    /// Removes the containers that the manager of release 0.2.0 installed with Compose, and their
    /// networks: this Loreforge no longer reaches them, and they may hold the GPU's memory. Their
    /// volumes stay, and so does everything the owner started, whose labels name another folder.
    async fn remove_old_way(&self, project: &Project) -> Result<(), Error> {
        let old = self
            .placed(&Op::OldContainers {
                project: project.clone(),
            })
            .await?;
        if old.is_empty() {
            return Ok(());
        }
        for container in old {
            self.tried(&Op::Stop {
                container: container.id.clone(),
            })
            .await;
            self.look(&Op::RemoveOldContainer {
                container: container.id.clone(),
            })
            .await?;
            tracing::info!(
                container = container.name(),
                "removed a container of the old module manager; its volumes stay"
            );
        }
        for network in OLD_NETWORKS {
            // One that something of the owner's is still on stays.
            self.tried(&Op::RemoveNetwork {
                network: format!("{project}_{network}"),
            })
            .await;
        }
        Ok(())
    }

    /// Removes each shared part that no installed module needs. What it downloaded stays. Returns
    /// whether all of them are gone.
    async fn remove_unused_servers(&self, project: &Project) -> bool {
        let Ok(scene) = self.scene(project).await else {
            return false;
        };
        let mut gone = true;
        for key in scene.servers() {
            if scene.users(project, &key).is_empty() {
                gone &= self.remove_containers(&scene, &Names::new(project, &key)).await;
            }
        }
        gone
    }

    /// Stops and removes the containers of a shared part, and its network.
    async fn remove_containers(&self, scene: &Scene, names: &Names) -> bool {
        let mut gone = true;
        for name in [names.download(), names.previous(), names.container()] {
            if scene.container(&name).is_some() {
                self.tried(&Op::Stop {
                    container: name.clone(),
                })
                .await;
                gone &= self.remove_container(&name).await;
            }
        }
        gone && self.remove_network(names).await
    }

    /// Starts uninstalling `key`, which needs no release that lists it. The library and the models
    /// stay unless asked for; host folders always stay. The model server stays while another module
    /// needs it, and its models with it.
    pub async fn uninstall(
        self: &Arc<Self>,
        key: &str,
        delete_library: bool,
        delete_models: bool,
    ) -> Result<Job, Error> {
        let project = self.project().await?;
        let scene = self.scene(&project).await?;
        let offer = self.offer(&project, &scene, key)?;
        let job = self.begin(key, Action::Uninstall, &REMOVE_STEPS)?;
        let this = Arc::clone(self);
        let id = job.id;
        tokio::spawn(async move {
            let _turn = this.turn.lock().await;
            let failure = this
                .run_remove(id, &project, &offer, delete_library, delete_models)
                .await
                .err();
            this.finish(id, failure, None);
        });
        Ok(job)
    }

    async fn run_remove(
        &self,
        id: u64,
        project: &Project,
        offer: &Offer,
        delete_library: bool,
        delete_models: bool,
    ) -> Result<(), StepFailed> {
        let names = &offer.names;
        self.set_step(id, "stop", StepState::Running, None);
        let scene = self
            .scene(project)
            .await
            .map_err(|err| ("stop", unanswered(&err)))?;
        // The shared parts that go with it: those no other module needs.
        let mut needs: BTreeSet<Key> = offer.needs.iter().cloned().collect();
        needs.extend(scene.needs(names).unwrap_or_default());
        let (freed, shared): (Vec<Key>, Vec<Key>) = needs.into_iter().partition(|need| {
            scene
                .users(project, need)
                .into_iter()
                .all(|user| user == names.key)
        });
        let mut images: BTreeSet<String> = offer
            .plan
            .iter()
            .flat_map(Plan::placements)
            .filter(|placement| !shared.contains(&placement.names.key))
            .map(|placement| placement.image.clone())
            .collect();
        for name in [names.download(), names.previous(), names.container()] {
            let Some(container) = scene.container(&name) else {
                continue;
            };
            images.insert(container.image.clone());
            // Stopped first, so that it can end what it is doing.
            self.tried(&Op::Stop {
                container: name.clone(),
            })
            .await;
            let remove = Op::RemoveContainer { container: name };
            self.step_op(id, Action::Uninstall, "stop", &remove, (0, 1))
                .await?;
        }
        if let Some(marker) = scene.marker(&names.key) {
            let remove = Op::RemoveVolume {
                volume: marker.name.clone(),
            };
            self.step_op(id, Action::Uninstall, "stop", &remove, (0, 1))
                .await?;
        }
        let could_not = |names: &Names| {
            (
                "stop",
                failed(
                    failure_code(Action::Uninstall, "stop"),
                    format!("could not remove {} and its network", names.container()),
                ),
            )
        };
        if !self.remove_network(names).await {
            return Err(could_not(names));
        }
        for key in &freed {
            let server = Names::new(project, key);
            images.extend(
                scene
                    .container(&server.container())
                    .map(|container| container.image.clone()),
            );
            if !self.remove_containers(&scene, &server).await {
                return Err(could_not(&server));
            }
        }
        let note = (!shared.is_empty()).then_some("shared");
        self.set_step(id, "stop", StepState::Done, note);

        for (step, holds, wanted) in [
            ("library", Stored::Library, delete_library),
            ("models", Stored::Models, delete_models),
        ] {
            if !wanted {
                self.set_step(id, step, StepState::Skipped, Some("kept"));
                continue;
            }
            self.set_step(id, step, StepState::Running, None);
            for volume in std::iter::once(&names.key)
                .chain(&freed)
                .flat_map(|key| scene.volumes_of(key))
                .filter(|volume| volume.holds == holds)
            {
                let remove = Op::RemoveVolume {
                    volume: volume.name.clone(),
                };
                self.step_op(id, Action::Uninstall, step, &remove, (0, 1)).await?;
            }
            let data = match holds {
                Stored::Models => self.all_data(&scene, offer, Holds::Models),
                _ => self.all_data(&scene, offer, Holds::Library),
            };
            let note = if data.host_folder {
                Some("host_folder_kept")
            } else {
                (holds == Stored::Models && !shared.is_empty()).then_some("shared")
            };
            self.set_step(id, step, StepState::Done, note);
        }

        self.set_step(id, "images", StepState::Running, None);
        let mut kept = false;
        for image in images.into_iter().filter(|image| is_published(image)) {
            let there = self.tried(&Op::ImageExists { image: image.clone() }).await;
            // Another container may still use it; the module is gone either way.
            kept |= there && !self.tried(&Op::RemoveImage { image }).await;
        }
        self.set_step(id, "images", StepState::Done, kept.then_some("image_kept"));
        tracing::info!(module = %names.key, delete_library, delete_models, "uninstalled");
        Ok(())
    }

    /// Removes `image`, which can be fetched again, unless the container that stays runs it.
    async fn drop_image(&self, image: &str, stays: &str) {
        if image != stays && is_published(image) {
            self.tried(&Op::RemoveImage {
                image: image.to_owned(),
            })
            .await;
        }
    }

    async fn remove_container(&self, name: &str) -> bool {
        self.tried(&Op::RemoveContainer {
            container: name.to_owned(),
        })
        .await
    }

    /// Takes Loreforge and the model server off the module's network and removes it. A status asked
    /// at the same moment may join them once more, so it is tried again. Returns whether the network
    /// is gone.
    async fn remove_network(&self, names: &Names) -> bool {
        let network = names.network();
        for _ in 0..3 {
            if self.look(&Op::Network { names: names.clone() }).await.is_err() {
                return true;
            }
            let others = self.scene(&names.project).await.map(|scene| scene.containers);
            let others = others
                .unwrap_or_default()
                .into_iter()
                .filter(|container| container.name() != names.container());
            for container in self.loreforge(&names.project).await.into_iter().chain(others) {
                if container.on_network(&network) {
                    self.tried(&Op::Disconnect {
                        network: network.clone(),
                        container: container.id,
                    })
                    .await;
                }
            }
            if self
                .tried(&Op::RemoveNetwork {
                    network: network.clone(),
                })
                .await
            {
                return true;
            }
        }
        false
    }
}

fn not_listed(project: &Project, key: &Key) -> Offer {
    Offer {
        names: Names::new(project, key),
        version: None,
        trial: false,
        needs: Vec::new(),
        plan: Err(Problem::NotListed),
    }
}

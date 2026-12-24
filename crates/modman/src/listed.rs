//! The modules a release lists (ADR-163): what can be installed, what is, and the jobs that
//! install, update and uninstall one.
//!
//! Like the built-in modules, their state is read from Docker every time. The containers, networks
//! and volumes carry labels, so a module can still be uninstalled when no release lists it any
//! more.
//!
//! An update has a way back: the container that runs is renamed and stopped, and removed only once
//! the new one is healthy. When the new one doesn't get there, or the manager is stopped halfway,
//! the old one is put back as it was (`settle`).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use loreforge_release::manifest::Target;
use loreforge_release::modules::{Entry, Holds, Key, Kind, Module};
use semver::Version;
use serde::Serialize;

use crate::docker::{LineSink, Output, Project, RunError, Runner, Secret};
use crate::manager::{
    Action, ContainerView, DataView, Error, Existing, Job, JobState, Manager, ModuleState, ModuleStatus,
    Preflight, Problem, StepFailure, StepState, failure_code, ignore_lines,
};
use crate::manifest::DISK_MARGIN;
use crate::parse::{self, Placed, PullProgress, StoredVolume};
use crate::rules::{Names, Op, PORT, Placement};

const APPLY_STEPS: [&str; 5] = ["check", "pull", "create", "models", "start"];
const REMOVE_STEPS: [&str; 4] = ["stop", "library", "models", "images"];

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

/// What a status says of a listed module besides what every module has.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedView {
    /// The version that is installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    /// The version an install or update brings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listed_version: Option<String>,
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
    key: Key,
    version: Option<Version>,
    trial: bool,
    placement: Result<Box<Placement>, Problem>,
}

/// What Docker shows of the listed modules.
struct Scene {
    containers: Vec<Placed>,
    volumes: Vec<StoredVolume>,
}

impl Scene {
    fn container(&self, name: &str) -> Option<&Placed> {
        self.containers.iter().find(|c| c.name() == name)
    }

    fn volumes_of<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a StoredVolume> {
        self.volumes.iter().filter(move |volume| volume.module == key)
    }

    /// The keys of everything that is there. What isn't a key was not made by the manager.
    fn keys(&self) -> BTreeSet<Key> {
        let containers = self.containers.iter().filter_map(Placed::module);
        let volumes = self.volumes.iter().map(|volume| volume.module.as_str());
        containers.chain(volumes).filter_map(Key::parse).collect()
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
    async fn look(&self, op: &Op) -> Result<String, Error> {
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

    fn place(&self, project: &Project, module: Module, image: String) -> Box<Placement> {
        let names = Names::new(project, &module.key);
        let folders = self
            .settings
            .folders
            .iter()
            .filter(|folder| folder.module == module.key)
            .cloned()
            .collect();
        Box::new(Placement {
            names,
            module,
            image,
            folders,
        })
    }

    /// Every module that is listed or being tried. A trial wins over the release, and a built-in
    /// module over both.
    fn offers(&self, project: &Project) -> Vec<Offer> {
        let listed = self.store().accepted().map(|release| release.modules);
        let mut offers: Vec<Offer> = listed
            .iter()
            .flat_map(|list| list.entries())
            .map(|entry| match entry {
                Entry::Module(module) => Offer {
                    key: module.key.clone(),
                    version: Some(module.version.clone()),
                    trial: false,
                    placement: runnable(module).and_then(|()| {
                        let image = self
                            .settings
                            .target
                            .and_then(|target| module.image(target))
                            .ok_or(Problem::NoImage)?;
                        Ok(self.place(project, (**module).clone(), image.image.to_string()))
                    }),
                },
                Entry::Newer { key, .. } => Offer {
                    key: key.clone(),
                    version: None,
                    trial: false,
                    placement: Err(Problem::ManagerTooOld),
                },
            })
            .collect();
        for trial in self.store().trials() {
            offers.retain(|offer| offer.key != trial.module.key);
            offers.push(Offer {
                key: trial.module.key.clone(),
                version: Some(trial.module.version.clone()),
                trial: true,
                placement: runnable(&trial.module)
                    .map(|()| self.place(project, trial.module.clone(), trial.image)),
            });
        }
        offers.retain(|offer| !self.is_built_in(offer.key.as_str()));
        offers
    }

    /// The offer for `key`. A module that is only there still, without a release that lists it, has
    /// one that says so; with nothing of it left there is no such module.
    fn offer(&self, project: &Project, scene: &Scene, key: &str) -> Result<Offer, Error> {
        if let Some(offer) = self
            .offers(project)
            .into_iter()
            .find(|offer| offer.key.as_str() == key)
        {
            return Ok(offer);
        }
        scene
            .keys()
            .into_iter()
            .find(|found| found.as_str() == key)
            .map(not_listed)
            .ok_or(Error::UnknownModule)
    }

    /// The state of every listed module, of every one being tried, and of every one that is still
    /// there. Loreforge asks when it starts and when a DM looks, so this is also where its
    /// container, which compose may have replaced, is joined to the modules' networks again.
    pub(crate) async fn listed_statuses(&self) -> Result<Vec<ModuleStatus>, Error> {
        let project = self.project().await?;
        // Read before Docker is: a job seen as done has left everything that is seen next.
        let job = self.job();
        let scene = self.scene(&project).await?;
        let mut offers = self.offers(&project);
        for key in scene.keys() {
            if !self.is_built_in(key.as_str()) && !offers.iter().any(|offer| offer.key == key) {
                offers.push(not_listed(key));
            }
        }
        let connected = self.connect_loreforge(&project, &scene).await;
        Ok(offers
            .iter()
            .map(|offer| {
                let job = job.clone().filter(|job| job.module == offer.key.as_str());
                self.view(&project, &scene, &connected, offer, job)
            })
            .collect())
    }

    /// The state of one. A module that was just uninstalled for good, and that no release lists,
    /// is answered for as long as its job is the last one: whoever follows the job sees it end.
    pub(crate) async fn listed_status(&self, key: &str) -> Result<ModuleStatus, Error> {
        let statuses = self.listed_statuses().await?;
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
        Ok(self.view(&project, &nothing, &[], &not_listed(key), Some(job)))
    }

    fn data(&self, scene: &Scene, offer: &Offer, holds: Holds) -> DataView {
        let key = offer.key.as_str();
        let models = holds == Holds::Models;
        let host_folder = offer.placement.as_ref().is_ok_and(|placement| {
            placement
                .module
                .volumes
                .iter()
                .any(|volume| volume.holds == holds && placement.folder(&volume.name).is_some())
        });
        DataView {
            present: host_folder || scene.volumes_of(key).any(|volume| volume.models == models),
            host_folder,
        }
    }

    fn view(
        &self,
        project: &Project,
        scene: &Scene,
        connected: &[Key],
        offer: &Offer,
        job: Option<Job>,
    ) -> ModuleStatus {
        let names = Names::new(project, &offer.key);
        let current = scene.container(&names.container());
        let previous = scene.container(&names.previous());
        let state = match &job {
            Some(job) if job.state == JobState::Running => match job.action {
                Action::Install => ModuleState::Installing,
                Action::Update => ModuleState::Updating,
                Action::Uninstall => ModuleState::Uninstalling,
            },
            _ => state(current, previous),
        };
        let update_available = match (&offer.placement, current) {
            (Ok(placement), Some(current)) => current.fingerprint() != Some(placement.fingerprint().as_str()),
            _ => false,
        };
        ModuleStatus {
            key: offer.key.to_string(),
            state,
            containers: current
                .iter()
                .map(|c| ContainerView {
                    service: c.name().to_owned(),
                    state: c.state().to_owned(),
                    health: c.health().to_owned(),
                })
                .collect(),
            library: self.data(scene, offer, Holds::Library),
            models: self.data(scene, offer, Holds::Models),
            components: Vec::new(),
            listed: Some(ListedView {
                installed_version: current.and_then(Placed::version).map(str::to_owned),
                listed_version: offer.version.as_ref().map(Version::to_string),
                update_available,
                problem: offer.placement.as_ref().err().copied(),
                trial: offer.trial,
                address: current.map(|_| format!("http://{}:{PORT}", names.host())),
                connected: connected.contains(&offer.key),
            }),
            job,
        }
    }

    /// Joins Loreforge's container to the network of every module that is installed, and returns
    /// the modules it is on the network of. While a job runs, which may be removing a network, it
    /// only looks.
    async fn connect_loreforge(&self, project: &Project, scene: &Scene) -> Vec<Key> {
        let installed: Vec<Names> = scene
            .keys()
            .iter()
            .map(|key| Names::new(project, key))
            .filter(|names| scene.container(&names.container()).is_some())
            .collect();
        if installed.is_empty() {
            return Vec::new();
        }
        let loreforge = self.loreforge(project).await;
        let idle = !self.busy();
        let mut connected = Vec::new();
        for names in installed {
            let network = names.network();
            let mut joined = !loreforge.is_empty();
            for container in &loreforge {
                if container.on_network(&network) {
                    continue;
                }
                joined &= idle && self.join(&network, container).await;
            }
            if joined {
                connected.push(names.key);
            }
        }
        connected
    }

    /// What installing or updating `key` needs.
    pub(crate) async fn listed_preflight(&self, key: &str) -> Result<Preflight, Error> {
        let project = self.project().await?;
        let scene = self.scene(&project).await?;
        let offer = self.offer(&project, &scene, key)?;
        let info = self.info().await?;
        let current = scene.container(&Names::new(&project, &offer.key).container());
        let mut image = false;
        let mut needed = DISK_MARGIN;
        if let Ok(placement) = &offer.placement {
            image = self
                .tried(&Op::ImageExists {
                    image: placement.image.clone(),
                })
                .await;
            let module = &placement.module;
            if !image
                && !offer.trial
                && let Some(listed) = self.settings.target.and_then(|target| module.image(target))
            {
                // Docker may keep the compressed layers besides the unpacked ones.
                needed = needed
                    .saturating_add(listed.download_size)
                    .saturating_add(listed.disk_size);
            }
            if let Some(download) = &module.download {
                let there = placement.folder(&download.volume).is_some()
                    || scene
                        .volumes_of(key)
                        .any(|volume| volume.volume == download.volume);
                let new = current
                    .and_then(Placed::fingerprint)
                    .is_some_and(|ran| !placement.same_download(ran));
                if !there || new {
                    needed = needed.saturating_add(download.size);
                }
            }
        }
        let free = (self.settings.free_space)();
        Ok(Preflight {
            key: offer.key.to_string(),
            problem: offer.placement.as_ref().err().copied(),
            docker_version: info.server_version.clone(),
            gpu: self.gpu(&info),
            free_bytes: free,
            needed_bytes: needed,
            enough_space: free.is_none_or(|free| free >= needed),
            existing: Existing {
                containers: current.is_some(),
                image,
                library: self.data(&scene, &offer, Holds::Library).present,
                models: self.data(&scene, &offer, Holds::Models).present,
            },
            components: Vec::new(),
        })
    }

    /// Starts installing `key` as the release lists it. An installed one is started anew, with the
    /// same way back as an update. `token` is what Loreforge will send with every request.
    pub async fn install_listed(self: &Arc<Self>, key: &str, token: Option<&str>) -> Result<Job, Error> {
        self.start_listed(key, token, Action::Install).await
    }

    /// Starts updating `key` to the version the release lists.
    pub async fn update_listed(self: &Arc<Self>, key: &str, token: Option<&str>) -> Result<Job, Error> {
        self.start_listed(key, token, Action::Update).await
    }

    async fn start_listed(
        self: &Arc<Self>,
        key: &str,
        token: Option<&str>,
        action: Action,
    ) -> Result<Job, Error> {
        let project = self.project().await?;
        let scene = self.scene(&project).await?;
        let placement = self
            .offer(&project, &scene, key)?
            .placement
            .map_err(Error::Unavailable)?;
        if action == Action::Update {
            let current = scene
                .container(&placement.names.container())
                .ok_or(Error::NotInstalled)?;
            if current.fingerprint() == Some(placement.fingerprint().as_str()) {
                return Err(Error::UpToDate);
            }
        }
        let token = Secret::new(token.ok_or(Error::TokenRequired)?).ok_or(Error::InvalidToken)?;
        let job = self.begin(key, action, &APPLY_STEPS)?;
        let this = Arc::clone(self);
        let id = job.id;
        tokio::spawn(async move {
            let _turn = this.turn.lock().await;
            let failure = this.run_apply(id, action, &placement, &token).await.err();
            this.finish(id, failure, Some(&token));
        });
        Ok(job)
    }

    /// Runs one command of a step, with its progress going to the step.
    async fn listed_op(
        &self,
        id: u64,
        action: Action,
        step: &'static str,
        op: &Op,
    ) -> Result<Output, StepFailed> {
        let pulled = std::sync::Mutex::new(PullProgress::default());
        let on_line = |line: &str| {
            tracing::debug!(step, "{line}");
            let percent = match op {
                Op::Pull { .. } => pulled.lock().ok().and_then(|mut pulled| pulled.line(line)),
                Op::Download { .. } => parse::percent(line),
                _ => None,
            };
            if let Some(percent) = percent {
                self.set_percent(id, step, percent);
            }
        };
        StepFailure::of(failure_code(action, step), self.docker(op, &on_line).await)
            .map_err(|failure| (step, failure))
    }

    async fn run_apply(
        &self,
        id: u64,
        action: Action,
        placement: &Placement,
        token: &Secret,
    ) -> Result<(), StepFailed> {
        let names = &placement.names;
        let key = names.key.as_str();

        self.set_step(id, "check", StepState::Running, None);
        // What an update that was cut off left behind.
        self.settle(names).await.map_err(|failure| ("check", failure))?;
        let gpu = self
            .check_listed(placement)
            .await
            .map_err(|failure| ("check", failure))?;
        self.set_step(id, "check", StepState::Done, None);

        self.set_step(id, "pull", StepState::Running, None);
        let image = placement.image.clone();
        let there = self.tried(&Op::ImageExists { image: image.clone() }).await;
        if !there && !is_published(&image) {
            let code = failure_code(action, "pull");
            return Err((
                "pull",
                failed(code, format!("there is no image {image} on this server")),
            ));
        }
        if !there {
            self.listed_op(id, action, "pull", &Op::Pull { image }).await?;
        }
        self.set_step(id, "pull", StepState::Done, None);

        self.set_step(id, "create", StepState::Running, None);
        let note = self.create(id, action, placement).await?;
        self.set_step(id, "create", StepState::Done, note);

        if placement.module.download.is_some() {
            self.set_step(id, "models", StepState::Running, None);
            let op = Op::Download {
                placement: Box::new(placement.clone()),
            };
            let downloaded = self.listed_op(id, action, "models", &op).await;
            if downloaded.is_err() {
                // One that was stopped halfway leaves its container behind.
                self.remove_container(&names.download()).await;
            }
            downloaded?;
            self.set_step(id, "models", StepState::Done, None);
        } else {
            self.set_step(id, "models", StepState::Skipped, Some("not_needed"));
        }

        self.set_step(id, "start", StepState::Running, None);
        self.replace(id, action, placement, gpu, token).await?;
        self.set_step(id, "start", StepState::Done, None);
        tracing::info!(module = key, version = %placement.module.version, "installed");
        Ok(())
    }

    /// The `check` step: the folders are the module's, Docker answers, and there is room. Returns
    /// whether the module gets the GPU.
    async fn check_listed(&self, placement: &Placement) -> Result<bool, StepFailure> {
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
        let preflight = self
            .listed_preflight(placement.names.key.as_str())
            .await
            .map_err(|err| unanswered(&err))?;
        preflight.refuse_without_space()?;
        Ok(preflight.gpu && placement.module.gpu)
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
                    names: names.clone(),
                    isolated,
                };
                if !self.tried(&create(true)).await {
                    self.listed_op(id, action, "create", &create(false)).await?;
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
                names: names.clone(),
                volume: volume.name.clone(),
                holds: volume.holds,
            };
            self.listed_op(id, action, "create", &op).await?;
        }
        Ok(note)
    }

    /// The `start` step: the new container in place of the one that runs, if there is one, which
    /// comes back when the new one doesn't get healthy.
    async fn replace(
        &self,
        id: u64,
        action: Action,
        placement: &Placement,
        gpu: bool,
        token: &Secret,
    ) -> Result<(), StepFailed> {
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
                self.listed_op(id, action, "start", &rename).await?;
                let stop = Op::Stop {
                    container: names.previous(),
                };
                self.listed_op(id, action, "start", &stop).await?;
            }
            let run = Op::Run {
                placement: Box::new(placement.clone()),
                gpu,
                token: token.clone(),
            };
            self.listed_op(id, action, "start", &run).await?;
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
                self.join(&network, &container).await;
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

    /// Joins `container`, which is Loreforge's, to a module's network.
    async fn join(&self, network: &str, container: &Placed) -> bool {
        let connect = Op::Connect {
            network: network.to_owned(),
            container: container.id.clone(),
        };
        let connected = StepFailure::of("", self.docker(&connect, &ignore_lines).await);
        if let Err(failure) = &connected {
            tracing::warn!(network, detail = ?failure.detail, "could not join Loreforge to a module");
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

    /// Settles every listed module and joins Loreforge to their networks: once, when the manager
    /// starts.
    pub async fn tidy(&self) -> Result<(), Error> {
        let _turn = self.turn.lock().await;
        let project = self.project().await?;
        let scene = self.scene(&project).await?;
        for key in scene.keys() {
            self.settle(&Names::new(&project, &key))
                .await
                .map_err(|failure| Error::Docker(failure.detail.join(" / ")))?;
        }
        let scene = self.scene(&project).await?;
        self.connect_loreforge(&project, &scene).await;
        Ok(())
    }

    /// Starts uninstalling `key`, which needs no release that lists it. The library and the models
    /// stay unless asked for; host folders always stay.
    pub async fn uninstall_listed(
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
        let names = Names::new(project, &offer.key);
        self.set_step(id, "stop", StepState::Running, None);
        let scene = self
            .scene(project)
            .await
            .map_err(|err| ("stop", unanswered(&err)))?;
        let mut images: BTreeSet<String> = offer
            .placement
            .iter()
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
            self.listed_op(id, Action::Uninstall, "stop", &remove).await?;
        }
        if !self.remove_network(&names).await {
            return Err((
                "stop",
                failed(
                    failure_code(Action::Uninstall, "stop"),
                    format!("could not remove the network {}", names.network()),
                ),
            ));
        }
        self.set_step(id, "stop", StepState::Done, None);

        for (step, holds, wanted) in [
            ("library", Holds::Library, delete_library),
            ("models", Holds::Models, delete_models),
        ] {
            if !wanted {
                self.set_step(id, step, StepState::Skipped, Some("kept"));
                continue;
            }
            self.set_step(id, step, StepState::Running, None);
            for volume in scene
                .volumes_of(offer.key.as_str())
                .filter(|volume| volume.models == (holds == Holds::Models))
            {
                let remove = Op::RemoveVolume {
                    volume: volume.name.clone(),
                };
                self.listed_op(id, Action::Uninstall, step, &remove).await?;
            }
            let host_folder = self.data(&scene, offer, holds).host_folder;
            self.set_step(
                id,
                step,
                StepState::Done,
                host_folder.then_some("host_folder_kept"),
            );
        }

        self.set_step(id, "images", StepState::Running, None);
        let mut kept = false;
        for image in images.into_iter().filter(|image| is_published(image)) {
            let there = self.tried(&Op::ImageExists { image: image.clone() }).await;
            // Another container may still use it; the module is gone either way.
            kept |= there && !self.tried(&Op::RemoveImage { image }).await;
        }
        self.set_step(id, "images", StepState::Done, kept.then_some("image_kept"));
        tracing::info!(module = %offer.key, delete_library, delete_models, "uninstalled");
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

    /// Takes Loreforge off the module's network and removes it. A status asked at the same moment
    /// may join Loreforge once more, so it is tried again. Returns whether the network is gone.
    async fn remove_network(&self, names: &Names) -> bool {
        let network = names.network();
        for _ in 0..3 {
            if self.look(&Op::Network { names: names.clone() }).await.is_err() {
                return true;
            }
            for container in self.loreforge(&names.project).await {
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

/// Whether this manager can run `module`: the shared model server and parts of Loreforge itself
/// come with a later manager (ADR-163, step 5).
fn runnable(module: &Module) -> Result<(), Problem> {
    if module.kind == Kind::Service && module.needs.is_empty() {
        Ok(())
    } else {
        Err(Problem::ManagerTooOld)
    }
}

fn not_listed(key: Key) -> Offer {
    Offer {
        key,
        version: None,
        trial: false,
        placement: Err(Problem::NotListed),
    }
}

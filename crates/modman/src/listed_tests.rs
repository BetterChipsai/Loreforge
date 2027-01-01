//! Listed modules against a fake Docker that keeps containers, networks, volumes and images as the
//! daemon would. `tests/docker.rs` does the same on a real one.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use loreforge_release::manifest::Target;
use serde_json::{Value, json};
use tokio::sync::Notify;
use tower::ServiceExt;

use crate::api;
use crate::auth::Token;
use crate::docker::{Invocation, LineSink, Output, Project, RunError, Runner};
use crate::listed::{DISK_MARGIN, Patience, UNKNOWN_MODEL_BYTES};
use crate::manager::{
    Error, Gpu, Job, JobState, MAX_MODEL_BYTES, Manager, ModelRequest, Problem, Settings, StepState,
};
use crate::rules;
use crate::signer::Signer;
use crate::store::Store;

const GIB: u64 = 1024 * 1024 * 1024;
const NAME: &str = "wiki-mod-speech";
const LOREFORGE: &str = "wiki-loreforge-1";
const OLLAMA: &str = "wiki-mod-ollama";
const BOOKS: &str = "wiki-mod-books";
const MARKER: &str = "wiki-mod-assistant_installed";
const MODEL: &str = "gemma4:12b";

fn token() -> String {
    "t0ken".repeat(8)
}

#[derive(Debug, Clone, Default)]
struct FakeContainer {
    image: String,
    state: String,
    health: String,
    restarts: u64,
    labels: BTreeMap<String, String>,
    /// Each network it is on, with the name it is reached by there.
    networks: BTreeMap<String, Option<String>>,
    argv: Vec<String>,
    env: Vec<(String, String)>,
}

/// What a new container does once it is asked about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Fate {
    #[default]
    Healthy,
    /// Its health check starts, and passes when asked the second time.
    Slow,
    Unhealthy,
    Crashing,
    NoHealthCheck,
    NeverReady,
}

#[derive(Default)]
struct World {
    containers: BTreeMap<String, FakeContainer>,
    /// name → labels
    networks: BTreeMap<String, BTreeMap<String, String>>,
    volumes: BTreeMap<String, BTreeMap<String, String>>,
    images: BTreeSet<String>,
    /// The language models that were pulled.
    pulled: Vec<String>,
    gpu: bool,
    fates: Vec<Fate>,
    fail: BTreeSet<&'static str>,
    /// A Docker that doesn't know isolated networks.
    old: bool,
    calls: Vec<Invocation>,
}

type Hold = (&'static str, Arc<Notify>);

#[derive(Clone, Default)]
struct FakeDocker {
    world: Arc<Mutex<World>>,
    hold: Arc<Mutex<Option<Hold>>>,
}

fn labels(argv: &[String]) -> BTreeMap<String, String> {
    argv.windows(2)
        .filter(|pair| pair[0] == "--label")
        .filter_map(|pair| pair[1].split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

fn option(argv: &[String], name: &str) -> Option<String> {
    let at = argv.iter().position(|arg| arg == name)?;
    argv.get(at + 1).cloned()
}

fn ran(ok: bool, stdout: String) -> Result<Output, RunError> {
    Ok(Output {
        code: Some(i32::from(!ok)),
        stdout,
        tail: if ok {
            Vec::new()
        } else {
            vec!["Error response from daemon".into()]
        },
    })
}

impl Runner for FakeDocker {
    async fn run(&self, inv: &Invocation, on_line: LineSink<'_>) -> Result<Output, RunError> {
        let hold = self.hold.lock().expect("not poisoned").clone();
        if let Some((kind, notify)) = hold
            && kind == inv.kind
        {
            notify.notified().await;
        }
        let mut guard = self.world.lock().expect("not poisoned");
        let world = &mut *guard;
        world.calls.push(inv.clone());
        if world.fail.contains(inv.kind) {
            return ran(false, String::new());
        }
        let argv = &inv.argv;
        let last = argv.last().cloned().unwrap_or_default();
        let by_id = |id: &str| id.trim_start_matches("id-").to_owned();
        match inv.kind {
            "info" => ran(
                true,
                if world.gpu {
                    r#"{"ServerVersion":"29.0.0","Runtimes":{"runc":{},"nvidia":{}}}"#.into()
                } else {
                    r#"{"ServerVersion":"29.0.0","Runtimes":{"runc":{}}}"#.into()
                },
            ),
            "labels" => ran(
                last == "0123456789ab",
                json!({ "com.docker.compose.project": "wiki" }).to_string(),
            ),
            "old_containers" => {
                let old = |c: &FakeContainer| {
                    c.labels
                        .get("com.docker.compose.project")
                        .is_some_and(|p| p == "wiki")
                        && c.labels
                            .get("com.docker.compose.project.working_dir")
                            .is_some_and(|dir| dir == rules::OLD_COMPOSE_DIR)
                };
                let found: Vec<String> = world
                    .containers
                    .iter()
                    .filter(|(_, c)| old(c))
                    .map(|(name, _)| format!("id-{name}"))
                    .collect();
                ran(true, found.join("\n"))
            }
            "mod_containers" => {
                let found: Vec<String> = world
                    .containers
                    .iter()
                    .filter(|(_, c)| c.labels.get(rules::LABEL_PROJECT).is_some_and(|p| p == "wiki"))
                    .map(|(name, _)| format!("id-{name}"))
                    .collect();
                ran(true, found.join("\n"))
            }
            "mod_loreforge" => ran(
                true,
                if world.containers.contains_key(LOREFORGE) {
                    format!("id-{LOREFORGE}")
                } else {
                    String::new()
                },
            ),
            "mod_inspect" => {
                let mut lines = Vec::new();
                for id in &argv[4..] {
                    let name = by_id(id);
                    let Some(container) = world.containers.get_mut(&name) else {
                        return ran(false, String::new());
                    };
                    let networks: BTreeMap<&String, Value> = container
                        .networks
                        .iter()
                        .map(|(network, alias)| (network, json!({ "Aliases": alias.as_ref().map(|a| [a]) })))
                        .collect();
                    let mut state = json!({ "Status": container.state });
                    if container.health == "slow" {
                        state["Health"] = json!({ "Status": "starting" });
                        container.health = "healthy".into();
                    } else if !container.health.is_empty() {
                        state["Health"] = json!({ "Status": container.health });
                    }
                    lines.push(
                        json!({
                            "id": id, "name": format!("/{name}"), "labels": container.labels,
                            "image": container.image, "state": state,
                            "gpu": container.argv.contains(&"--gpus".to_owned()),
                            "restarts": container.restarts, "networks": networks,
                        })
                        .to_string(),
                    );
                }
                ran(true, lines.join("\n"))
            }
            "mod_volumes" => {
                let lines: Vec<String> = world
                    .volumes
                    .iter()
                    .map(|(name, labels)| {
                        let label = |key: &str| labels.get(key).cloned().unwrap_or_default();
                        [
                            name.clone(),
                            label(rules::LABEL_MODULE),
                            label(rules::LABEL_VOLUME),
                            label(rules::LABEL_HOLDS),
                            label(rules::LABEL_NEEDS),
                            label(rules::LABEL_KIND),
                        ]
                        .join("\t")
                    })
                    .collect();
                ran(true, lines.join("\n"))
            }
            "mod_image_exists" => ran(world.images.contains(&last), String::new()),
            "mod_pull" => {
                on_line("0123456789ab: Pulling fs layer");
                on_line("0123456789ab: Download complete");
                world.images.insert(last);
                ran(true, String::new())
            }
            "mod_network" => match world.networks.get(&last) {
                Some(labels) => {
                    let label = |key: &str| labels.get(key).cloned().unwrap_or_default();
                    ran(
                        true,
                        format!(
                            "true {} {}\n",
                            label(rules::LABEL_PROJECT),
                            label(rules::LABEL_MODULE)
                        ),
                    )
                }
                None => ran(false, String::new()),
            },
            "mod_create_network" => {
                assert!(argv.contains(&"--internal".to_owned()));
                if world.old && argv.contains(&"--opt".to_owned()) {
                    return ran(false, String::new());
                }
                let new = world.networks.insert(last, labels(argv)).is_none();
                ran(new, String::new())
            }
            "mod_create_volume" | "mod_mark" => {
                world.volumes.entry(last).or_insert_with(|| labels(argv));
                ran(true, String::new())
            }
            "mod_download" => {
                on_line("large-v3: 40%");
                ran(true, String::new())
            }
            "mod_pull_model" => {
                on_line("pulling 6e4c38e1172f...  45% ▕██  ▏ 4.1 GB/9.0 GB");
                world.pulled.push(last);
                ran(true, String::new())
            }
            "mod_run" => {
                let name = option(argv, "--name").expect("a name");
                let network = option(argv, "--network").expect("a network");
                assert!(!world.containers.contains_key(&name), "{name} is taken");
                assert!(world.networks.contains_key(&network), "no network {network}");
                let fate = if world.fates.is_empty() {
                    Fate::Healthy
                } else {
                    world.fates.remove(0)
                };
                let (state, health, restarts) = match fate {
                    Fate::Healthy => ("running", "healthy", 0),
                    Fate::Slow => ("running", "slow", 0),
                    Fate::Unhealthy => ("running", "unhealthy", 0),
                    Fate::Crashing => ("restarting", "starting", 3),
                    Fate::NoHealthCheck => ("running", "", 0),
                    Fate::NeverReady => ("running", "starting", 0),
                };
                world.containers.insert(
                    name,
                    FakeContainer {
                        image: last,
                        state: state.into(),
                        health: health.into(),
                        restarts,
                        labels: labels(argv),
                        networks: BTreeMap::from([(network, option(argv, "--network-alias"))]),
                        argv: argv.clone(),
                        env: inv.env.clone(),
                    },
                );
                ran(true, String::new())
            }
            "mod_connect" | "mod_disconnect" => {
                let network = argv[argv.len() - 2].clone();
                let Some(container) = world.containers.get_mut(&by_id(&last)) else {
                    return ran(false, String::new());
                };
                let changed = if inv.kind == "mod_connect" {
                    world.networks.contains_key(&network)
                        && container
                            .networks
                            .insert(network, option(argv, "--alias"))
                            .is_none()
                } else {
                    container.networks.remove(&network).is_some()
                };
                ran(changed, String::new())
            }
            "mod_start" | "mod_stop" => match world.containers.get_mut(&by_id(&last)) {
                Some(container) if inv.kind == "mod_start" => {
                    container.state = "running".into();
                    container.health = "healthy".into();
                    ran(true, String::new())
                }
                Some(container) => {
                    container.state = "exited".into();
                    container.health = "unhealthy".into();
                    ran(true, String::new())
                }
                None => ran(false, String::new()),
            },
            "mod_rename" => {
                let from = &argv[argv.len() - 2];
                if world.containers.contains_key(&last) {
                    return ran(false, String::new());
                }
                match world.containers.remove(from) {
                    Some(container) => {
                        world.containers.insert(last, container);
                        ran(true, String::new())
                    }
                    None => ran(false, String::new()),
                }
            }
            "mod_logs" => {
                let secret = world
                    .containers
                    .get(&last)
                    .and_then(|c| c.env.first().cloned())
                    .map(|(_, value)| value)
                    .unwrap_or_default();
                Ok(Output {
                    code: Some(0),
                    stdout: String::new(),
                    tail: vec!["could not load the model".into(), format!("token={secret}")],
                })
            }
            "mod_remove_container" | "old_remove_container" => {
                ran(world.containers.remove(&by_id(&last)).is_some(), String::new())
            }
            "mod_remove_network" => {
                let used = world.containers.values().any(|c| c.networks.contains_key(&last));
                ran(!used && world.networks.remove(&last).is_some(), String::new())
            }
            "mod_remove_volume" => ran(world.volumes.remove(&last).is_some(), String::new()),
            "mod_remove_image" => {
                let used = world.containers.values().any(|c| c.image == last);
                ran(!used && world.images.remove(&last), String::new())
            }
            other => panic!("an unexpected command: {other} {argv:?}"),
        }
    }
}

fn digest(byte: &str) -> String {
    format!("ghcr.io/betterchipsai/loreforge@sha256:{}", byte.repeat(32))
}

/// A speech-to-text module, of a version whose image is named by `byte`.
fn speech(version: &str, byte: &str) -> Value {
    json!({
        "format": 1, "key": "speech", "kind": "service", "version": version,
        "images": [{
            "target": "x86_64-linux-gnu", "image": digest(byte),
            "downloadSize": 2 * GIB, "diskSize": 5 * GIB,
        }],
        "volumes": [
            { "name": "recordings", "path": "/data", "holds": "library" },
            { "name": "models", "path": "/models", "holds": "models" },
        ],
        "download": { "volume": "models", "command": ["fetch"], "size": 3 * GIB },
        "gpu": true,
    })
}

/// The model server, of a version whose image is named by `byte`.
fn ollama(version: &str, byte: &str) -> Value {
    json!({
        "format": 1, "key": "ollama", "kind": "modelServer", "version": version,
        "images": [{
            "target": "x86_64-linux-gnu", "image": ollama_image(byte),
            "downloadSize": GIB, "diskSize": 3 * GIB,
        }],
        "volumes": [{ "name": "models", "path": "/root/.ollama", "holds": "models" }],
        "gpu": true,
    })
}

fn ollama_image(byte: &str) -> String {
    format!("docker.io/ollama/ollama@sha256:{}", byte.repeat(32))
}

/// A service that needs the model server.
fn books(version: &str, byte: &str) -> Value {
    json!({
        "format": 1, "key": "books", "kind": "service", "version": version,
        "images": [{
            "target": "x86_64-linux-gnu", "image": digest(byte),
            "downloadSize": GIB, "diskSize": GIB,
        }],
        "volumes": [
            { "name": "pdfs", "path": "/data/pdfs", "holds": "library" },
            { "name": "models", "path": "/models", "holds": "models" },
        ],
        "gpu": true, "needs": ["ollama"],
    })
}

/// A part of Loreforge itself that needs the model server.
fn assistant() -> Value {
    json!({
        "format": 1, "key": "assistant", "kind": "feature", "version": "1.0.0", "needs": ["ollama"],
    })
}

struct Bench {
    owner: Signer,
    fake: FakeDocker,
    manager: Arc<Manager<FakeDocker>>,
    _state: tempfile::TempDir,
}

impl Bench {
    fn new() -> Self {
        Self::with(|_| {})
    }

    fn with(change: impl FnOnce(&mut Settings)) -> Self {
        let owner = Signer::new();
        let state = tempfile::tempdir().expect("a directory");
        let fake = FakeDocker::default();
        fake.change(|world| {
            world.containers.insert(
                LOREFORGE.into(),
                FakeContainer {
                    image: "loreforge".into(),
                    state: "running".into(),
                    ..FakeContainer::default()
                },
            );
        });
        let mut settings = Settings {
            project: Project::new("wiki"),
            hostname: None,
            gpu: Gpu::Auto,
            free_space: Box::new(|| Some(100 * GIB)),
            store: Store::new(state.path().to_owned(), owner.roots()),
            folders: Vec::new(),
            target: Some(Target::X86_64LinuxGnu),
            patience: Patience {
                every: Duration::from_millis(1),
                at_most: Duration::from_millis(60),
            },
        };
        change(&mut settings);
        Self {
            manager: Manager::new(fake.clone(), settings),
            owner,
            fake,
            _state: state,
        }
    }

    /// Hands over a release with `modules`.
    fn release(&self, version: &str, modules: &Value) {
        self.manager
            .store()
            .accept(&self.owner.release(version, modules))
            .expect("accepted");
    }

    /// A bench with version 1.0.0 of the module installed.
    async fn installed() -> Self {
        let bench = Self::new();
        bench.release("1.0.0", &json!([speech("1.0.0", "aa")]));
        bench.install().await.expect("started");
        let job = bench.done().await;
        assert_eq!(job.state, JobState::Succeeded, "{job:?}");
        bench.fake.change(|world| world.calls.clear());
        bench
    }

    async fn install(&self) -> Result<Job, Error> {
        self.manager.install("speech", Some(&token()), None).await
    }

    async fn update(&self) -> Result<Job, Error> {
        self.manager.update("speech", Some(&token()), None).await
    }

    async fn uninstall(&self, library: bool, models: bool) -> Job {
        self.manager
            .uninstall("speech", library, models)
            .await
            .expect("started");
        self.done().await
    }

    /// Installs `key`, with a token where it has a service and the language model.
    async fn install_with_model(&self, key: &str) -> Job {
        let token = (key != "assistant").then(token);
        let model = ModelRequest::new(MODEL, Some(8 * GIB)).expect("a model");
        self.manager
            .install(key, token.as_deref(), Some(model))
            .await
            .expect("started");
        self.end_of(key).await
    }

    async fn end_of(&self, key: &str) -> Job {
        while self.manager.busy() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        self.manager.job_for(key).expect("a job")
    }

    async fn state_of(&self, key: &str) -> Value {
        serde_json::to_value(self.manager.status(key).await.expect("a status")).expect("JSON")
    }

    async fn done(&self) -> Job {
        for _ in 0..2000 {
            if let Some(job) = self.manager.job_for("speech")
                && job.state != JobState::Running
            {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("the job didn't end: {:?}", self.manager.job_for("speech"));
    }

    async fn status(&self) -> Value {
        let status = self.manager.status("speech").await.expect("a status");
        serde_json::to_value(status).expect("JSON")
    }
}

impl FakeDocker {
    fn change<T>(&self, change: impl FnOnce(&mut World) -> T) -> T {
        change(&mut self.world.lock().expect("not poisoned"))
    }

    fn fates(&self, fates: &[Fate]) {
        self.change(|world| world.fates = fates.to_vec());
    }

    /// The commands that changed something, in order.
    fn changes(&self) -> Vec<&'static str> {
        self.change(|world| {
            world
                .calls
                .iter()
                .map(|inv| inv.kind)
                .filter(|kind| {
                    !matches!(
                        *kind,
                        "info"
                            | "labels"
                            | "old_containers"
                            | "mod_containers"
                            | "mod_loreforge"
                            | "mod_inspect"
                            | "mod_volumes"
                            | "mod_image_exists"
                            | "mod_network"
                            | "mod_logs"
                    )
                })
                .collect()
        })
    }

    fn containers(&self) -> Vec<String> {
        self.change(|world| world.containers.keys().cloned().collect())
    }

    fn container(&self, name: &str) -> FakeContainer {
        self.change(|world| world.containers.get(name).cloned())
            .unwrap_or_else(|| panic!("no container {name}"))
    }

    fn hold(&self, kind: &'static str) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        *self.hold.lock().expect("not poisoned") = Some((kind, Arc::clone(&notify)));
        notify
    }

    fn release_hold(&self, notify: &Notify) {
        *self.hold.lock().expect("not poisoned") = None;
        notify.notify_waiters();
    }
}

fn steps(job: &Job) -> Vec<(&'static str, StepState, Option<&'static str>)> {
    job.steps.iter().map(|s| (s.name, s.state, s.note)).collect()
}

fn code(job: &Job) -> (&'static str, &'static str) {
    let error = job.error.as_ref().expect("an error");
    (error.step, error.code)
}

#[tokio::test]
async fn install_from_nothing() {
    let bench = Bench::new();
    assert!(matches!(bench.install().await, Err(Error::UnknownModule)));
    bench.release("1.0.0", &json!([speech("1.0.0", "aa")]));
    let status = bench.status().await;
    assert_eq!(status["state"], "not_installed");
    assert_eq!(
        status["listed"],
        json!({
            "listedVersion": "1.0.0", "updateAvailable": false, "trial": false, "connected": false,
        })
    );
    assert_eq!(
        status["library"],
        json!({ "present": false, "hostFolder": false })
    );

    let preflight = bench
        .manager
        .preflight("speech", None)
        .await
        .expect("a preflight");
    assert_eq!(preflight.needed_bytes, DISK_MARGIN + 10 * GIB);
    assert!(preflight.enough_space && !preflight.existing.image);

    bench.fake.fates(&[Fate::Slow]);
    bench.install().await.expect("started");
    let job = bench.done().await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    assert!(steps(&job).iter().all(|(_, state, _)| *state == StepState::Done));
    assert_eq!(
        bench.fake.changes(),
        [
            "mod_pull",
            "mod_create_network",
            "mod_create_volume",
            "mod_create_volume",
            "mod_download",
            "mod_run",
            "mod_connect"
        ]
    );
    let container = bench.fake.container(NAME);
    assert_eq!(container.image, digest("aa"));
    assert_eq!(container.env, [("MODULE_TOKEN".to_owned(), token())]);
    assert!(!container.argv.contains(&"--gpus".to_owned()));
    assert!(bench.fake.container(LOREFORGE).networks.contains_key(NAME));

    let status = bench.status().await;
    assert_eq!(status["state"], "installed");
    assert_eq!(
        status["listed"],
        json!({
            "installedVersion": "1.0.0", "listedVersion": "1.0.0", "updateAvailable": false,
            "trial": false, "address": "http://mod-speech:8000", "connected": true,
        })
    );
    assert_eq!(status["library"], json!({ "present": true, "hostFolder": false }));
    assert_eq!(status["models"], json!({ "present": true, "hostFolder": false }));
    assert!(matches!(bench.update().await, Err(Error::UpToDate)));
    // Everything is there now.
    let preflight = bench
        .manager
        .preflight("speech", None)
        .await
        .expect("a preflight");
    assert_eq!(preflight.needed_bytes, DISK_MARGIN);
}

#[tokio::test]
async fn the_gpu_is_given_only_where_there_is_one() {
    let bench = Bench::new();
    let mut plain = speech("1.0.0", "bb");
    plain["key"] = json!("plain");
    plain["gpu"] = json!(false);
    bench.release("1.0.0", &json!([speech("1.0.0", "aa"), plain]));
    bench.fake.change(|world| world.gpu = true);
    bench.install().await.expect("started");
    bench.done().await;
    let gpus = |name: &str| option(&bench.fake.container(name).argv, "--gpus");
    assert_eq!(gpus(NAME), Some("all".to_owned()));
    bench
        .manager
        .install("plain", Some(&token()), None)
        .await
        .expect("started");
    while bench.manager.busy() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(gpus("wiki-mod-plain"), None);
}

#[tokio::test]
async fn an_update_replaces_the_container_and_keeps_the_data() {
    let bench = Bench::installed().await;
    let volumes = bench.fake.change(|world| world.volumes.clone());
    bench.release("1.1.0", &json!([speech("1.1.0", "bb")]));
    let status = bench.status().await;
    assert_eq!(status["listed"]["updateAvailable"], true);
    assert_eq!(status["listed"]["installedVersion"], "1.0.0");
    assert_eq!(status["listed"]["listedVersion"], "1.1.0");

    let held = bench.fake.hold("mod_download");
    bench.update().await.expect("started");
    // The old one runs until the new one has all it needs.
    while bench.manager.job_for("speech").expect("a job").steps[3].state != StepState::Running {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let status = bench.status().await;
    assert_eq!(status["state"], "updating");
    assert_eq!(status["containers"][0]["state"], "running");
    assert!(matches!(bench.install().await, Err(Error::Busy)));
    bench.fake.release_hold(&held);
    let job = bench.done().await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");

    assert_eq!(
        bench.fake.changes(),
        [
            "mod_pull",
            "mod_create_volume",
            "mod_create_volume",
            "mod_download",
            "mod_rename",
            "mod_stop",
            "mod_run",
            "mod_remove_container",
            "mod_remove_image",
        ]
    );
    assert_eq!(bench.fake.containers(), [LOREFORGE, NAME]);
    assert_eq!(bench.fake.container(NAME).image, digest("bb"));
    assert_eq!(bench.fake.change(|world| world.volumes.clone()), volumes);
    assert_eq!(
        bench.fake.change(|world| world.images.clone()),
        BTreeSet::from([digest("bb")])
    );
    let status = bench.status().await;
    assert_eq!(status["listed"]["installedVersion"], "1.1.0");
    assert_eq!(status["listed"]["updateAvailable"], false);
}

#[tokio::test]
async fn an_update_that_does_not_work_is_undone() {
    for (fate, reason) in [
        (Fate::Unhealthy, "its health check failed"),
        (Fate::Crashing, "it stopped by itself (restarting)"),
        (
            Fate::NoHealthCheck,
            "its image has no health check, so nothing tells whether it works",
        ),
        (Fate::NeverReady, "it wasn't healthy after 0 s"),
    ] {
        let bench = Bench::installed().await;
        let before = bench.fake.container(NAME);
        bench.release("1.1.0", &json!([speech("1.1.0", "bb")]));
        bench.fake.fates(&[fate]);
        bench.update().await.expect("started");
        let job = bench.done().await;
        assert_eq!(code(&job), ("start", "update_rolled_back"), "{fate:?}");
        let detail = &job.error.as_ref().expect("an error").detail;
        assert_eq!(
            *detail,
            [reason, "could not load the model", "token=[token]"],
            "{fate:?}"
        );
        // The very container that ran before runs again.
        assert_eq!(bench.fake.containers(), [LOREFORGE, NAME]);
        let after = bench.fake.container(NAME);
        assert_eq!((after.argv, after.state.as_str()), (before.argv, "running"));
        // The image that didn't work is gone.
        assert_eq!(
            bench.fake.change(|world| world.images.clone()),
            BTreeSet::from([digest("aa")])
        );
        let status = bench.status().await;
        assert_eq!(status["state"], "installed");
        assert_eq!(status["listed"]["installedVersion"], "1.0.0");
        assert_eq!(status["listed"]["updateAvailable"], true);
    }
}

#[tokio::test]
async fn an_update_whose_container_can_not_be_made_is_undone() {
    let bench = Bench::installed().await;
    bench.release("1.1.0", &json!([speech("1.1.0", "bb")]));
    bench.fake.change(|world| world.fail.insert("mod_run"));
    bench.update().await.expect("started");
    assert_eq!(code(&bench.done().await), ("start", "update_rolled_back"));
    assert_eq!(bench.fake.container(NAME).image, digest("aa"));
    assert_eq!(bench.status().await["state"], "installed");

    // Neither the new one nor the old one starts: the old one is still there, and says so.
    bench.fake.change(|world| world.fail.insert("mod_start"));
    bench.update().await.expect("started");
    assert_eq!(code(&bench.done().await), ("start", "rollback_failed"));
    assert_eq!(bench.status().await["state"], "failed");
    assert_eq!(bench.fake.container(NAME).image, digest("aa"));
}

/// Before the old container is touched nothing has to be undone.
#[tokio::test]
async fn an_update_that_fails_early_leaves_the_running_one_alone() {
    for (kind, failure) in [
        ("mod_pull", ("pull", "pull_failed")),
        ("mod_create_volume", ("create", "start_failed")),
        ("mod_download", ("models", "models_failed")),
        ("mod_rename", ("start", "start_failed")),
    ] {
        let bench = Bench::installed().await;
        bench.release("1.1.0", &json!([speech("1.1.0", "bb")]));
        bench.fake.change(|world| world.fail.insert(kind));
        bench.update().await.expect("started");
        assert_eq!(code(&bench.done().await), failure);
        assert_eq!(bench.fake.containers(), [LOREFORGE, NAME], "{kind}");
        let container = bench.fake.container(NAME);
        assert_eq!(
            (container.image, container.state.as_str()),
            (digest("aa"), "running"),
            "{kind}"
        );
    }
}

/// The manager was stopped in the middle of an update; what it does when it starts again.
#[tokio::test]
async fn an_update_that_was_cut_off_is_settled() {
    let previous = format!("{NAME}.previous");
    let cut_off = async |change: &dyn Fn(&mut World)| {
        let bench = Bench::installed().await;
        bench.fake.change(|world| {
            let mut old = world.containers.remove(NAME).expect("installed");
            old.state = "exited".into();
            world.containers.insert(previous.clone(), old);
            world.images.insert(digest("bb"));
            change(world);
        });
        bench
    };
    let new = |health: &str| {
        let (health, previous) = (health.to_owned(), previous.clone());
        move |world: &mut World| {
            let mut new = world.containers[&previous].clone();
            new.image = digest("bb");
            new.state = "running".into();
            new.health.clone_from(&health);
            world.containers.insert(NAME.into(), new);
        }
    };

    // Before the new one was started.
    let bench = cut_off(&|_| {}).await;
    assert_eq!(bench.status().await["state"], "failed");
    bench.manager.tidy().await.expect("settled");
    assert_eq!(bench.fake.containers(), [LOREFORGE, NAME]);
    assert_eq!(bench.fake.container(NAME).image, digest("aa"));
    assert_eq!(bench.status().await["state"], "installed");

    // While it was starting: whether it works isn't known, so the old one comes back.
    let bench = cut_off(&new("starting")).await;
    bench.manager.tidy().await.expect("settled");
    assert_eq!(bench.fake.container(NAME).image, digest("aa"));
    assert_eq!(bench.fake.containers(), [LOREFORGE, NAME]);

    // Once it was healthy.
    let bench = cut_off(&new("healthy")).await;
    bench.manager.tidy().await.expect("settled");
    assert_eq!(bench.fake.container(NAME).image, digest("bb"));
    assert_eq!(bench.fake.containers(), [LOREFORGE, NAME]);
    assert_eq!(
        bench.fake.change(|world| world.images.clone()),
        BTreeSet::from([digest("bb")])
    );

    // A download that was cut off.
    let bench = Bench::installed().await;
    bench.fake.change(|world| {
        let leftover = world.containers[NAME].clone();
        world.containers.insert(format!("{NAME}.download"), leftover);
    });
    bench.manager.tidy().await.expect("settled");
    assert_eq!(bench.fake.containers(), [LOREFORGE, NAME]);
}

#[tokio::test]
async fn an_install_that_does_not_work_leaves_no_container() {
    let bench = Bench::new();
    bench.release("1.0.0", &json!([speech("1.0.0", "aa")]));
    bench.fake.fates(&[Fate::Unhealthy]);
    bench.install().await.expect("started");
    assert_eq!(code(&bench.done().await), ("start", "start_failed"));
    assert_eq!(bench.fake.containers(), [LOREFORGE]);
    assert!(bench.fake.change(|world| world.networks.is_empty()));
    assert_eq!(bench.status().await["state"], "not_installed");
    // The next try needs no download.
    bench.install().await.expect("started");
    assert_eq!(bench.done().await.state, JobState::Succeeded);
}

#[tokio::test]
async fn an_install_over_an_installed_module_can_go_back_too() {
    let bench = Bench::installed().await;
    bench.fake.fates(&[Fate::Unhealthy, Fate::Healthy]);
    bench.install().await.expect("started");
    assert_eq!(code(&bench.done().await), ("start", "update_rolled_back"));
    // The image is the one that runs, so it stays.
    assert_eq!(bench.fake.change(|world| world.images.len()), 1);
    bench.install().await.expect("started");
    assert_eq!(bench.done().await.state, JobState::Succeeded);
    assert_eq!(bench.fake.containers(), [LOREFORGE, NAME]);
    assert_eq!(bench.fake.change(|world| world.images.len()), 1);
}

#[tokio::test]
async fn uninstalling_keeps_the_data_unless_asked() {
    let volume = |name: &str| format!("{NAME}_{name}");
    for (library, models, left) in [
        (false, false, vec![volume("models"), volume("recordings")]),
        (true, false, vec![volume("models")]),
        (false, true, vec![volume("recordings")]),
        (true, true, vec![]),
    ] {
        let bench = Bench::installed().await;
        let job = bench.uninstall(library, models).await;
        assert_eq!(job.state, JobState::Succeeded, "{job:?}");
        let state = |deleted: bool| {
            if deleted {
                (StepState::Done, None)
            } else {
                (StepState::Skipped, Some("kept"))
            }
        };
        assert_eq!(
            steps(&job),
            [
                ("stop", StepState::Done, None),
                ("library", state(library).0, state(library).1),
                ("models", state(models).0, state(models).1),
                ("images", StepState::Done, None),
            ]
        );
        assert_eq!(bench.fake.containers(), [LOREFORGE]);
        assert!(bench.fake.container(LOREFORGE).networks.is_empty());
        bench.fake.change(|world| {
            assert!(world.networks.is_empty() && world.images.is_empty());
            assert_eq!(world.volumes.keys().cloned().collect::<Vec<_>>(), left);
        });
        let status = bench.status().await;
        assert_eq!(status["state"], "not_installed");
        assert_eq!(status["library"]["present"], !library);
        assert_eq!(status["models"]["present"], !models);
    }
}

#[tokio::test]
async fn a_module_that_is_not_listed_any_more_can_still_be_removed() {
    let bench = Bench::installed().await;
    bench.release("2.0.0", &json!([]));
    let status = bench.status().await;
    assert_eq!(status["state"], "installed");
    assert_eq!(status["listed"]["problem"], "not_listed");
    assert_eq!(status["listed"]["installedVersion"], "1.0.0");
    assert!(matches!(
        bench.install().await,
        Err(Error::Unavailable(Problem::NotListed))
    ));
    bench.uninstall(false, true).await;
    // Its data is still there, so it is still shown.
    assert_eq!(bench.status().await["library"]["present"], true);
    assert_eq!(bench.fake.change(|world| world.images.len()), 0);
    bench.uninstall(true, true).await;
    // Whoever follows the job still sees it end; the module itself is gone.
    let status = bench.status().await;
    assert_eq!(
        (status["state"].as_str(), status["job"]["state"].as_str()),
        (Some("not_installed"), Some("succeeded"))
    );
    assert!(bench.manager.statuses().await.expect("all").is_empty());
    assert!(matches!(
        bench.manager.status("speec").await,
        Err(Error::UnknownModule)
    ));
    assert!(matches!(
        bench.manager.uninstall("speech", true, true).await,
        Err(Error::UnknownModule)
    ));
}

#[tokio::test]
async fn loreforge_is_joined_again_after_compose_replaced_it() {
    let bench = Bench::installed().await;
    let replace = || {
        bench.fake.change(|world| {
            world
                .containers
                .get_mut(LOREFORGE)
                .expect("there")
                .networks
                .clear();
        });
    };
    replace();
    assert_eq!(bench.status().await["listed"]["connected"], true);
    assert!(bench.fake.container(LOREFORGE).networks.contains_key(NAME));
    replace();
    bench.manager.tidy().await.expect("settled");
    assert!(bench.fake.container(LOREFORGE).networks.contains_key(NAME));
    // Without a container of Loreforge's there is nothing to join.
    bench.fake.change(|world| world.containers.remove(LOREFORGE));
    let status = bench.status().await;
    assert_eq!(status["listed"]["connected"], false);
    assert_eq!(status["state"], "installed");
}

#[tokio::test]
async fn what_this_manager_can_not_run_is_refused() {
    let bench = Bench::new();
    let base = |key: &str| {
        let mut entry = speech("1.0.0", "aa");
        entry["key"] = json!(key);
        entry
    };
    let mut arm = base("arm-only");
    arm["images"][0]["target"] = json!("aarch64-linux-gnu");
    // A model server that was listed in a later format than this manager reads.
    let mut needs = base("needs-ollama");
    needs["needs"] = json!(["ollama"]);
    let ollama = json!({ "format": 2, "key": "ollama" });
    let newer = json!({ "format": 2, "key": "from-the-future", "wings": 2 });
    bench.release("1.0.0", &json!([arm, needs, ollama, newer]));
    for (key, problem) in [
        ("arm-only", Problem::NoImage),
        ("needs-ollama", Problem::ManagerTooOld),
        ("ollama", Problem::ManagerTooOld),
        ("from-the-future", Problem::ManagerTooOld),
    ] {
        let refused = bench.manager.install(key, Some(&token()), None).await;
        assert!(
            matches!(refused, Err(Error::Unavailable(found)) if found == problem),
            "{key}: {refused:?}"
        );
        let status = bench.manager.status(key).await.expect("a status");
        assert_eq!(status.listed.problem, Some(problem));
        let preflight = bench.manager.preflight(key, None).await.expect("a preflight");
        assert_eq!(preflight.problem, Some(problem));
    }
    assert!(bench.fake.changes().is_empty());
}

#[tokio::test]
async fn the_check_refuses_before_anything_changes() {
    let bench = Bench::with(|settings| settings.free_space = Box::new(|| Some(11 * GIB)));
    bench.release("1.0.0", &json!([speech("1.0.0", "aa")]));
    bench.install().await.expect("started");
    let job = bench.done().await;
    assert_eq!(code(&job), ("check", "insufficient_disk"));
    assert_eq!(
        job.error.expect("an error").detail,
        ["needs about 12 GiB, 11 GiB free"]
    );
    assert!(bench.fake.changes().is_empty());

    let bench = Bench::with(|settings| {
        settings.folders = rules::folders("speech/recording=/srv/x").expect("folders");
    });
    bench.release("1.0.0", &json!([speech("1.0.0", "aa")]));
    bench.install().await.expect("started");
    assert_eq!(code(&bench.done().await), ("check", "folder_unknown"));
    assert!(bench.fake.changes().is_empty());

    let bench = Bench::new();
    bench.release("1.0.0", &json!([speech("1.0.0", "aa")]));
    assert!(matches!(
        bench.manager.install("speech", None, None).await,
        Err(Error::TokenRequired)
    ));
    assert!(matches!(
        bench.manager.install("speech", Some("short"), None).await,
        Err(Error::InvalidToken)
    ));
    assert!(matches!(bench.update().await, Err(Error::NotInstalled)));
}

#[tokio::test]
async fn a_new_download_is_counted_for_an_update() {
    let bench = Bench::installed().await;
    let mut next = speech("1.1.0", "bb");
    bench.release("1.1.0", &json!([next]));
    let needed = async || {
        let preflight = bench
            .manager
            .preflight("speech", None)
            .await
            .expect("a preflight");
        preflight.needed_bytes - DISK_MARGIN
    };
    assert_eq!(needed().await, 7 * GIB);
    next["download"]["command"] = json!(["fetch", "large-v4"]);
    bench.release("1.2.0", &json!([next]));
    assert_eq!(needed().await, 10 * GIB);
}

#[tokio::test]
async fn a_folder_of_the_owners_is_used_and_never_deleted() {
    let bench = Bench::with(|settings| {
        settings.folders = rules::folders("speech/recordings=/srv/recordings").expect("folders");
    });
    bench.release("1.0.0", &json!([speech("1.0.0", "aa")]));
    bench.install().await.expect("started");
    bench.done().await;
    assert!(
        bench
            .fake
            .container(NAME)
            .argv
            .contains(&"type=bind,src=/srv/recordings,dst=/data".to_owned())
    );
    assert_eq!(bench.fake.change(|world| world.volumes.len()), 1);
    assert_eq!(
        bench.status().await["library"],
        json!({ "present": true, "hostFolder": true })
    );
    let job = bench.uninstall(true, true).await;
    assert_eq!(
        steps(&job)[1],
        ("library", StepState::Done, Some("host_folder_kept"))
    );
    assert_eq!(bench.fake.change(|world| world.volumes.len()), 0);
}

#[tokio::test]
async fn an_old_docker_is_told_apart() {
    let bench = Bench::new();
    bench.release("1.0.0", &json!([speech("1.0.0", "aa")]));
    bench.fake.change(|world| world.old = true);
    bench.install().await.expect("started");
    let job = bench.done().await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    assert_eq!(
        steps(&job)[2],
        ("create", StepState::Done, Some("network_not_isolated"))
    );
}

#[tokio::test]
async fn another_network_of_that_name_is_not_used() {
    let bench = Bench::new();
    bench.release("1.0.0", &json!([speech("1.0.0", "aa")]));
    bench
        .fake
        .change(|world| world.networks.insert(NAME.into(), BTreeMap::new()));
    bench.install().await.expect("started");
    assert_eq!(code(&bench.done().await), ("create", "start_failed"));
}

#[tokio::test]
async fn a_module_being_tried_wins_over_the_listed_one() {
    let bench = Bench::installed().await;
    let mut entry = speech("1.1.0", "aa");
    entry.as_object_mut().expect("an object").remove("images");
    entry["targets"] = json!(["x86_64-linux-gnu"]);
    let trial = bench
        .manager
        .store()
        .try_module(&entry.to_string(), Some("speech:try1"))
        .expect("kept");
    let status = bench.status().await;
    assert_eq!(status["listed"]["trial"], true);
    assert_eq!(status["listed"]["updateAvailable"], true);

    // The image must be on this server; nothing is pulled for it.
    bench.update().await.expect("started");
    assert_eq!(code(&bench.done().await), ("pull", "pull_failed"));
    assert!(!bench.fake.changes().contains(&"mod_pull"));
    bench
        .fake
        .change(|world| world.images.insert("speech:try1".into()));
    bench.update().await.expect("started");
    assert_eq!(bench.done().await.state, JobState::Succeeded);
    assert_eq!(bench.fake.container(NAME).image, "speech:try1");

    // Back to the listed one, which an update brings. The owner's image stays.
    bench.manager.store().end_trial(&trial.module.key).expect("ended");
    assert_eq!(bench.status().await["listed"]["updateAvailable"], true);
    bench.update().await.expect("started");
    assert_eq!(bench.done().await.state, JobState::Succeeded);
    assert_eq!(bench.fake.container(NAME).image, digest("aa"));
    assert!(bench.fake.change(|world| world.images.contains("speech:try1")));
}

const API_TOKEN: &str = "5f4dcc3b5aa765d61d8327deb882cf995f4dcc3b5aa765d61d8327deb882cf99";

async fn request(bench: &Bench, method: &str, path: &str, token: &str, body: String) -> (StatusCode, Value) {
    let dir = tempfile::tempdir().expect("a directory");
    let file = dir.path().join("token");
    std::fs::write(&file, API_TOKEN).expect("written");
    let router = api::router(Arc::clone(&bench.manager), Token::read(&file).expect("a token"));
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(body))
        .expect("a request");
    let reply = router.oneshot(request).await.expect("a reply");
    let status = reply.status();
    let bytes = reply.into_body().collect().await.expect("a body").to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_release_is_handed_over_by_http() {
    let bench = Bench::new();
    let put = async |file: &crate::store::SignedFile| {
        let body = serde_json::to_string(file).expect("JSON");
        request(&bench, "PUT", "/v1/release", API_TOKEN, body).await
    };
    let get = async || {
        request(&bench, "GET", "/v1/release", API_TOKEN, String::new())
            .await
            .1
    };
    assert_eq!(get().await, json!({ "release": null }));
    let file = bench.owner.release("1.0.0", &json!([speech("1.0.0", "aa")]));
    let view = json!({
        "release": { "version": "1.0.0", "publishedAt": 1_766_534_400_000_i64, "modules": ["speech"] }
    });
    assert_eq!(put(&file).await, (StatusCode::OK, view.clone()));
    assert_eq!(get().await, view);

    let mut changed = bench.owner.release("2.0.0", &json!([]));
    changed.manifest = changed.manifest.replace("Notes.", "Notes!");
    for (file, status, code) in [
        (
            Signer::new().release("2.0.0", &json!([])),
            StatusCode::UNPROCESSABLE_ENTITY,
            "release_invalid",
        ),
        (changed, StatusCode::UNPROCESSABLE_ENTITY, "release_invalid"),
        (
            bench.owner.release("2.0.0", &json!([{ "format": 1 }])),
            StatusCode::UNPROCESSABLE_ENTITY,
            "release_modules_invalid",
        ),
        (
            bench.owner.release("0.9.0", &json!([])),
            StatusCode::CONFLICT,
            "release_older",
        ),
    ] {
        let (found, reply) = put(&file).await;
        assert_eq!((found, reply["error"]["code"].as_str()), (status, Some(code)));
    }
    assert_eq!(get().await, view);

    // Without the token nothing is told or taken, and only this endpoint takes a large body.
    let body = serde_json::to_string(&file).expect("JSON");
    for (method, body) in [("PUT", body), ("GET", String::new())] {
        let (status, _) = request(&bench, method, "/v1/release", "wrong", body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let large = format!(r#"{{"token":"{}"}}"#, "x".repeat(8000));
    let (status, _) = request(&bench, "POST", "/v1/modules/speech/install", API_TOKEN, large).await;
    assert_ne!(status, StatusCode::ACCEPTED);
    let mut long = file.clone();
    long.manifest.push_str(&" ".repeat(50_000));
    assert_eq!(put(&long).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    long.manifest.push_str(&" ".repeat(500_000));
    assert_eq!(put(&long).await.0, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn listed_modules_by_http() {
    let bench = Bench::new();
    bench.release("1.0.0", &json!([speech("1.0.0", "aa")]));
    let post = async |path: &str, body: Value| {
        request(
            &bench,
            "POST",
            &format!("/v1/modules/{path}"),
            API_TOKEN,
            body.to_string(),
        )
        .await
    };
    let code = |reply: &Value| reply["error"]["code"].as_str().unwrap_or_default().to_owned();
    let with_token = json!({ "token": token() });

    let (status, reply) = post("speech/update", with_token.clone()).await;
    assert_eq!(
        (status, code(&reply)),
        (StatusCode::CONFLICT, "not_installed".into())
    );
    let (status, reply) = post("speech/install", json!({})).await;
    assert_eq!(
        (status, code(&reply)),
        (StatusCode::BAD_REQUEST, "token_required".into())
    );
    let with_model = json!({ "token": token(), "model": "gemma4:12b" });
    let (status, reply) = post("speech/install", with_model).await;
    assert_eq!(
        (status, code(&reply)),
        (StatusCode::BAD_REQUEST, "model_not_allowed".into())
    );
    let (status, reply) = post("nothing/install", with_token.clone()).await;
    assert_eq!(
        (status, code(&reply)),
        (StatusCode::NOT_FOUND, "unknown_module".into())
    );
    // What a release must not say, a request can't say either.
    let (status, _) = post("speech/install", json!({ "token": token(), "image": "x" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, job) = post("speech/install", with_token.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        (job["module"].as_str(), job["action"].as_str()),
        (Some("speech"), Some("install"))
    );
    bench.done().await;
    let (status, reply) = post("speech/update", with_token).await;
    assert_eq!(
        (status, code(&reply)),
        (StatusCode::CONFLICT, "up_to_date".into())
    );
    let (_, all) = request(&bench, "GET", "/v1/modules", API_TOKEN, String::new()).await;
    let keys: Vec<&str> = all["modules"]
        .as_array()
        .expect("a list")
        .iter()
        .filter_map(|module| module["key"].as_str())
        .collect();
    assert_eq!(keys, ["speech"]);
    assert!(!all.to_string().contains(&token()));

    let (status, job) = post("speech/uninstall", json!({ "deleteLibrary": true })).await;
    assert_eq!(
        (status, job["action"].as_str()),
        (StatusCode::ACCEPTED, Some("uninstall"))
    );
    bench.done().await;
    assert_eq!(bench.fake.change(|world| world.volumes.len()), 1);
}

/// What the API refuses before it looks at anything, and what it tells without the token.
#[tokio::test]
async fn the_api_needs_the_token_and_reads_strictly() {
    let bench = Bench::new();
    bench.release(
        "1.0.0",
        &json!([books("1.0.0", "aa"), assistant(), ollama("0.40.22", "cc")]),
    );
    let (status, _) = request(&bench, "GET", "/v1/health", "", String::new()).await;
    assert_eq!(status, StatusCode::OK);
    for (method, path) in [
        ("GET", "/v1/modules"),
        ("GET", "/v1/modules/books"),
        ("GET", "/v1/modules/books/preflight"),
        ("POST", "/v1/modules/books/install"),
        ("POST", "/v1/modules/books/update"),
        ("POST", "/v1/modules/books/uninstall"),
    ] {
        for wrong in ["", "wrong", &"0".repeat(64)] {
            let (status, reply) = request(&bench, method, path, wrong, String::new()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
            assert_eq!(reply["error"]["code"], "unauthorized");
        }
    }
    for (path, body, code) in [
        ("books/install", "{}", "token_required"),
        ("books/install", r#"{"token":"short"}"#, "invalid_token"),
        ("books/install", r#"{"token":5}"#, "bad_request"),
        ("books/install", r#"{"tokn":"x"}"#, "bad_request"),
        ("books/install", "not json", "bad_request"),
        (
            "books/install",
            r#"{"token":"x","model":"hf.co/a/b:q4"}"#,
            "invalid_model",
        ),
        (
            "assistant/install",
            r#"{"model":"hf.co/a/b:q4"}"#,
            "invalid_model",
        ),
        (
            "assistant/install",
            r#"{"model":"gemma4:12b","modelBytes":2199023255553}"#,
            "invalid_model",
        ),
        ("assistant/install", r#"{"modelBytes":5}"#, "bad_request"),
        ("assistant/update", r#"{"model":7}"#, "bad_request"),
        ("books/uninstall", r#"{"deleteEverything":true}"#, "bad_request"),
    ] {
        let path = format!("/v1/modules/{path}");
        let (status, reply) = request(&bench, "POST", &path, API_TOKEN, body.to_owned()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {body}");
        assert_eq!(reply["error"]["code"], code, "{path} {body}");
    }
    for (query, status) in [
        ("?modelBytes=1024", StatusCode::OK),
        ("?modelBytes=lots", StatusCode::BAD_REQUEST),
        ("?other=1", StatusCode::BAD_REQUEST),
    ] {
        let path = format!("/v1/modules/assistant/preflight{query}");
        let (found, _) = request(&bench, "GET", &path, API_TOKEN, String::new()).await;
        assert_eq!(found, status, "{query}");
    }
    for path in ["/v1/modules/nope", "/v1/modules/ollama", "/v1/elsewhere"] {
        let (status, _) = request(&bench, "GET", path, API_TOKEN, String::new()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    assert!(bench.fake.changes().is_empty());
    // The assistant has no service, so its install needs no body.
    let (status, job) = request(
        &bench,
        "POST",
        "/v1/modules/assistant/install",
        API_TOKEN,
        String::new(),
    )
    .await;
    assert_eq!(
        (status, &job["module"]),
        (StatusCode::ACCEPTED, &json!("assistant"))
    );
    assert_eq!(bench.end_of("assistant").await.state, JobState::Succeeded);
}

#[tokio::test]
async fn without_docker_the_answer_says_so() {
    let bench = Bench::new();
    bench.release("1.0.0", &json!([speech("1.0.0", "aa")]));
    bench.fake.change(|world| world.fail.insert("mod_containers"));
    assert!(matches!(
        bench.manager.status("speech").await,
        Err(Error::Docker(_))
    ));

    // Without MODMAN_PROJECT the manager asks for the labels of its own container.
    for (hostname, known) in [
        (Some("0123456789ab"), true),
        (Some("fedcba987654"), false),
        (Some("--format"), false),
        (None, false),
    ] {
        let bench = Bench::with(|settings| {
            settings.project = None;
            settings.hostname = hostname.map(str::to_owned);
        });
        let project = bench.manager.project().await;
        assert_eq!(project.is_ok(), known, "{hostname:?}");
        if let Err(err) = project {
            assert_eq!(err.code(), "project_unknown");
        }
    }
}

fn with_model_server() -> Bench {
    let bench = Bench::new();
    bench.release(
        "1.0.0",
        &json!([books("1.0.0", "aa"), assistant(), ollama("0.40.22", "cc")]),
    );
    bench
}

#[tokio::test]
async fn a_module_brings_the_model_server_it_needs() {
    let bench = with_model_server();
    // The model server is no module of its own.
    let all = bench.manager.statuses().await.expect("all");
    assert_eq!(
        all.iter().map(|module| module.key.as_str()).collect::<Vec<_>>(),
        ["books", "assistant"]
    );
    let needed = async |model_bytes: Option<u64>| {
        let preflight = bench.manager.preflight("books", model_bytes).await;
        preflight.expect("a preflight").needed_bytes - DISK_MARGIN
    };
    assert_eq!(needed(None).await, 6 * GIB + UNKNOWN_MODEL_BYTES);
    assert_eq!(needed(Some(8 * GIB)).await, 14 * GIB);

    let job = bench.install_with_model("books").await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    assert_eq!(
        steps(&job),
        [
            ("check", StepState::Done, None),
            ("pull", StepState::Done, None),
            ("create", StepState::Done, None),
            ("models", StepState::Skipped, Some("not_needed")),
            ("language_model", StepState::Done, None),
            ("start", StepState::Done, None),
        ]
    );
    assert_eq!(bench.fake.change(|world| world.pulled.clone()), [MODEL]);
    assert_eq!(bench.fake.containers(), [LOREFORGE, BOOKS, OLLAMA]);
    // The model server starts first, without the token, and the module reaches it on its own
    // network, where nothing else is.
    let server = bench.fake.container(OLLAMA);
    assert!(server.env.is_empty() && !server.argv.contains(&"--user".to_owned()));
    let on = |name: &str| bench.fake.container(name).networks;
    assert_eq!(
        on(OLLAMA),
        BTreeMap::from([
            (OLLAMA.to_owned(), Some("mod-ollama".to_owned())),
            (BOOKS.to_owned(), Some("mod-ollama".to_owned())),
        ])
    );
    assert_eq!(on(BOOKS).keys().collect::<Vec<_>>(), [BOOKS]);
    assert_eq!(on(LOREFORGE).keys().collect::<Vec<_>>(), [BOOKS, OLLAMA]);

    let status = bench.state_of("books").await;
    assert_eq!(status["state"], "installed");
    assert_eq!(status["listed"]["installedVersion"], "1.0.0");
    assert_eq!(
        status["components"],
        json!([{ "key": "ollama", "present": true, "running": true, "gpu": false, "usedBy": [] }])
    );
    assert_eq!(status["models"]["present"], true);
    assert_eq!(bench.state_of("assistant").await["state"], "not_installed");
    assert_eq!(needed(None).await, 0);
}

#[tokio::test]
async fn a_part_of_loreforge_shares_the_model_server() {
    let bench = with_model_server();
    let job = bench.install_with_model("assistant").await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    assert_eq!(bench.fake.containers(), [LOREFORGE, OLLAMA]);
    let status = bench.state_of("assistant").await;
    assert_eq!(status["state"], "installed");
    assert_eq!(
        status["listed"],
        json!({
            "installedVersion": "0.40.22", "listedVersion": "0.40.22", "updateAvailable": false,
            "trial": false, "connected": true,
        })
    );
    assert!(matches!(
        bench.manager.update("assistant", None, None).await,
        Err(Error::UpToDate)
    ));

    // The second module leaves the model server running and only joins it to its own network.
    bench.fake.change(|world| world.calls.clear());
    let job = bench.install_with_model("books").await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    let changes = bench.fake.changes();
    assert!(!changes.contains(&"mod_stop") && !changes.contains(&"mod_rename"));
    assert_eq!(changes.iter().filter(|kind| **kind == "mod_run").count(), 1);
    assert!(bench.fake.container(OLLAMA).networks.contains_key(BOOKS));
    assert_eq!(
        bench.state_of("books").await["components"][0]["usedBy"],
        json!(["assistant"])
    );

    // It stays, with its models, while another module needs it.
    bench
        .manager
        .uninstall("assistant", true, true)
        .await
        .expect("started");
    let job = bench.end_of("assistant").await;
    assert_eq!(
        steps(&job),
        [
            ("stop", StepState::Done, Some("shared")),
            ("library", StepState::Done, None),
            ("models", StepState::Done, Some("shared")),
            ("images", StepState::Done, None),
        ]
    );
    assert_eq!(bench.fake.containers(), [LOREFORGE, BOOKS, OLLAMA]);
    bench.fake.change(|world| {
        assert!(!world.volumes.contains_key(MARKER));
        assert!(world.volumes.contains_key(&format!("{OLLAMA}_models")));
        assert!(world.images.contains(&ollama_image("cc")));
    });
    assert_eq!(bench.state_of("books").await["state"], "installed");

    // The last one takes it along.
    bench
        .manager
        .uninstall("books", false, true)
        .await
        .expect("started");
    let job = bench.end_of("books").await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    assert_eq!(steps(&job)[0], ("stop", StepState::Done, None));
    assert_eq!(bench.fake.containers(), [LOREFORGE]);
    bench.fake.change(|world| {
        assert!(world.networks.is_empty() && world.images.is_empty());
        assert_eq!(
            world.volumes.keys().cloned().collect::<Vec<_>>(),
            [format!("{BOOKS}_pdfs")]
        );
    });
}

#[tokio::test]
async fn uninstalling_keeps_the_language_models_unless_asked() {
    let bench = with_model_server();
    bench.install_with_model("assistant").await;
    bench
        .manager
        .uninstall("assistant", false, false)
        .await
        .expect("started");
    bench.end_of("assistant").await;
    assert_eq!(bench.fake.containers(), [LOREFORGE]);
    let status = bench.state_of("assistant").await;
    assert_eq!(
        (&status["state"], &status["models"]["present"]),
        (&json!("not_installed"), &json!(true))
    );
    // Without a size, nothing is missing: the models are there.
    let preflight = bench
        .manager
        .preflight("assistant", None)
        .await
        .expect("a preflight");
    assert_eq!(preflight.needed_bytes, DISK_MARGIN + 4 * GIB);
}

#[tokio::test]
async fn a_newer_model_server_comes_with_any_of_its_modules() {
    let bench = with_model_server();
    bench.install_with_model("books").await;
    bench.install_with_model("assistant").await;
    bench.release(
        "1.1.0",
        &json!([books("1.0.0", "aa"), assistant(), ollama("0.41.0", "dd")]),
    );
    for key in ["books", "assistant"] {
        assert_eq!(
            bench.state_of(key).await["listed"]["updateAvailable"],
            true,
            "{key}"
        );
    }
    // One that doesn't start brings the old one back, on the networks it was on.
    bench.fake.fates(&[Fate::Unhealthy]);
    bench
        .manager
        .update("assistant", None, None)
        .await
        .expect("started");
    let job = bench.end_of("assistant").await;
    assert_eq!(code(&job), ("start", "update_rolled_back"));
    let server = bench.fake.container(OLLAMA);
    assert_eq!(server.image, ollama_image("cc"));
    assert!(server.networks.contains_key(BOOKS));
    assert_eq!(bench.state_of("books").await["state"], "installed");

    bench
        .manager
        .update("assistant", None, None)
        .await
        .expect("started");
    let job = bench.end_of("assistant").await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    let server = bench.fake.container(OLLAMA);
    assert_eq!(server.image, ollama_image("dd"));
    assert_eq!(server.networks.get(BOOKS), Some(&Some("mod-ollama".to_owned())));
    for key in ["books", "assistant"] {
        let status = bench.state_of(key).await;
        assert_eq!(status["listed"]["updateAvailable"], false, "{key}");
        assert_eq!(status["state"], "installed", "{key}");
    }
    assert_eq!(
        bench.state_of("assistant").await["listed"]["installedVersion"],
        "0.41.0"
    );
    bench
        .fake
        .change(|world| assert!(!world.images.contains(&ollama_image("cc"))));
}

#[tokio::test]
async fn a_failed_install_takes_its_model_server_along() {
    let bench = with_model_server();
    // The model server starts, the module doesn't.
    bench.fake.fates(&[Fate::Healthy, Fate::Crashing]);
    let job = bench.install_with_model("books").await;
    assert_eq!(code(&job), ("start", "start_failed"));
    assert_eq!(bench.fake.containers(), [LOREFORGE]);
    // What was downloaded stays for the next try.
    bench.fake.change(|world| {
        assert!(world.volumes.contains_key(&format!("{OLLAMA}_models")));
    });
    assert_eq!(bench.state_of("books").await["state"], "not_installed");

    // One that another module uses stays.
    bench.install_with_model("assistant").await;
    bench.fake.fates(&[Fate::Crashing]);
    bench.install_with_model("books").await;
    assert_eq!(bench.fake.containers(), [LOREFORGE, OLLAMA]);
    assert_eq!(bench.state_of("assistant").await["state"], "installed");

    bench.fake.change(|world| world.fail.insert("mod_pull_model"));
    let job = bench.install_with_model("books").await;
    assert_eq!(code(&job), ("language_model", "language_model_failed"));
}

#[tokio::test]
async fn a_module_fails_with_its_model_server() {
    let bench = with_model_server();
    bench.install_with_model("assistant").await;
    for health in ["starting", "unhealthy"] {
        bench.fake.change(|world| {
            world.containers.get_mut(OLLAMA).expect("there").health = health.into();
        });
        let expected = if health == "starting" {
            "starting"
        } else {
            "failed"
        };
        assert_eq!(bench.state_of("assistant").await["state"], expected);
    }
    bench.fake.change(|world| world.containers.remove(OLLAMA));
    let status = bench.state_of("assistant").await;
    assert_eq!(status["state"], "failed");
    assert_eq!(status["components"][0]["present"], false);
    // Installing again repairs it.
    let job = bench.install_with_model("assistant").await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    assert_eq!(bench.state_of("assistant").await["state"], "installed");
}

#[tokio::test]
async fn a_gpu_that_came_later_reaches_the_model_server() {
    let bench = with_model_server();
    bench.install_with_model("assistant").await;
    assert_eq!(bench.state_of("assistant").await["components"][0]["gpu"], false);
    bench.fake.change(|world| world.gpu = true);
    bench.install_with_model("assistant").await;
    assert_eq!(bench.state_of("assistant").await["components"][0]["gpu"], true);
}

#[tokio::test]
async fn only_a_module_with_a_model_server_takes_a_language_model() {
    let bench = Bench::new();
    bench.release("1.0.0", &json!([speech("1.0.0", "aa")]));
    let model = ModelRequest::new(MODEL, None).expect("a model");
    assert!(matches!(
        bench.manager.install("speech", Some(&token()), Some(model)).await,
        Err(Error::ModelNotAllowed)
    ));
    assert!(matches!(
        bench.manager.preflight("speech", Some(1)).await,
        Err(Error::ModelNotAllowed)
    ));
    let bench = with_model_server();
    assert!(matches!(
        bench.manager.preflight("books", Some(MAX_MODEL_BYTES + 1)).await,
        Err(Error::InvalidModel)
    ));
    // Loreforge names none when it knows the model is there.
    bench
        .manager
        .install("assistant", None, None)
        .await
        .expect("started");
    let job = bench.end_of("assistant").await;
    assert_eq!(
        steps(&job)[4],
        ("language_model", StepState::Skipped, Some("not_needed"))
    );
    assert!(bench.fake.change(|world| world.pulled.is_empty()));
}

/// What the manager of release 0.2.0 installed with Compose, next to a model server of the
/// owner's own in the same project.
#[tokio::test]
async fn the_containers_of_the_old_way_go_and_everything_else_stays() {
    let bench = with_model_server();
    let compose = |folder: &str, service: &str| FakeContainer {
        image: "old".into(),
        state: "running".into(),
        labels: BTreeMap::from([
            ("com.docker.compose.project".to_owned(), "wiki".to_owned()),
            (
                "com.docker.compose.project.working_dir".to_owned(),
                folder.to_owned(),
            ),
            ("com.docker.compose.service".to_owned(), service.to_owned()),
        ]),
        networks: BTreeMap::from([("wiki_ollama-gateway".to_owned(), None)]),
        ..FakeContainer::default()
    };
    bench.fake.change(|world| {
        for (name, folder) in [
            ("wiki-rag-1", rules::OLD_COMPOSE_DIR),
            ("wiki-rag-ollama-1", rules::OLD_COMPOSE_DIR),
            ("wiki-assistant-1", rules::OLD_COMPOSE_DIR),
            ("wiki-hand-made-1", "/home/owner/loreforge"),
        ] {
            world.containers.insert(name.to_owned(), compose(folder, name));
        }
        for volume in ["wiki_rag-pdfs", "wiki_rag-ollama"] {
            world.volumes.insert(volume.to_owned(), BTreeMap::new());
        }
        world
            .networks
            .insert("wiki_ollama-gateway".into(), BTreeMap::new());
    });
    bench.manager.tidy().await.expect("settled");
    assert_eq!(bench.fake.containers(), ["wiki-hand-made-1", LOREFORGE]);
    bench.fake.change(|world| {
        assert!(world.volumes.contains_key("wiki_rag-pdfs") && world.volumes.contains_key("wiki_rag-ollama"));
        // The owner's own is still on it.
        assert!(world.networks.contains_key("wiki_ollama-gateway"));
        world.containers.remove("wiki-hand-made-1");
        world
            .containers
            .insert("wiki-rag-1".into(), compose(rules::OLD_COMPOSE_DIR, "rag"));
    });
    bench.manager.tidy().await.expect("settled");
    assert_eq!(bench.fake.containers(), [LOREFORGE]);
    bench.fake.change(|world| assert!(world.networks.is_empty()));
}

/// A manager that was stopped in the middle of an uninstall left a model server nothing needs.
#[tokio::test]
async fn a_model_server_without_a_module_goes_at_the_next_start() {
    let bench = with_model_server();
    bench.install_with_model("assistant").await;
    bench.fake.change(|world| world.volumes.remove(MARKER));
    bench.manager.tidy().await.expect("settled");
    assert_eq!(bench.fake.containers(), [LOREFORGE]);
    bench.fake.change(|world| {
        assert!(world.networks.is_empty());
        assert!(world.volumes.contains_key(&format!("{OLLAMA}_models")));
    });
}

/// Compose may replace nothing of the model server's, but a restart of Docker or an older manager
/// may have left it off a network: a look puts it back.
#[tokio::test]
async fn the_model_server_is_joined_again() {
    let bench = with_model_server();
    bench.install_with_model("books").await;
    bench.fake.change(|world| {
        world
            .containers
            .get_mut(OLLAMA)
            .expect("there")
            .networks
            .remove(BOOKS);
    });
    bench.state_of("books").await;
    assert_eq!(
        bench.fake.container(OLLAMA).networks.get(BOOKS),
        Some(&Some("mod-ollama".to_owned()))
    );
}

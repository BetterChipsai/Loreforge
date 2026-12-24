//! Listed modules against a fake Docker that keeps containers, networks, volumes and images as the
//! daemon would. `tests/docker.rs` does the same on a real one.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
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
use crate::docker::{Context, Invocation, LineSink, Output, Project, RunError, Runner};
use crate::listed::Patience;
use crate::manager::{Error, Gpu, Job, JobState, Manager, Problem, Settings, StepState};
use crate::manifest::{DISK_MARGIN, MANIFEST};
use crate::rules;
use crate::signer::Signer;
use crate::store::Store;

const GIB: u64 = 1024 * 1024 * 1024;
const NAME: &str = "wiki-mod-speech";
const LOREFORGE: &str = "wiki-loreforge-1";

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
    networks: BTreeSet<String>,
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
            // The built-in modules aren't installed.
            "ps" | "volumes" => ran(true, String::new()),
            "image_exists" => ran(false, String::new()),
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
                        .map(|network| (network, json!({ "Aliases": null })))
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
            "mod_create_volume" => {
                world.volumes.entry(last).or_insert_with(|| labels(argv));
                ran(true, String::new())
            }
            "mod_download" => {
                on_line("large-v3: 40%");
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
                        networks: BTreeSet::from([network]),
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
                    world.networks.contains_key(&network) && container.networks.insert(network)
                } else {
                    container.networks.remove(&network)
                };
                ran(changed, String::new())
            }
            "mod_start" | "mod_stop" => match world.containers.get_mut(&last) {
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
            "mod_remove_container" => ran(world.containers.remove(&last).is_some(), String::new()),
            "mod_remove_network" => {
                let used = world.containers.values().any(|c| c.networks.contains(&last));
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
            ctx: Context {
                compose_dir: PathBuf::from("/opt/loreforge/compose"),
                vars: Vec::new(),
            },
            tokens: Vec::new(),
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
            manager: Manager::new(fake.clone(), &MANIFEST, settings),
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
        self.manager.install_listed("speech", Some(&token())).await
    }

    async fn update(&self) -> Result<Job, Error> {
        self.manager.update_listed("speech", Some(&token())).await
    }

    async fn uninstall(&self, library: bool, models: bool) -> Job {
        self.manager
            .uninstall_listed("speech", library, models)
            .await
            .expect("started");
        self.done().await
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
                            | "ps"
                            | "volumes"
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

    let preflight = bench.manager.preflight("speech").await.expect("a preflight");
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
    assert!(bench.fake.container(LOREFORGE).networks.contains(NAME));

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
    let preflight = bench.manager.preflight("speech").await.expect("a preflight");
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
        .install_listed("plain", Some(&token()))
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
    assert_eq!(bench.manager.statuses().await.expect("all").len(), 2);
    assert!(matches!(
        bench.manager.status("speec").await,
        Err(Error::UnknownModule)
    ));
    assert!(matches!(
        bench.manager.uninstall_listed("speech", true, true).await,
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
    assert!(bench.fake.container(LOREFORGE).networks.contains(NAME));
    replace();
    bench.manager.tidy().await.expect("settled");
    assert!(bench.fake.container(LOREFORGE).networks.contains(NAME));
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
    let mut needs = base("needs-ollama");
    needs["needs"] = json!(["ollama"]);
    let ollama = json!({
        "format": 1, "key": "ollama", "kind": "modelServer", "version": "0.40.22",
        "images": [{
            "target": "x86_64-linux-gnu",
            "image": format!("docker.io/ollama/ollama@sha256:{}", "cc".repeat(32)),
            "downloadSize": 1, "diskSize": 1,
        }],
        "volumes": [{ "name": "models", "path": "/root/.ollama", "holds": "models" }],
        "gpu": true,
    });
    let newer = json!({ "format": 2, "key": "from-the-future", "wings": 2 });
    bench.release("1.0.0", &json!([arm, needs, ollama, newer]));
    for (key, problem) in [
        ("arm-only", Problem::NoImage),
        ("needs-ollama", Problem::ManagerTooOld),
        ("ollama", Problem::ManagerTooOld),
        ("from-the-future", Problem::ManagerTooOld),
    ] {
        let refused = bench.manager.install_listed(key, Some(&token())).await;
        assert!(
            matches!(refused, Err(Error::Unavailable(found)) if found == problem),
            "{key}: {refused:?}"
        );
        let status = bench.manager.status(key).await.expect("a status");
        assert_eq!(status.listed.expect("listed").problem, Some(problem));
        let preflight = bench.manager.preflight(key).await.expect("a preflight");
        assert_eq!(preflight.problem, Some(problem));
    }
    assert!(bench.fake.changes().is_empty());
}

#[tokio::test]
async fn a_release_never_changes_a_built_in_module() {
    let bench = Bench::new();
    let mut entry = speech("9.0.0", "aa");
    entry["key"] = json!("sourcebooks");
    bench.release("1.0.0", &json!([entry]));
    let status = bench.manager.status("sourcebooks").await.expect("a status");
    assert!(status.listed.is_none());
    assert_eq!(bench.manager.statuses().await.expect("all").len(), 2);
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
        bench.manager.install_listed("speech", None).await,
        Err(Error::TokenRequired)
    ));
    assert!(matches!(
        bench.manager.install_listed("speech", Some("short")).await,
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
        let preflight = bench.manager.preflight("speech").await.expect("a preflight");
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
        .try_module(&entry.to_string(), "speech:try1")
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
    let (status, reply) = post("speech/update", with_token.clone()).await;
    assert_eq!(
        (status, code(&reply)),
        (StatusCode::CONFLICT, "up_to_date".into())
    );
    let (status, reply) = post("sourcebooks/update", with_token).await;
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
    assert_eq!(keys, ["sourcebooks", "assistant", "speech"]);
    assert!(all["modules"][0].get("listed").is_none());
    assert!(!all.to_string().contains(&token()));

    let (status, job) = post("speech/uninstall", json!({ "deleteLibrary": true })).await;
    assert_eq!(
        (status, job["action"].as_str()),
        (StatusCode::ACCEPTED, Some("uninstall"))
    );
    bench.done().await;
    assert_eq!(bench.fake.change(|world| world.volumes.len()), 1);
}

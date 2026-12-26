//! The manager against a fake Docker: a small model of the compose project that answers each
//! command as Docker would.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use loreforge_release::keys::TrustRoots;
use loreforge_release::manifest::Target;
use serde_json::Value;
use tokio::sync::Notify;
use tower::ServiceExt;

use crate::api;
use crate::auth::Token;
use crate::docker::{Context, Invocation, LineSink, Output, RunError, Runner, Secret};
use crate::listed::Patience;
use crate::manager::{
    Error, Gpu, JobState, MAX_MODEL_BYTES, Manager, ModelRequest, ModuleState, Settings, StepState,
};
use crate::manifest::{MANIFEST, Manifest, OLLAMA_IMAGE};
use crate::store::Store;

const GIB: u64 = 1024 * 1024 * 1024;
const RAG_IMAGE: &str = "loreforge-rag:local";

fn module_token() -> String {
    "t0ken".repeat(8)
}

#[derive(Default)]
struct World {
    /// service → (state, health)
    containers: BTreeMap<String, (String, String)>,
    volumes: BTreeSet<String>,
    images: BTreeSet<String>,
    gpu: bool,
    /// The image the model server's container was created from, when not the manifest's.
    ollama_image: Option<String>,
    /// The model server isn't on the gateway network.
    off_gateway: bool,
    /// The model server's container asked for a GPU.
    ollama_gpu: bool,
    fail: Option<&'static str>,
    calls: Vec<Invocation>,
}

/// A command kind held back until notified.
type Hold = (&'static str, Arc<Notify>);

#[derive(Clone, Default)]
struct FakeDocker {
    world: Arc<Mutex<World>>,
    hold: Arc<Mutex<Option<Hold>>>,
}

fn after<'a>(argv: &'a [String], marker: &str) -> &'a [String] {
    let at = argv
        .iter()
        .rposition(|a| a == marker)
        .map_or(argv.len(), |i| i + 1);
    &argv[at..]
}

impl Runner for FakeDocker {
    async fn run(&self, inv: &Invocation, on_line: LineSink<'_>) -> Result<Output, RunError> {
        let hold = self.hold.lock().expect("not poisoned").clone();
        if let Some((kind, notify)) = hold
            && kind == inv.kind
        {
            notify.notified().await;
        }
        let ok = |stdout: String| {
            Ok(Output {
                code: Some(0),
                stdout,
                tail: Vec::new(),
            })
        };
        let mut world = self.world.lock().expect("not poisoned");
        world.calls.push(inv.clone());
        if world.fail == Some(inv.kind) {
            let token = inv
                .env
                .iter()
                .find(|(k, _)| k == "RAG_TOKEN")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            return Ok(Output {
                code: Some(1),
                stdout: String::new(),
                tail: vec!["boom".into(), format!("env RAG_TOKEN={token}")],
            });
        }
        let last = inv.argv.last().cloned().unwrap_or_default();
        let host_dir = |var: &str| inv.env.iter().any(|(k, _)| k == var);
        match inv.kind {
            "labels" => ok(r#"{"com.docker.compose.project":"wiki"}"#.into()),
            "info" => ok(if world.gpu {
                r#"{"ServerVersion":"29.0.0","Runtimes":{"runc":{},"nvidia":{}}}"#.into()
            } else {
                r#"{"ServerVersion":"29.0.0","Runtimes":{"runc":{}}}"#.into()
            }),
            "ps" => ok(world
                .containers
                .iter()
                .map(|(service, (state, health))| {
                    format!(
                        r#"{{"Service":"{service}","Name":"wiki-{service}-1","State":"{state}","Health":"{health}"}}"#
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")),
            "inspect" => {
                let service = last
                    .strip_prefix("wiki-")
                    .and_then(|name| name.strip_suffix("-1"))
                    .unwrap_or_default();
                if !world.containers.contains_key(service) {
                    return Ok(Output {
                        code: Some(1),
                        tail: vec![format!("Error: No such container: {last}")],
                        ..Output::default()
                    });
                }
                let image = world.ollama_image.clone().unwrap_or_else(|| OLLAMA_IMAGE.into());
                let gateway = if world.off_gateway {
                    String::new()
                } else {
                    r#","wiki_ollama-gateway":{"Aliases":["rag-ollama","ollama"]}"#.into()
                };
                ok(format!(
                    r#"{{"image":"{image}","gpu":{},"networks":{{"wiki_rag-internal":{{"Aliases":["{service}"]}}{gateway}}}}}"#,
                    world.ollama_gpu
                ))
            }
            "volumes" => ok(world.volumes.iter().cloned().collect::<Vec<_>>().join("\n")),
            "image_exists" => Ok(Output {
                code: Some(if world.images.contains(&last) { 0 } else { 1 }),
                ..Output::default()
            }),
            "build" => {
                on_line("#7 [runtime 3/9] RUN uv sync 40%");
                world.images.insert(RAG_IMAGE.into());
                ok(String::new())
            }
            "pull" => {
                world.images.insert(OLLAMA_IMAGE.into());
                ok(String::new())
            }
            "create" => {
                for service in after(&inv.argv, "never") {
                    world
                        .containers
                        .entry(service.clone())
                        .or_insert_with(|| ("created".into(), String::new()));
                    let volumes: &[&str] = match service.as_str() {
                        "rag" => &["rag-pdfs", "rag-state", "rag-models"],
                        "rag-ollama" => &["rag-ollama"],
                        _ => &[],
                    };
                    for volume in volumes {
                        let var = match *volume {
                            "rag-pdfs" => "RAG_PDF_DIR",
                            "rag-models" => "RAG_MODELS_DIR",
                            _ => "",
                        };
                        if !host_dir(var) {
                            world.volumes.insert(format!("wiki_{volume}"));
                        }
                    }
                }
                ok(String::new())
            }
            "fetch_models" => {
                on_line("Fetching 30 files:  50%|█████     | 15/30");
                ok(String::new())
            }
            "pull_model" => {
                on_line("pulling 6e4c38e1172f...  75% ▕██████  ▏ 6.7 GB/9.0 GB");
                ok(String::new())
            }
            "up" => {
                for service in after(&inv.argv, "600") {
                    let health = if service == "rag" || service == "assistant" {
                        "healthy"
                    } else {
                        ""
                    };
                    world
                        .containers
                        .insert(service.clone(), ("running".into(), health.into()));
                }
                ok(String::new())
            }
            "remove" => {
                for service in after(&inv.argv, "--force") {
                    world.containers.remove(service);
                }
                ok(String::new())
            }
            // No listed module is here: `listed_tests.rs` has a fake that knows them.
            "mod_containers" | "mod_volumes" => ok(String::new()),
            "remove_helper" => ok(String::new()),
            "remove_volume" => {
                world.volumes.remove(&last);
                ok(String::new())
            }
            "remove_image" => {
                world.images.remove(&last);
                ok(String::new())
            }
            other => panic!("the manager ran an unexpected command: {other}"),
        }
    }
}

impl FakeDocker {
    fn installed() -> Self {
        let fake = Self::default();
        {
            let mut world = fake.world.lock().expect("not poisoned");
            world
                .containers
                .insert("rag".into(), ("running".into(), "healthy".into()));
            world
                .containers
                .insert("rag-ollama".into(), ("running".into(), String::new()));
            for volume in ["rag-pdfs", "rag-state", "rag-models", "rag-ollama"] {
                world.volumes.insert(format!("wiki_{volume}"));
            }
            world.images.insert(RAG_IMAGE.into());
            world.images.insert(OLLAMA_IMAGE.into());
        }
        fake
    }

    fn with(self, change: impl FnOnce(&mut World)) -> Self {
        change(&mut self.world.lock().expect("not poisoned"));
        self
    }

    /// The commands that change something, in order.
    fn changes(&self) -> Vec<&'static str> {
        self.calls()
            .iter()
            .map(|inv| inv.kind)
            .filter(|kind| {
                !matches!(
                    *kind,
                    "labels"
                        | "info"
                        | "ps"
                        | "volumes"
                        | "image_exists"
                        | "inspect"
                        | "mod_containers"
                        | "mod_volumes"
                )
            })
            .collect()
    }

    fn calls(&self) -> Vec<Invocation> {
        self.world.lock().expect("not poisoned").calls.clone()
    }

    fn call(&self, kind: &str) -> Invocation {
        self.calls()
            .into_iter()
            .find(|inv| inv.kind == kind)
            .unwrap_or_else(|| panic!("no {kind} command"))
    }

    fn volumes(&self) -> Vec<String> {
        self.world
            .lock()
            .expect("not poisoned")
            .volumes
            .iter()
            .cloned()
            .collect()
    }

    fn images(&self) -> Vec<String> {
        self.world
            .lock()
            .expect("not poisoned")
            .images
            .iter()
            .cloned()
            .collect()
    }

    /// Holds every `kind` command until the returned handle is notified.
    fn hold(&self, kind: &'static str) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        *self.hold.lock().expect("not poisoned") = Some((kind, Arc::clone(&notify)));
        notify
    }
}

fn settings(free: Option<u64>) -> Settings {
    Settings {
        project: None,
        hostname: Some("4f2a9c1d7e3b".into()),
        gpu: Gpu::Auto,
        ctx: Context {
            compose_dir: PathBuf::from("/opt/loreforge/compose"),
            vars: Vec::new(),
        },
        tokens: Vec::new(),
        free_space: Box::new(move || free),
        store: no_releases(),
        folders: Vec::new(),
        target: Some(Target::X86_64LinuxGnu),
        patience: Patience::default(),
    }
}

/// A store in a place that isn't there: nothing was accepted, and nothing can be.
fn no_releases() -> Store {
    Store::new(PathBuf::from("/dev/null/modman"), TrustRoots::new([], []))
}

fn manage(fake: &FakeDocker) -> Arc<Manager<FakeDocker>> {
    manager_with(fake, &MANIFEST, settings(Some(100 * GIB)))
}

fn manager_with(
    fake: &FakeDocker,
    manifest: &'static Manifest,
    settings: Settings,
) -> Arc<Manager<FakeDocker>> {
    Manager::new(fake.clone(), manifest, settings)
}

/// Waits for the running job to end.
async fn finished(manager: &Manager<FakeDocker>) -> crate::manager::Job {
    for _ in 0..400 {
        if let Some(job) = manager.job()
            && job.state != JobState::Running
        {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the job didn't end: {:?}", manager.job());
}

fn step_states(job: &crate::manager::Job) -> Vec<(&'static str, StepState, Option<&'static str>)> {
    job.steps.iter().map(|s| (s.name, s.state, s.note)).collect()
}

#[tokio::test]
async fn a_running_install_is_adopted_as_it_is() {
    let fake = FakeDocker::installed();
    let manager = manage(&fake);
    let status = manager.status("sourcebooks").await.expect("status");
    assert_eq!(status.state, ModuleState::Installed);
    assert!(status.library.present && !status.library.host_folder);
    assert!(status.models.present);
    assert_eq!(status.containers.len(), 2);
    assert!(status.job.is_none());
    manager.statuses().await.expect("status");
    // The project was found once, from this container's labels, and nothing was changed.
    assert_eq!(fake.calls().iter().filter(|c| c.kind == "labels").count(), 1);
    assert_eq!(
        fake.call("labels").argv.last().map(String::as_str),
        Some("4f2a9c1d7e3b")
    );
    assert!(fake.changes().is_empty());
    assert!(fake.call("ps").argv.contains(&"wiki".to_owned()));
}

#[tokio::test]
async fn module_states_follow_the_containers() {
    let state = |containers: &[(&str, &str, &str)]| {
        let fake = FakeDocker::default().with(|w| {
            for (service, state, health) in containers {
                w.containers
                    .insert((*service).into(), ((*state).into(), (*health).into()));
            }
        });
        async move { manage(&fake).status("sourcebooks").await.expect("status").state }
    };
    assert_eq!(state(&[]).await, ModuleState::NotInstalled);
    // A language model server alone isn't Sourcebooks.
    assert_eq!(
        state(&[("rag-ollama", "running", "")]).await,
        ModuleState::NotInstalled
    );
    assert_eq!(
        state(&[("rag", "running", "starting"), ("rag-ollama", "running", "")]).await,
        ModuleState::Starting
    );
    assert_eq!(
        state(&[("rag", "running", "unhealthy"), ("rag-ollama", "running", "")]).await,
        ModuleState::Failed
    );
    assert_eq!(
        state(&[("rag", "exited", ""), ("rag-ollama", "running", "")]).await,
        ModuleState::Failed
    );
    assert_eq!(state(&[("rag", "running", "healthy")]).await, ModuleState::Failed);
    assert_eq!(
        state(&[("rag", "running", "healthy"), ("rag-ollama", "running", "")]).await,
        ModuleState::Installed
    );
}

#[tokio::test]
async fn install_from_nothing() {
    let fake = FakeDocker::default();
    let manager = manage(&fake);
    let job = manager
        .install("sourcebooks", Some(&module_token()))
        .expect("started");
    assert_eq!(job.state, JobState::Running);
    let job = finished(&manager).await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    assert!(job.steps.iter().all(|s| s.state == StepState::Done), "{job:?}");
    assert!(job.error.is_none() && job.finished_at.is_some());
    assert_eq!(
        fake.changes(),
        [
            "remove_helper",
            "remove_helper",
            "build",
            "pull",
            "create",
            "fetch_models",
            "pull_model",
            "up"
        ]
    );
    let status = manager.status("sourcebooks").await.expect("status");
    assert_eq!(status.state, ModuleState::Installed);
    assert_eq!(status.job.map(|j| j.id), Some(job.id));
    // The token reaches containers through the environment of create and up, and nowhere else.
    for inv in fake.calls() {
        assert!(!inv.argv.join(" ").contains(&module_token()), "{}", inv.kind);
        let has_token = inv
            .env
            .iter()
            .any(|(k, v)| k == "RAG_TOKEN" && *v == module_token());
        assert_eq!(has_token, matches!(inv.kind, "create" | "up"), "{}", inv.kind);
    }
    // Without a GPU, no GPU override.
    assert!(!fake.call("up").argv.join(" ").contains("compose.gpu.yml"));
}

#[tokio::test]
async fn progress_is_reported_per_step() {
    let fake = FakeDocker::default();
    let manager = manage(&fake);
    let release = fake.hold("create");
    manager
        .install("sourcebooks", Some(&module_token()))
        .expect("started");
    tokio::time::sleep(Duration::from_millis(50)).await;
    let job = manager.job().expect("a job");
    let build = job
        .steps
        .iter()
        .find(|s| s.name == "build")
        .expect("a build step");
    assert_eq!(build.state, StepState::Done);
    assert_eq!(build.percent, None);
    let create = job
        .steps
        .iter()
        .find(|s| s.name == "create")
        .expect("a create step");
    assert_eq!(create.state, StepState::Running);
    assert_eq!(
        manager.status("sourcebooks").await.expect("status").state,
        ModuleState::Installing
    );
    release.notify_one();
    let release = fake.hold("up");
    tokio::time::sleep(Duration::from_millis(50)).await;
    let percents: Vec<_> = manager
        .job()
        .expect("a job")
        .steps
        .iter()
        .map(|s| (s.name, s.percent))
        .collect();
    assert!(percents.contains(&("models", None)), "{percents:?}");
    release.notify_one();
    assert_eq!(finished(&manager).await.state, JobState::Succeeded);
}

#[tokio::test]
async fn a_gpu_brings_the_gpu_override() {
    for (setting, gpu_seen, expected) in [
        (Gpu::Auto, true, true),
        (Gpu::Auto, false, false),
        (Gpu::Off, true, false),
        (Gpu::On, false, true),
    ] {
        let fake = FakeDocker::default().with(|w| w.gpu = gpu_seen);
        let manager = manager_with(
            &fake,
            &MANIFEST,
            Settings {
                gpu: setting,
                ..settings(Some(100 * GIB))
            },
        );
        assert_eq!(
            manager.preflight("sourcebooks").await.expect("preflight").gpu,
            expected
        );
        manager
            .install("sourcebooks", Some(&module_token()))
            .expect("started");
        assert_eq!(finished(&manager).await.state, JobState::Succeeded);
        for kind in ["create", "up"] {
            let argv = fake.call(kind).argv.join(" ");
            assert_eq!(
                argv.contains("modules/dnd-rag/compose.gpu.yml"),
                expected,
                "{setting:?} {kind}"
            );
        }
    }
}

#[tokio::test]
async fn tokens_are_checked_and_the_managers_own_is_the_fallback() {
    let fake = FakeDocker::default();
    let manager = manage(&fake);
    assert!(matches!(
        manager.install("sourcebooks", None),
        Err(Error::TokenRequired)
    ));
    assert!(matches!(
        manager.install("sourcebooks", Some("short")),
        Err(Error::InvalidToken)
    ));
    assert!(matches!(
        manager.install("nope", Some(&module_token())),
        Err(Error::UnknownModule)
    ));
    assert!(manager.job().is_none());

    let own = "own".repeat(11);
    let manager = manager_with(
        &fake,
        &MANIFEST,
        Settings {
            tokens: vec![("RAG_TOKEN", Secret::new(&own).expect("valid"))],
            ..settings(Some(100 * GIB))
        },
    );
    manager.install("sourcebooks", None).expect("started");
    assert_eq!(finished(&manager).await.state, JobState::Succeeded);
    assert!(fake.call("up").env.contains(&("RAG_TOKEN".into(), own)));
}

#[tokio::test]
async fn one_job_at_a_time() {
    let fake = FakeDocker::default();
    let manager = manage(&fake);
    let release = fake.hold("build");
    manager
        .install("sourcebooks", Some(&module_token()))
        .expect("started");
    assert!(matches!(
        manager.install("sourcebooks", Some(&module_token())),
        Err(Error::Busy)
    ));
    assert!(matches!(
        manager.uninstall("sourcebooks", false, false),
        Err(Error::Busy)
    ));
    release.notify_one();
    assert_eq!(finished(&manager).await.state, JobState::Succeeded);
    let job = manager
        .uninstall("sourcebooks", false, false)
        .expect("the next job may start");
    assert_eq!(finished(&manager).await.id, job.id);
}

#[tokio::test]
async fn a_failed_step_says_where_and_never_shows_the_token() {
    let fake = FakeDocker::default().with(|w| w.fail = Some("up"));
    let manager = manage(&fake);
    manager
        .install("sourcebooks", Some(&module_token()))
        .expect("started");
    let job = finished(&manager).await;
    assert_eq!(job.state, JobState::Failed);
    let error = job.error.expect("an error");
    assert_eq!((error.code, error.step), ("start_failed", "start"));
    assert_eq!(error.detail, ["boom", "env RAG_TOKEN=[token]"]);
    let start = job
        .steps
        .iter()
        .find(|s| s.name == "start")
        .expect("a start step");
    assert_eq!(start.state, StepState::Failed);
    // The temporary containers are cleaned up again after a failure.
    assert_eq!(fake.changes().last(), Some(&"remove_helper"));
    let status = manager.status("sourcebooks").await.expect("status");
    assert_eq!(status.state, ModuleState::Failed);
    // A retry continues from where Docker is.
    fake.world.lock().expect("not poisoned").fail = None;
    manager
        .install("sourcebooks", Some(&module_token()))
        .expect("started");
    assert_eq!(finished(&manager).await.state, JobState::Succeeded);

    for (kind, step, code) in [
        ("build", "build", "build_failed"),
        ("pull", "pull", "pull_failed"),
        ("create", "create", "start_failed"),
        ("fetch_models", "models", "models_failed"),
        ("pull_model", "language_model", "language_model_failed"),
        ("info", "check", "docker_unavailable"),
    ] {
        let fake = FakeDocker::default().with(|w| w.fail = Some(kind));
        let manager = manage(&fake);
        manager
            .install("sourcebooks", Some(&module_token()))
            .expect("started");
        let error = finished(&manager).await.error.expect("an error");
        assert_eq!((error.step, error.code), (step, code), "{kind}");
    }
}

#[tokio::test]
async fn not_enough_space_stops_before_anything_changes() {
    let fake = FakeDocker::default();
    let manager = manager_with(&fake, &MANIFEST, settings(Some(20 * GIB)));
    let preflight = manager.preflight("sourcebooks").await.expect("preflight");
    assert_eq!(preflight.needed_bytes, (16 + 6 + 4 + 22 + 2) * GIB);
    assert!(!preflight.enough_space);
    assert!(!preflight.existing.containers && !preflight.existing.image);
    manager
        .install("sourcebooks", Some(&module_token()))
        .expect("started");
    let job = finished(&manager).await;
    let error = job.error.expect("an error");
    assert_eq!((error.step, error.code), ("check", "insufficient_disk"));
    assert_eq!(error.detail, ["needs about 50 GiB, 20 GiB free"]);
    assert!(fake.changes().is_empty());

    // What is there already counts: an adopted install needs only the margin.
    let fake = FakeDocker::installed();
    let manager = manager_with(&fake, &MANIFEST, settings(Some(20 * GIB)));
    let preflight = manager.preflight("sourcebooks").await.expect("preflight");
    assert_eq!(preflight.needed_bytes, 2 * GIB);
    assert!(preflight.enough_space);
    assert!(preflight.existing.containers && preflight.existing.library && preflight.existing.models);
    // Unknown free space doesn't block.
    let manager = manager_with(&FakeDocker::default(), &MANIFEST, settings(None));
    assert!(
        manager
            .preflight("sourcebooks")
            .await
            .expect("preflight")
            .enough_space
    );
}

#[tokio::test]
async fn uninstall_keeps_the_library_and_models_unless_asked() {
    let fake = FakeDocker::installed();
    let manager = manage(&fake);
    manager.uninstall("sourcebooks", false, false).expect("started");
    let job = finished(&manager).await;
    assert_eq!(job.state, JobState::Succeeded);
    assert_eq!(
        step_states(&job),
        [
            ("stop", StepState::Done, None),
            ("library", StepState::Skipped, Some("kept")),
            ("models", StepState::Skipped, Some("kept")),
            ("images", StepState::Done, None),
        ]
    );
    assert_eq!(
        fake.call("remove").argv[fake.call("remove").argv.len() - 2..],
        ["rag", "rag-ollama"]
    );
    assert_eq!(fake.volumes().len(), 4);
    assert!(fake.images().is_empty());
    let status = manager.status("sourcebooks").await.expect("status");
    assert_eq!(status.state, ModuleState::NotInstalled);
    assert!(status.library.present && status.models.present);
}

#[tokio::test]
async fn uninstall_can_delete_the_library_and_the_models() {
    let fake = FakeDocker::installed();
    let manager = manage(&fake);
    manager.uninstall("sourcebooks", true, false).expect("started");
    assert_eq!(finished(&manager).await.state, JobState::Succeeded);
    assert_eq!(fake.volumes(), ["wiki_rag-models", "wiki_rag-ollama"]);

    let fake = FakeDocker::installed();
    let manager = manage(&fake);
    manager.uninstall("sourcebooks", true, true).expect("started");
    assert_eq!(finished(&manager).await.state, JobState::Succeeded);
    assert!(fake.volumes().is_empty());
    let status = manager.status("sourcebooks").await.expect("status");
    assert!(!status.library.present && !status.models.present);
}

#[tokio::test]
async fn host_folders_are_never_deleted() {
    let fake = FakeDocker::installed().with(|w| {
        w.volumes.remove("wiki_rag-pdfs");
    });
    let manager = manager_with(
        &fake,
        &MANIFEST,
        Settings {
            ctx: Context {
                compose_dir: PathBuf::from("/opt/loreforge/compose"),
                vars: vec![("RAG_PDF_DIR", "/srv/books".into())],
            },
            ..settings(Some(100 * GIB))
        },
    );
    let status = manager.status("sourcebooks").await.expect("status");
    assert!(status.library.present && status.library.host_folder);
    manager.uninstall("sourcebooks", true, true).expect("started");
    let job = finished(&manager).await;
    assert_eq!(job.steps[1].note, Some("host_folder_kept"));
    let removed: Vec<String> = fake
        .calls()
        .iter()
        .filter(|c| c.kind == "remove_volume")
        .filter_map(|c| c.argv.last().cloned())
        .collect();
    assert_eq!(removed, ["wiki_rag-state", "wiki_rag-models", "wiki_rag-ollama"]);
    // Compose sees the host folder too.
    assert!(
        fake.call("remove")
            .env
            .contains(&("RAG_PDF_DIR".into(), "/srv/books".into()))
    );
}

/// Sourcebooks and the Assistant are installed and share the model server.
fn both_installed() -> FakeDocker {
    FakeDocker::installed().with(|w| {
        w.containers
            .insert("assistant".into(), ("running".into(), "healthy".into()));
    })
}

#[tokio::test]
async fn a_shared_component_stays_while_another_module_uses_it() {
    let fake = both_installed();
    let manager = manage(&fake);
    manager.uninstall("sourcebooks", true, true).expect("started");
    let job = finished(&manager).await;
    assert_eq!(job.state, JobState::Succeeded);
    assert_eq!(job.steps[0].note, Some("shared"));
    assert_eq!(job.steps[2].note, Some("shared"));
    let remove = fake.call("remove").argv;
    assert_eq!(remove.last().map(String::as_str), Some("rag"));
    assert!(!remove.contains(&"rag-ollama".to_owned()));
    // The model server's volume and image stay, for the Assistant.
    assert_eq!(fake.volumes(), ["wiki_rag-ollama"]);
    assert_eq!(fake.images(), [OLLAMA_IMAGE]);
    assert_eq!(
        manager.status("assistant").await.expect("status").state,
        ModuleState::Installed
    );

    // The other way round: the Assistant goes, Sourcebooks keeps its model server.
    let fake = both_installed();
    let manager = manage(&fake);
    manager.uninstall("assistant", false, true).expect("started");
    let job = finished(&manager).await;
    assert_eq!(job.state, JobState::Succeeded);
    assert_eq!(
        step_states(&job),
        [
            ("stop", StepState::Done, Some("shared")),
            ("library", StepState::Skipped, Some("kept")),
            ("models", StepState::Done, Some("shared")),
            ("images", StepState::Done, None),
        ]
    );
    let remove = fake.call("remove").argv;
    assert_eq!(remove.last().map(String::as_str), Some("assistant"));
    assert_eq!(fake.volumes().len(), 4);
    assert!(fake.images().contains(&OLLAMA_IMAGE.to_owned()));
    assert_eq!(
        manager.status("sourcebooks").await.expect("status").state,
        ModuleState::Installed
    );
}

#[tokio::test]
async fn the_last_module_out_frees_the_model_server_and_its_image() {
    let fake = FakeDocker::installed().with(|w| {
        w.containers.remove("rag");
        w.containers
            .insert("assistant".into(), ("running".into(), "healthy".into()));
    });
    let manager = manage(&fake);
    manager.uninstall("assistant", false, false).expect("started");
    let job = finished(&manager).await;
    assert_eq!(job.state, JobState::Succeeded);
    let remove = fake.call("remove").argv;
    assert_eq!(remove[remove.len() - 2..], ["assistant", "rag-ollama"]);
    // Its image goes with it; Sourcebooks' own image isn't the Assistant's to remove.
    assert_eq!(fake.images(), [RAG_IMAGE]);
    // The models stay unless asked for.
    assert_eq!(job.steps[2].state, StepState::Skipped);
    assert_eq!(fake.volumes().len(), 4);
}

#[tokio::test]
async fn uninstall_assistant_delete_models_only_when_ollama_is_freed() {
    let alone = FakeDocker::installed().with(|w| {
        w.containers.remove("rag");
        w.containers
            .insert("assistant".into(), ("running".into(), "healthy".into()));
    });
    let manager = manage(&alone);
    manager.uninstall("assistant", false, true).expect("started");
    assert_eq!(finished(&manager).await.state, JobState::Succeeded);
    assert!(!alone.volumes().contains(&"wiki_rag-ollama".to_owned()));
    // The library and Sourcebooks' own volumes are not the Assistant's to delete.
    assert!(alone.volumes().contains(&"wiki_rag-pdfs".to_owned()));

    let shared = both_installed();
    let manager = manage(&shared);
    manager.uninstall("assistant", false, true).expect("started");
    assert_eq!(finished(&manager).await.state, JobState::Succeeded);
    assert!(shared.volumes().contains(&"wiki_rag-ollama".to_owned()));
}

/// A half-made install keeps the model server for the other module: the safe direction.
#[tokio::test]
async fn a_failed_half_install_still_counts_as_present() {
    let fake = FakeDocker::installed().with(|w| {
        w.containers
            .insert("assistant".into(), ("exited".into(), String::new()));
    });
    let manager = manage(&fake);
    assert_eq!(
        manager.status("assistant").await.expect("status").state,
        ModuleState::Failed
    );
    manager.uninstall("sourcebooks", true, true).expect("started");
    assert_eq!(finished(&manager).await.state, JobState::Succeeded);
    assert!(!fake.call("remove").argv.contains(&"rag-ollama".to_owned()));
    assert!(fake.volumes().contains(&"wiki_rag-ollama".to_owned()));
}

// --- the Assistant (ADR-155) ---------------------------------------------------------------------

#[tokio::test]
async fn assistant_install_from_nothing() {
    let fake = FakeDocker::default();
    let manager = manage(&fake);
    // No token: the Assistant has none, and a stray one is ignored.
    manager.install("assistant", None).expect("started");
    let job = finished(&manager).await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    assert_eq!(
        step_states(&job),
        [
            ("check", StepState::Done, None),
            ("build", StepState::Skipped, Some("not_needed")),
            ("pull", StepState::Done, None),
            ("create", StepState::Done, None),
            ("models", StepState::Skipped, Some("not_needed")),
            ("language_model", StepState::Done, None),
            ("start", StepState::Done, None),
        ]
    );
    assert_eq!(
        fake.changes(),
        [
            "remove_helper",
            "remove_helper",
            "pull",
            "create",
            "pull_model",
            "up"
        ]
    );
    let create = fake.call("create").argv;
    assert!(create.contains(&"--no-recreate".to_owned()));
    assert!(!create.contains(&"--no-deps".to_owned()));
    assert!(create.join(" ").contains("--profile assistant"));
    assert_eq!(create[create.len() - 2..], ["assistant", "rag-ollama"]);
    let pull = fake.call("pull_model").argv;
    assert_eq!(
        pull.last().map(String::as_str),
        Some(crate::manifest::ASSISTANT_MODEL)
    );
    for inv in fake.calls() {
        assert!(
            inv.env.iter().all(|(k, _)| k != "RAG_TOKEN"),
            "{} got a token",
            inv.kind
        );
    }
    let status = manager.status("assistant").await.expect("status");
    assert_eq!(status.state, ModuleState::Installed);
    assert!(!status.library.present && status.job.is_some());
    // Sourcebooks was not touched, and is not there.
    assert_eq!(
        manager.status("sourcebooks").await.expect("status").state,
        ModuleState::NotInstalled
    );
    let model_server = &status.components[0];
    assert!(model_server.present && model_server.running && !model_server.outdated);
    assert!(model_server.on_gateway && model_server.used_by.is_empty());

    // The same install with a token in the body is no different.
    let fake = FakeDocker::default();
    let manager = manage(&fake);
    manager
        .install("assistant", Some(&module_token()))
        .expect("started");
    assert_eq!(finished(&manager).await.state, JobState::Succeeded);
    assert!(
        fake.calls()
            .iter()
            .all(|i| i.env.iter().all(|(_, v)| *v != module_token()))
    );
}

/// The model the DM picked in Loreforge (ADR-161): the install pulls it instead of the default,
/// as an argument of the script, and its size counts toward the space even with the volume there.
#[tokio::test]
async fn assistant_install_pulls_the_model_loreforge_names() {
    let fake = FakeDocker::installed();
    let manager = manage(&fake);
    let gemma = ModelRequest::new("gemma4:12b-it-q4_K_M", Some(8 * GIB)).expect("a library name");
    manager
        .install_with("assistant", None, Some(gemma))
        .expect("started");
    let job = finished(&manager).await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    let pull = fake.call("pull_model").argv;
    assert_eq!(pull.last().map(String::as_str), Some("gemma4:12b-it-q4_K_M"));
    assert!(!pull[pull.len() - 2].contains("gemma"));
    // The volume is there, but the new model isn't: its size is counted.
    let preflight = manager
        .preflight_for("assistant", Some(8 * GIB))
        .await
        .expect("preflight");
    assert_eq!(preflight.needed_bytes, 10 * GIB);
    // Without a size the old rule holds: a volume that is there needs nothing more.
    assert_eq!(
        manager
            .preflight("assistant")
            .await
            .expect("preflight")
            .needed_bytes,
        2 * GIB
    );
}

#[tokio::test]
async fn sourcebooks_install_pulls_the_model_loreforge_names_too() {
    // Sourcebooks asks for the Assistant's model since ADR-161, so its install downloads that one.
    let fake = FakeDocker::default();
    let manager = manage(&fake);
    let qwen = ModelRequest::new("qwen4:35b-a3b-q4_K_M", Some(37 * GIB)).expect("a library name");
    assert!(manager.preflight_for("sourcebooks", Some(37 * GIB)).await.is_ok());
    manager
        .install_with("sourcebooks", Some(&module_token()), Some(qwen))
        .expect("started");
    let job = finished(&manager).await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    let pull = fake.call("pull_model").argv;
    assert_eq!(pull.last().map(String::as_str), Some("qwen4:35b-a3b-q4_K_M"));
}

#[tokio::test]
async fn a_model_name_or_size_out_of_bounds_is_refused() {
    assert!(matches!(
        ModelRequest::new("hf.co/someone/model:q4", None),
        Err(Error::InvalidModel)
    ));
    assert!(matches!(
        ModelRequest::new("gemma4:12b", Some(MAX_MODEL_BYTES + 1)),
        Err(Error::InvalidModel)
    ));
    let fake = FakeDocker::default();
    let manager = manage(&fake);
    assert!(matches!(
        manager
            .preflight_for("sourcebooks", Some(MAX_MODEL_BYTES + 1))
            .await,
        Err(Error::InvalidModel)
    ));
    assert!(fake.changes().is_empty());
}

#[tokio::test]
async fn assistant_install_leaves_a_running_ollama_alone() {
    let fake = FakeDocker::installed();
    let manager = manage(&fake);
    manager.install("assistant", None).expect("started");
    let job = finished(&manager).await;
    assert_eq!(job.state, JobState::Succeeded, "{job:?}");
    // Nothing is removed or recreated: only the marker is new.
    assert!(!fake.changes().contains(&"remove"));
    for kind in ["create", "up"] {
        assert!(
            fake.call(kind).argv.contains(&"--no-recreate".to_owned()),
            "{kind}"
        );
    }
    assert_eq!(fake.volumes().len(), 4);
    let status = manager.status("assistant").await.expect("status");
    assert_eq!(status.components[0].used_by, ["sourcebooks"]);
    assert_eq!(
        manager.status("sourcebooks").await.expect("status").components[0].used_by,
        ["assistant"]
    );
    // The model is the one already in the volume: no disk is due beyond the margin.
    let preflight = manager.preflight("assistant").await.expect("preflight");
    assert_eq!(preflight.needed_bytes, 2 * GIB);
    assert!(preflight.existing.containers && !preflight.existing.image);
}

#[tokio::test]
async fn assistant_install_starts_a_stopped_ollama_without_recreating_it() {
    let fake = FakeDocker::installed().with(|w| {
        w.containers
            .insert("rag-ollama".into(), ("exited".into(), String::new()));
    });
    let manager = manage(&fake);
    manager.install("assistant", None).expect("started");
    assert_eq!(finished(&manager).await.state, JobState::Succeeded);
    // The start lists the model server too, which compose starts and doesn't recreate.
    let up = fake.call("up").argv;
    assert!(up.contains(&"--no-recreate".to_owned()) && !up.contains(&"--no-deps".to_owned()));
    assert_eq!(up[up.len() - 2..], ["assistant", "rag-ollama"]);
    assert!(!fake.changes().contains(&"remove"));
    assert_eq!(
        manager.status("assistant").await.expect("status").state,
        ModuleState::Installed
    );
}

#[tokio::test]
async fn installs_refuse_an_outdated_ollama() {
    let fake = FakeDocker::installed().with(|w| w.ollama_image = Some("ollama/ollama:0.5.4".into()));
    let manager = manage(&fake);
    let component = manager
        .status("assistant")
        .await
        .expect("status")
        .components
        .remove(0);
    assert!(component.outdated);
    manager.install("assistant", None).expect("started");
    let job = finished(&manager).await;
    let error = job.error.expect("an error");
    assert_eq!((error.step, error.code), ("check", "ollama_outdated"));
    assert!(error.detail[0].contains("0.5.4"));
    // Nothing was created, pulled or removed.
    assert!(fake.changes().is_empty());
    // Sourcebooks' model needs the newer Ollama too (ADR-159): refused the same way.
    manager
        .install("sourcebooks", Some(&module_token()))
        .expect("started");
    let error = finished(&manager).await.error.expect("an error");
    assert_eq!((error.step, error.code), ("check", "ollama_outdated"));
    assert!(fake.changes().is_empty());
}

#[tokio::test]
async fn inspect_tag_parsing_decides_what_blocks_an_install() {
    for (image, outcome) in [
        ("docker.io/ollama/ollama:0.40.22", None),
        ("ollama/ollama:0.40.18", None),
        ("ollama/ollama@sha256:0123456789abcdef", Some("image_unverified")),
        ("ollama/ollama:latest", Some("image_unverified")),
    ] {
        let fake = FakeDocker::installed().with(|w| w.ollama_image = Some(image.into()));
        let manager = manage(&fake);
        manager.install("assistant", None).expect("started");
        let job = finished(&manager).await;
        assert_eq!(job.state, JobState::Succeeded, "{image}: {job:?}");
        // A tag that can't be read doesn't block: it adds a note, and Loreforge's probe decides.
        assert_eq!(job.steps[0].note, outcome, "{image}");
        let component = manager
            .status("assistant")
            .await
            .expect("status")
            .components
            .remove(0);
        assert!(!component.outdated, "{image}");
        assert_eq!(component.image.as_deref(), Some(image));
    }
    let fake = FakeDocker::installed().with(|w| w.ollama_image = Some("ollama/ollama:0.7.9".into()));
    let manager = manage(&fake);
    manager.install("assistant", None).expect("started");
    assert_eq!(
        finished(&manager).await.error.map(|e| e.code),
        Some("ollama_outdated")
    );
}

#[tokio::test]
async fn not_on_the_gateway_is_ollama_network() {
    let fake = FakeDocker::installed().with(|w| w.off_gateway = true);
    let manager = manage(&fake);
    let component = manager
        .status("assistant")
        .await
        .expect("status")
        .components
        .remove(0);
    assert!(component.present && !component.on_gateway);
    manager.install("assistant", None).expect("started");
    let job = finished(&manager).await;
    let error = job.error.expect("an error");
    assert_eq!((error.step, error.code), ("check", "ollama_network"));
    assert!(fake.changes().is_empty());
}

#[tokio::test]
async fn token_is_required_only_for_modules_with_a_token_env() {
    let fake = FakeDocker::default();
    let manager = manage(&fake);
    assert!(matches!(
        manager.install("sourcebooks", None),
        Err(Error::TokenRequired)
    ));
    // The Assistant has no secret: a token in the request is ignored, not checked.
    assert!(manager.install("assistant", Some("short")).is_ok());
    assert_eq!(finished(&manager).await.module, "assistant");
}

#[tokio::test]
async fn status_reports_components_and_used_by() {
    let fake = FakeDocker::installed().with(|w| w.ollama_gpu = true);
    let manager = manage(&fake);
    let all = manager.statuses().await.expect("statuses");
    assert_eq!(
        all.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
        ["sourcebooks", "assistant"]
    );
    assert_eq!(all[1].state, ModuleState::NotInstalled);
    let json = serde_json::to_value(&all[0]).expect("json");
    assert_eq!(
        json["components"][0],
        serde_json::json!({
            "key": "ollama",
            "present": true,
            "running": true,
            "image": OLLAMA_IMAGE,
            "outdated": false,
            "gpu": true,
            "onGateway": true,
            "usedBy": [],
        })
    );
    // Not installed at all: nothing to inspect, and nobody uses it.
    let empty = manage(&FakeDocker::default());
    let json = serde_json::to_value(empty.status("assistant").await.expect("status")).expect("json");
    assert_eq!(
        json["components"][0],
        serde_json::json!({
            "key": "ollama",
            "present": false,
            "running": false,
            "outdated": false,
            "gpu": false,
            "onGateway": false,
            "usedBy": [],
        })
    );
    // The preflight carries the same list.
    let json = serde_json::to_value(manager.preflight("assistant").await.expect("preflight")).expect("json");
    assert_eq!(json["components"][0]["key"], "ollama");
    assert_eq!(
        json["components"][0]["usedBy"],
        serde_json::json!(["sourcebooks"])
    );
}

#[tokio::test]
async fn without_docker_the_answer_says_so() {
    let fake = FakeDocker::default().with(|w| w.fail = Some("labels"));
    let manager = manage(&fake);
    assert!(matches!(
        manager.status("sourcebooks").await,
        Err(Error::ProjectUnknown)
    ));
    // MODMAN_PROJECT skips the lookup.
    let manager = manager_with(
        &fake,
        &MANIFEST,
        Settings {
            project: crate::docker::Project::new("other"),
            ..settings(Some(100 * GIB))
        },
    );
    assert_eq!(
        manager.status("sourcebooks").await.expect("status").state,
        ModuleState::NotInstalled
    );
    assert!(fake.call("ps").argv.contains(&"other".to_owned()));
    let fake = FakeDocker::default().with(|w| w.fail = Some("ps"));
    assert!(matches!(
        manager_with(&fake, &MANIFEST, settings(None))
            .status("sourcebooks")
            .await,
        Err(Error::Docker(_))
    ));
}

// --- the HTTP API --------------------------------------------------------------------------------

async fn send(
    app: &axum::Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: &str,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body.to_owned())).expect("a request"))
        .await
        .expect("an answer");
    let status = response.status();
    let bytes = response.into_body().collect().await.expect("a body").to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_api_needs_the_token_except_for_health() {
    let dir = tempfile::tempdir().expect("temp dir");
    let token = Token::load_or_create(&dir.path().join("token"), None).expect("a token");
    let secret = token.expose().to_owned();
    let fake = FakeDocker::installed();
    let app = api::router(manage(&fake), token);

    assert_eq!(
        send(&app, "GET", "/v1/health", None, "").await,
        (StatusCode::OK, serde_json::json!({ "ok": true }))
    );
    for path in [
        "/v1/modules",
        "/v1/modules/sourcebooks",
        "/v1/modules/sourcebooks/preflight",
    ] {
        for presented in [None, Some("wrong"), Some(&"0".repeat(64)[..])] {
            let (status, body) = send(&app, "GET", path, presented, "").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
            assert_eq!(body["error"]["code"], "unauthorized");
        }
    }
    let (status, body) = send(&app, "POST", "/v1/modules/sourcebooks/uninstall", None, "").await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (StatusCode::UNAUTHORIZED, &Value::from("unauthorized"))
    );
    assert!(fake.changes().is_empty());

    let (status, body) = send(&app, "GET", "/v1/modules", Some(&secret), "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["modules"][0]["key"], "sourcebooks");
    assert_eq!(body["modules"][0]["state"], "installed");
    assert_eq!(
        body["modules"][0]["library"],
        serde_json::json!({ "present": true, "hostFolder": false })
    );
    let (status, body) = send(
        &app,
        "GET",
        "/v1/modules/sourcebooks/preflight",
        Some(&secret),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["neededBytes"], 2 * GIB);
    assert_eq!(body["dockerVersion"], "29.0.0");
    let (status, body) = send(&app, "GET", "/v1/modules/nope", Some(&secret), "").await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (StatusCode::NOT_FOUND, &Value::from("unknown_module"))
    );
    let (status, _) = send(&app, "GET", "/v1/elsewhere", Some(&secret), "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_api_starts_jobs() {
    let dir = tempfile::tempdir().expect("temp dir");
    let token = Token::load_or_create(&dir.path().join("token"), None).expect("a token");
    let secret = token.expose().to_owned();
    let fake = FakeDocker::default();
    let manager = manage(&fake);
    let app = api::router(Arc::clone(&manager), token);
    let install = "/v1/modules/sourcebooks/install";

    for (body, code) in [
        ("{}", "token_required"),
        (r#"{"token":"short"}"#, "invalid_token"),
        (r#"{"token":5}"#, "bad_request"),
        (r#"{"tokn":"x"}"#, "bad_request"),
        ("not json", "bad_request"),
    ] {
        let (status, reply) = send(&app, "POST", install, Some(&secret), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(reply["error"]["code"], code, "{body}");
    }
    let (status, _) = send(&app, "POST", install, Some(&secret), &" ".repeat(5000)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    // Only a library name, for either module (ADR-161).
    let assistant = "/v1/modules/assistant/install";
    for (path, body, code) in [
        (
            install,
            r#"{"token":"x","model":"hf.co/a/b:q4"}"#,
            "invalid_model",
        ),
        (assistant, r#"{"model":"hf.co/a/b:q4"}"#, "invalid_model"),
        (
            assistant,
            r#"{"model":"gemma4:12b","modelBytes":2199023255553}"#,
            "invalid_model",
        ),
        (assistant, r#"{"modelBytes":5}"#, "bad_request"),
        (assistant, r#"{"model":7}"#, "bad_request"),
    ] {
        let (status, reply) = send(&app, "POST", path, Some(&secret), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(reply["error"]["code"], code, "{body}");
    }
    for (query, status) in [
        ("?modelBytes=1024", StatusCode::OK),
        ("?modelBytes=lots", StatusCode::BAD_REQUEST),
        ("?other=1", StatusCode::BAD_REQUEST),
    ] {
        let path = format!("/v1/modules/assistant/preflight{query}");
        assert_eq!(
            send(&app, "GET", &path, Some(&secret), "").await.0,
            status,
            "{query}"
        );
    }
    assert!(fake.changes().is_empty());
    let (status, _) = send(&app, "POST", "/v1/modules/nope/install", Some(&secret), "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let release = fake.hold("build");
    let body = serde_json::json!({ "token": module_token() }).to_string();
    let (status, job) = send(&app, "POST", install, Some(&secret), &body).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        (&job["action"], &job["state"], &job["module"]),
        (
            &Value::from("install"),
            &Value::from("running"),
            &Value::from("sourcebooks")
        )
    );
    assert_eq!(
        job["steps"][0],
        serde_json::json!({ "name": "check", "state": "pending" })
    );
    let (status, reply) = send(&app, "POST", install, Some(&secret), &body).await;
    assert_eq!(
        (status, &reply["error"]["code"]),
        (StatusCode::CONFLICT, &Value::from("busy"))
    );
    let (_, module) = send(&app, "GET", "/v1/modules/sourcebooks", Some(&secret), "").await;
    assert_eq!(module["state"], "installing");
    assert!(!module.to_string().contains(&module_token()));
    release.notify_one();
    finished(&manager).await;

    let (status, job) = send(
        &app,
        "POST",
        "/v1/modules/sourcebooks/uninstall",
        Some(&secret),
        r#"{"deleteLibrary":true}"#,
    )
    .await;
    assert_eq!(
        (status, &job["action"]),
        (StatusCode::ACCEPTED, &Value::from("uninstall"))
    );
    finished(&manager).await;
    assert_eq!(fake.volumes(), ["wiki_rag-models", "wiki_rag-ollama"]);
    let (status, reply) = send(
        &app,
        "POST",
        "/v1/modules/sourcebooks/uninstall",
        Some(&secret),
        r#"{"deleteEverything":true}"#,
    )
    .await;
    assert_eq!(
        (status, &reply["error"]["code"]),
        (StatusCode::BAD_REQUEST, &Value::from("bad_request"))
    );
}

#[tokio::test]
async fn the_api_installs_the_assistant_without_a_body() {
    let dir = tempfile::tempdir().expect("temp dir");
    let token = Token::load_or_create(&dir.path().join("token"), None).expect("a token");
    let secret = token.expose().to_owned();
    let fake = FakeDocker::default();
    let manager = manage(&fake);
    let app = api::router(Arc::clone(&manager), token);
    let (status, job) = send(&app, "POST", "/v1/modules/assistant/install", Some(&secret), "").await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(job["module"], "assistant");
    assert_eq!(finished(&manager).await.state, JobState::Succeeded);
    let (_, module) = send(&app, "GET", "/v1/modules/assistant", Some(&secret), "").await;
    assert_eq!(module["state"], "installed");
    assert_eq!(module["components"][0]["key"], "ollama");
    assert_eq!(module["components"][0]["onGateway"], true);
}

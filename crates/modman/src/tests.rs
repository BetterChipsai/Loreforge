//! The manager against a fake Docker: a small model of the compose project that answers each
//! command as Docker would.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio::sync::Notify;
use tower::ServiceExt;

use crate::api;
use crate::auth::Token;
use crate::docker::{Context, Invocation, LineSink, Output, RunError, Runner, Secret};
use crate::manager::{Error, Gpu, JobState, Manager, ModuleState, Settings, StepState};
use crate::manifest::{MANIFEST, Manifest};

const GIB: u64 = 1024 * 1024 * 1024;
const RAG_IMAGE: &str = "loreforge-rag:local";
const OLLAMA_IMAGE: &str = "ollama/ollama:0.5.4";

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
                    format!(r#"{{"Service":"{service}","State":"{state}","Health":"{health}"}}"#)
                })
                .collect::<Vec<_>>()
                .join("\n")),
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
                    let health = if service == "rag" { "healthy" } else { "" };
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
            .filter(|kind| !matches!(*kind, "labels" | "info" | "ps" | "volumes" | "image_exists"))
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
    }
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
    assert_eq!(preflight.needed_bytes, (16 + 6 + 4 + 10 + 2) * GIB);
    assert!(!preflight.enough_space);
    assert!(!preflight.existing.containers && !preflight.existing.image);
    manager
        .install("sourcebooks", Some(&module_token()))
        .expect("started");
    let job = finished(&manager).await;
    let error = job.error.expect("an error");
    assert_eq!((error.step, error.code), ("check", "insufficient_disk"));
    assert_eq!(error.detail, ["needs about 38 GiB, 20 GiB free"]);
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

#[tokio::test]
async fn a_shared_component_stays_while_another_module_uses_it() {
    let fake = FakeDocker::installed().with(|w| {
        w.containers
            .insert("assistant".into(), ("running".into(), String::new()));
    });
    let manager = manager_with(&fake, &crate::manifest::tests::SHARED, settings(Some(100 * GIB)));
    manager.uninstall("sourcebooks", true, true).expect("started");
    let job = finished(&manager).await;
    assert_eq!(job.state, JobState::Succeeded);
    assert_eq!(job.steps[0].note, Some("shared"));
    assert_eq!(job.steps[2].note, Some("shared"));
    let remove = fake.call("remove").argv;
    assert_eq!(remove.last().map(String::as_str), Some("rag"));
    assert!(!remove.contains(&"rag-ollama".to_owned()));
    assert_eq!(fake.volumes(), ["wiki_rag-ollama"]);
    assert_eq!(fake.images(), [OLLAMA_IMAGE]);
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

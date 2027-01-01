//! Listed modules on a real Docker (ADR-163): a tiny test module (`tests/module`) goes through
//! install, update, a failed update and uninstall, by the manager's own commands, and then shares
//! a stand-in for the language model server (`tests/model-server`) with a part of Loreforge.
//!
//! It needs a Docker daemon on this machine, so it is ignored by default; `cargo xtask rag-ci` runs
//! it, and by hand:
//!
//! `cargo test -p loreforge-modman --test docker -- --ignored --nocapture`
//!
//! The manager runs images from Loreforge's repository only, and there is no setting for another
//! one. Here a wrapper around the Docker CLI puts a registry on this machine in its place, and in
//! that of the official Ollama image, in the commands and in what they print. Everything the test makes carries its own project name and is
//! removed at the end.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use loreforge_modman::docker::{DockerCli, Invocation, LineSink, Output, Project, RunError, Runner};
use loreforge_modman::listed::{Patience, host_target};
use loreforge_modman::manager::{
    Error, Gpu, Job, JobState, Manager, ModelRequest, ModuleState, ModuleStatus, Settings,
};
use loreforge_modman::rules::{self, Folder};
use loreforge_modman::store::{self, Refused, SignedFile, Store};
use loreforge_release::manifest::Target;
use loreforge_release::modules::{OLLAMA_REPOSITORY, OWN_REPOSITORY};
use serde_json::{Value, json};

#[path = "support/signer.rs"]
mod signer;
use signer::Signer;

const REGISTRY_IMAGE: &str =
    "registry:3@sha256:b16f50434f3fc0f545c4b340b166b0d80f229c027859729bff1407396d006586";
const BUSYBOX: &str = "busybox:1.37@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028";

fn try_docker(args: &[&str]) -> Result<String, String> {
    let output = Command::new("docker")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("docker runs");
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

#[track_caller]
fn docker(args: &[&str]) -> String {
    match try_docker(args) {
        Ok(stdout) => stdout,
        Err(stderr) => panic!("docker {}: {stderr}", args.join(" ")),
    }
}

/// The Docker CLI with the registry of the test in place of the repositories a release may name.
struct LocalRegistry {
    docker: DockerCli,
    /// `<host>:<port>`
    registry: String,
}

/// What stands for a repository in the test's registry.
fn repositories(registry: &str) -> [(&'static str, String); 2] {
    [
        (OWN_REPOSITORY, format!("{registry}/loreforge")),
        (OLLAMA_REPOSITORY, format!("{registry}/ollama")),
    ]
}

impl Runner for LocalRegistry {
    async fn run(&self, invocation: &Invocation, on_line: LineSink<'_>) -> Result<Output, RunError> {
        let mut invocation = invocation.clone();
        let repositories = repositories(&self.registry);
        for arg in &mut invocation.argv {
            for (real, local) in &repositories {
                *arg = arg.replace(&format!("{real}@"), &format!("{local}@"));
            }
        }
        let mut output = self.docker.run(&invocation, on_line).await?;
        for (real, local) in &repositories {
            output.stdout = output.stdout.replace(&format!("{local}@"), &format!("{real}@"));
        }
        Ok(output)
    }
}

/// Removes everything of the test's project, also when it fails.
struct Leftovers {
    name: String,
    images: Vec<String>,
}

impl Leftovers {
    fn ours(&self, what: &[&str]) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for label in ["loreforge.project", "com.docker.compose.project"] {
            let filter = format!("label={label}={}", self.name);
            let args: Vec<&str> = what.iter().copied().chain(["--filter", &filter]).collect();
            found.extend(docker(&args).lines().map(str::to_owned));
        }
        found
    }

    fn containers(&self) -> Vec<String> {
        self.ours(&["container", "ls", "--all", "--format", "{{.Names}}"])
    }

    fn networks(&self) -> Vec<String> {
        self.ours(&["network", "ls", "--format", "{{.Name}}"])
    }

    fn volumes(&self) -> Vec<String> {
        self.ours(&["volume", "ls", "--format", "{{.Name}}"])
    }
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        for container in self.containers() {
            let _ = try_docker(&["container", "rm", "--force", "--volumes", &container]);
        }
        for network in self.networks() {
            let _ = try_docker(&["network", "rm", &network]);
        }
        for volume in self.volumes() {
            let _ = try_docker(&["volume", "rm", &volume]);
        }
        for image in &self.images {
            let _ = try_docker(&["image", "rm", "--force", image]);
        }
    }
}

struct Bench {
    project: Leftovers,
    registry: String,
    owner: Signer,
    state: tempfile::TempDir,
}

impl Bench {
    fn start(test: &str) -> Self {
        let name = format!("lf-modman-{test}-{}", std::process::id());
        let project = Leftovers {
            name: name.clone(),
            images: Vec::new(),
        };
        let compose = format!("com.docker.compose.project={name}");
        docker(&[
            "container",
            "run",
            "--detach",
            "--name",
            &format!("{name}-registry"),
            "--label",
            &compose,
            "--publish",
            "127.0.0.1::5000",
            REGISTRY_IMAGE,
        ]);
        let port = docker(&["container", "port", &format!("{name}-registry"), "5000/tcp"]);
        let registry = port.lines().next().expect("a port").to_owned();
        let bench = Self {
            project,
            registry,
            owner: Signer::new(),
            state: tempfile::tempdir().expect("a directory"),
        };
        bench.start_loreforge();
        bench
    }

    fn loreforge(&self) -> String {
        format!("{}-loreforge-1", self.project.name)
    }

    /// A container with the labels compose gives Loreforge's.
    fn start_loreforge(&self) {
        let _ = try_docker(&["container", "rm", "--force", &self.loreforge()]);
        docker(&[
            "container",
            "run",
            "--detach",
            "--init",
            "--name",
            &self.loreforge(),
            "--label",
            &format!("com.docker.compose.project={}", self.project.name),
            "--label",
            "com.docker.compose.service=loreforge",
            "--label",
            "com.docker.compose.oneoff=False",
            BUSYBOX,
            "sleep",
            "3600",
        ]);
    }

    /// Builds a version of the module and pushes it. Returns the image as a release names it; no
    /// copy stays outside the registry.
    fn publish(&mut self, version: &str, broken: bool) -> String {
        self.publish_to(OWN_REPOSITORY, "tests/module", version, broken)
    }

    fn publish_to(&mut self, repository: &str, folder: &str, version: &str, broken: bool) -> String {
        let local = repositories(&self.registry)
            .into_iter()
            .find(|(real, _)| *real == repository)
            .expect("a repository")
            .1;
        let tag = format!("{local}:{version}");
        let context = Path::new(env!("CARGO_MANIFEST_DIR")).join(folder);
        docker(&[
            "build",
            "--build-arg",
            &format!("VERSION={version}"),
            "--build-arg",
            &format!("BROKEN={}", if broken { "yes" } else { "no" }),
            "--tag",
            &tag,
            &context.display().to_string(),
        ]);
        let pushed = docker(&["push", &tag]);
        let digest = pushed
            .split_whitespace()
            .find(|word| word.starts_with("sha256:"))
            .expect("a digest")
            .to_owned();
        docker(&["image", "rm", "--force", &tag]);
        self.project.images.push(format!("{local}@{digest}"));
        format!("{repository}@{digest}")
    }

    fn manager(&self, folders: Vec<Folder>) -> Arc<Manager<LocalRegistry>> {
        let settings = Settings {
            project: Project::new(&self.project.name),
            hostname: None,
            gpu: Gpu::Off,
            free_space: Box::new(|| None),
            store: Store::new(self.state.path().join("modman"), self.owner.roots()),
            folders,
            target: host_target(),
            patience: Patience {
                every: Duration::from_millis(200),
                at_most: Duration::from_secs(60),
            },
        };
        let runner = LocalRegistry {
            docker: DockerCli::from_env(),
            registry: self.registry.clone(),
        };
        Manager::new(runner, settings)
    }

    fn container(&self, key: &str) -> String {
        format!("{}-mod-{key}", self.project.name)
    }

    /// Runs a command in a container, as whoever it runs as.
    fn exec(&self, container: &str, command: &[&str]) -> Result<String, String> {
        let args: Vec<&str> = ["container", "exec", container]
            .into_iter()
            .chain(command.iter().copied())
            .collect();
        try_docker(&args)
    }

    /// What Loreforge gets from the module.
    fn served(&self, key: &str) -> Result<String, String> {
        let url = format!("http://mod-{key}:{}/version", rules::PORT);
        self.exec(&self.loreforge(), &["wget", "-q", "-T", "5", "-O", "-", &url])
    }
}

fn entry(key: &str, version: &str, image: &str) -> Value {
    json!({
        "format": 1, "key": key, "kind": "service", "version": version,
        "images": [{
            "target": host_target().unwrap_or(Target::X86_64LinuxGnu).name(),
            "image": image, "downloadSize": 1, "diskSize": 1,
        }],
        "volumes": [
            { "name": "data", "path": "/data", "holds": "library" },
            { "name": "models", "path": "/models", "holds": "models" },
        ],
        "download": { "volume": "models", "command": ["/usr/local/bin/fetch"], "size": 1 },
        "gpu": true,
    })
}

fn token() -> String {
    "s3cret".repeat(8)
}

async fn done(manager: &Manager<LocalRegistry>, started: Result<Job, Error>) -> (Job, ModuleStatus) {
    let started = started.expect("started");
    loop {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let status = manager.status(&started.module).await.expect("a status");
        let job = status.job.clone().expect("a job");
        assert_eq!(job.id, started.id);
        if job.state != JobState::Running {
            println!(
                "{:?} {} {}: {:?}",
                job.action,
                job.module,
                version(&status),
                job.error
            );
            return (job, status);
        }
    }
}

fn version(status: &ModuleStatus) -> String {
    status.listed.installed_version.clone().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Docker daemon; `cargo xtask rag-ci` runs it"]
async fn a_module_goes_through_its_whole_life() {
    let mut bench = Bench::start("life");
    let one = bench.publish("1.0.0", false);
    let two = bench.publish("1.1.0", false);
    let broken = bench.publish("1.2.0", true);
    let manager = bench.manager(Vec::new());
    let smoke = bench.container("smoke");
    let list = |image: &str, version: &str| json!([entry("smoke", version, image)]);

    // Only a release signed by a release key says what can be installed.
    let first = bench.owner.release("1.0.0", &list(&one, "1.0.0"));
    let fake = Signer::new().release("1.0.0", &list(&one, "1.0.0"));
    let changed = SignedFile {
        manifest: first.manifest.replace("/data", "/date"),
        signature: first.signature.clone(),
    };
    for file in [fake, changed] {
        assert!(matches!(
            manager.store().accept(&file),
            Err(Refused::Signature(_))
        ));
    }
    assert!(matches!(
        manager.install("smoke", Some(&token()), None).await,
        Err(Error::UnknownModule)
    ));
    manager.store().accept(&first).expect("accepted");

    // Install: pulled by digest, downloaded, started, and Loreforge reaches it.
    let started = manager.install("smoke", Some(&token()), None).await;
    let (job, status) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert_eq!(
        (status.state, version(&status).as_str()),
        (ModuleState::Installed, "1.0.0")
    );
    let listed = status.listed;
    assert!(listed.connected && !listed.update_available, "{listed:?}");
    assert_eq!(bench.served("smoke").as_deref(), Ok("1.0.0"));

    // The download saw the models and nothing else, and had a way to the internet.
    assert_eq!(
        bench.exec(&smoke, &["cat", "/models/fetched"]).as_deref(),
        Ok("uid=10001\ntoken=none\ndata=0\nroute=1")
    );
    // The module has its data, and none of what the rules forbid.
    assert_eq!(bench.exec(&smoke, &["id", "-u"]).as_deref(), Ok("10001"));
    let routes = bench.exec(&smoke, &["ip", "route"]).expect("routes");
    assert!(!routes.contains("default"), "{routes}");
    let limits = bench
        .exec(
            &smoke,
            &["grep", "-E", "^(CapEff|CapBnd|NoNewPrivs)", "/proc/self/status"],
        )
        .expect("limits");
    let limits: Vec<&str> = limits.split_whitespace().collect();
    assert_eq!(
        limits,
        [
            "CapEff:",
            "0000000000000000",
            "CapBnd:",
            "0000000000000000",
            "NoNewPrivs:",
            "1"
        ]
    );
    for (path, writable) in [
        ("/x", false),
        ("/usr/local/bin/serve", false),
        ("/tmp/x", true),
        ("/data/x", true),
    ] {
        let touched = bench.exec(&smoke, &["sh", "-c", &format!("echo x >> {path}")]);
        assert_eq!(touched.is_ok(), writable, "{path}: {touched:?}");
    }
    // Nor can it reach what listens on the server. Loreforge's stand-in, on Docker's default
    // network, can: so the question is a fair one.
    let port = serve_hello();
    let ask = |container: &str, network: &str| {
        let subnet = "{{(index .IPAM.Config 0).Subnet}}";
        let subnet = docker(&["network", "inspect", "--format", subnet, network]);
        let server = subnet.rsplit_once('.').expect("a subnet").0;
        let url = format!("http://{server}.1:{port}/");
        bench.exec(container, &["wget", "-q", "-T", "3", "-O", "-", &url])
    };
    assert_eq!(ask(&bench.loreforge(), "bridge").as_deref(), Ok("hello"));
    let reached = ask(&smoke, &smoke);
    assert!(reached.is_err(), "{reached:?}");
    assert_eq!(docker(&["container", "port", &smoke]), "");
    let host = docker(&[
        "container",
        "inspect",
        "--format",
        "{{.HostConfig.Privileged}} {{.HostConfig.PidsLimit}} {{len .HostConfig.Binds}} {{.HostConfig.NetworkMode}}",
        &smoke,
    ]);
    assert_eq!(host, format!("false {} 0 {smoke}", rules::PIDS));
    assert!(
        !docker(&["container", "inspect", "--format", "{{json .Mounts}}", &smoke]).contains("docker.sock")
    );

    // Two modules don't see each other.
    let both = json!([entry("smoke", "1.0.0", &one), entry("other", "1.0.0", &one)]);
    manager
        .store()
        .accept(&bench.owner.release("1.0.1", &both))
        .expect("accepted");
    let started = manager.install("other", Some(&token()), None).await;
    let (job, _) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert_eq!(bench.served("other").as_deref(), Ok("1.0.0"));
    let address = docker(&[
        "container",
        "inspect",
        "--format",
        "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
        &smoke,
    ]);
    for host in ["mod-smoke", &address] {
        let url = format!("http://{host}:8000/version");
        let reached = bench.exec(
            &bench.container("other"),
            &["wget", "-q", "-T", "3", "-O", "-", &url],
        );
        assert!(reached.is_err(), "{host}: {reached:?}");
    }
    let started = manager.uninstall("other", true, true).await;
    done_and_gone(&manager, started).await;

    // Compose replaces Loreforge's container: the next status joins it again.
    bench.start_loreforge();
    assert!(bench.served("smoke").is_err());
    manager.status("smoke").await.expect("a status");
    assert_eq!(bench.served("smoke").as_deref(), Ok("1.0.0"));

    // Update: the data stays, the old container and its image go.
    manager
        .store()
        .accept(&bench.owner.release("1.1.0", &list(&two, "1.1.0")))
        .expect("accepted");
    assert!(matches!(
        manager.store().accept(&first),
        Err(Refused::Older { .. })
    ));
    let started = manager.update("smoke", Some(&token()), None).await;
    let (job, status) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert_eq!(version(&status), "1.1.0");
    assert_eq!(bench.served("smoke").as_deref(), Ok("1.1.0"));
    assert_eq!(
        bench.exec(&smoke, &["cat", "/data/versions"]).as_deref(),
        Ok("1.0.0\n1.1.0")
    );
    let local = |image: &str| image.replace(OWN_REPOSITORY, &format!("{}/loreforge", bench.registry));
    assert!(try_docker(&["image", "inspect", &local(&one)]).is_err());
    let running = docker(&["container", "inspect", "--format", "{{.Id}}", &smoke]);

    // A version that doesn't start: the one that ran before is back, and the DM sees why.
    manager
        .store()
        .accept(&bench.owner.release("1.2.0", &list(&broken, "1.2.0")))
        .expect("accepted");
    let started = manager.update("smoke", Some(&token()), None).await;
    let (job, _) = done(&manager, started).await;
    let error = job.error.expect("an error");
    assert_eq!(error.code, "update_rolled_back");
    assert!(
        error
            .detail
            .iter()
            .any(|line| line == "this version can't start with [token]"),
        "{:?}",
        error.detail
    );
    assert_eq!(
        docker(&["container", "inspect", "--format", "{{.Id}}", &smoke]),
        running
    );
    wait_until_served(&bench, "smoke", "1.1.0").await;
    assert!(try_docker(&["image", "inspect", &local(&broken)]).is_err());

    // The manager is stopped halfway through an update: the next one puts things right.
    docker(&["container", "rename", &smoke, &format!("{smoke}.previous")]);
    docker(&["container", "stop", &format!("{smoke}.previous")]);
    let manager = bench.manager(Vec::new());
    assert_eq!(
        manager.status("smoke").await.expect("a status").state,
        ModuleState::Failed
    );
    manager.tidy().await.expect("settled");
    assert_eq!(
        docker(&["container", "inspect", "--format", "{{.Id}}", &smoke]),
        running
    );
    wait_until_served(&bench, "smoke", "1.1.0").await;

    // Uninstall keeps the data unless asked, and works without a release that lists the module.
    manager
        .store()
        .accept(&bench.owner.release("2.0.0", &json!([])))
        .expect("accepted");
    let started = manager.uninstall("smoke", false, true).await;
    let (job, status) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert_eq!(status.state, ModuleState::NotInstalled);
    assert!(status.library.present && !status.models.present);
    assert_eq!(bench.project.volumes(), [format!("{smoke}_data")]);
    assert!(bench.project.networks().is_empty());
    let started = manager.uninstall("smoke", true, true).await;
    done_and_gone(&manager, started).await;

    // A folder of the server's in place of the data, which no uninstall deletes.
    let folder = bench.state.path().join("recordings");
    std::fs::create_dir(&folder).expect("a folder");
    open_to_all(&folder);
    let folders = rules::folders(&format!("smoke/data={}", folder.display())).expect("folders");
    let manager = bench.manager(folders);
    manager
        .store()
        .accept(&bench.owner.release("2.0.1", &list(&two, "1.1.0")))
        .expect("accepted");
    let started = manager.install("smoke", Some(&token()), None).await;
    let (job, status) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert!(status.library.host_folder);
    let started = manager.uninstall("smoke", true, true).await;
    done(&manager, started).await;
    assert_eq!(
        std::fs::read_to_string(folder.join("versions")).expect("kept"),
        "1.1.0\n"
    );

    // Nothing of any module is left, and nothing of the images it ran.
    assert!(bench.project.volumes().is_empty() && bench.project.networks().is_empty());
    let mut left = bench.project.containers();
    left.sort();
    assert_eq!(
        left,
        [bench.loreforge(), format!("{}-registry", bench.project.name)]
    );
    for image in &bench.project.images {
        assert!(try_docker(&["image", "inspect", image]).is_err(), "{image}");
    }
}

/// The language model server: it comes with the first module that needs it, each module reaches it
/// and no other module, and it goes with the last.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Docker daemon; `cargo xtask rag-ci` runs it"]
async fn modules_share_a_model_server() {
    let mut bench = Bench::start("shared");
    let image = bench.publish("1.0.0", false);
    let server = bench.publish_to(OLLAMA_REPOSITORY, "tests/model-server", "0.40.0", false);
    let newer = bench.publish_to(OLLAMA_REPOSITORY, "tests/model-server", "0.41.0", false);
    let manager = bench.manager(Vec::new());
    let list = |server: &str, version: &str| {
        let mut smoke = entry("smoke", "1.0.0", &image);
        smoke["needs"] = json!(["ollama"]);
        let mut ollama = entry("ollama", version, server);
        ollama["kind"] = json!("modelServer");
        ollama["volumes"] = json!([{ "name": "models", "path": "/root/.ollama", "holds": "models" }]);
        ollama.as_object_mut().expect("an object").remove("download");
        json!([
            smoke,
            { "format": 1, "key": "assistant", "kind": "feature", "version": "1.0.0", "needs": ["ollama"] },
            ollama,
        ])
    };
    manager
        .store()
        .accept(&bench.owner.release("1.0.0", &list(&server, "0.40.0")))
        .expect("accepted");
    let (ollama, smoke) = (bench.container("ollama"), bench.container("smoke"));
    // What the manager of release 0.2.0 left: it goes when this one starts.
    let old = format!("{}-rag-ollama-1", bench.project.name);
    docker(&[
        "container",
        "run",
        "--detach",
        "--init",
        "--name",
        &old,
        "--label",
        &format!("com.docker.compose.project={}", bench.project.name),
        "--label",
        &format!(
            "com.docker.compose.project.working_dir={}",
            rules::OLD_COMPOSE_DIR
        ),
        BUSYBOX,
        "sleep",
        "3600",
    ]);
    manager.tidy().await.expect("settled");
    assert!(!bench.project.containers().contains(&old));
    assert!(bench.project.containers().contains(&bench.loreforge()));

    let model = || Some(ModelRequest::new("inkling:1b", Some(1)).expect("a model"));
    let started = manager.install("assistant", None, model()).await;
    let (job, status) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert_eq!(
        (status.state, version(&status).as_str()),
        (ModuleState::Installed, "0.40.0")
    );
    let answers = |container: &str| {
        let url = "http://mod-ollama:11434/api/version";
        bench.exec(container, &["wget", "-q", "-T", "5", "-O", "-", url])
    };
    assert_eq!(
        answers(&bench.loreforge()).as_deref(),
        Ok(r#"{"version":"0.40.0"}"#)
    );
    // The model was pulled with a way to the internet; the server itself has none.
    let pulled = ["cat", "/root/.ollama/models/inkling:1b"];
    assert_eq!(bench.exec(&ollama, &pulled).as_deref(), Ok("route=1 by=0.40.0"));
    let routes = bench.exec(&ollama, &["ip", "route"]).expect("routes");
    assert!(!routes.contains("default"), "{routes}");
    let capabilities = bench.exec(&ollama, &["grep", "CapBnd", "/proc/self/status"]);
    assert_eq!(capabilities.as_deref(), Ok("CapBnd:\t0000000000000000"));
    assert!(bench.exec(&ollama, &["sh", "-c", "echo x > /x"]).is_err());

    // A second module finds the server running, and the model there.
    let running = docker(&["container", "inspect", "--format", "{{.Id}}", &ollama]);
    let started = manager.install("smoke", Some(&token()), model()).await;
    let (job, status) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert_eq!(status.components[0].used_by, ["assistant"]);
    assert_eq!(
        docker(&["container", "inspect", "--format", "{{.Id}}", &ollama]),
        running
    );
    assert_eq!(bench.exec(&ollama, &pulled).as_deref(), Ok("route=1 by=0.40.0"));
    assert_eq!(answers(&smoke).as_deref(), Ok(r#"{"version":"0.40.0"}"#));
    assert_eq!(bench.served("smoke").as_deref(), Ok("1.0.0"));

    // A newer server comes with either of them, and stays reachable for both.
    manager
        .store()
        .accept(&bench.owner.release("1.1.0", &list(&newer, "0.41.0")))
        .expect("accepted");
    let started = manager.update("assistant", None, None).await;
    let (job, _) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    for container in [&smoke, &bench.loreforge()] {
        assert_eq!(answers(container).as_deref(), Ok(r#"{"version":"0.41.0"}"#));
    }
    let status = manager.status("smoke").await.expect("a status");
    assert!(!status.listed.update_available && status.state == ModuleState::Installed);

    // It stays while one of them needs it, and goes with the last.
    let started = manager.uninstall("assistant", true, true).await;
    let (job, _) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert_eq!(answers(&smoke).as_deref(), Ok(r#"{"version":"0.41.0"}"#));
    let started = manager.uninstall("smoke", true, true).await;
    done_and_gone(&manager, started).await;
    assert!(bench.project.volumes().is_empty() && bench.project.networks().is_empty());
    assert_eq!(bench.project.containers().len(), 2);
    for image in &bench.project.images {
        assert!(try_docker(&["image", "inspect", image]).is_err(), "{image}");
    }
}

/// The real image of Sourcebooks gets healthy under the rules, downloads PyTorch and NVIDIA's
/// libraries, which its image may not contain, and keeps its data. Its models and the model server
/// are left out: it needs them to answer, not to start.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Docker daemon and the image; `cargo xtask rag-ci --full` builds it"]
async fn sourcebooks_starts_under_the_rules() {
    let Ok(image) = std::env::var("SOURCEBOOKS_IMAGE") else {
        println!("SOURCEBOOKS_IMAGE names no image: skipped");
        return;
    };
    let entries: Vec<Value> =
        serde_json::from_str(include_str!("../../../modules/release.json")).expect("the module list");
    let mut sourcebooks = entries
        .into_iter()
        .find(|entry| entry["key"] == "sourcebooks")
        .expect("listed");
    let entry = sourcebooks.as_object_mut().expect("an object");
    entry.remove("needs");
    entry["download"]["command"] = json!(["python", "-m", "src.gpu_packages", "install", "/models"]);
    let bench = Bench::start("sourcebooks");
    let manager = bench.manager(Vec::new());
    manager
        .store()
        .try_module(&sourcebooks.to_string(), Some(&image))
        .expect("kept");
    let started = manager.install("sourcebooks", Some(&token()), None).await;
    let (job, _) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    let ask = |authorization: &str| {
        let url = format!("http://mod-sourcebooks:{}/api/status", rules::PORT);
        bench.exec(
            &bench.loreforge(),
            &[
                "wget",
                "-q",
                "-T",
                "5",
                "-O",
                "-",
                "--header",
                authorization,
                &url,
            ],
        )
    };
    let status = ask(&format!("Authorization: Bearer {}", token())).expect("a status");
    let status: Value = serde_json::from_str(&status).expect("JSON");
    assert_eq!(status["max_upload_mb"], 8192);
    assert!(ask("Authorization: Bearer wrong").is_err());
    // Large temporary files go to the volume, not to the memory behind /tmp.
    let temporary = ["python", "-c", "import tempfile; print(tempfile.gettempdir())"];
    assert_eq!(
        bench.exec(&bench.container("sourcebooks"), &temporary).as_deref(),
        Ok("/data/state/tmp")
    );
    // What was downloaded works in the running service, which has no internet and can't write to
    // its own system.
    let libraries = "import docling.document_converter, sentence_transformers, torch, torchvision; \
                     print(torch.ones(2).sum().item())";
    assert_eq!(
        bench
            .exec(&bench.container("sourcebooks"), &["python", "-c", libraries])
            .as_deref(),
        Ok("2.0")
    );
    let started = manager.uninstall("sourcebooks", true, true).await;
    let (job, _) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert!(bench.project.volumes().is_empty());
}

/// The real image of the speech-to-text module gets healthy under the rules, and downloads and loads
/// PyTorch. Its model is left out: it needs that to transcribe, not to start.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Docker daemon and the image; `cargo xtask speech-ci` builds it"]
async fn speech_to_text_starts_under_the_rules() {
    let Ok(image) = std::env::var("SPEECH_TO_TEXT_IMAGE") else {
        println!("SPEECH_TO_TEXT_IMAGE names no image: skipped");
        return;
    };
    let entries: Vec<Value> =
        serde_json::from_str(include_str!("../../../modules/release.json")).expect("the module list");
    let mut entry = entries
        .into_iter()
        .find(|entry| entry["key"] == "speech-to-text")
        .expect("listed");
    entry["download"]["command"] = json!(["python", "-m", "src.gpu_packages", "install", "/models"]);
    let bench = Bench::start("speech");
    let manager = bench.manager(Vec::new());
    manager
        .store()
        .try_module(&entry.to_string(), Some(&image))
        .expect("kept");
    let started = manager.install("speech-to-text", Some(&token()), None).await;
    let (job, _) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    let ask = |authorization: &str| {
        let url = format!("http://mod-speech-to-text:{}/api/status", rules::PORT);
        let header = ["--header", authorization];
        let command = [
            &["wget", "-q", "-T", "5", "-O", "-"][..],
            &header,
            &[url.as_str()],
        ];
        bench.exec(&bench.loreforge(), &command.concat())
    };
    assert!(ask("Authorization: Bearer wrong").is_err());
    // PyTorch works in the running service, which has no internet and can't write to its own system:
    // it has said what the service runs on.
    let mut status = Value::Null;
    for _ in 0..120 {
        let answer = ask(&format!("Authorization: Bearer {}", token())).expect("a status");
        status = serde_json::from_str(&answer).expect("JSON");
        if !status["device"].is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(["cpu", "gpu"].contains(&status["device"].as_str().unwrap_or("nothing")));
    assert_eq!(status["ready"], false);
    let started = manager.uninstall("speech-to-text", true, true).await;
    let (job, _) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert!(bench.project.volumes().is_empty());
}

/// An uninstall that deletes everything.
async fn done_and_gone(manager: &Manager<LocalRegistry>, started: Result<Job, Error>) {
    let (job, status) = done(manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert_eq!(status.state, ModuleState::NotInstalled);
    assert!(!status.library.present && !status.models.present);
}

/// Answers every request on this machine with `hello`, and returns the port.
fn serve_hello() -> u16 {
    let server = std::net::TcpListener::bind("0.0.0.0:0").expect("a listener");
    let port = server.local_addr().expect("an address").port();
    std::thread::spawn(move || {
        for mut stream in server.incoming().flatten() {
            let mut request = [0; 1024];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 5\r\n\r\nhello");
        }
    });
    port
}

/// The old container was started again a moment ago.
async fn wait_until_served(bench: &Bench, key: &str, version: &str) {
    for _ in 0..100 {
        if bench.served(key).as_deref() == Ok(version) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{key} doesn't serve {version}: {:?}", bench.served(key));
}

#[cfg(unix)]
fn open_to_all(folder: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o777)).expect("permissions");
}

#[cfg(not(unix))]
fn open_to_all(_: &Path) {}

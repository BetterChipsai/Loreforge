//! Listed modules on a real Docker (ADR-163): a tiny test module (`tests/module`) goes through
//! install, update, a failed update and uninstall, by the manager's own commands.
//!
//! It needs a Docker daemon on this machine, so it is ignored by default; `cargo xtask rag-ci` runs
//! it, and by hand:
//!
//! `cargo test -p loreforge-modman --test docker -- --ignored --nocapture`
//!
//! The manager runs images from Loreforge's repository only, and there is no setting for another
//! one. Here a wrapper around the Docker CLI puts a registry on this machine in its place, in the
//! commands and in what they print. Everything the test makes carries its own project name and is
//! removed at the end.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use loreforge_modman::docker::{Context, DockerCli, Invocation, LineSink, Output, Project, RunError, Runner};
use loreforge_modman::listed::{Patience, host_target};
use loreforge_modman::manager::{Error, Gpu, Job, JobState, Manager, ModuleState, ModuleStatus, Settings};
use loreforge_modman::manifest::MANIFEST;
use loreforge_modman::rules::{self, Folder};
use loreforge_modman::store::{self, Refused, SignedFile, Store};
use loreforge_release::manifest::Target;
use loreforge_release::modules::OWN_REPOSITORY;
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

/// The Docker CLI with the registry of the test in place of Loreforge's repository.
struct LocalRegistry {
    docker: DockerCli,
    repository: String,
}

impl Runner for LocalRegistry {
    async fn run(&self, invocation: &Invocation, on_line: LineSink<'_>) -> Result<Output, RunError> {
        let mut invocation = invocation.clone();
        for arg in &mut invocation.argv {
            *arg = arg.replace(&format!("{OWN_REPOSITORY}@"), &format!("{}@", self.repository));
        }
        let mut output = self.docker.run(&invocation, on_line).await?;
        output.stdout = output
            .stdout
            .replace(&format!("{}@", self.repository), &format!("{OWN_REPOSITORY}@"));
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
    repository: String,
    owner: Signer,
    state: tempfile::TempDir,
}

impl Bench {
    fn start() -> Self {
        let name = format!("lf-modman-test-{}", std::process::id());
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
        let repository = format!("{}/loreforge", port.lines().next().expect("a port"));
        let bench = Self {
            project,
            repository,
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
        let tag = format!("{}:{version}", self.repository);
        let context = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/module");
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
        self.project.images.push(format!("{}@{digest}", self.repository));
        format!("{OWN_REPOSITORY}@{digest}")
    }

    fn manager(&self, folders: Vec<Folder>) -> Arc<Manager<LocalRegistry>> {
        let settings = Settings {
            project: Project::new(&self.project.name),
            hostname: None,
            gpu: Gpu::Off,
            ctx: Context {
                compose_dir: PathBuf::from("/nonexistent"),
                vars: Vec::new(),
            },
            tokens: Vec::new(),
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
            repository: self.repository.clone(),
        };
        Manager::new(runner, &MANIFEST, settings)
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
    let listed = status.listed.as_ref().expect("a listed module");
    listed.installed_version.clone().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Docker daemon; `cargo xtask rag-ci` runs it"]
async fn a_module_goes_through_its_whole_life() {
    let mut bench = Bench::start();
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
        manager.install_listed("smoke", Some(&token())).await,
        Err(Error::UnknownModule)
    ));
    manager.store().accept(&first).expect("accepted");

    // Install: pulled by digest, downloaded, started, and Loreforge reaches it.
    let started = manager.install_listed("smoke", Some(&token())).await;
    let (job, status) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert_eq!(
        (status.state, version(&status).as_str()),
        (ModuleState::Installed, "1.0.0")
    );
    let listed = status.listed.expect("a listed module");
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
    let started = manager.install_listed("other", Some(&token())).await;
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
    let started = manager.uninstall_listed("other", true, true).await;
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
    let started = manager.update_listed("smoke", Some(&token())).await;
    let (job, status) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert_eq!(version(&status), "1.1.0");
    assert_eq!(bench.served("smoke").as_deref(), Ok("1.1.0"));
    assert_eq!(
        bench.exec(&smoke, &["cat", "/data/versions"]).as_deref(),
        Ok("1.0.0\n1.1.0")
    );
    let local = |image: &str| image.replace(OWN_REPOSITORY, &bench.repository);
    assert!(try_docker(&["image", "inspect", &local(&one)]).is_err());
    let running = docker(&["container", "inspect", "--format", "{{.Id}}", &smoke]);

    // A version that doesn't start: the one that ran before is back, and the DM sees why.
    manager
        .store()
        .accept(&bench.owner.release("1.2.0", &list(&broken, "1.2.0")))
        .expect("accepted");
    let started = manager.update_listed("smoke", Some(&token())).await;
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
    let started = manager.uninstall_listed("smoke", false, true).await;
    let (job, status) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert_eq!(status.state, ModuleState::NotInstalled);
    assert!(status.library.present && !status.models.present);
    assert_eq!(bench.project.volumes(), [format!("{smoke}_data")]);
    assert!(bench.project.networks().is_empty());
    let started = manager.uninstall_listed("smoke", true, true).await;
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
    let started = manager.install_listed("smoke", Some(&token())).await;
    let (job, status) = done(&manager, started).await;
    assert_eq!(job.state, JobState::Succeeded, "{:?}", job.error);
    assert!(status.library.host_folder);
    let started = manager.uninstall_listed("smoke", true, true).await;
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

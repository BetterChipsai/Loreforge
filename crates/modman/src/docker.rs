//! The only Docker commands the manager runs (ADR-152). Each [`Op`] turns into one fixed command
//! line; nothing from a request reaches it except the module's token, which goes in the
//! environment of `compose up`.

use std::collections::VecDeque;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};

use crate::manifest::{Component, Module, Volume};

/// A compose project name as Compose normalizes it. Docker names the project's volumes
/// `<project>_<volume>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project(String);

impl Project {
    pub fn new(name: &str) -> Option<Self> {
        let mut chars = name.chars();
        let first_ok = chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        let rest_ok = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
        (first_ok && rest_ok && name.len() <= 64).then(|| Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn volume(&self, volume: &Volume) -> String {
        format!("{}_{}", self.0, volume.name)
    }

    /// A project network, as Compose names it.
    pub fn network(&self, name: &str) -> String {
        format!("{}_{name}", self.0)
    }

    /// The temporary container for one download, so a leftover one can be removed by name.
    pub fn helper(&self, purpose: &str) -> String {
        format!("{}-modman-{purpose}", self.0)
    }
}

impl fmt::Display for Project {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A module's secret. It never appears in a command line, a log or a reply.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    /// 32 to 256 characters from `[A-Za-z0-9._~-]`.
    pub fn new(value: &str) -> Option<Self> {
        let ok = (32..=256).contains(&value.len())
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-'));
        ok.then(|| Self(value.to_owned()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// A host folder that replaces a named volume (`RAG_PDF_DIR`, `RAG_MODELS_DIR`). Docker reads the
/// path on the host, so only an absolute Unix path works from inside this container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDir(String);

impl HostDir {
    pub fn new(path: &str) -> Result<Self, String> {
        if !path.starts_with('/') {
            return Err(format!("{path:?} must be an absolute path on the Docker host"));
        }
        if path.chars().any(|c| c == ',' || c == '=' || c.is_control()) {
            return Err(format!(
                "{path:?} may not contain a comma, '=' or control characters"
            ));
        }
        Ok(Self(path.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The one command an owner runs by hand once, to move an existing Sourcebooks install onto the
/// shared model server (ADR-155): it names the services and `--no-deps` keeps compose from
/// recreating `rag` (whose token isn't in `.env` for an install made in the app). The web card,
/// the README and the changelog print exactly this text; the GPU form puts `-f docker-compose.yml
/// -f modules/dnd-rag/compose.gpu.yml` after `docker compose`. `module-manager` starts without a
/// profile (ADR-158), so only `rag` is named.
pub const UPGRADE_COMMAND: &str =
    "docker compose --profile rag up -d --build --no-deps module-manager rag-ollama loreforge";

/// Everything the commands need besides the [`Op`]: where the compose files are, and the settings
/// the compose file reads.
#[derive(Debug, Clone)]
pub struct Context {
    /// Holds `docker-compose.yml` and `modules/dnd-rag` from the same checkout.
    pub compose_dir: PathBuf,
    /// The compose file's variables passed on as they are: host folders and limits.
    pub vars: Vec<(&'static str, String)>,
}

impl Context {
    pub fn var(&self, name: &str) -> Option<&str> {
        self.vars
            .iter()
            .find(|(var, _)| *var == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn host_dir(&self, volume: &Volume) -> Option<&str> {
        volume.host_dir_var.and_then(|var| self.var(var))
    }

    fn compose_file(&self) -> PathBuf {
        self.compose_dir.join("docker-compose.yml")
    }

    fn gpu_file(&self) -> PathBuf {
        self.compose_dir.join("modules/dnd-rag/compose.gpu.yml")
    }
}

/// The template of `docker inspect` for [`Op::Inspect`]: the image, whether the container asked
/// for a GPU, and its networks with their aliases. Fixed text, never built from a request.
pub const INSPECT_FORMAT: &str = "{\"image\":{{json .Config.Image}},\"gpu\":{{if .HostConfig.DeviceRequests}}true{{else}}false{{end}},\"networks\":{{json .NetworkSettings.Networks}}}";

/// The closed set of commands.
#[derive(Debug, Clone)]
pub enum Op {
    /// `docker info`: is the daemon there, and does it have an NVIDIA runtime?
    Info,
    /// The labels of this container, for its compose project.
    Labels {
        container: String,
    },
    /// The containers of the manifest's services in the project.
    Ps {
        profiles: Vec<&'static str>,
    },
    /// The names of the project's volumes.
    Volumes,
    /// `docker inspect` of an existing container of a component, with a fixed template. Read only;
    /// the name comes from `compose ps`, never from a request.
    Inspect {
        container: String,
    },
    ImageExists {
        image: &'static str,
    },
    Build {
        module: &'static Module,
    },
    Pull {
        module: &'static Module,
        components: Vec<&'static Component>,
    },
    /// `compose up --no-start`: the containers, networks and volumes, created as Compose would.
    Create {
        module: &'static Module,
        services: Vec<&'static str>,
        gpu: bool,
        /// The module's secret, for a module with a `token_env`.
        token: Option<Secret>,
    },
    /// The module's downloads in a temporary container that can reach the internet.
    FetchModels {
        module: &'static Module,
    },
    /// The model of a module ([`Module::language_model`]), pulled into the component's model
    /// volume by a temporary model server on the default network. The pull is skipped when the
    /// model is there.
    PullModel {
        component: &'static Component,
        model: &'static str,
    },
    Up {
        module: &'static Module,
        services: Vec<&'static str>,
        gpu: bool,
        token: Option<Secret>,
    },
    Remove {
        module: &'static Module,
        services: Vec<&'static str>,
    },
    RemoveHelper {
        name: String,
    },
    RemoveVolume {
        name: String,
    },
    RemoveImage {
        image: &'static str,
    },
}

impl Op {
    /// The step it belongs to, for the fake runner in tests and for logs.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Labels { .. } => "labels",
            Self::Ps { .. } => "ps",
            Self::Volumes => "volumes",
            Self::Inspect { .. } => "inspect",
            Self::ImageExists { .. } => "image_exists",
            Self::Build { .. } => "build",
            Self::Pull { .. } => "pull",
            Self::Create { .. } => "create",
            Self::FetchModels { .. } => "fetch_models",
            Self::PullModel { .. } => "pull_model",
            Self::Up { .. } => "up",
            Self::Remove { .. } => "remove",
            Self::RemoveHelper { .. } => "remove_helper",
            Self::RemoveVolume { .. } => "remove_volume",
            Self::RemoveImage { .. } => "remove_image",
        }
    }

    /// How long it may take before it is stopped.
    pub fn timeout(&self) -> Duration {
        let minutes = |m: u64| Duration::from_secs(m * 60);
        match self {
            Self::Info
            | Self::Labels { .. }
            | Self::Ps { .. }
            | Self::Volumes
            | Self::Inspect { .. }
            | Self::ImageExists { .. }
            | Self::RemoveHelper { .. }
            | Self::RemoveVolume { .. } => minutes(1),
            Self::Remove { .. } | Self::RemoveImage { .. } | Self::Create { .. } => minutes(5),
            // `up --wait` waits up to 10 minutes for the service's health check itself.
            Self::Up { .. } => minutes(15),
            Self::Pull { .. } => minutes(60),
            Self::Build { .. } | Self::FetchModels { .. } | Self::PullModel { .. } => minutes(180),
        }
    }

    /// Whether its whole standard output is kept for parsing.
    pub fn captures(&self) -> bool {
        matches!(
            self,
            Self::Info
                | Self::Labels { .. }
                | Self::Ps { .. }
                | Self::Volumes
                | Self::Inspect { .. }
                | Self::ImageExists { .. }
        )
    }

    /// The command line after `docker`.
    pub fn argv(&self, project: &Project, ctx: &Context) -> Vec<String> {
        let compose = |profiles: &[&str], gpu: bool| {
            let mut args: Vec<String> = vec![
                "compose".into(),
                "--ansi".into(),
                "never".into(),
                "--project-name".into(),
                project.as_str().into(),
                "--project-directory".into(),
                ctx.compose_dir.display().to_string(),
                "--file".into(),
                ctx.compose_file().display().to_string(),
            ];
            if gpu {
                args.extend(["--file".into(), ctx.gpu_file().display().to_string()]);
            }
            for profile in profiles {
                args.extend(["--profile".into(), (*profile).into()]);
            }
            args
        };
        let strs = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        match self {
            Self::Info => strs(&["info", "--format", "{{json .}}"]),
            Self::Labels { container } => strs(&[
                "container",
                "inspect",
                "--format",
                "{{json .Config.Labels}}",
                container,
            ]),
            Self::Ps { profiles } => {
                let mut args = compose(profiles, false);
                args.extend(strs(&["ps", "--all", "--format", "json"]));
                args
            }
            Self::Volumes => strs(&[
                "volume",
                "ls",
                "--quiet",
                "--filter",
                &format!("label=com.docker.compose.project={project}"),
            ]),
            Self::Inspect { container } => {
                strs(&["container", "inspect", "--format", INSPECT_FORMAT, container])
            }
            Self::ImageExists { image } => strs(&["image", "inspect", "--format", "{{.Id}}", image]),
            Self::Build { module } => {
                let mut args = compose(&[module.profile], false);
                args.extend(strs(&["--progress", "plain", "build"]));
                args.extend(strs(module.build));
                args
            }
            Self::Pull { module, components } => {
                let mut args = compose(&[module.profile], false);
                args.extend(strs(&["--progress", "plain", "pull"]));
                args.extend(components.iter().map(|c| c.service.to_owned()));
                args
            }
            Self::Create {
                module,
                services,
                gpu,
                ..
            } => {
                let mut args = compose(&[module.profile], *gpu);
                args.extend(strs(&[
                    "--progress",
                    "plain",
                    "up",
                    "--no-start",
                    "--no-build",
                    "--no-recreate",
                    "--pull",
                    "never",
                ]));
                args.extend(strs(services));
                args
            }
            Self::FetchModels { module } => {
                let (Some(fetch), Some(image)) = (&module.fetch, module.image) else {
                    return Vec::new();
                };
                let mut args = strs(&["run", "--rm", "--name"]);
                args.push(project.helper(&format!("{}-models", module.key)));
                args.extend(strs(&["--label", &format!("loreforge.module={}", module.key)]));
                for (name, value) in fetch.env {
                    args.extend(["--env".into(), format!("{name}={value}")]);
                }
                args.push("--mount".into());
                args.push(mount(project, ctx, fetch.volume, fetch.target));
                args.push(image.into());
                args.extend(strs(fetch.command));
                args
            }
            Self::PullModel { component, model } => {
                let (Some(target), Some(volume)) = (component.model_target, component.models.first()) else {
                    return Vec::new();
                };
                // The image's own server, started to list and to pull, and stopped with the
                // container. A model that is listed already is not pulled, so a host that has it
                // needs no registry. The model is the script's `$0`, never part of its text.
                let script = "ollama serve >/dev/null 2>&1 & \
                              i=0; until ollama list >/dev/null 2>&1; do \
                              i=$((i+1)); [ \"$i\" -ge 60 ] && exit 1; sleep 1; done; \
                              if ollama list | awk -v m=\"$0\" 'NR>1 && $1==m {f=1} END {exit !f}'; \
                              then exit 0; fi; \
                              exec ollama pull \"$0\"";
                let mut args = strs(&["run", "--rm", "--name"]);
                args.push(project.helper(&format!("{}-model", component.key)));
                args.extend(strs(&["--label", &format!("loreforge.module={}", component.key)]));
                args.push("--mount".into());
                args.push(mount(project, ctx, volume, target));
                args.extend(strs(&[
                    "--entrypoint",
                    "/bin/sh",
                    component.image,
                    "-c",
                    script,
                    model,
                ]));
                args
            }
            Self::Up {
                module,
                services,
                gpu,
                ..
            } => {
                let mut args = compose(&[module.profile], *gpu);
                args.extend(strs(&[
                    "--progress",
                    "plain",
                    "up",
                    "--detach",
                    "--no-build",
                    "--no-recreate",
                    "--pull",
                    "never",
                    "--wait",
                    "--wait-timeout",
                    "600",
                ]));
                args.extend(strs(services));
                args
            }
            Self::Remove { module, services } => {
                let mut args = compose(&[module.profile], false);
                args.extend(strs(&["--progress", "plain", "rm", "--stop", "--force"]));
                args.extend(strs(services));
                args
            }
            Self::RemoveHelper { name } => strs(&["container", "rm", "--force", name]),
            Self::RemoveVolume { name } => strs(&["volume", "rm", name]),
            Self::RemoveImage { image } => strs(&["image", "rm", image]),
        }
    }

    /// The environment it runs with, on top of the fixed one: the compose file's variables, and
    /// the module's token where containers are created from it.
    pub fn env(&self, ctx: &Context) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = Vec::new();
        let compose = matches!(
            self,
            Self::Ps { .. }
                | Self::Build { .. }
                | Self::Pull { .. }
                | Self::Create { .. }
                | Self::Up { .. }
                | Self::Remove { .. }
        );
        if compose {
            env.extend(
                ctx.vars
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), value.clone())),
            );
        }
        if let Self::Create { module, token, .. } | Self::Up { module, token, .. } = self
            && let (Some(var), Some(token)) = (module.token_env, token)
        {
            env.push((var.to_owned(), token.expose().to_owned()));
        }
        env
    }
}

fn mount(project: &Project, ctx: &Context, volume: &Volume, target: &str) -> String {
    match ctx.host_dir(volume) {
        Some(dir) => format!("type=bind,src={dir},dst={target}"),
        None => format!("type=volume,src={},dst={target}", project.volume(volume)),
    }
}

/// One command, ready to run.
#[derive(Debug, Clone)]
pub struct Invocation {
    pub kind: &'static str,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub timeout: Duration,
    pub capture: bool,
}

impl Invocation {
    pub fn new(op: &Op, project: &Project, ctx: &Context) -> Self {
        Self {
            kind: op.kind(),
            argv: op.argv(project, ctx),
            env: op.env(ctx),
            timeout: op.timeout(),
            capture: op.captures(),
        }
    }
}

/// What a command left behind.
#[derive(Debug, Clone, Default)]
pub struct Output {
    /// `None` when it was killed by a signal.
    pub code: Option<i32>,
    /// Standard output, for the commands that [capture](Op::captures) it.
    pub stdout: String,
    /// Its last lines (both streams), for the error a DM sees.
    pub tail: Vec<String>,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("could not start docker: {0}")]
    Spawn(std::io::Error),
    #[error("docker did not finish in time")]
    Timeout,
    #[error("could not read docker's output: {0}")]
    Read(std::io::Error),
}

/// Called with every line a command prints, for progress.
pub type LineSink<'a> = &'a (dyn Fn(&str) + Send + Sync);

/// Runs commands: the Docker CLI in production, a fake in tests.
pub trait Runner: Send + Sync + 'static {
    fn run(
        &self,
        invocation: &Invocation,
        on_line: LineSink<'_>,
    ) -> impl Future<Output = Result<Output, RunError>> + Send;
}

/// The lines kept for an error.
const TAIL_LINES: usize = 20;
/// The longest line kept.
const LINE_CHARS: usize = 300;
/// The most standard output kept for parsing.
const CAPTURE_BYTES: usize = 4 * 1024 * 1024;

/// The Docker CLI, with a clean environment: only what it needs, so nothing from this container
/// leaks into a compose file's interpolation.
#[derive(Debug, Clone)]
pub struct DockerCli {
    pub program: PathBuf,
    /// `PATH`, `HOME`, `DOCKER_CONFIG`, `DOCKER_HOST`, as this process has them.
    pub base_env: Vec<(String, String)>,
}

impl DockerCli {
    pub fn from_env() -> Self {
        let base_env = ["PATH", "HOME", "DOCKER_CONFIG", "DOCKER_HOST"]
            .into_iter()
            .filter_map(|name| std::env::var(name).ok().map(|value| (name.to_owned(), value)))
            .collect();
        Self {
            program: PathBuf::from("docker"),
            base_env,
        }
    }
}

impl Runner for DockerCli {
    async fn run(&self, invocation: &Invocation, on_line: LineSink<'_>) -> Result<Output, RunError> {
        tracing::debug!(kind = invocation.kind, argv = ?invocation.argv, "docker");
        let mut child = tokio::process::Command::new(&self.program)
            .args(&invocation.argv)
            .env_clear()
            .envs(self.base_env.iter().map(|(k, v)| (k, v)))
            .envs(invocation.env.iter().map(|(k, v)| (k, v)))
            .current_dir(Path::new("/"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(RunError::Spawn)?;
        let tail = Arc::new(Mutex::new(VecDeque::with_capacity(TAIL_LINES)));
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let capture = invocation.capture;
        let work = async {
            let (out, err) = tokio::join!(
                pump(stdout, capture, &tail, on_line),
                pump(stderr, false, &tail, on_line)
            );
            let status = child.wait().await.map_err(RunError::Read)?;
            let stdout = out.map_err(RunError::Read)?;
            err.map_err(RunError::Read)?;
            Ok::<_, RunError>((status, stdout))
        };
        let (status, stdout) = tokio::time::timeout(invocation.timeout, work)
            .await
            .map_err(|_| RunError::Timeout)??;
        let tail = tail
            .lock()
            .map(|t| t.iter().cloned().collect())
            .unwrap_or_default();
        Ok(Output {
            code: status.code(),
            stdout,
            tail,
        })
    }
}

/// Reads one stream to its end: every line goes to `on_line` and the tail, and with `capture` the
/// whole text is returned.
async fn pump<R: AsyncRead + Unpin>(
    stream: Option<R>,
    capture: bool,
    tail: &Mutex<VecDeque<String>>,
    on_line: LineSink<'_>,
) -> std::io::Result<String> {
    let Some(mut stream) = stream else {
        return Ok(String::new());
    };
    let mut captured: Vec<u8> = Vec::new();
    let mut line: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        if capture && captured.len() < CAPTURE_BYTES {
            captured.extend_from_slice(&buf[..n.min(CAPTURE_BYTES - captured.len())]);
        }
        for &byte in &buf[..n] {
            // Progress bars rewrite their line with a carriage return.
            if byte == b'\n' || byte == b'\r' {
                emit(&mut line, tail, on_line);
            } else if line.len() < 4 * LINE_CHARS {
                line.push(byte);
            }
        }
    }
    emit(&mut line, tail, on_line);
    Ok(String::from_utf8_lossy(&captured).into_owned())
}

fn emit(line: &mut Vec<u8>, tail: &Mutex<VecDeque<String>>, on_line: LineSink<'_>) {
    let text = clean_line(&String::from_utf8_lossy(line));
    line.clear();
    if text.is_empty() {
        return;
    }
    on_line(&text);
    if let Ok(mut tail) = tail.lock() {
        if tail.len() == TAIL_LINES {
            tail.pop_front();
        }
        tail.push_back(text);
    }
}

/// A line without terminal escapes or control characters, at most [`LINE_CHARS`] long.
pub fn clean_line(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // CSI: ESC [ parameters final-byte
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        out.push(c);
    }
    let trimmed = out.trim();
    trimmed.chars().take(LINE_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{ASSISTANT_MODEL, LANGUAGE_MODEL, MANIFEST, OLLAMA_IMAGE};

    fn ctx(vars: &[(&'static str, &str)]) -> Context {
        Context {
            compose_dir: PathBuf::from("/opt/loreforge/compose"),
            vars: vars.iter().map(|(k, v)| (*k, (*v).to_owned())).collect(),
        }
    }

    fn project() -> Project {
        Project::new("loreforge").expect("valid")
    }

    fn token() -> Secret {
        Secret::new(&"ab".repeat(32)).expect("valid")
    }

    const COMPOSE: &str = "compose --ansi never --project-name loreforge --project-directory \
        /opt/loreforge/compose --file /opt/loreforge/compose/docker-compose.yml";

    #[test]
    fn project_names_follow_compose() {
        assert!(Project::new("loreforge").is_some());
        assert!(Project::new("my_wiki-2").is_some());
        for bad in ["", "Loreforge", "-x", "_x", "a b", "a/b", "a;b", "ä"] {
            assert!(Project::new(bad).is_none(), "{bad}");
        }
        assert_eq!(
            project().helper("sourcebooks-models"),
            "loreforge-modman-sourcebooks-models"
        );
    }

    #[test]
    fn secrets_and_host_dirs_are_checked() {
        assert!(Secret::new(&"a".repeat(31)).is_none());
        assert!(Secret::new(&"a".repeat(32)).is_some());
        assert!(Secret::new(&format!("{}$", "a".repeat(32))).is_none());
        assert!(Secret::new(&format!("{} ", "a".repeat(32))).is_none());
        assert_eq!(format!("{:?}", token()), "Secret(..)");
        assert!(HostDir::new("/srv/books").is_ok());
        for bad in ["books", "./books", "C:\\books", "/a,b", "/a=b", "/a\nb"] {
            assert!(HostDir::new(bad).is_err(), "{bad}");
        }
    }

    /// Every command line, as Docker gets it.
    #[test]
    fn command_lines() {
        let sourcebooks = MANIFEST.module("sourcebooks").expect("in the manifest");
        let ollama = MANIFEST.component("ollama").expect("in the manifest");
        let ctx = ctx(&[("RAG_MAX_UPLOAD_MB", "1536")]);
        let line = |op: Op| op.argv(&project(), &ctx).join(" ");
        let services = vec!["rag", "rag-ollama"];
        assert_eq!(line(Op::Info), "info --format {{json .}}");
        assert_eq!(
            line(Op::Labels {
                container: "abc123".into()
            }),
            "container inspect --format {{json .Config.Labels}} abc123"
        );
        assert_eq!(
            line(Op::Ps {
                profiles: vec!["rag"]
            }),
            format!("{COMPOSE} --profile rag ps --all --format json")
        );
        assert_eq!(
            line(Op::Volumes),
            "volume ls --quiet --filter label=com.docker.compose.project=loreforge"
        );
        assert_eq!(
            line(Op::Build { module: sourcebooks }),
            format!("{COMPOSE} --profile rag --progress plain build rag")
        );
        assert_eq!(
            line(Op::Pull {
                module: sourcebooks,
                components: vec![ollama]
            }),
            format!("{COMPOSE} --profile rag --progress plain pull rag-ollama")
        );
        assert_eq!(
            line(Op::Create {
                module: sourcebooks,
                services: services.clone(),
                gpu: true,
                token: Some(token())
            }),
            format!(
                "{COMPOSE} --file /opt/loreforge/compose/modules/dnd-rag/compose.gpu.yml --profile rag \
                 --progress plain up --no-start --no-build --no-recreate --pull never rag rag-ollama"
            )
        );
        assert_eq!(
            line(Op::FetchModels { module: sourcebooks }),
            "run --rm --name loreforge-modman-sourcebooks-models --label loreforge.module=sourcebooks \
             --env ALLOW_NETWORK=1 --env HF_HUB_OFFLINE=0 --env TRANSFORMERS_OFFLINE=0 \
             --mount type=volume,src=loreforge_rag-models,dst=/models loreforge-rag:local \
             python -m scripts.fetch_models"
        );
        let pull = Op::PullModel {
            component: ollama,
            model: LANGUAGE_MODEL,
        }
        .argv(&project(), &ctx);
        assert_eq!(
            pull[..9].join(" "),
            "run --rm --name loreforge-modman-ollama-model --label loreforge.module=ollama --mount \
             type=volume,src=loreforge_rag-ollama,dst=/root/.ollama --entrypoint"
        );
        assert_eq!(pull[9..11], ["/bin/sh", OLLAMA_IMAGE]);
        assert_eq!(pull[11], "-c");
        // The model is an argument of the script, never part of it.
        assert!(!pull[12].contains("inkling"));
        // The script lists first and pulls only what isn't there.
        assert!(pull[12].contains("ollama list | awk") && pull[12].contains("exit 0"));
        assert_eq!(pull[13], LANGUAGE_MODEL);
        assert_eq!(pull.len(), 14);
        assert_eq!(
            line(Op::Up {
                module: sourcebooks,
                services: services.clone(),
                gpu: false,
                token: Some(token())
            }),
            format!(
                "{COMPOSE} --profile rag --progress plain up --detach --no-build --no-recreate --pull never \
                 --wait --wait-timeout 600 rag rag-ollama"
            )
        );
        assert_eq!(
            line(Op::Remove {
                module: sourcebooks,
                services: vec!["rag"]
            }),
            format!("{COMPOSE} --profile rag --progress plain rm --stop --force rag")
        );
        assert_eq!(
            line(Op::RemoveHelper {
                name: "loreforge-modman-ollama-model".into()
            }),
            "container rm --force loreforge-modman-ollama-model"
        );
        assert_eq!(
            line(Op::RemoveVolume {
                name: "loreforge_rag-state".into()
            }),
            "volume rm loreforge_rag-state"
        );
        assert_eq!(
            line(Op::RemoveImage {
                image: "loreforge-rag:local"
            }),
            "image rm loreforge-rag:local"
        );
    }

    #[test]
    fn host_folders_are_bind_mounted() {
        let sourcebooks = MANIFEST.module("sourcebooks").expect("in the manifest");
        let ctx = ctx(&[("RAG_MODELS_DIR", "/srv/models")]);
        let argv = Op::FetchModels { module: sourcebooks }.argv(&project(), &ctx);
        assert!(argv.contains(&"type=bind,src=/srv/models,dst=/models".to_owned()));
    }

    #[test]
    fn the_token_is_only_in_the_environment_of_create_and_up() {
        let sourcebooks = MANIFEST.module("sourcebooks").expect("in the manifest");
        let ctx = ctx(&[("RAG_PDF_DIR", "/srv/books")]);
        let up = Op::Up {
            module: sourcebooks,
            services: vec!["rag"],
            gpu: false,
            token: Some(token()),
        };
        assert!(!up.argv(&project(), &ctx).join(" ").contains(token().expose()));
        assert_eq!(
            up.env(&ctx),
            [
                ("RAG_PDF_DIR".to_owned(), "/srv/books".to_owned()),
                ("RAG_TOKEN".to_owned(), token().expose().to_owned())
            ]
        );
        assert!(!format!("{up:?}").contains(token().expose()));
        assert!(
            Op::Build { module: sourcebooks }
                .env(&ctx)
                .iter()
                .all(|(k, _)| k != "RAG_TOKEN")
        );
        assert!(Op::Info.env(&ctx).is_empty());
        assert!(Op::FetchModels { module: sourcebooks }.env(&ctx).is_empty());
    }

    #[test]
    fn a_module_without_a_token_env_takes_no_token() {
        let assistant = MANIFEST.module("assistant").expect("in the manifest");
        let ctx = ctx(&[]);
        let up = Op::Up {
            module: assistant,
            services: vec!["assistant", "rag-ollama"],
            gpu: false,
            token: Some(token()),
        };
        // Even a token that is passed never reaches the environment of a module without one.
        assert!(up.env(&ctx).is_empty());
        let create = Op::Create {
            module: assistant,
            services: vec!["assistant", "rag-ollama"],
            gpu: false,
            token: None,
        };
        assert!(create.env(&ctx).is_empty());
        let line = create.argv(&project(), &ctx).join(" ");
        assert_eq!(
            line,
            format!(
                "{COMPOSE} --profile assistant --progress plain up --no-start --no-build --no-recreate \
                 --pull never assistant rag-ollama"
            )
        );
    }

    /// An existing model server is never recreated (its GPU settings would be lost), and no
    /// command stops compose from starting what a service needs.
    #[test]
    fn up_and_create_never_recreate_and_never_skip_dependencies() {
        let ctx = ctx(&[]);
        for module in MANIFEST.modules {
            for op in [
                Op::Create {
                    module,
                    services: vec![],
                    gpu: true,
                    token: Some(token()),
                },
                Op::Up {
                    module,
                    services: vec![],
                    gpu: true,
                    token: Some(token()),
                },
            ] {
                let argv = op.argv(&project(), &ctx);
                assert!(argv.contains(&"--no-recreate".to_owned()), "{}", op.kind());
                assert!(!argv.contains(&"--no-deps".to_owned()), "{}", op.kind());
                assert!(!argv.contains(&"--force-recreate".to_owned()), "{}", op.kind());
            }
        }
    }

    #[test]
    fn docker_op_argv_have_no_request_text() {
        // The only text that varies is a container name taken from `compose ps`, and it is the
        // last word; the template is a constant.
        let ctx = ctx(&[]);
        let argv = Op::Inspect {
            container: "wiki-rag-ollama-1".into(),
        }
        .argv(&project(), &ctx);
        assert_eq!(
            argv,
            [
                "container",
                "inspect",
                "--format",
                INSPECT_FORMAT,
                "wiki-rag-ollama-1"
            ]
        );
        assert!(
            INSPECT_FORMAT.contains(".Config.Image") && INSPECT_FORMAT.contains(".NetworkSettings.Networks")
        );
        assert!(
            Op::Inspect {
                container: String::new()
            }
            .captures()
        );
        assert!(
            Op::Inspect {
                container: String::new()
            }
            .env(&ctx)
            .is_empty()
        );
        assert_eq!(
            Op::Inspect {
                container: String::new()
            }
            .kind(),
            "inspect"
        );
    }

    #[test]
    fn the_assistant_pulls_its_own_model_into_the_shared_volume() {
        let ollama = MANIFEST.component("ollama").expect("in the manifest");
        let argv = Op::PullModel {
            component: ollama,
            model: ASSISTANT_MODEL,
        }
        .argv(&project(), &ctx(&[]));
        assert_eq!(argv.last().map(String::as_str), Some(ASSISTANT_MODEL));
        assert!(argv.contains(&"type=volume,src=loreforge_rag-ollama,dst=/root/.ollama".to_owned()));
    }

    /// The helper's script against a stand-in `ollama`: a model that is listed isn't pulled, so
    /// a host with the model needs no registry; one that is missing is pulled.
    #[cfg(unix)]
    #[test]
    fn pull_is_skipped_when_the_model_is_present_and_the_registry_is_down() {
        let ollama = MANIFEST.component("ollama").expect("in the manifest");
        let argv = Op::PullModel {
            component: ollama,
            model: ASSISTANT_MODEL,
        }
        .argv(&project(), &ctx(&[]));
        let script = &argv[argv.len() - 2];
        let run = |listed: &str| {
            let dir = tempfile::tempdir().expect("temp dir");
            let bin = dir.path().join("ollama");
            // `pull` fails like a registry that can't be reached, and leaves a mark.
            std::fs::write(
                &bin,
                format!(
                    "#!/bin/sh\ncase \"$1\" in\n serve) exec sleep 30;;\n \
                     list) printf 'NAME ID SIZE MODIFIED\\n{listed}\\n';;\n \
                     pull) touch '{}/pulled'; echo 'registry unreachable' >&2; exit 1;;\nesac\n",
                    dir.path().display()
                ),
            )
            .expect("a stand-in");
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("mode");
            }
            let status = std::process::Command::new("/bin/sh")
                .args(["-c", script, ASSISTANT_MODEL])
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
                .status()
                .expect("runs");
            (status.code(), dir.path().join("pulled").exists())
        };
        assert_eq!(run(&format!("{ASSISTANT_MODEL} abc 9GB now")), (Some(0), false));
        // Another model, or the same name as a prefix, is not the model.
        assert_eq!(run("other:1b abc 1GB now"), (Some(1), true));
        assert_eq!(run(&format!("{ASSISTANT_MODEL}-x abc 9GB now")), (Some(1), true));
    }

    #[test]
    fn upgrade_command_names_services_and_never_a_bare_up() {
        assert!(UPGRADE_COMMAND.contains("--no-deps"));
        assert!(UPGRADE_COMMAND.ends_with("module-manager rag-ollama loreforge"));
        // `up -d` is never the end of the line, and `rag` isn't named.
        assert!(!UPGRADE_COMMAND.ends_with("up -d"));
        let services = UPGRADE_COMMAND
            .split("--no-deps")
            .nth(1)
            .expect("services follow");
        assert!(!services.split_whitespace().any(|word| word == "rag"));
        assert!(UPGRADE_COMMAND.find("--no-deps") > UPGRADE_COMMAND.find("up -d"));
    }

    #[test]
    fn the_network_has_the_projects_name() {
        assert_eq!(project().network("ollama-gateway"), "loreforge_ollama-gateway");
    }

    #[test]
    fn lines_lose_escapes_and_control_characters() {
        assert_eq!(clean_line("\u{1b}[32m 45% done\u{1b}[0m\t"), "45% done");
        assert_eq!(clean_line(&"x".repeat(1000)).len(), LINE_CHARS);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_cli_runner_reads_both_streams_and_keeps_the_tail() {
        let cli = DockerCli {
            program: PathBuf::from("/bin/sh"),
            base_env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        };
        let invocation = Invocation {
            kind: "test",
            argv: vec![
                "-c".into(),
                "printf 'out1\\nout2'; printf 'a 10%%\\rb 50%%\\n' >&2; echo \"$SECRET\" >&2; exit 3".into(),
            ],
            env: vec![("SECRET".into(), "s3".into())],
            timeout: Duration::from_secs(10),
            capture: true,
        };
        let seen = Mutex::new(Vec::new());
        let sink = |line: &str| seen.lock().expect("not poisoned").push(line.to_owned());
        let output = cli.run(&invocation, &sink).await.expect("runs");
        assert_eq!(output.code, Some(3));
        assert_eq!(output.stdout, "out1\nout2");
        let mut lines = seen.lock().expect("not poisoned").clone();
        lines.sort();
        assert_eq!(lines, ["a 10%", "b 50%", "out1", "out2", "s3"]);
        assert_eq!(output.tail.len(), 5);

        let slow = Invocation {
            argv: vec!["-c".into(), "sleep 5".into()],
            timeout: Duration::from_millis(100),
            ..invocation
        };
        assert!(matches!(cli.run(&slow, &sink).await, Err(RunError::Timeout)));
    }
}

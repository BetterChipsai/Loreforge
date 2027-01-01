//! How a listed module runs (ADR-163): the rules every one gets, whatever its release says, and
//! the only Docker commands the manager runs for them.
//!
//! A module is one container, `<project>-mod-<key>`:
//! - on a private network of its own with no way out, where only Loreforge joins it, and with no
//!   published port. It answers on port [`PORT`] as `mod-<key>`. The network is isolated from the
//!   server too: on a plain internal one, a container reaches whatever listens on the server;
//! - as the user [`USER`], with no capability, no way to gain one, a read-only system and at most
//!   [`PIDS`] processes;
//! - with its own volumes and nothing of the host, except folders the owner of the server names in
//!   `MODULE_FOLDERS`; never the Docker socket;
//! - from exactly the image the signed list names, by digest.
//!
//! What it downloads on install runs in a temporary container that has internet and sees one
//! volume, the models, and never its token.
//!
//! The language model server, which modules share, runs by the same rules with two differences: it
//! is the official Ollama image, which runs as root inside its container (without any capability),
//! and it answers on the port of its image, 11434, without a token. It also joins the network of
//! every module that needs it, as `mod-<key>` there too. So such a module reaches it, and two
//! modules never see each other.
//!
//! A part of Loreforge itself, such as the Assistant, has no container: an empty volume,
//! `<project>-mod-<key>_installed`, says that it is installed and what it needs. A volume, because
//! `docker system prune` removes containers that don't run and networks nothing is on.
//!
//! Plain `docker` commands rather than a compose project: the container that ran before an update
//! is kept, stopped, under another name until the new one is healthy, so going back starts that
//! very container again. The names below come from a [`Key`] and names the shared crate has
//! checked, never from a request; everything the manager made carries the label
//! [`LABEL_PROJECT`], and it touches nothing without it but Loreforge's own container.

use std::time::Duration;

use loreforge_release::modules::{Holds, Key, Kind, Module, Volume};
use serde_json::{Value, json};

use crate::docker::{HostDir, Invocation, Project, Secret};

/// The port every module answers on.
pub const PORT: u16 = 8000;
/// Who a module runs as: not root, and no user of the host. Its image gives its data folders to
/// this user, and so must whoever names a host folder.
pub const USER: &str = "10001:10001";
/// The most processes and threads a module may have.
pub const PIDS: u32 = 2048;
/// The only place besides its volumes a module can write to, in memory.
const TMPFS: &str = "/tmp:rw,noexec,nosuid,nodev,size=1g,mode=1777";
/// How long a module gets to stop.
const STOP_SECONDS: u32 = 30;
/// The variable that carries the token Loreforge sends with every request.
pub const TOKEN_ENV: &str = "MODULE_TOKEN";
/// The health check of the language model server, whose image has none.
const MODEL_SERVER_HEALTH: [&str; 10] = [
    "--health-cmd",
    "ollama list",
    "--health-interval",
    "10s",
    "--health-timeout",
    "5s",
    "--health-start-period",
    "30s",
    "--health-retries",
    "3",
];
/// What downloads a language model, in a container of the model server's image: its own server,
/// started to list and to pull, which ends with the container. A model that is there is not pulled,
/// so a server that has it needs no registry. The model is the script's `$0`, never part of its
/// text.
const PULL_MODEL: &str = "ollama serve >/dev/null 2>&1 & \
    i=0; until ollama list >/dev/null 2>&1; do \
    i=$((i+1)); [ \"$i\" -ge 60 ] && exit 1; sleep 1; done; \
    if ollama list | awk -v m=\"$0\" 'NR>1 && $1==m {f=1} END {exit !f}'; \
    then exit 0; fi; \
    exec ollama pull \"$0\"";
/// Where the manager of release 0.2.0 kept the compose file it installed modules with. Compose
/// writes the folder on what it makes, so this tells those containers from the owner's own.
pub const OLD_COMPOSE_DIR: &str = "/opt/loreforge/compose";
/// The networks it made for them.
pub const OLD_NETWORKS: [&str; 3] = ["rag-gateway", "rag-internal", "ollama-gateway"];

/// The compose project the module belongs to.
pub const LABEL_PROJECT: &str = "loreforge.project";
pub const LABEL_MODULE: &str = "loreforge.module";
/// The module's version.
pub const LABEL_VERSION: &str = "loreforge.version";
/// The command a container was started with ([`Placement::fingerprint`]).
pub const LABEL_RUN: &str = "loreforge.run";
/// What a volume holds: `library` or `models`.
pub const LABEL_HOLDS: &str = "loreforge.holds";
/// A volume's name in its module.
pub const LABEL_VOLUME: &str = "loreforge.volume";
/// The shared parts a module needs: their keys, separated by commas.
pub const LABEL_NEEDS: &str = "loreforge.needs";
/// `modelServer` on what belongs to the language model server, which is no module of its own.
pub const LABEL_KIND: &str = "loreforge.kind";
/// The value of [`LABEL_KIND`].
pub const MODEL_SERVER: &str = "modelServer";
/// The value of [`LABEL_HOLDS`] of the volume that says a part of Loreforge is installed.
pub const MARKER: &str = "nothing";

/// The names of what belongs to one module. `.` and `_` are in no key, so two modules never share
/// one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Names {
    pub project: Project,
    pub key: Key,
}

impl Names {
    pub fn new(project: &Project, key: &Key) -> Self {
        Self {
            project: project.clone(),
            key: key.clone(),
        }
    }

    pub fn container(&self) -> String {
        format!("{}-mod-{}", self.project, self.key)
    }

    /// The container that ran before an update, until the new one is healthy.
    pub fn previous(&self) -> String {
        format!("{}.previous", self.container())
    }

    /// The temporary container of a download.
    pub fn download(&self) -> String {
        format!("{}.download", self.container())
    }

    pub fn network(&self) -> String {
        self.container()
    }

    pub fn volume(&self, name: &str) -> String {
        format!("{}_{name}", self.container())
    }

    /// The name it is reached by, on its own network and, for the model server, on those of the
    /// modules that need it.
    pub fn host(&self) -> String {
        format!("mod-{}", self.key)
    }

    /// Where Loreforge reaches the module.
    pub fn address(&self) -> String {
        format!("http://{}:{PORT}", self.host())
    }

    /// The volume that says this part of Loreforge is installed.
    pub fn marker(&self) -> String {
        self.volume("installed")
    }
}

/// A folder of the server the owner put in place of a module's volume, from `MODULE_FOLDERS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub module: Key,
    pub volume: String,
    pub dir: HostDir,
}

/// Reads `MODULE_FOLDERS`: `<module>/<data folder>=<absolute path>`, separated by commas, such as
/// `speech-to-text/recordings=/srv/recordings`.
pub fn folders(text: &str) -> Result<Vec<Folder>, String> {
    let mut folders: Vec<Folder> = Vec::new();
    for item in text.split(',').map(str::trim).filter(|item| !item.is_empty()) {
        let wrong = || format!("{item:?} isn't <module>/<data folder>=<absolute path>");
        let (place, path) = item.split_once('=').ok_or_else(wrong)?;
        let (module, volume) = place.trim().split_once('/').ok_or_else(wrong)?;
        // A volume's name follows the rules of a key.
        let (module, volume) = (
            Key::parse(module).ok_or_else(wrong)?,
            Key::parse(volume).ok_or_else(wrong)?,
        );
        let folder = Folder {
            module,
            volume: volume.as_str().to_owned(),
            dir: HostDir::new(path.trim())?,
        };
        if folders
            .iter()
            .any(|other| other.module == folder.module && other.volume == folder.volume)
        {
            return Err(format!("{place} is named twice"));
        }
        folders.push(folder);
    }
    Ok(folders)
}

/// A container about to run here, a module's or the model server's: what the list says, and where
/// it is placed on this server.
#[derive(Debug, Clone)]
pub struct Placement {
    pub names: Names,
    pub module: Module,
    /// The image reference it runs: by digest, or a name on this server for a trial.
    pub image: String,
    /// The owner's folders for this module.
    pub folders: Vec<Folder>,
}

impl Placement {
    /// The owner's folder in place of the volume `name`.
    pub fn folder(&self, name: &str) -> Option<&HostDir> {
        self.folders
            .iter()
            .find(|folder| folder.volume == name)
            .map(|folder| &folder.dir)
    }

    /// The volumes Docker keeps for it: those without a folder of the owner's.
    pub fn volumes(&self) -> impl Iterator<Item = &Volume> {
        self.module
            .volumes
            .iter()
            .filter(|volume| self.folder(&volume.name).is_none())
    }

    fn mount(&self, name: &str, path: &str) -> String {
        match self.folder(name) {
            Some(dir) => format!("type=bind,src={},dst={path}", dir.as_str()),
            None => format!("type=volume,src={},dst={path}", self.names.volume(name)),
        }
    }

    fn is_model_server(&self) -> bool {
        self.module.kind == Kind::ModelServer
    }

    /// The labels of everything the manager makes for it.
    fn labels(&self) -> Vec<String> {
        let mut labels = owned(&self.names);
        if self.is_model_server() {
            labels.extend(label(LABEL_KIND, MODEL_SERVER));
        }
        labels
    }

    /// The rules, as arguments of `docker run`: the same for the container and its downloads.
    fn confined(&self) -> Vec<String> {
        let mut args = strs(&["--pull", "never", "--init"]);
        // The official Ollama image keeps its models in root's home.
        if !self.is_model_server() {
            args.extend(strs(&["--user", USER]));
        }
        args.extend(strs(&[
            "--read-only",
            "--tmpfs",
            TMPFS,
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges:true",
            "--pids-limit",
            &PIDS.to_string(),
        ]));
        args
    }

    /// What the container is started with, without what isn't the module's own: the token and
    /// whether the server has a GPU.
    fn run_args(&self) -> Vec<String> {
        let mut args = strs(&[
            "--network",
            &self.names.network(),
            "--network-alias",
            &self.names.host(),
            "--hostname",
            &self.names.host(),
            "--restart",
            "unless-stopped",
            "--stop-timeout",
            &STOP_SECONDS.to_string(),
        ]);
        args.extend(self.confined());
        if self.is_model_server() {
            args.extend(strs(&MODEL_SERVER_HEALTH));
        }
        for volume in &self.module.volumes {
            args.extend(["--mount".into(), self.mount(&volume.name, &volume.path)]);
        }
        for (name, value) in &self.module.env {
            args.extend(["--env".into(), format!("{name}={value}")]);
        }
        args
    }

    fn download(&self) -> Value {
        match &self.module.download {
            Some(download) => json!([download.volume, download.command, download.env]),
            None => Value::Null,
        }
    }

    /// What tells two ways of running a module apart: its version, its image, what it downloads,
    /// what it needs and every argument. A container whose label says something else is one an
    /// update would replace.
    pub fn fingerprint(&self) -> String {
        json!({
            "version": self.module.version.to_string(),
            "image": self.image,
            "needs": needs(&self.module.needs),
            "download": self.download(),
            "args": self.run_args(),
        })
        .to_string()
    }

    /// Whether the container with the label `fingerprint` downloaded the same as this one would.
    pub fn same_download(&self, fingerprint: &str) -> bool {
        serde_json::from_str::<Value>(fingerprint)
            .is_ok_and(|ran| ran.get("download") == Some(&self.download()))
    }
}

fn strs(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn label(name: &str, value: &str) -> [String; 2] {
    ["--label".to_owned(), format!("{name}={value}")]
}

fn owned(names: &Names) -> Vec<String> {
    let mut args = Vec::from(label(LABEL_PROJECT, names.project.as_str()));
    args.extend(label(LABEL_MODULE, names.key.as_str()));
    args
}

/// The value of [`LABEL_NEEDS`].
fn needs(keys: &[Key]) -> String {
    keys.iter().map(Key::as_str).collect::<Vec<_>>().join(",")
}

pub fn holds_name(holds: Holds) -> &'static str {
    match holds {
        Holds::Library => "library",
        Holds::Models => "models",
    }
}

/// The template of `docker container inspect` for [`Op::Inspect`]: one JSON object a line, with
/// only what [`crate::parse::Placed`] reads. No variables, so no token. The state is printed whole:
/// a template that names its health check fails on a container without one.
pub const INSPECT_FORMAT: &str = "{\"id\":{{json .Id}},\"name\":{{json .Name}},\"labels\":{{json .Config.Labels}},\"image\":{{json .Config.Image}},\"state\":{{json .State}},\"gpu\":{{if .HostConfig.DeviceRequests}}true{{else}}false{{end}},\"restarts\":{{.RestartCount}},\"networks\":{{json .NetworkSettings.Networks}}}";

/// The closed set of commands.
#[derive(Debug, Clone)]
pub enum Op {
    /// `docker info`: is the daemon there, and does it have an NVIDIA runtime?
    Info,
    /// The labels of this container, for its compose project.
    Labels {
        container: String,
    },
    /// The IDs of the containers the manager started for listed modules.
    Containers {
        project: Project,
    },
    /// The IDs of Loreforge's own container (one, unless someone scales it).
    Loreforge {
        project: Project,
    },
    Inspect {
        containers: Vec<String>,
    },
    /// The modules' volumes, a line each: name, module, volume, what it holds, what the module
    /// needs, and whether it is the model server's.
    Volumes {
        project: Project,
    },
    ImageExists {
        image: String,
    },
    Pull {
        image: String,
    },
    /// Whether a network of that name has no way out, and whose it is.
    Network {
        names: Names,
    },
    /// The module's network. Fails when there is one of that name: look first.
    CreateNetwork {
        placement: Box<Placement>,
        /// The server has no address on it. Docker before 28 doesn't know that.
        isolated: bool,
    },
    /// One volume, with its labels. Leaves an existing one as it is.
    CreateVolume {
        placement: Box<Placement>,
        volume: Volume,
    },
    /// The volume that says a part of Loreforge itself is installed, and what it needs.
    Mark {
        names: Names,
        needs: Vec<Key>,
    },
    /// What the module downloads on install, in a temporary container on Docker's default network.
    Download {
        placement: Box<Placement>,
    },
    /// A language model ([`crate::parse::model_name`]), pulled into the model server's volume by a
    /// temporary container of its image on Docker's default network. Skipped when it is there.
    PullModel {
        placement: Box<Placement>,
        model: String,
    },
    /// Starts the container.
    Run {
        placement: Box<Placement>,
        gpu: bool,
        /// The model server has none.
        token: Option<Secret>,
    },
    /// Joins a container to a module's network: Loreforge's, or the model server's, which is
    /// reached there as `alias`.
    Connect {
        network: String,
        container: String,
        alias: Option<String>,
    },
    Disconnect {
        network: String,
        container: String,
    },
    Start {
        container: String,
    },
    Stop {
        container: String,
    },
    Rename {
        container: String,
        to: String,
    },
    /// The last lines a container printed, for the error a DM sees.
    Logs {
        container: String,
    },
    RemoveContainer {
        container: String,
    },
    RemoveNetwork {
        network: String,
    },
    RemoveVolume {
        volume: String,
    },
    RemoveImage {
        image: String,
    },
    /// The IDs of the containers that the manager of release 0.2.0 made with Compose.
    OldContainers {
        project: Project,
    },
    /// Removes one of them. No volume goes with it.
    RemoveOldContainer {
        container: String,
    },
}

impl Op {
    /// Its name in logs and for the fake runner in tests.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Labels { .. } => "labels",
            Self::Containers { .. } => "mod_containers",
            Self::Loreforge { .. } => "mod_loreforge",
            Self::Inspect { .. } => "mod_inspect",
            Self::Volumes { .. } => "mod_volumes",
            Self::ImageExists { .. } => "mod_image_exists",
            Self::Pull { .. } => "mod_pull",
            Self::Network { .. } => "mod_network",
            Self::CreateNetwork { .. } => "mod_create_network",
            Self::CreateVolume { .. } => "mod_create_volume",
            Self::Mark { .. } => "mod_mark",
            Self::Download { .. } => "mod_download",
            Self::PullModel { .. } => "mod_pull_model",
            Self::Run { .. } => "mod_run",
            Self::Connect { .. } => "mod_connect",
            Self::Disconnect { .. } => "mod_disconnect",
            Self::Start { .. } => "mod_start",
            Self::Stop { .. } => "mod_stop",
            Self::Rename { .. } => "mod_rename",
            Self::Logs { .. } => "mod_logs",
            Self::RemoveContainer { .. } => "mod_remove_container",
            Self::RemoveNetwork { .. } => "mod_remove_network",
            Self::RemoveVolume { .. } => "mod_remove_volume",
            Self::RemoveImage { .. } => "mod_remove_image",
            Self::OldContainers { .. } => "old_containers",
            Self::RemoveOldContainer { .. } => "old_remove_container",
        }
    }

    fn timeout(&self) -> Duration {
        let minutes = match self {
            Self::Pull { .. } | Self::Download { .. } | Self::PullModel { .. } => 180,
            Self::Run { .. }
            | Self::Stop { .. }
            | Self::RemoveContainer { .. }
            | Self::RemoveOldContainer { .. }
            | Self::RemoveImage { .. } => 5,
            _ => 1,
        };
        Duration::from_secs(minutes * 60)
    }

    fn captures(&self) -> bool {
        matches!(
            self,
            Self::Info
                | Self::Labels { .. }
                | Self::Containers { .. }
                | Self::OldContainers { .. }
                | Self::Loreforge { .. }
                | Self::Inspect { .. }
                | Self::Volumes { .. }
                | Self::ImageExists { .. }
                | Self::Network { .. }
        )
    }

    /// The command line after `docker`.
    pub fn argv(&self) -> Vec<String> {
        let list = |filters: &[String]| {
            let mut args = strs(&["container", "ls", "--all", "--no-trunc", "--quiet"]);
            for filter in filters {
                args.extend(["--filter".into(), format!("label={filter}")]);
            }
            args
        };
        match self {
            Self::Info => strs(&["info", "--format", "{{json .}}"]),
            Self::Labels { container } => strs(&[
                "container",
                "inspect",
                "--format",
                "{{json .Config.Labels}}",
                container,
            ]),
            Self::Containers { project } => list(&[format!("{LABEL_PROJECT}={project}")]),
            Self::OldContainers { project } => list(&[
                format!("com.docker.compose.project={project}"),
                format!("com.docker.compose.project.working_dir={OLD_COMPOSE_DIR}"),
            ]),
            Self::Loreforge { project } => list(&[
                format!("com.docker.compose.project={project}"),
                "com.docker.compose.service=loreforge".into(),
                "com.docker.compose.oneoff=False".into(),
            ]),
            Self::Inspect { containers } => {
                let mut args = strs(&["container", "inspect", "--format", INSPECT_FORMAT]);
                args.extend(containers.iter().cloned());
                args
            }
            Self::Volumes { project } => strs(&[
                "volume",
                "ls",
                "--filter",
                &format!("label={LABEL_PROJECT}={project}"),
                "--format",
                &[LABEL_MODULE, LABEL_VOLUME, LABEL_HOLDS, LABEL_NEEDS, LABEL_KIND]
                    .iter()
                    .fold("{{.Name}}".to_owned(), |format, label| {
                        format!("{format}\t{{{{.Label \"{label}\"}}}}")
                    }),
            ]),
            Self::ImageExists { image } => strs(&["image", "inspect", "--format", "{{.Id}}", image]),
            Self::Pull { image } => strs(&["image", "pull", image]),
            Self::Network { names } => strs(&[
                "network",
                "inspect",
                "--format",
                &format!(
                    "{{{{.Internal}}}} {{{{index .Labels \"{LABEL_PROJECT}\"}}}} {{{{index .Labels \"{LABEL_MODULE}\"}}}}"
                ),
                &names.network(),
            ]),
            Self::CreateNetwork { placement, isolated } => {
                let mut args = strs(&["network", "create", "--driver", "bridge", "--internal"]);
                if *isolated {
                    args.extend(strs(&[
                        "--opt",
                        "com.docker.network.bridge.gateway_mode_ipv4=isolated",
                        "--opt",
                        "com.docker.network.bridge.gateway_mode_ipv6=isolated",
                    ]));
                }
                args.extend(placement.labels());
                args.push(placement.names.network());
                args
            }
            Self::CreateVolume { placement, volume } => {
                let mut args = strs(&["volume", "create"]);
                args.extend(placement.labels());
                args.extend(label(LABEL_VOLUME, &volume.name));
                args.extend(label(LABEL_HOLDS, holds_name(volume.holds)));
                args.push(placement.names.volume(&volume.name));
                args
            }
            Self::Mark { names, needs: keys } => {
                let mut args = strs(&["volume", "create"]);
                args.extend(owned(names));
                args.extend(label(LABEL_HOLDS, MARKER));
                args.extend(label(LABEL_NEEDS, &needs(keys)));
                args.push(names.marker());
                args
            }
            Self::Download { placement } => {
                let Some(download) = &placement.module.download else {
                    return Vec::new();
                };
                let path = placement
                    .module
                    .volumes
                    .iter()
                    .find(|volume| volume.name == download.volume)
                    .map(|volume| volume.path.as_str())
                    .unwrap_or_default();
                let mut args = strs(&["container", "run", "--rm", "--name", &placement.names.download()]);
                args.extend(placement.labels());
                args.extend(strs(&["--network", "bridge"]));
                args.extend(placement.confined());
                args.extend(["--mount".into(), placement.mount(&download.volume, path)]);
                for (name, value) in &download.env {
                    args.extend(["--env".into(), format!("{name}={value}")]);
                }
                args.push(placement.image.clone());
                args.extend(download.command.iter().cloned());
                args
            }
            Self::PullModel { placement, model } => {
                let mut args = strs(&["container", "run", "--rm", "--name", &placement.names.download()]);
                args.extend(placement.labels());
                args.extend(strs(&["--network", "bridge"]));
                args.extend(placement.confined());
                for volume in &placement.module.volumes {
                    args.extend(["--mount".into(), placement.mount(&volume.name, &volume.path)]);
                }
                args.extend(strs(&[
                    "--entrypoint",
                    "/bin/sh",
                    &placement.image,
                    "-c",
                    PULL_MODEL,
                    model,
                ]));
                args
            }
            Self::Run {
                placement,
                gpu,
                token,
            } => {
                let mut args = strs(&[
                    "container",
                    "run",
                    "--detach",
                    "--name",
                    &placement.names.container(),
                ]);
                args.extend(placement.labels());
                args.extend(label(LABEL_VERSION, &placement.module.version.to_string()));
                if !placement.module.needs.is_empty() {
                    args.extend(label(LABEL_NEEDS, &needs(&placement.module.needs)));
                }
                args.extend(label(LABEL_RUN, &placement.fingerprint()));
                args.extend(placement.run_args());
                if *gpu {
                    args.extend(strs(&["--gpus", "all"]));
                }
                if token.is_some() {
                    // By name only: the value goes in the environment of the command.
                    args.extend(strs(&["--env", TOKEN_ENV]));
                }
                args.push(placement.image.clone());
                args
            }
            Self::Connect {
                network,
                container,
                alias,
            } => {
                let mut args = strs(&["network", "connect"]);
                if let Some(alias) = alias {
                    args.extend(strs(&["--alias", alias]));
                }
                args.extend(strs(&[network, container]));
                args
            }
            Self::Disconnect { network, container } => {
                strs(&["network", "disconnect", "--force", network, container])
            }
            Self::Start { container } => strs(&["container", "start", container]),
            Self::Stop { container } => strs(&[
                "container",
                "stop",
                "--timeout",
                &STOP_SECONDS.to_string(),
                container,
            ]),
            Self::Rename { container, to } => strs(&["container", "rename", container, to]),
            Self::Logs { container } => strs(&["container", "logs", "--tail", "15", container]),
            Self::RemoveContainer { container } => {
                strs(&["container", "rm", "--force", "--volumes", container])
            }
            Self::RemoveNetwork { network } => strs(&["network", "rm", network]),
            Self::RemoveVolume { volume } => strs(&["volume", "rm", volume]),
            Self::RemoveImage { image } => strs(&["image", "rm", image]),
            Self::RemoveOldContainer { container } => strs(&["container", "rm", "--force", container]),
        }
    }

    pub fn invocation(&self) -> Invocation {
        let env = match self {
            Self::Run {
                token: Some(token), ..
            } => vec![(TOKEN_ENV.to_owned(), token.expose().to_owned())],
            _ => Vec::new(),
        };
        Invocation {
            kind: self.kind(),
            argv: self.argv(),
            env,
            timeout: self.timeout(),
            capture: self.captures(),
        }
    }
}

#[cfg(test)]
mod tests {
    use loreforge_release::modules::{Entry, ModuleList};
    use serde_json::json;

    use super::*;

    fn placed(key: &str, folders: &str, entries: &Value) -> Placement {
        let list =
            ModuleList::from_unsigned(json!({ "modules": entries }).to_string().as_bytes()).expect("a list");
        let key = Key::parse(key).expect("a key");
        let Some(Entry::Module(module)) = list.get(key.as_str()) else {
            panic!("listed");
        };
        Placement {
            names: Names::new(&Project::new("wiki").expect("a project"), &module.key),
            image: module.images[0].image.to_string(),
            module: (**module).clone(),
            folders: super::folders(folders).expect("folders"),
        }
    }

    fn placement(folders: &str) -> Placement {
        let digest = "ab".repeat(32);
        placed(
            "speech-to-text",
            folders,
            &json!([{
                "format": 1, "key": "speech-to-text", "kind": "service", "version": "1.2.0",
                "images": [{
                    "target": "x86_64-linux-gnu",
                    "image": format!("ghcr.io/betterchipsai/loreforge@sha256:{digest}"),
                    "downloadSize": 1, "diskSize": 1,
                }],
                "volumes": [
                    { "name": "recordings", "path": "/data/recordings", "holds": "library" },
                    { "name": "models", "path": "/models", "holds": "models" },
                ],
                "env": { "SPEECH_THREADS": "4" },
                "download": {
                    "volume": "models", "command": ["fetch-models", "large-v3"],
                    "env": { "HF_HUB_OFFLINE": "0" }, "size": 3,
                },
                "gpu": true,
            }]),
        )
    }

    fn model_server() -> Placement {
        let image = |repository: &str, byte: &str| {
            json!([{
                "target": "x86_64-linux-gnu",
                "image": format!("{repository}@sha256:{}", byte.repeat(32)),
                "downloadSize": 1, "diskSize": 1,
            }])
        };
        placed(
            "ollama",
            "",
            &json!([
                {
                    "format": 1, "key": "ollama", "kind": "modelServer", "version": "0.40.22",
                    "images": image("docker.io/ollama/ollama", "cd"),
                    "volumes": [{ "name": "models", "path": "/root/.ollama", "holds": "models" }],
                    "env": { "OLLAMA_FLASH_ATTENTION": "1" },
                    "gpu": true,
                },
                {
                    "format": 1, "key": "books", "kind": "service", "version": "1.0.0",
                    "images": image("ghcr.io/betterchipsai/loreforge", "ab"),
                    "volumes": [], "gpu": false, "needs": ["ollama"],
                },
            ]),
        )
    }

    fn token() -> Secret {
        Secret::new(&"s3cret".repeat(8)).expect("a token")
    }

    /// The whole command, so that a rule can't go missing unseen.
    #[test]
    fn a_module_runs_confined() {
        let placement = placement("");
        let op = Op::Run {
            placement: Box::new(placement.clone()),
            gpu: false,
            token: Some(token()),
        };
        let argv = op.argv();
        let run = argv
            .iter()
            .position(|arg| arg.starts_with(LABEL_RUN))
            .expect("the label");
        let mut without = argv.clone();
        without.drain(run - 1..=run);
        assert_eq!(
            without.join(" "),
            format!(
                "container run --detach --name wiki-mod-speech-to-text \
                 --label loreforge.project=wiki --label loreforge.module=speech-to-text \
                 --label loreforge.version=1.2.0 \
                 --network wiki-mod-speech-to-text --network-alias mod-speech-to-text \
                 --hostname mod-speech-to-text --restart unless-stopped --stop-timeout 30 \
                 --pull never --init --user 10001:10001 --read-only \
                 --tmpfs /tmp:rw,noexec,nosuid,nodev,size=1g,mode=1777 --cap-drop ALL \
                 --security-opt no-new-privileges:true --pids-limit 2048 \
                 --mount type=volume,src=wiki-mod-speech-to-text_recordings,dst=/data/recordings \
                 --mount type=volume,src=wiki-mod-speech-to-text_models,dst=/models \
                 --env SPEECH_THREADS=4 --env MODULE_TOKEN \
                 ghcr.io/betterchipsai/loreforge@sha256:{}",
                "ab".repeat(32)
            )
        );
        // The token is in the command's environment, never in its line.
        let invocation = op.invocation();
        assert_eq!(invocation.env, [(TOKEN_ENV.to_owned(), "s3cret".repeat(8))]);
        assert!(!invocation.argv.join(" ").contains("s3cret"));
        // A GPU adds one argument, and doesn't make it another way of running the module.
        let with_gpu = Op::Run {
            placement: Box::new(placement),
            gpu: true,
            token: Some(token()),
        }
        .argv();
        assert_eq!(with_gpu.len(), argv.len() + 2);
        assert!(with_gpu.join(" ").contains(" --gpus all "));
        assert_eq!(with_gpu[run], argv[run]);
    }

    #[test]
    fn a_download_sees_the_models_and_nothing_else() {
        let op = Op::Download {
            placement: Box::new(placement("")),
        };
        assert_eq!(
            op.argv().join(" "),
            format!(
                "container run --rm --name wiki-mod-speech-to-text.download \
                 --label loreforge.project=wiki --label loreforge.module=speech-to-text \
                 --network bridge --pull never --init --user 10001:10001 --read-only \
                 --tmpfs /tmp:rw,noexec,nosuid,nodev,size=1g,mode=1777 --cap-drop ALL \
                 --security-opt no-new-privileges:true --pids-limit 2048 \
                 --mount type=volume,src=wiki-mod-speech-to-text_models,dst=/models \
                 --env HF_HUB_OFFLINE=0 ghcr.io/betterchipsai/loreforge@sha256:{} \
                 fetch-models large-v3",
                "ab".repeat(32)
            )
        );
        assert!(op.invocation().env.is_empty());
    }

    /// The model server's differences, and nothing else: root in its image, its health check, no
    /// token.
    #[test]
    fn the_model_server_runs_confined() {
        let op = Op::Run {
            placement: Box::new(model_server()),
            gpu: true,
            token: None,
        };
        let mut argv = op.argv();
        let run = argv
            .iter()
            .position(|arg| arg.starts_with(LABEL_RUN))
            .expect("the label");
        argv.drain(run - 1..=run);
        assert_eq!(
            argv.join(" "),
            format!(
                "container run --detach --name wiki-mod-ollama \
                 --label loreforge.project=wiki --label loreforge.module=ollama \
                 --label loreforge.kind=modelServer --label loreforge.version=0.40.22 \
                 --network wiki-mod-ollama --network-alias mod-ollama \
                 --hostname mod-ollama --restart unless-stopped --stop-timeout 30 \
                 --pull never --init --read-only \
                 --tmpfs /tmp:rw,noexec,nosuid,nodev,size=1g,mode=1777 --cap-drop ALL \
                 --security-opt no-new-privileges:true --pids-limit 2048 \
                 --health-cmd ollama list --health-interval 10s --health-timeout 5s \
                 --health-start-period 30s --health-retries 3 \
                 --mount type=volume,src=wiki-mod-ollama_models,dst=/root/.ollama \
                 --env OLLAMA_FLASH_ATTENTION=1 --gpus all \
                 docker.io/ollama/ollama@sha256:{}",
                "cd".repeat(32)
            )
        );
        assert!(op.invocation().env.is_empty());
    }

    #[test]
    fn a_language_model_is_pulled_by_a_container_that_sees_only_the_models() {
        let op = Op::PullModel {
            placement: Box::new(model_server()),
            model: "gemma4:12b-it-q4_K_M".to_owned(),
        };
        let argv = op.argv();
        let script = argv.iter().position(|arg| arg == PULL_MODEL).expect("the script");
        assert_eq!(
            argv[..script].join(" "),
            format!(
                "container run --rm --name wiki-mod-ollama.download \
                 --label loreforge.project=wiki --label loreforge.module=ollama \
                 --label loreforge.kind=modelServer --network bridge --pull never --init --read-only \
                 --tmpfs /tmp:rw,noexec,nosuid,nodev,size=1g,mode=1777 --cap-drop ALL \
                 --security-opt no-new-privileges:true --pids-limit 2048 \
                 --mount type=volume,src=wiki-mod-ollama_models,dst=/root/.ollama \
                 --entrypoint /bin/sh docker.io/ollama/ollama@sha256:{} -c",
                "cd".repeat(32)
            )
        );
        // The model is an argument of the script, so nothing in a name can become part of it.
        assert_eq!(argv[script + 1..], ["gemma4:12b-it-q4_K_M"]);
    }

    /// Runs the script of a pull with a stand-in for `ollama`, and returns what was pulled.
    #[cfg(unix)]
    fn pulls(model: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("a directory");
        let (fake, log) = (dir.path().join("ollama"), dir.path().join("log"));
        std::fs::write(
            &fake,
            "#!/bin/sh\ncase \"$1\" in\n\
             list) printf 'NAME ID SIZE\\nthere:1b abc 1 GB\\n' ;;\n\
             pull) printf '%s' \"$2\" > \"$LOG\" ;;\nesac\n",
        )
        .expect("written");
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("executable");
        let path = format!(
            "{}:{}",
            dir.path().display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", PULL_MODEL, model])
            .env("PATH", path)
            .env("LOG", &log)
            .status()
            .expect("a shell");
        assert!(status.success());
        std::fs::read_to_string(log).unwrap_or_default()
    }

    #[test]
    #[cfg(unix)]
    fn a_language_model_that_is_there_is_not_pulled_again() {
        assert_eq!(pulls("there:1b"), "");
        assert_eq!(pulls("other:1b"), "other:1b");
        assert_eq!(pulls("here:1b"), "here:1b");
    }

    /// No command of the set publishes a port, shares a namespace of the host or gives rights.
    #[test]
    fn no_command_loosens_the_rules() {
        let placement = Box::new(placement("speech-to-text/recordings=/srv/recordings"));
        for op in [
            Op::Run {
                placement: placement.clone(),
                gpu: true,
                token: Some(token()),
            },
            Op::Download { placement },
            Op::Run {
                placement: Box::new(model_server()),
                gpu: true,
                token: None,
            },
            Op::PullModel {
                placement: Box::new(model_server()),
                model: "m:1b".to_owned(),
            },
        ] {
            let argv = op.argv();
            for arg in &argv {
                for bad in [
                    "--publish",
                    "-p",
                    "-P",
                    "--privileged",
                    "--cap-add",
                    "--device",
                    "--volume",
                    "-v",
                    "--pid",
                    "--ipc",
                    "--uts",
                    "--userns",
                    "--env-file",
                ] {
                    assert!(arg != bad, "{arg} in {argv:?}");
                }
                assert!(!arg.contains("docker.sock"));
            }
            // Only the official Ollama image runs as its own user, and only a pull of a model as
            // something else than what the image starts.
            let model_server = argv.contains(&"loreforge.kind=modelServer".to_owned());
            assert_eq!(argv.contains(&"--user".to_owned()), !model_server);
            assert_eq!(
                argv.contains(&"--entrypoint".to_owned()),
                op.kind() == "mod_pull_model"
            );
            for rule in ["--read-only", "--cap-drop", "--security-opt", "--pids-limit"] {
                assert_eq!(argv.iter().filter(|arg| *arg == rule).count(), 1, "{rule}");
            }
        }
    }

    #[test]
    fn a_network_has_no_way_out() {
        let network = |isolated: bool| {
            Op::CreateNetwork {
                placement: Box::new(placement("")),
                isolated,
            }
            .argv()
            .join(" ")
        };
        assert_eq!(
            network(false),
            "network create --driver bridge --internal --label loreforge.project=wiki \
             --label loreforge.module=speech-to-text wiki-mod-speech-to-text"
        );
        assert_eq!(
            network(true),
            "network create --driver bridge --internal \
             --opt com.docker.network.bridge.gateway_mode_ipv4=isolated \
             --opt com.docker.network.bridge.gateway_mode_ipv6=isolated \
             --label loreforge.project=wiki --label loreforge.module=speech-to-text \
             wiki-mod-speech-to-text"
        );
    }

    #[test]
    fn volumes_say_whose_they_are_and_what_they_hold() {
        let server = model_server();
        assert_eq!(
            Op::CreateVolume {
                volume: server.module.volumes[0].clone(),
                placement: Box::new(server),
            }
            .argv()
            .join(" "),
            "volume create --label loreforge.project=wiki --label loreforge.module=ollama \
             --label loreforge.kind=modelServer --label loreforge.volume=models \
             --label loreforge.holds=models wiki-mod-ollama_models"
        );
        let project = Project::new("wiki").expect("a project");
        let key = |key: &str| Key::parse(key).expect("a key");
        assert_eq!(
            Op::Mark {
                names: Names::new(&project, &key("assistant")),
                needs: vec![key("ollama")],
            }
            .argv()
            .join(" "),
            "volume create --label loreforge.project=wiki --label loreforge.module=assistant \
             --label loreforge.holds=nothing --label loreforge.needs=ollama \
             wiki-mod-assistant_installed"
        );
    }

    /// Only what the old manager's compose file made: the owner's own containers of the same
    /// project have another folder, and no volume goes with one.
    #[test]
    fn what_the_old_way_left_is_told_from_the_owners() {
        let project = Project::new("wiki").expect("a project");
        assert_eq!(
            Op::OldContainers { project }.argv().join(" "),
            "container ls --all --no-trunc --quiet --filter label=com.docker.compose.project=wiki \
             --filter label=com.docker.compose.project.working_dir=/opt/loreforge/compose"
        );
        assert_eq!(
            Op::RemoveOldContainer {
                container: "abc".into()
            }
            .argv()
            .join(" "),
            "container rm --force abc"
        );
    }

    #[test]
    fn a_folder_of_the_owners_replaces_a_volume() {
        let placement = placement("speech-to-text/recordings=/srv/my recordings");
        let argv = Op::Run {
            placement: Box::new(placement.clone()),
            gpu: false,
            token: Some(token()),
        }
        .argv();
        assert!(argv.contains(&"type=bind,src=/srv/my recordings,dst=/data/recordings".to_owned()));
        assert_eq!(
            placement
                .volumes()
                .map(|volume| volume.name.as_str())
                .collect::<Vec<_>>(),
            ["models"]
        );
    }

    #[test]
    fn folders_are_read_strictly() {
        assert_eq!(folders("").expect("none"), []);
        let two = folders(" a/pdfs=/srv/a , b-c/models=/srv/b,").expect("two");
        assert_eq!(two.len(), 2);
        assert_eq!(
            (two[1].module.as_str(), two[1].volume.as_str()),
            ("b-c", "models")
        );
        assert_eq!(two[1].dir.as_str(), "/srv/b");
        for bad in [
            "/srv/a",
            "a=/srv/a",
            "a/b",
            "a/b=srv",
            "A/b=/srv",
            "a/B=/srv",
            "a/b/c=/srv",
            "a/b=/srv=x",
            "a/b=/srv/1,a/b=/srv/2",
        ] {
            assert!(folders(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_changed_module_has_another_fingerprint() {
        let one = placement("");
        let same = placement("");
        assert_eq!(one.fingerprint(), same.fingerprint());
        let mut version = one.clone();
        version.module.version.patch += 1;
        let mut image = one.clone();
        image.image = "speech:try".to_owned();
        let mut env = one.clone();
        env.module.env.clear();
        let folder = placement("speech-to-text/models=/srv/models");
        let mut needs = one.clone();
        needs.module.needs = vec![Key::parse("ollama").expect("a key")];
        for other in [&version, &image, &env, &folder, &needs] {
            assert_ne!(one.fingerprint(), other.fingerprint());
            assert!(one.same_download(&other.fingerprint()));
        }
        let mut download = one.clone();
        download.module.download = None;
        assert_ne!(one.fingerprint(), download.fingerprint());
        assert!(!one.same_download(&download.fingerprint()));
        assert!(!one.same_download("{}") && !one.same_download("oops"));
    }

    #[test]
    fn names_never_collide() {
        let project = Project::new("wiki").expect("a project");
        let names = |key: &str| Names::new(&project, &Key::parse(key).expect("a key"));
        let a = names("a");
        for other in ["a-previous", "a-download", "a-models"] {
            let other = names(other);
            for name in [a.previous(), a.download(), a.volume("models")] {
                assert_ne!(name, other.container());
            }
        }
        // Only what the manager made is ever listed.
        for op in [
            Op::Containers {
                project: project.clone(),
            },
            Op::Volumes {
                project: project.clone(),
            },
        ] {
            assert!(op.argv().contains(&"label=loreforge.project=wiki".to_owned()));
        }
        assert_eq!(
            Op::Loreforge { project }.argv().join(" "),
            "container ls --all --no-trunc --quiet --filter label=com.docker.compose.project=wiki \
             --filter label=com.docker.compose.service=loreforge \
             --filter label=com.docker.compose.oneoff=False"
        );
    }
}

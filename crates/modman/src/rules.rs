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
//! Plain `docker` commands rather than a compose project: the container that ran before an update
//! is kept, stopped, under another name until the new one is healthy, so going back starts that
//! very container again. The names below come from a [`Key`] and names the shared crate has
//! checked, never from a request; everything the manager made carries the label
//! [`LABEL_PROJECT`], and it touches nothing without it but Loreforge's own container.

use std::time::Duration;

use loreforge_release::modules::{Holds, Key, Module};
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

    /// The name Loreforge reaches the module by.
    pub fn host(&self) -> String {
        format!("mod-{}", self.key)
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

/// A module about to run here: what the list says, and where it is placed on this server.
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
    pub fn volumes(&self) -> impl Iterator<Item = &loreforge_release::modules::Volume> {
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

    /// The rules, as arguments of `docker run`: the same for the module and its download.
    fn confined(&self) -> Vec<String> {
        strs(&[
            "--pull",
            "never",
            "--init",
            "--user",
            USER,
            "--read-only",
            "--tmpfs",
            TMPFS,
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges:true",
            "--pids-limit",
            &PIDS.to_string(),
        ])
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

    /// What tells two ways of running a module apart: its version, its image, what it downloads and
    /// every argument. A container whose label says something else is one an update would replace.
    pub fn fingerprint(&self) -> String {
        json!({
            "version": self.module.version.to_string(),
            "image": self.image,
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

pub fn holds_name(holds: Holds) -> &'static str {
    match holds {
        Holds::Library => "library",
        Holds::Models => "models",
    }
}

/// The template of `docker container inspect` for [`Op::Inspect`]: one JSON object a line, with
/// only what [`crate::parse::Placed`] reads. No variables, so no token. The state is printed whole:
/// a template that names its health check fails on a container without one.
pub const INSPECT_FORMAT: &str = "{\"id\":{{json .Id}},\"name\":{{json .Name}},\"labels\":{{json .Config.Labels}},\"image\":{{json .Config.Image}},\"state\":{{json .State}},\"restarts\":{{.RestartCount}},\"networks\":{{json .NetworkSettings.Networks}}}";

/// The closed set of commands for listed modules.
#[derive(Debug, Clone)]
pub enum Op {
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
    /// The listed modules' volumes, a line each: name, module, volume, what it holds.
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
        names: Names,
        /// The server has no address on it. Docker before 28 doesn't know that.
        isolated: bool,
    },
    /// One volume, with its labels. Leaves an existing one as it is.
    CreateVolume {
        names: Names,
        volume: String,
        holds: Holds,
    },
    /// What the module downloads on install, in a temporary container on Docker's default network.
    Download {
        placement: Box<Placement>,
    },
    /// Starts the module's container.
    Run {
        placement: Box<Placement>,
        gpu: bool,
        token: Secret,
    },
    /// Joins Loreforge's container to the module's network.
    Connect {
        network: String,
        container: String,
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
}

impl Op {
    /// Its name in logs and for the fake runner in tests.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Containers { .. } => "mod_containers",
            Self::Loreforge { .. } => "mod_loreforge",
            Self::Inspect { .. } => "mod_inspect",
            Self::Volumes { .. } => "mod_volumes",
            Self::ImageExists { .. } => "mod_image_exists",
            Self::Pull { .. } => "mod_pull",
            Self::Network { .. } => "mod_network",
            Self::CreateNetwork { .. } => "mod_create_network",
            Self::CreateVolume { .. } => "mod_create_volume",
            Self::Download { .. } => "mod_download",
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
        }
    }

    fn timeout(&self) -> Duration {
        let minutes = match self {
            Self::Pull { .. } | Self::Download { .. } => 180,
            Self::Run { .. }
            | Self::Stop { .. }
            | Self::RemoveContainer { .. }
            | Self::RemoveImage { .. } => 5,
            _ => 1,
        };
        Duration::from_secs(minutes * 60)
    }

    fn captures(&self) -> bool {
        matches!(
            self,
            Self::Containers { .. }
                | Self::Loreforge { .. }
                | Self::Inspect { .. }
                | Self::Volumes { .. }
                | Self::ImageExists { .. }
                | Self::Network { .. }
        )
    }

    /// The command line after `docker`.
    pub fn argv(&self) -> Vec<String> {
        let label = |name: &str, value: &str| ["--label".to_owned(), format!("{name}={value}")];
        let owned = |names: &Names| {
            let mut args = Vec::from(label(LABEL_PROJECT, names.project.as_str()));
            args.extend(label(LABEL_MODULE, names.key.as_str()));
            args
        };
        let list = |filters: &[String]| {
            let mut args = strs(&["container", "ls", "--all", "--no-trunc", "--quiet"]);
            for filter in filters {
                args.extend(["--filter".into(), format!("label={filter}")]);
            }
            args
        };
        match self {
            Self::Containers { project } => list(&[format!("{LABEL_PROJECT}={project}")]),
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
                &format!(
                    "{{{{.Name}}}}\t{{{{.Label \"{LABEL_MODULE}\"}}}}\t{{{{.Label \"{LABEL_VOLUME}\"}}}}\t{{{{.Label \"{LABEL_HOLDS}\"}}}}"
                ),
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
            Self::CreateNetwork { names, isolated } => {
                let mut args = strs(&["network", "create", "--driver", "bridge", "--internal"]);
                if *isolated {
                    args.extend(strs(&[
                        "--opt",
                        "com.docker.network.bridge.gateway_mode_ipv4=isolated",
                        "--opt",
                        "com.docker.network.bridge.gateway_mode_ipv6=isolated",
                    ]));
                }
                args.extend(owned(names));
                args.push(names.network());
                args
            }
            Self::CreateVolume { names, volume, holds } => {
                let mut args = strs(&["volume", "create"]);
                args.extend(owned(names));
                args.extend(label(LABEL_VOLUME, volume));
                args.extend(label(LABEL_HOLDS, holds_name(*holds)));
                args.push(names.volume(volume));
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
                args.extend(owned(&placement.names));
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
            Self::Run { placement, gpu, .. } => {
                let mut args = strs(&[
                    "container",
                    "run",
                    "--detach",
                    "--name",
                    &placement.names.container(),
                ]);
                args.extend(owned(&placement.names));
                args.extend(label(LABEL_VERSION, &placement.module.version.to_string()));
                args.extend(label(LABEL_RUN, &placement.fingerprint()));
                args.extend(placement.run_args());
                if *gpu {
                    args.extend(strs(&["--gpus", "all"]));
                }
                // By name only: the value goes in the environment of the command.
                args.extend(strs(&["--env", TOKEN_ENV]));
                args.push(placement.image.clone());
                args
            }
            Self::Connect { network, container } => strs(&["network", "connect", network, container]),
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
        }
    }

    pub fn invocation(&self) -> Invocation {
        let env = match self {
            Self::Run { token, .. } => vec![(TOKEN_ENV.to_owned(), token.expose().to_owned())],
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

    fn placement(folders: &str) -> Placement {
        let digest = "ab".repeat(32);
        let list = ModuleList::from_unsigned(
            json!({ "modules": [{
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
            }] })
            .to_string()
            .as_bytes(),
        )
        .expect("a list");
        let Some(Entry::Module(module)) = list.get("speech-to-text") else {
            panic!("listed");
        };
        Placement {
            names: Names::new(&Project::new("wiki").expect("a project"), &module.key),
            image: module.images[0].image.to_string(),
            module: (**module).clone(),
            folders: super::folders(folders).expect("folders"),
        }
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
            token: token(),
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
            token: token(),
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

    /// No command of the set publishes a port, shares a namespace of the host or gives rights.
    #[test]
    fn no_command_loosens_the_rules() {
        let placement = Box::new(placement("speech-to-text/recordings=/srv/recordings"));
        for op in [
            Op::Run {
                placement: placement.clone(),
                gpu: true,
                token: token(),
            },
            Op::Download { placement },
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
                    "--entrypoint",
                ] {
                    assert!(arg != bad, "{arg} in {argv:?}");
                }
                assert!(!arg.contains("docker.sock"));
            }
            for rule in [
                "--read-only",
                "--user",
                "--cap-drop",
                "--security-opt",
                "--pids-limit",
            ] {
                assert_eq!(argv.iter().filter(|arg| *arg == rule).count(), 1, "{rule}");
            }
        }
    }

    #[test]
    fn a_network_has_no_way_out() {
        let network = |isolated: bool| {
            Op::CreateNetwork {
                names: placement("").names,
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
    fn a_folder_of_the_owners_replaces_a_volume() {
        let placement = placement("speech-to-text/recordings=/srv/my recordings");
        let argv = Op::Run {
            placement: Box::new(placement.clone()),
            gpu: false,
            token: token(),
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
        for other in [&version, &image, &env, &folder] {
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

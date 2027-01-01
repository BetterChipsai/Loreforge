//! Reading what Docker printed.

use std::collections::BTreeMap;

use loreforge_release::modules::Key;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::rules::{LABEL_KIND, LABEL_MODULE, LABEL_NEEDS, LABEL_RUN, LABEL_VERSION, MARKER, MODEL_SERVER};

/// The compose project this container belongs to, from its labels.
pub fn project_label(labels: &str) -> Option<String> {
    let labels: Value = serde_json::from_str(labels.trim()).ok()?;
    labels["com.docker.compose.project"].as_str().map(str::to_owned)
}

/// What `docker info` says about the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info {
    pub server_version: Option<String>,
    /// An NVIDIA runtime, or GPUs that Docker discovered through CDI.
    pub gpu: bool,
}

pub fn info(text: &str) -> Option<Info> {
    let info: Value = serde_json::from_str(text.trim()).ok()?;
    let runtime = info["Runtimes"]
        .as_object()
        .is_some_and(|runtimes| runtimes.keys().any(|name| name.contains("nvidia")));
    let cdi = info["DiscoveredDevices"].as_array().is_some_and(|devices| {
        devices.iter().any(|device| {
            device["ID"]
                .as_str()
                .is_some_and(|id| id.starts_with("nvidia.com/gpu"))
        })
    });
    Some(Info {
        server_version: info["ServerVersion"].as_str().map(str::to_owned),
        gpu: runtime || cdi,
    })
}

/// `null` read as an empty map, as Docker prints one.
fn or_empty<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawState {
    status: String,
    health: Option<RawHealth>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawHealth {
    status: String,
}

/// A container as [`crate::rules::INSPECT_FORMAT`] prints it: a listed module's, or Loreforge's.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Placed {
    pub id: String,
    /// Docker prints a leading `/`.
    #[serde(rename = "name")]
    raw_name: String,
    #[serde(deserialize_with = "or_empty")]
    labels: BTreeMap<String, String>,
    pub image: String,
    state: RawState,
    /// It was started with a GPU.
    #[serde(default)]
    pub gpu: bool,
    /// How often Docker started it again by itself.
    pub restarts: u64,
    #[serde(deserialize_with = "or_empty")]
    networks: BTreeMap<String, Value>,
}

impl Placed {
    pub fn name(&self) -> &str {
        self.raw_name.trim_start_matches('/')
    }

    fn label(&self, name: &str) -> Option<&str> {
        self.labels.get(name).map(String::as_str)
    }

    pub fn module(&self) -> Option<&str> {
        self.label(LABEL_MODULE)
    }

    pub fn version(&self) -> Option<&str> {
        self.label(LABEL_VERSION)
    }

    pub fn fingerprint(&self) -> Option<&str> {
        self.label(LABEL_RUN)
    }

    /// The shared parts its module needs.
    pub fn needs(&self) -> Vec<Key> {
        keys(self.label(LABEL_NEEDS).unwrap_or_default())
    }

    /// It is the language model server, which is no module of its own.
    pub fn is_model_server(&self) -> bool {
        self.label(LABEL_KIND) == Some(MODEL_SERVER)
    }

    pub fn on_network(&self, network: &str) -> bool {
        self.networks.contains_key(network)
    }

    /// `created`, `running`, `restarting`, `exited`, `paused`, `dead`, `removing`.
    pub fn state(&self) -> &str {
        &self.state.status
    }

    /// `starting`, `healthy` or `unhealthy`; empty without a health check, for which Docker has
    /// `none` too.
    pub fn health(&self) -> &str {
        match &self.state.health {
            Some(health) if health.status != "none" => &health.status,
            _ => "",
        }
    }

    pub fn healthy(&self) -> bool {
        self.state() == "running" && self.health() == "healthy"
    }
}

/// The keys in a [`LABEL_NEEDS`].
fn keys(needs: &str) -> Vec<Key> {
    needs.split(',').filter_map(Key::parse).collect()
}

/// One container a line.
pub fn placed(text: &str) -> Option<Vec<Placed>> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// A module's volume, or the model server's, as [`crate::rules::Op::Volumes`] prints it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredVolume {
    /// Docker's name for it.
    pub name: String,
    pub module: String,
    /// Its name in the module.
    pub volume: String,
    pub holds: Stored,
    /// What the part of Loreforge that a [`Stored::Nothing`] volume stands for needs.
    pub needs: Vec<Key>,
    /// It belongs to the language model server, which is no module of its own.
    pub model_server: bool,
}

/// What a volume holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stored {
    /// The DM's own data. A volume whose label says nothing known counts as this.
    Library,
    /// Models, which can be downloaded again.
    Models,
    /// Nothing: it only says that a part of Loreforge itself is installed.
    Nothing,
}

pub fn stored_volumes(text: &str) -> Vec<StoredVolume> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.trim_end_matches('\r').split('\t');
            let (name, module, volume) = (fields.next()?, fields.next()?, fields.next()?);
            let holds = match fields.next() {
                Some("models") => Stored::Models,
                Some(MARKER) => Stored::Nothing,
                _ => Stored::Library,
            };
            let needs = keys(fields.next().unwrap_or_default());
            let model_server = fields.next() == Some(MODEL_SERVER);
            (!name.is_empty()).then(|| StoredVolume {
                name: name.to_owned(),
                module: module.to_owned(),
                volume: volume.to_owned(),
                holds,
                needs,
                model_server,
            })
        })
        .collect()
}

/// How far `docker image pull` is, from the lines it prints for each layer when it has no
/// terminal: a layer counts half once downloaded and whole once unpacked.
#[derive(Debug, Default)]
pub struct PullProgress {
    layers: BTreeMap<String, u8>,
}

impl PullProgress {
    pub fn line(&mut self, line: &str) -> Option<u8> {
        let (layer, status) = line.split_once(": ")?;
        if !(layer.len() == 12 && layer.bytes().all(|b| b.is_ascii_hexdigit())) {
            return None;
        }
        let done = match status.trim() {
            "Pull complete" | "Already exists" => 2,
            "Download complete" | "Verifying Checksum" | "Extracting" => 1,
            _ => 0,
        };
        let reached = self.layers.entry(layer.to_owned()).or_default();
        *reached = done.max(*reached);
        let sum: usize = self.layers.values().map(|done| usize::from(*done)).sum();
        u8::try_from(sum * 100 / (2 * self.layers.len())).ok()
    }
}

/// The longest model name a request may give.
pub const MAX_MODEL_NAME: usize = 128;

/// A language model a request names (ADR-161), if it is a name from the Ollama library: an
/// optional namespace (`user/`), a name and an optional tag (`:26b-a5b`), each of letters, digits
/// and `.`, `_`, `-`, and starting with a letter or digit. A registry host (`hf.co/…`,
/// `registry:5000/…`) is refused: the namespace may not hold a dot or a colon, so a pull only ever
/// reaches Ollama's own registry. The name is passed to `ollama pull` as an argument, never as
/// part of a script.
pub fn model_name(raw: &str) -> Option<&str> {
    if raw.is_empty() || raw.len() > MAX_MODEL_NAME {
        return None;
    }
    let part = |text: &str, extra: &[u8]| {
        let bytes = text.as_bytes();
        !bytes.is_empty()
            && bytes[0].is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || extra.contains(b))
    };
    let (path, tag) = match raw.split_once(':') {
        Some((path, tag)) => (path, Some(tag)),
        None => (raw, None),
    };
    let (namespace, name) = match path.split_once('/') {
        Some((namespace, name)) => (Some(namespace), name),
        None => (None, path),
    };
    let ok = namespace.is_none_or(|ns| part(ns, b"_-"))
        && part(name, b"._-")
        && tag.is_none_or(|tag| part(tag, b"._-"))
        // Names are lower case in the library; a tag may not be.
        && !path.bytes().any(|b| b.is_ascii_uppercase());
    ok.then_some(raw)
}

/// The last percentage in a progress line, such as `pulling 6e4c38e1172f...  45% ▕██  ▏ 4.1 GB`.
pub fn percent(line: &str) -> Option<u8> {
    let bytes = line.as_bytes();
    let mut found = None;
    for (i, _) in line.match_indices('%') {
        let digits = bytes[..i].iter().rev().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 || digits > 3 {
            continue;
        }
        if let Ok(value) = line[i - digits..i].parse::<u8>()
            && value <= 100
        {
            found = Some(value);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_project_comes_from_the_compose_label() {
        assert_eq!(
            project_label(r#"{"com.docker.compose.project":"loreforge","x":"y"}"#).as_deref(),
            Some("loreforge")
        );
        assert_eq!(project_label("null"), None);
        assert_eq!(project_label("{}"), None);
        assert_eq!(project_label("not json"), None);
    }

    #[test]
    fn a_gpu_is_an_nvidia_runtime_or_a_cdi_device() {
        let plain = r#"{"ServerVersion":"29.1.0","Runtimes":{"runc":{},"io.containerd.runc.v2":{}}}"#;
        assert_eq!(
            info(plain),
            Some(Info {
                server_version: Some("29.1.0".into()),
                gpu: false
            })
        );
        let runtime = r#"{"Runtimes":{"runc":{},"nvidia":{"path":"nvidia-container-runtime"}}}"#;
        assert!(info(runtime).is_some_and(|i| i.gpu));
        let cdi =
            r#"{"Runtimes":{"runc":{}},"DiscoveredDevices":[{"Source":"cdi","ID":"nvidia.com/gpu=0"}]}"#;
        assert!(info(cdi).is_some_and(|i| i.gpu));
        assert_eq!(info(""), None);
    }

    #[test]
    fn a_listed_modules_container_and_volumes() {
        let text = concat!(
            r#"{"id":"4f2a","name":"/wiki-mod-speech","labels":{"loreforge.module":"speech","loreforge.version":"1.2.0"},"image":"x@sha256:ab","state":{"Status":"running","ExitCode":0,"Health":{"Status":"healthy","FailingStreak":0,"Log":[]}},"restarts":0,"networks":{"wiki-mod-speech":{"Aliases":null}}}"#,
            "\n",
            r#"{"id":"77","name":"/wiki-loreforge-1","labels":null,"image":"y","state":{"Status":"exited"},"restarts":3,"networks":null}"#,
            "\n",
        );
        let found = placed(text).expect("parsed");
        assert_eq!(found[0].name(), "wiki-mod-speech");
        assert_eq!(
            (found[0].module(), found[0].version()),
            (Some("speech"), Some("1.2.0"))
        );
        assert!(found[0].healthy() && found[0].on_network("wiki-mod-speech"));
        assert_eq!(found[0].fingerprint(), None);
        assert_eq!((found[1].module(), found[1].restarts), (None, 3));
        assert_eq!((found[1].state(), found[1].health()), ("exited", ""));
        assert!(!found[1].healthy() && !found[1].on_network("wiki-mod-speech"));
        assert_eq!(placed(""), Some(Vec::new()));
        assert_eq!(placed("oops"), None);

        assert!(!found[0].gpu && found[0].needs().is_empty() && !found[0].is_model_server());

        let server = r#"{"id":"5","name":"/wiki-mod-ollama","labels":{"loreforge.module":"ollama","loreforge.kind":"modelServer"},"image":"z","state":{"Status":"running"},"gpu":true,"restarts":0,"networks":null}"#;
        let server = &placed(server).expect("parsed")[0];
        assert!(server.gpu && server.is_model_server());
        let books = r#"{"id":"6","name":"/wiki-mod-books","labels":{"loreforge.module":"books","loreforge.needs":"ollama,other, no key"},"image":"z","state":{"Status":"running"},"gpu":false,"restarts":0,"networks":null}"#;
        let needs = placed(books).expect("parsed")[0].needs();
        assert_eq!(
            needs.iter().map(Key::as_str).collect::<Vec<_>>(),
            ["ollama", "other"]
        );
    }

    #[test]
    fn volumes_and_what_they_hold() {
        let volumes = stored_volumes(
            "a_x\tspeech\tx\tlibrary\t\t\na_y\tspeech\ty\tmodels\t\t\na_z\tspeech\tz\t\t\t\n\n\
             a_m\tollama\tmodels\tmodels\t\tmodelServer\n\
             a_i\tassistant\t\tnothing\tollama\t\n",
        );
        let holds: Vec<(&str, Stored)> = volumes.iter().map(|v| (v.name.as_str(), v.holds)).collect();
        assert_eq!(
            holds,
            [
                ("a_x", Stored::Library),
                ("a_y", Stored::Models),
                // Without a label that says otherwise it is the DM's.
                ("a_z", Stored::Library),
                ("a_m", Stored::Models),
                ("a_i", Stored::Nothing),
            ]
        );
        assert_eq!(
            volumes.iter().map(|v| v.model_server).collect::<Vec<_>>(),
            [false, false, false, true, false]
        );
        assert_eq!(volumes[4].needs, [Key::parse("ollama").expect("a key")]);
        // Lines of a manager that printed only the first four fields.
        assert_eq!(
            stored_volumes("a_x\tspeech\tx\tmodels\n")[0].holds,
            Stored::Models
        );
    }

    #[test]
    fn a_pull_counts_its_layers() {
        let mut progress = PullProgress::default();
        assert_eq!(
            progress.line("sha256:ab: Pulling from betterchipsai/loreforge"),
            None
        );
        assert_eq!(progress.line("0123456789ab: Pulling fs layer"), Some(0));
        assert_eq!(progress.line("ba9876543210: Already exists"), Some(50));
        assert_eq!(progress.line("0123456789ab: Download complete"), Some(75));
        assert_eq!(progress.line("0123456789ab: Waiting"), Some(75));
        assert_eq!(progress.line("0123456789ab: Pull complete"), Some(100));
        assert_eq!(progress.line("Status: Downloaded newer image"), None);
    }

    #[test]
    fn percentages_in_progress_lines() {
        assert_eq!(
            percent("pulling 6e4c38e1172f...  45% ▕██  ▏ 4.1 GB/9.0 GB"),
            Some(45)
        );
        assert_eq!(percent("Fetching 30 files:  10%|█  | 3/30"), Some(10));
        assert_eq!(percent("100%"), Some(100));
        assert_eq!(percent("a 10% then 20%"), Some(20));
        assert_eq!(percent("1000% nonsense"), None);
        assert_eq!(percent("no number %"), None);
        assert_eq!(percent("#5 DONE 0.3s"), None);
    }

    #[test]
    fn model_names_from_the_library_only() {
        for good in [
            "inkling-2-mini:26b-a5b",
            "gemma4:12b-it-q4_K_M",
            "qwen4:35b-a3b-q4_K_M",
            "qwen2.5:14b-instruct-q4_K_M",
            "llama3.2",
            "someone/model:v1",
        ] {
            assert_eq!(model_name(good), Some(good), "{good}");
        }
        for bad in [
            "",
            "hf.co/user/model:q4",
            "registry:5000/model:tag",
            "a/b/c:tag",
            "model:",
            ":tag",
            "-model:tag",
            "model:-tag",
            "Model:tag",
            "model:tag:more",
            "model tag",
            "model;rm -rf /",
            "model:$(id)",
            "../model",
            "model:tag\n",
            &"m".repeat(MAX_MODEL_NAME + 1),
        ] {
            assert_eq!(model_name(bad), None, "{bad:?}");
        }
    }
}

//! Reading what Docker printed.

use serde::Deserialize;
use serde_json::Value;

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

/// One container of the project, as `docker compose ps` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Container {
    #[serde(rename = "Service")]
    pub service: String,
    /// The container's name, for `docker inspect`. Empty when Compose didn't print one.
    #[serde(rename = "Name", default)]
    pub name: String,
    /// `created`, `running`, `restarting`, `exited`, `paused`, `dead`, `removing`.
    #[serde(rename = "State")]
    pub state: String,
    /// Empty without a health check; else `starting`, `healthy` or `unhealthy`.
    #[serde(rename = "Health", default)]
    pub health: String,
}

/// `docker compose ps --format json`: one object per line (Compose 2.21 and later) or one array.
pub fn containers(text: &str) -> Option<Vec<Container>> {
    let text = text.trim();
    if text.is_empty() {
        return Some(Vec::new());
    }
    if text.starts_with('[') {
        return serde_json::from_str(text).ok();
    }
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// How an existing language model server's image tag compares with [`crate::manifest::MIN_OLLAMA`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OllamaTag {
    /// A version tag at or above the minimum.
    Current,
    /// A version tag below the minimum.
    Outdated,
    /// No version tag (`latest`, a digest pin, a custom tag): Loreforge's own probe decides.
    Unknown,
}

/// The tag of an image reference such as `docker.io/ollama/ollama:0.9.1`, read as a version.
pub fn ollama_tag(image: &str) -> OllamaTag {
    let reference = image.split('@').next().unwrap_or(image);
    let name = reference.rsplit('/').next().unwrap_or(reference);
    let Some((_, tag)) = name.split_once(':') else {
        return OllamaTag::Unknown;
    };
    let mut numbers = tag.split('.').map(|part| {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u32>().ok()
    });
    let (Some(Some(major)), Some(Some(minor))) = (numbers.next(), numbers.next()) else {
        return OllamaTag::Unknown;
    };
    let patch = numbers.next().flatten().unwrap_or(0);
    if (major, minor, patch) < crate::manifest::MIN_OLLAMA {
        OllamaTag::Outdated
    } else {
        OllamaTag::Current
    }
}

/// What `docker inspect` says of a container, through the fixed template of
/// [`crate::docker::INSPECT_FORMAT`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspected {
    /// The image reference the container was created from.
    pub image: String,
    /// Whether it has GPU device requests.
    pub gpu: bool,
    /// Each network the container is on, with its aliases there.
    pub networks: Vec<(String, Vec<String>)>,
}

impl Inspected {
    /// Whether the container is on `network` with the alias `alias`.
    pub fn has_alias(&self, network: &str, alias: &str) -> bool {
        self.networks
            .iter()
            .any(|(name, aliases)| name == network && aliases.iter().any(|a| a == alias))
    }
}

pub fn inspected(text: &str) -> Option<Inspected> {
    let value: Value = serde_json::from_str(text.trim()).ok()?;
    let networks = value["networks"]
        .as_object()
        .map(|networks| {
            networks
                .iter()
                .map(|(name, network)| {
                    let aliases = network["Aliases"]
                        .as_array()
                        .map(|aliases| {
                            aliases
                                .iter()
                                .filter_map(|a| a.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    (name.clone(), aliases)
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Inspected {
        image: value["image"].as_str()?.to_owned(),
        gpu: value["gpu"].as_bool().unwrap_or(false),
        networks,
    })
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
    fn compose_ps_in_both_shapes() {
        let lines = "{\"Service\":\"rag\",\"State\":\"running\",\"Health\":\"healthy\",\"Name\":\"x\"}\n\
                     {\"Service\":\"rag-ollama\",\"State\":\"exited\",\"Health\":\"\"}\n";
        let array = r#"[{"Service":"rag","Name":"x","State":"running","Health":"healthy"},{"Service":"rag-ollama","State":"exited"}]"#;
        let expected = vec![
            Container {
                service: "rag".into(),
                name: "x".into(),
                state: "running".into(),
                health: "healthy".into(),
            },
            Container {
                service: "rag-ollama".into(),
                name: String::new(),
                state: "exited".into(),
                health: String::new(),
            },
        ];
        assert_eq!(containers(lines), Some(expected.clone()));
        assert_eq!(containers(array), Some(expected));
        assert_eq!(containers(""), Some(Vec::new()));
        assert_eq!(containers("[]"), Some(Vec::new()));
        assert_eq!(containers("oops"), None);
    }

    #[test]
    fn the_array_shape_has_no_names_to_read() {
        let array = r#"[{"Service":"rag","State":"running"}]"#;
        assert_eq!(containers(array).expect("parsed")[0].name, "");
    }

    #[test]
    fn inspect_tag_parsing() {
        use OllamaTag::*;
        for (image, expected) in [
            ("ollama/ollama:0.40.22", Current),
            ("docker.io/ollama/ollama:0.40.22", Current),
            ("ollama/ollama:0.40.18", Current),
            ("ollama/ollama:0.41", Current),
            ("ollama/ollama:1.0", Current),
            ("ollama/ollama:0.40.22-rocm", Current),
            // Older than Inkling 2 Mini needs (ADR-159), though new enough for tool calls.
            ("ollama/ollama:0.40.17", Outdated),
            ("ollama/ollama:0.9.1", Outdated),
            ("ollama/ollama:0.5.4", Outdated),
            ("ollama/ollama:0.7.99", Outdated),
            ("registry:5000/ollama/ollama:0.5.4", Outdated),
            ("ollama/ollama:latest", Unknown),
            ("ollama/ollama", Unknown),
            ("registry:5000/ollama/ollama", Unknown),
            ("ollama/ollama@sha256:abcdef", Unknown),
            ("ollama/ollama:rocm", Unknown),
            ("ollama/ollama:0", Unknown),
        ] {
            assert_eq!(ollama_tag(image), expected, "{image}");
        }
    }

    #[test]
    fn inspect_output_in_the_fixed_shape() {
        let text = r#"{"image":"ollama/ollama:0.9.1","gpu":true,"networks":{
            "wiki_rag-internal":{"Aliases":["rag-ollama","abc"]},
            "wiki_ollama-gateway":{"Aliases":["rag-ollama","ollama"]}}}"#;
        let found = inspected(text).expect("parsed");
        assert_eq!(found.image, "ollama/ollama:0.9.1");
        assert!(found.gpu);
        assert!(found.has_alias("wiki_ollama-gateway", "ollama"));
        assert!(!found.has_alias("wiki_rag-internal", "ollama"));
        assert!(!found.has_alias("wiki_other", "ollama"));
        let bare = inspected(r#"{"image":"x","gpu":false,"networks":null}"#).expect("parsed");
        assert!(bare.networks.is_empty() && !bare.gpu);
        assert_eq!(inspected("not json"), None);
        assert_eq!(inspected(r#"{"gpu":true}"#), None);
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

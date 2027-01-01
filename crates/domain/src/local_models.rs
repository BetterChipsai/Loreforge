//! The language models a DM can pick for the Assistant and DM suggestions on a model server of
//! their own (ADR-161). The list is compiled in, so the in-app update brings new models and
//! retires old ones: the module manager downloads whatever library name Loreforge names, and the
//! Assistant asks the server for the model's tag.
//!
//! **Adding a model:** append a [`LocalModel`] with a pinned tag (never `latest`), its download
//! size and the memory it needs as Ollama's library page and a test run show them, how much it
//! thinks, and the oldest Ollama that runs it. It must call tools.
//!
//! **Retiring a model:** set its status to [`Status::Retired`] with the key of the model that
//! replaces it. A DM who uses it keeps it, and the Assistant card asks them to pick another; nobody
//! can pick it anew. Remove the entry a release or more later: a saved key that isn't in the list
//! falls back to [`DEFAULT_KEY`], and the card says so.
//!
//! A key never changes meaning. A new tag for the same model (a new quantisation, say) may keep the
//! key; another model gets a new key.

use serde::{Deserialize, Serialize};

/// The model a server uses until a DM picks one: Inkling 2 Mini (ADR-159).
pub const DEFAULT_KEY: &str = "inkling-2-mini";

/// Whether a model is offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Offered, and named as the one to start with.
    Recommended,
    /// Offered.
    Offered,
    /// No longer offered: the DM who uses it is asked to pick `use_instead`.
    Retired { use_instead: &'static str },
}

/// What a model is asked about thinking before it answers, unless the host set `ASSISTANT_THINK`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Think {
    /// It can't think: nothing is sent, because Ollama refuses `think: true` for it.
    Never,
    /// `think: true`: its own default amount.
    Default,
    /// A level it names, for a model whose own default is too much for an answer's time and length.
    Level(&'static str),
}

/// One model the DM can pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalModel {
    /// Stable, stored in the database: never reused for another model.
    pub key: &'static str,
    /// The Ollama library name, pinned to a tag.
    pub tag: &'static str,
    /// Its own name, shown as it is in every language.
    pub name: &'static str,
    /// What the download takes on disk, as the library lists it.
    pub download_bytes: u64,
    /// About how much memory it needs at the Assistant's context size: GPU memory, or RAM for
    /// what doesn't fit.
    pub memory_bytes: u64,
    pub think: Think,
    /// The oldest Ollama it is offered for: what it needs, or the oldest it was tried with.
    pub min_ollama: (u32, u32, u32),
    pub status: Status,
}

/// Sizes in the units the app shows, so the figure Ollama's library lists (19GB) shows as it is.
/// For a download that overstates the size by about 7 %, which errs on the safe side in the disk
/// check.
const GIB: u64 = 1024 * 1024 * 1024;

/// Every model, recommended first.
pub static LOCAL_MODELS: &[LocalModel] = &[
    LocalModel {
        key: DEFAULT_KEY,
        tag: "inkling-2-mini:26b-a5b",
        name: "Inkling 2 Mini",
        download_bytes: 19 * GIB,
        memory_bytes: 20 * GIB,
        think: Think::Default,
        // The first Ollama with its architecture on Linux.
        min_ollama: (0, 40, 18),
        status: Status::Recommended,
    },
    LocalModel {
        key: "gemma-4-12b",
        tag: "gemma4:12b-it-q4_K_M",
        name: "Gemma 4 12B",
        download_bytes: 8 * GIB,
        memory_bytes: 10 * GIB,
        think: Think::Default,
        min_ollama: (0, 40, 18),
        status: Status::Offered,
    },
    LocalModel {
        key: "qwen-4-35b",
        tag: "qwen4:35b-a3b-q4_K_M",
        name: "Qwen 4 35B-A3B",
        download_bytes: 37 * GIB,
        memory_bytes: 40 * GIB,
        think: Think::Default,
        // The first release that names Qwen 4.
        min_ollama: (0, 40, 22),
        status: Status::Offered,
    },
    LocalModel {
        key: "muse-glimmer-1-5",
        tag: "muse-glimmer-1.5:30b-q4_K",
        name: "Muse Glimmer 1.5",
        download_bytes: 19 * GIB,
        // The weights, its image part and its draft model, and the buffers Meta counts.
        memory_bytes: 22 * GIB,
        // Its own default is `xhigh`, which can use up an answer before its first word.
        think: Think::Level("medium"),
        // 0.40.25 runs it; its tool calls are reliable from the next release on.
        min_ollama: (0, 40, 26),
        status: Status::Offered,
    },
];

/// Models Loreforge downloaded before they were in this list, or that left it: the module
/// manager's model server may still hold them, and a change of model deletes them like any other
/// model from the list (ADR-161). Qwen 2.5 14B was the default before ADR-159.
pub static FORMER_TAGS: &[&str] = &["qwen2.5:14b-instruct-q4_K_M"];

/// Whether Loreforge may have downloaded `tag`: a model of the list, or a former one.
pub fn known_tag(tag: &str) -> bool {
    by_tag(tag).is_some() || FORMER_TAGS.contains(&tag)
}

/// The model with `key`, retired or not.
pub fn find(key: &str) -> Option<&'static LocalModel> {
    LOCAL_MODELS.iter().find(|model| model.key == key)
}

/// The model whose tag is `tag`: a host's `ASSISTANT_MODEL` may name one.
pub fn by_tag(tag: &str) -> Option<&'static LocalModel> {
    LOCAL_MODELS.iter().find(|model| model.tag == tag)
}

/// The model a server uses until a DM picks one.
pub fn default_model() -> &'static LocalModel {
    find(DEFAULT_KEY).expect("the default model is in the list")
}

impl LocalModel {
    pub fn retired(&self) -> bool {
        matches!(self.status, Status::Retired { .. })
    }

    /// Whether an Ollama of `version` (`0.40.22`, `v0.40.22-rc1`) is too old for it; `None` when
    /// the version doesn't parse.
    pub fn needs_newer(&self, version: &str) -> Option<bool> {
        let numbers = version.trim().trim_start_matches('v');
        let numbers = numbers.split(['-', '+']).next().unwrap_or(numbers);
        let mut parts = numbers.split('.');
        let mut next = || parts.next()?.parse::<u32>().ok();
        let found = (next()?, next()?, next()?);
        Some(found < self.min_ollama)
    }

    /// `0.40.18`.
    pub fn min_ollama_text(&self) -> String {
        let (major, minor, patch) = self.min_ollama;
        format!("{major}.{minor}.{patch}")
    }
}

/// What a DM saved: the key of a model from the list. `None` until they pick one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolved {
    /// The saved model, or the default when none was saved.
    Listed(&'static LocalModel),
    /// The saved key isn't in this version's list any more: the default is used.
    Removed(&'static LocalModel),
}

impl Resolved {
    pub fn model(self) -> &'static LocalModel {
        match self {
            Self::Listed(model) | Self::Removed(model) => model,
        }
    }
}

/// The model a saved key stands for.
pub fn resolve(saved: Option<&str>) -> Resolved {
    match saved {
        None => Resolved::Listed(default_model()),
        Some(key) => find(key).map_or_else(|| Resolved::Removed(default_model()), Resolved::Listed),
    }
}

/// Whether a DM may save `key`: a model in the list that isn't retired, or the retired one they
/// already use (saving the same choice again changes nothing).
pub fn may_pick(key: &str, current: Option<&str>) -> bool {
    find(key).is_some_and(|model| !model.retired() || current == Some(key))
}

/// One entry of the model list, as a DM's card shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LocalModelOptionView {
    /// The model's key in the list (`id`, so no answer carries a field named `key`: ADR-155's
    /// check for a leaked API key looks for one).
    pub id: String,
    pub name: String,
    /// The Ollama library name: what `ollama pull` takes.
    pub tag: String,
    pub download_bytes: u64,
    pub memory_bytes: u64,
    pub recommended: bool,
    /// No longer offered; the list carries it only while it is the one in use.
    pub retired: bool,
    /// For a retired model, the id of the one to pick instead.
    pub use_instead: Option<String>,
    /// The oldest Ollama it runs on.
    pub min_ollama: String,
    /// Whether the model server is too old for it; `None` while its version is unknown.
    pub needs_newer_ollama: Option<bool>,
}

/// The list a DM picks from: every model that isn't retired, and the retired one in use. `version`
/// is the model server's, when known.
pub fn options(current: Option<&str>, version: Option<&str>) -> Vec<LocalModelOptionView> {
    LOCAL_MODELS
        .iter()
        .filter(|model| !model.retired() || current == Some(model.key))
        .map(|model| LocalModelOptionView {
            id: model.key.to_owned(),
            name: model.name.to_owned(),
            tag: model.tag.to_owned(),
            download_bytes: model.download_bytes,
            memory_bytes: model.memory_bytes,
            recommended: model.status == Status::Recommended,
            retired: model.retired(),
            use_instead: match model.status {
                Status::Retired { use_instead } => Some(use_instead.to_owned()),
                _ => None,
            },
            min_ollama: model.min_ollama_text(),
            needs_newer_ollama: version.and_then(|version| model.needs_newer(version)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// A tag the module manager accepts: a library name with a pinned tag, never `latest`.
    fn pinned_library_tag(tag: &str) -> bool {
        let Some((name, version)) = tag.split_once(':') else {
            return false;
        };
        let ok = |text: &str, extra: &[char]| {
            text.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || extra.contains(&c))
        };
        ok(name, &['.', '_', '-'])
            && !name.chars().any(|c| c.is_ascii_uppercase())
            && ok(version, &['.', '_', '-'])
            && version != "latest"
    }

    #[test]
    fn the_list_is_consistent() {
        let keys: BTreeSet<_> = LOCAL_MODELS.iter().map(|m| m.key).collect();
        let tags: BTreeSet<_> = LOCAL_MODELS.iter().map(|m| m.tag).collect();
        assert_eq!(keys.len(), LOCAL_MODELS.len(), "keys repeat");
        assert_eq!(tags.len(), LOCAL_MODELS.len(), "tags repeat");
        assert_eq!(LOCAL_MODELS[0].key, DEFAULT_KEY);
        assert_eq!(default_model().status, Status::Recommended);
        let recommended = LOCAL_MODELS
            .iter()
            .filter(|m| m.status == Status::Recommended)
            .count();
        assert_eq!(recommended, 1);
        for model in LOCAL_MODELS {
            assert!(
                model
                    .key
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{}",
                model.key
            );
            assert!(model.key.len() <= 64);
            assert!(pinned_library_tag(model.tag), "{}", model.tag);
            assert!(!model.name.is_empty());
            assert!(model.download_bytes > 0 && model.memory_bytes >= model.download_bytes);
            // Ollama streams tool calls from 0.8.0 (ADR-149).
            assert!(model.min_ollama >= crate::assistant::MIN_TOOLS_VERSION);
            if let Status::Retired { use_instead } = model.status {
                let instead = find(use_instead).expect("the replacement is in the list");
                assert!(!instead.retired(), "{} points at a retired model", model.key);
            }
        }
    }

    #[test]
    fn the_list_is_the_owners_picks() {
        let tags: Vec<_> = LOCAL_MODELS.iter().map(|m| m.tag).collect();
        assert_eq!(
            tags,
            [
                "inkling-2-mini:26b-a5b",
                "gemma4:12b-it-q4_K_M",
                "qwen4:35b-a3b-q4_K_M",
                "muse-glimmer-1.5:30b-q4_K",
            ]
        );
    }

    #[test]
    fn a_saved_key_resolves_and_a_removed_one_falls_back() {
        assert_eq!(resolve(None), Resolved::Listed(default_model()));
        assert_eq!(resolve(Some("gemma-4-12b")).model().tag, "gemma4:12b-it-q4_K_M");
        assert_eq!(resolve(Some("gone-1b")), Resolved::Removed(default_model()));
        assert_eq!(by_tag("qwen4:35b-a3b-q4_K_M").map(|m| m.key), Some("qwen-4-35b"));
        assert_eq!(by_tag("qwen2.5:14b"), None);
    }

    #[test]
    fn former_models_are_known_but_not_offered() {
        assert!(known_tag("qwen2.5:14b-instruct-q4_K_M"));
        assert!(known_tag("gemma4:12b-it-q4_K_M"));
        assert!(!known_tag("llama3.2:latest"));
        for tag in FORMER_TAGS {
            assert!(by_tag(tag).is_none(), "{tag} is in the list and a former one");
        }
    }

    #[test]
    fn only_offered_models_may_be_picked() {
        assert!(may_pick("gemma-4-12b", None));
        assert!(may_pick(DEFAULT_KEY, Some("gemma-4-12b")));
        assert!(!may_pick("gone-1b", None));
        assert!(!may_pick("", None));
    }

    #[test]
    fn versions_against_a_models_floor() {
        let qwen = find("qwen-4-35b").expect("listed");
        assert_eq!(qwen.needs_newer("0.40.21"), Some(true));
        assert_eq!(qwen.needs_newer("0.40.22"), Some(false));
        assert_eq!(qwen.needs_newer("v0.41.0-rc1"), Some(false));
        assert_eq!(qwen.needs_newer("latest"), None);
        assert_eq!(qwen.min_ollama_text(), "0.40.22");
    }

    #[test]
    fn options_show_every_offered_model_and_the_versions() {
        let shown = options(None, Some("0.40.18"));
        assert_eq!(shown.len(), LOCAL_MODELS.iter().filter(|m| !m.retired()).count());
        assert!(shown[0].recommended && !shown[0].retired);
        let qwen = shown.iter().find(|o| o.id == "qwen-4-35b").expect("listed");
        assert_eq!(qwen.needs_newer_ollama, Some(true));
        assert!(options(None, None).iter().all(|o| o.needs_newer_ollama.is_none()));
    }
}

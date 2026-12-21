//! What the manager may install, compiled in (ADR-152). A request names a module by its key and
//! nothing else: every service, image, volume and command comes from here.

/// A named volume in `docker-compose.yml`. Docker calls it `<project>_<name>`.
#[derive(Debug)]
pub struct Volume {
    pub name: &'static str,
    /// The variable that may name a host folder instead, as in the compose file's
    /// `${RAG_PDF_DIR:-rag-pdfs}`. A host folder is never deleted.
    pub host_dir_var: Option<&'static str>,
}

/// A one-off download into a volume, in a temporary container on Docker's default network: the
/// module's own containers have no route out.
#[derive(Debug)]
pub struct ModelFetch {
    pub volume: &'static Volume,
    pub target: &'static str,
    pub env: &'static [(&'static str, &'static str)],
    pub command: &'static [&'static str],
}

/// The space an install may need, counted only for what isn't there yet. Estimates, with room for
/// the build cache.
#[derive(Debug)]
pub struct Disk {
    pub image: u64,
    pub models: u64,
}

/// A module the DM installs: Sourcebooks or the Assistant.
#[derive(Debug)]
pub struct Module {
    pub key: &'static str,
    /// The compose profile its services and its components' services are in.
    pub profile: &'static str,
    /// Its own services. Its components' services come from `needs`.
    pub services: &'static [&'static str],
    /// The services built from the checkout, and the image they are built as.
    pub build: &'static [&'static str],
    /// The image its own services are built as; `None` when it has no image of its own.
    pub image: Option<&'static str>,
    /// Shared components it needs (keys of [`Component`]).
    pub needs: &'static [&'static str],
    /// The variable that carries the module's secret into its containers; `None` for a module
    /// without a secret.
    pub token_env: Option<&'static str>,
    /// "Also delete the library": the DM's own data.
    pub library: &'static [&'static Volume],
    /// "Also delete the models": downloads that can be fetched again.
    pub models: &'static [&'static Volume],
    pub fetch: Option<ModelFetch>,
    /// The model it pulls into its components' model volumes when a request names none. A module
    /// with one also takes the model an install request names (ADR-161): the DM's choice from the
    /// list compiled into Loreforge, which the Assistant and Sourcebooks share, so a Loreforge
    /// update can offer a new model without a new manager. The name is checked by
    /// [`crate::parse::model_name`].
    pub language_model: Option<&'static str>,
    /// Components (keys) that an install checks when their container already exists: the image
    /// must not be older than [`MIN_OLLAMA`] and the container must be on `ollama-gateway`.
    pub requires_current: &'static [&'static str],
    pub disk: Disk,
}

/// A part several modules may share, such as the language model server. It stays while any
/// installed module needs it.
#[derive(Debug)]
pub struct Component {
    pub key: &'static str,
    pub service: &'static str,
    /// Pulled, not built.
    pub image: &'static str,
    pub models: &'static [&'static Volume],
    /// Where `models[0]` is mounted for a model download; `None` for a component with no models
    /// to pull. The model itself comes from the module ([`Module::language_model`]).
    pub model_target: Option<&'static str>,
    pub disk: Disk,
}

#[derive(Debug)]
pub struct Manifest {
    pub modules: &'static [Module],
    pub components: &'static [Component],
}

const GIB: u64 = 1024 * 1024 * 1024;

/// The language model server, as `docker-compose.yml` names its image. The default model needs
/// Ollama [`MIN_OLLAMA`] or later (ADR-159).
pub const OLLAMA_IMAGE: &str = "ollama/ollama:0.40.22";
/// The oldest Ollama an Assistant install accepts on an existing container: the first that runs
/// Inkling 2 Mini on Linux (its manifest requires 0.40.18; older servers refuse the download).
pub const MIN_OLLAMA: (u32, u32, u32) = (0, 40, 18);
/// The compose network that joins Loreforge and the language model server, and the name the
/// server has on it.
pub const OLLAMA_NETWORK: &str = "ollama-gateway";
pub const OLLAMA_ALIAS: &str = "ollama";
/// The model a Sourcebooks install downloads when the request names none: Inkling 2 Mini, IQ4_NL,
/// about 19 GB with its vision and draft parts (ADR-159). Since ADR-161 Loreforge names the model
/// the Assistant uses, which Sourcebooks' service is asked for with every question.
pub const LANGUAGE_MODEL: &str = "inkling-2-mini:26b-a5b";
/// The model the Assistant chats with when an install names none (`DEFAULT_ASSISTANT_MODEL` of the
/// server). Loreforge names the DM's choice in every install since ADR-161.
pub const ASSISTANT_MODEL: &str = "inkling-2-mini:26b-a5b";

static RAG_PDFS: Volume = Volume {
    name: "rag-pdfs",
    host_dir_var: Some("RAG_PDF_DIR"),
};
static RAG_STATE: Volume = Volume {
    name: "rag-state",
    host_dir_var: None,
};
static RAG_MODELS: Volume = Volume {
    name: "rag-models",
    host_dir_var: Some("RAG_MODELS_DIR"),
};
static RAG_OLLAMA: Volume = Volume {
    name: "rag-ollama",
    host_dir_var: None,
};

pub static MANIFEST: Manifest = Manifest {
    // Sourcebooks stays first: the smoke test reads `modules[0]`.
    modules: &[
        Module {
            key: "sourcebooks",
            profile: "rag",
            services: &["rag"],
            build: &["rag"],
            image: Some("loreforge-rag:local"),
            needs: &["ollama"],
            token_env: Some("RAG_TOKEN"),
            library: &[&RAG_PDFS, &RAG_STATE],
            models: &[&RAG_MODELS],
            fetch: Some(ModelFetch {
                volume: &RAG_MODELS,
                target: "/models",
                env: &[
                    ("ALLOW_NETWORK", "1"),
                    ("HF_HUB_OFFLINE", "0"),
                    ("TRANSFORMERS_OFFLINE", "0"),
                ],
                command: &["python", "-m", "scripts.fetch_models"],
            }),
            language_model: Some(LANGUAGE_MODEL),
            // Its model needs a newer Ollama too since ADR-159, so an install over an old model
            // server stops at the check instead of failing the download after the build.
            requires_current: &["ollama"],
            // The service image is mostly CUDA wheels; the build cache holds them once more.
            disk: Disk {
                image: 16 * GIB,
                models: 6 * GIB,
            },
        },
        // The Assistant (ADR-155): a marker container, so the shared model server counts as used.
        Module {
            key: "assistant",
            profile: "assistant",
            services: &["assistant"],
            build: &[],
            image: None,
            needs: &["ollama"],
            token_env: None,
            library: &[],
            models: &[],
            fetch: None,
            language_model: Some(ASSISTANT_MODEL),
            requires_current: &["ollama"],
            disk: Disk { image: 0, models: 0 },
        },
    ],
    components: &[Component {
        key: "ollama",
        service: "rag-ollama",
        image: OLLAMA_IMAGE,
        models: &[&RAG_OLLAMA],
        model_target: Some("/root/.ollama"),
        // Inkling 2 Mini is about 19 GB; an old model the volume still holds is not counted.
        disk: Disk {
            image: 4 * GIB,
            models: 22 * GIB,
        },
    }],
};

/// Room left over after an install, so the host doesn't run full.
pub const DISK_MARGIN: u64 = 2 * GIB;

impl Manifest {
    pub fn module(&self, key: &str) -> Option<&Module> {
        self.modules.iter().find(|module| module.key == key)
    }

    pub fn component(&self, key: &str) -> Option<&Component> {
        self.components.iter().find(|component| component.key == key)
    }

    /// The components `module` needs, in manifest order.
    pub fn needed_by<'a>(&'a self, module: &'a Module) -> impl Iterator<Item = &'a Component> {
        self.components
            .iter()
            .filter(|component| module.needs.contains(&component.key))
    }

    /// The components that uninstalling `module` frees: those it needs and no other module in
    /// `present` (modules with any container left) needs.
    pub fn freed_by<'a>(&'a self, module: &'a Module, present: &[&str]) -> Vec<&'a Component> {
        self.needed_by(module)
            .filter(|component| {
                !self.modules.iter().any(|other| {
                    other.key != module.key
                        && present.contains(&other.key)
                        && other.needs.contains(&component.key)
                })
            })
            .collect()
    }

    /// Every compose profile the manifest uses.
    pub fn profiles(&self) -> Vec<&'static str> {
        let mut profiles: Vec<&'static str> = self.modules.iter().map(|m| m.profile).collect();
        profiles.sort_unstable();
        profiles.dedup();
        profiles
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The text of one service block of the compose file: its name line to the next line that
    /// is indented by two spaces or less (comments and blank lines don't end it).
    fn block<'a>(compose: &'a str, service: &str) -> &'a str {
        let start = compose
            .find(&format!("\n  {service}:\n"))
            .unwrap_or_else(|| panic!("no {service} service"))
            + 1;
        let rest = &compose[start..];
        let mut at = 0;
        for (i, line) in rest.split_inclusive('\n').enumerate() {
            let top =
                !line.trim().is_empty() && !line.trim_start().starts_with('#') && !line.starts_with("   ");
            if i > 0 && top {
                return &rest[..at];
            }
            at += line.len();
        }
        rest
    }

    /// The profiles a service block lists, from its first line.
    fn profiles(block: &str) -> Vec<String> {
        let line = block.lines().nth(1).expect("a profiles line").trim();
        let list = line
            .strip_prefix("profiles: [")
            .and_then(|l| l.strip_suffix(']'))
            .unwrap_or_else(|| panic!("profiles must be the first key: {line}"));
        list.split(',')
            .map(|p| p.trim().trim_matches('"').to_owned())
            .collect()
    }

    /// The manifest and the compose file must agree, or the manager would act on services and
    /// volumes that aren't there.
    #[test]
    fn manifest_matches_the_compose_file() {
        let compose = include_str!("../../../docker-compose.yml");
        for module in MANIFEST.modules {
            for service in module.services.iter().chain(module.build) {
                let block = block(compose, service);
                assert!(
                    profiles(block).contains(&module.profile.to_owned()),
                    "{service} isn't a service in the {} profile",
                    module.profile
                );
            }
            if let Some(image) = module.image {
                assert!(compose.contains(&format!("image: {image}\n")));
            }
            if let Some(token_env) = module.token_env {
                assert!(compose.contains(&format!("{token_env}: ${{{token_env}:-}}")));
            }
            for component in MANIFEST.needed_by(module) {
                let block = block(compose, component.service);
                // A shared service lists the profile of every module that needs it.
                for other in MANIFEST
                    .modules
                    .iter()
                    .filter(|m| m.needs.contains(&component.key))
                {
                    assert!(
                        profiles(block).contains(&other.profile.to_owned()),
                        "{} must be in the {} profile",
                        component.service,
                        other.profile
                    );
                }
                assert!(
                    block.contains(&format!("\n    image: {}\n", component.image)),
                    "{} doesn't run {}",
                    component.service,
                    component.image
                );
            }
            for key in module.needs {
                assert!(MANIFEST.component(key).is_some(), "{key} isn't a component");
            }
            for key in module.requires_current {
                assert!(module.needs.contains(key), "{key} isn't needed by {}", module.key);
            }
        }
        let volumes = MANIFEST
            .modules
            .iter()
            .flat_map(|m| m.library.iter().chain(m.models))
            .chain(MANIFEST.components.iter().flat_map(|c| c.models));
        for volume in volumes {
            assert!(
                compose.contains(&format!("\n  {}:\n", volume.name)),
                "{}",
                volume.name
            );
            let source = match volume.host_dir_var {
                Some(var) => format!("${{{var}:-{}}}:", volume.name),
                None => format!("- {}:", volume.name),
            };
            assert!(compose.contains(&source), "{source}");
        }
        // The model server is on the gateway as `ollama`, and the gateway is internal.
        let ollama = block(compose, "rag-ollama");
        assert!(ollama.contains(&format!("{OLLAMA_NETWORK}:\n        aliases: [{OLLAMA_ALIAS}]")));
        assert!(compose.contains(&format!("\n  {OLLAMA_NETWORK}:\n    internal: true\n")));
        // The marker has no network and does nothing.
        let marker = block(compose, "assistant");
        for needed in [
            "entrypoint:",
            "healthcheck:",
            "read_only: true",
            "network_mode: none",
            "depends_on:",
        ] {
            assert!(marker.contains(needed), "the assistant marker lacks {needed}");
        }
        assert!(!marker.contains("networks:"));
        assert!(marker.contains(&format!("image: {OLLAMA_IMAGE}\n")));
    }

    #[test]
    fn volume_and_service_names_are_the_owners() {
        let ollama = MANIFEST.component("ollama").expect("a component");
        assert_eq!(ollama.service, "rag-ollama");
        assert_eq!(ollama.models[0].name, "rag-ollama");
        let sourcebooks = MANIFEST.module("sourcebooks").expect("a module");
        assert_eq!(sourcebooks.services, ["rag"]);
        assert_eq!(
            sourcebooks.library.iter().map(|v| v.name).collect::<Vec<_>>(),
            ["rag-pdfs", "rag-state"]
        );
        assert_eq!(sourcebooks.models[0].name, "rag-models");
        assert_eq!(MANIFEST.modules[0].key, "sourcebooks");
    }

    #[test]
    fn sourcebooks_has_no_model_of_its_own() {
        // Its service asks for the model Loreforge names, the Assistant's (ADR-161), so both
        // download the same one when a request names none.
        let config = include_str!("../../../modules/dnd-rag/config.yaml");
        assert!(!config.contains("\n    model:"));
        assert_eq!(LANGUAGE_MODEL, ASSISTANT_MODEL);
        let fetch = include_str!("../../../modules/dnd-rag/scripts/fetch_models.py");
        assert!(fetch.contains("ALLOW_NETWORK=1 HF_HUB_OFFLINE=0 TRANSFORMERS_OFFLINE=0"));
    }

    #[test]
    fn the_assistant_model_is_the_servers_default() {
        let config = include_str!("../../server/src/config.rs");
        assert!(
            config.contains(&format!(
                "pub const DEFAULT_ASSISTANT_MODEL: &str = \"{ASSISTANT_MODEL}\";"
            )),
            "ASSISTANT_MODEL differs from DEFAULT_ASSISTANT_MODEL"
        );
    }

    #[test]
    fn the_ollama_tag_is_new_enough() {
        let tag = OLLAMA_IMAGE.rsplit_once(':').expect("a tag").1;
        assert_eq!(
            crate::parse::ollama_tag(OLLAMA_IMAGE),
            crate::parse::OllamaTag::Current,
            "{tag}"
        );
    }

    #[test]
    fn profiles_are_assistant_and_rag() {
        assert_eq!(MANIFEST.profiles(), ["assistant", "rag"]);
    }

    /// Sourcebooks and the Assistant share the language model server: it stays while either is
    /// there, and the last one out frees it.
    #[test]
    fn a_shared_component_stays_while_another_module_needs_it() {
        let sourcebooks = MANIFEST.module("sourcebooks").expect("in the manifest");
        let assistant = MANIFEST.module("assistant").expect("in the manifest");
        let freed = |module: &Module, present: &[&str]| -> Vec<&str> {
            MANIFEST.freed_by(module, present).iter().map(|c| c.key).collect()
        };
        assert_eq!(freed(sourcebooks, &["sourcebooks"]), ["ollama"]);
        assert_eq!(freed(assistant, &["assistant"]), ["ollama"]);
        assert!(freed(sourcebooks, &["sourcebooks", "assistant"]).is_empty());
        assert!(freed(assistant, &["sourcebooks", "assistant"]).is_empty());
        assert_eq!(freed(assistant, &["sourcebooks"]).len(), 0);
        assert_eq!(freed(sourcebooks, &["assistant"]).len(), 0);
    }
}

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

/// A module the DM installs: Sourcebooks now, the Assistant later.
#[derive(Debug)]
pub struct Module {
    pub key: &'static str,
    /// The compose profile its services and its components' services are in.
    pub profile: &'static str,
    /// Its own services. Its components' services come from `needs`.
    pub services: &'static [&'static str],
    /// The services built from the checkout, and the image they are built as.
    pub build: &'static [&'static str],
    pub image: &'static str,
    /// Shared components it needs (keys of [`Component`]).
    pub needs: &'static [&'static str],
    /// The variable that carries the module's secret into its containers.
    pub token_env: &'static str,
    /// "Also delete the library": the DM's own data.
    pub library: &'static [&'static Volume],
    /// "Also delete the models": downloads that can be fetched again.
    pub models: &'static [&'static Volume],
    pub fetch: Option<ModelFetch>,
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
    /// The model to pull into `models[0]`, mounted at `target`.
    pub model: Option<(&'static str, &'static str)>,
    pub disk: Disk,
}

#[derive(Debug)]
pub struct Manifest {
    pub modules: &'static [Module],
    pub components: &'static [Component],
}

const GIB: u64 = 1024 * 1024 * 1024;

/// The language model server, as `docker-compose.yml` names its image.
pub const OLLAMA_IMAGE: &str = "ollama/ollama:0.5.4";
/// The model Sourcebooks answers with (`modules/dnd-rag/config.yaml`).
pub const LANGUAGE_MODEL: &str = "qwen2.5:14b-instruct-q4_K_M";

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
    modules: &[Module {
        key: "sourcebooks",
        profile: "rag",
        services: &["rag"],
        build: &["rag"],
        image: "loreforge-rag:local",
        needs: &["ollama"],
        token_env: "RAG_TOKEN",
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
        // The service image is mostly CUDA wheels; the build cache holds them once more.
        disk: Disk {
            image: 16 * GIB,
            models: 6 * GIB,
        },
    }],
    components: &[Component {
        key: "ollama",
        service: "rag-ollama",
        image: OLLAMA_IMAGE,
        models: &[&RAG_OLLAMA],
        model: Some((LANGUAGE_MODEL, "/root/.ollama")),
        disk: Disk {
            image: 4 * GIB,
            models: 10 * GIB,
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

    /// The manifest and the compose file must agree, or the manager would act on services and
    /// volumes that aren't there.
    #[test]
    fn manifest_matches_the_compose_file() {
        let compose = include_str!("../../../docker-compose.yml");
        for module in MANIFEST.modules {
            for service in module.services.iter().chain(module.build) {
                assert!(
                    compose.contains(&format!("\n  {service}:\n    profiles: [\"{}\"]", module.profile)),
                    "{service} isn't a service in the {} profile",
                    module.profile
                );
            }
            assert!(compose.contains(&format!("image: {}\n", module.image)));
            assert!(compose.contains(&format!("{}: ${{{}:-}}", module.token_env, module.token_env)));
            for component in MANIFEST.needed_by(module) {
                assert!(compose.contains(&format!(
                    "\n  {}:\n    profiles: [\"{}\"]\n    image: {}\n",
                    component.service, module.profile, component.image
                )));
            }
            for key in module.needs {
                assert!(MANIFEST.component(key).is_some(), "{key} isn't a component");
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
    }

    #[test]
    fn the_language_model_is_the_one_the_service_asks_for() {
        let config = include_str!("../../../modules/dnd-rag/config.yaml");
        assert!(config.contains(&format!("model: {LANGUAGE_MODEL} ")));
        let fetch = include_str!("../../../modules/dnd-rag/scripts/fetch_models.py");
        assert!(fetch.contains("ALLOW_NETWORK=1 HF_HUB_OFFLINE=0 TRANSFORMERS_OFFLINE=0"));
    }

    /// Sourcebooks with a second module that shares its language model server, as the Assistant
    /// will.
    pub(crate) static SHARED: Manifest = Manifest {
        modules: &[
            Module {
                key: "sourcebooks",
                ..MODULE
            },
            Module {
                key: "assistant",
                profile: "assistant",
                services: &["assistant"],
                ..MODULE
            },
        ],
        components: MANIFEST.components,
    };
    const MODULE: Module = Module {
        key: "",
        profile: "rag",
        services: &["rag"],
        build: &["rag"],
        image: "loreforge-rag:local",
        needs: &["ollama"],
        token_env: "RAG_TOKEN",
        library: &[&RAG_PDFS, &RAG_STATE],
        models: &[&RAG_MODELS],
        fetch: None,
        disk: Disk {
            image: GIB,
            models: GIB,
        },
    };

    #[test]
    fn a_shared_component_stays_while_another_module_needs_it() {
        let sourcebooks = SHARED.module("sourcebooks").expect("in the manifest");
        let freed = |present: &[&str]| -> Vec<&str> {
            SHARED
                .freed_by(sourcebooks, present)
                .iter()
                .map(|c| c.key)
                .collect()
        };
        assert_eq!(freed(&["sourcebooks"]), ["ollama"]);
        assert_eq!(freed(&[]), ["ollama"]);
        assert!(freed(&["sourcebooks", "assistant"]).is_empty());
        assert_eq!(MANIFEST.profiles(), ["rag"]);
        assert_eq!(SHARED.profiles(), ["assistant", "rag"]);
    }
}

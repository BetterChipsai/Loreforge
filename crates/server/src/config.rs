//! Runtime configuration from environment variables (SPEC §2). Invalid values fail fast at startup
//! with a message that names the variable.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use ipnet::IpNet;
use loreforge_domain::admin::UpdateCheckMode;
use loreforge_domain::local_models::{self, LocalModel, Think};
use tracing_subscriber::EnvFilter;
use url::Url;

/// The database file inside `DATA_DIR`. A fixed storage identifier: it must never follow the
/// product name, or a rename would silently start from an empty database.
pub const DATABASE_FILE: &str = "loreforge.db";

/// Every environment variable the server reads.
pub const ENV_VARS: &[&str] = &[
    "DATA_DIR",
    "BIND_ADDR",
    "PUBLIC_URL",
    "MAX_UPLOAD_MB",
    "MAX_MAP_UPLOAD_MB",
    "SESSION_TTL_DAYS",
    "TRUSTED_PROXIES",
    "LOG_FORMAT",
    "RUST_LOG",
    "UPDATE_CHECK",
    "OLLAMA_URL",
    "ASSISTANT_MODEL",
    "ASSISTANT_CONCURRENCY",
    "ASSISTANT_TURN_TIMEOUT_SECS",
    "ASSISTANT_MAX_TOOL_CALLS",
    "ASSISTANT_NUM_CTX",
    "ASSISTANT_THINK",
    "ASSISTANT_CLOUD",
    "MODMAN_URL",
    "MODMAN_TOKEN_FILE",
];

/// The environment variables of optional modules compiled in (feature `rag`).
#[cfg(feature = "rag")]
const MODULE_ENV_VARS: &[&str] = crate::rag::config::ENV_VARS;
#[cfg(not(feature = "rag"))]
const MODULE_ENV_VARS: &[&str] = &[];

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    pub bind_addr: SocketAddr,
    /// The externally visible URL, e.g. `https://wiki.example.com`. Used for links and the CSRF
    /// Origin check.
    pub public_url: Url,
    /// `public_url` serialized as an origin (`scheme://host[:port]`), compared against `Origin`.
    pub public_origin: String,
    pub max_upload_bytes: u64,
    pub max_map_upload_bytes: u64,
    pub session_ttl: Duration,
    /// Reverse proxies whose `X-Forwarded-For` header is trusted (ADR-029).
    pub trusted_proxies: Vec<IpNet>,
    pub log_format: LogFormat,
    /// Validated `RUST_LOG` directives (default `info`).
    pub log_filter: String,
    /// `UPDATE_CHECK`: whether and when the server asks GitHub for a newer release (ADR-139).
    pub update_check: UpdateCheckMode,
    /// The built-in assistant chat (ADR-149): the hand-set endpoint, `None` unless `OLLAMA_URL` is
    /// set. Whether the Assistant is on, and which model answers, is `chat::module::select`.
    pub assistant: Option<AssistantSettings>,
    /// The `ASSISTANT_*` limits and model name: always parsed, so a model the module manager
    /// installs runs under them too (ADR-155).
    pub assistant_tuning: AssistantTuning,
    /// `ASSISTANT_CLOUD`: whether a DM may turn the Claude API on (ADR-155). `allowed` by default.
    pub assistant_cloud_allowed: bool,
    /// The module manager (ADR-152): `None` unless `MODMAN_URL` is set. It installs the
    /// Assistant's model server in every build and Sourcebooks in a build with the module.
    pub modman: Option<crate::module_manager::config::InstallerSettings>,
    /// Whether a module manager may install the Assistant's model: `MODMAN_URL` is set.
    pub assistant_managed_possible: bool,
    /// The Sourcebooks module: `None` unless `RAG_URL` and `RAG_TOKEN` are set.
    #[cfg(feature = "rag")]
    pub rag: Option<crate::rag::config::RagSettings>,
}

/// The assistant chat's settings (ADR-149). The chat is off unless `OLLAMA_URL` is set; setting
/// any other `ASSISTANT_*` variable without it is a mistake and fails startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantSettings {
    /// The Ollama server's base URL, e.g. `http://ollama:11434/`.
    pub url: Url,
    /// The model name sent to Ollama; it must support tool calling.
    pub model: String,
    /// Model turns running at once (one GPU serves everyone).
    pub concurrency: usize,
    /// How long one answer may take, from its start to its end.
    pub turn_timeout: Duration,
    /// Tool calls the model may make in one answer.
    pub max_tool_calls: usize,
    /// The context window asked of the model, in tokens.
    pub num_ctx: u32,
    /// How much the model thinks before it answers (Ollama's `think`).
    pub think: Thinking,
}

/// What the model is asked about thinking before it answers (`ASSISTANT_THINK`, Ollama's `think`,
/// ADR-159). Thinking happens before the first word of the answer and counts against the answer's
/// length limit, so on a CPU it is the slowest part of a reply.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Thinking {
    /// `think: false`: no thinking, or the least a model that always thinks can do (Inkling 2 Mini
    /// then still writes a short hidden plan). Harmless for a model that can't think.
    Off,
    /// `think: true`: the model's own default amount (Inkling 2 Mini's is `high`). The default for
    /// the default model (the owner's choice, 2026-12-16). Ollama refuses it for a model that
    /// can't think, so another model gets [`Thinking::ModelDefault`] unless the host says.
    #[default]
    On,
    /// A level the model names in `ollama show`, such as `low` or `medium`.
    Level(String),
    /// Send nothing: the model decides, as before ADR-159.
    ModelDefault,
}

impl Thinking {
    /// The value of the request's `think` field, `None` to leave it out.
    pub fn request_value(&self) -> Option<serde_json::Value> {
        match self {
            Self::Off => Some(false.into()),
            Self::On => Some(true.into()),
            Self::Level(level) => Some(level.as_str().into()),
            Self::ModelDefault => None,
        }
    }
}

/// The `ASSISTANT_*` settings that do not depend on where the model runs (ADR-155).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantTuning {
    pub model: String,
    pub concurrency: usize,
    pub turn_timeout: Duration,
    pub max_tool_calls: usize,
    pub num_ctx: u32,
    pub think: Thinking,
    /// The host set `ASSISTANT_MODEL`: it wins over the model a DM picks (ADR-161).
    pub model_set_by_host: bool,
    /// The host set `ASSISTANT_THINK`: it wins over what the picked model's entry says.
    pub think_set_by_host: bool,
}

impl Default for AssistantTuning {
    fn default() -> Self {
        Self {
            model: DEFAULT_ASSISTANT_MODEL.to_owned(),
            concurrency: 1,
            turn_timeout: Duration::from_secs(300),
            max_tool_calls: 8,
            num_ctx: DEFAULT_ASSISTANT_NUM_CTX,
            think: Thinking::default(),
            model_set_by_host: false,
            think_set_by_host: false,
        }
    }
}

impl AssistantTuning {
    /// The settings with the model a DM picked (ADR-161), unless the host named one: its tag, and
    /// thinking as its entry says unless the host set `ASSISTANT_THINK`.
    #[must_use]
    pub fn for_model(&self, model: &LocalModel) -> Self {
        if self.model_set_by_host {
            return self.clone();
        }
        Self {
            model: model.tag.to_owned(),
            think: if self.think_set_by_host {
                self.think.clone()
            } else {
                thinking_of(model.tag)
            },
            ..self.clone()
        }
    }

    /// The settings for a model server at `url`.
    pub fn with_url(&self, url: Url) -> AssistantSettings {
        AssistantSettings {
            url,
            model: self.model.clone(),
            concurrency: self.concurrency,
            turn_timeout: self.turn_timeout,
            max_tool_calls: self.max_tool_calls,
            num_ctx: self.num_ctx,
            think: self.think.clone(),
        }
    }
}

/// The model when `ASSISTANT_MODEL` is unset: Inkling 2 Mini (ADR-159), the Sourcebooks default,
/// which calls tools and needs Ollama 0.40.18 or later. The same model and context size on a shared
/// Ollama avoid a reload.
pub const DEFAULT_ASSISTANT_MODEL: &str = "inkling-2-mini:26b-a5b";
/// The default context window requested from Ollama, in tokens. The DM chat's tool schemas take
/// up to 30% of it (ADR-150); see `chat::tools::tests`.
pub const DEFAULT_ASSISTANT_NUM_CTX: u32 = 16_384;
/// The smallest `ASSISTANT_NUM_CTX` accepted: the DM's prompt (the fixed text and every write tool)
/// plus room for history and tool results must fit (`chat::tools::tests` keeps it true).
pub const MIN_ASSISTANT_NUM_CTX: u32 = 12_288;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Pretty,
    Json,
}

#[derive(Debug, thiserror::Error)]
#[error("{var}: {problem}")]
pub struct ConfigError {
    pub var: &'static str,
    pub problem: String,
}

impl ConfigError {
    pub(crate) fn new(var: &'static str, problem: impl Into<String>) -> Self {
        Self {
            var,
            problem: problem.into(),
        }
    }
}

const MB: u64 = 1024 * 1024;

/// The data directory when `DATA_DIR` is unset.
const DEFAULT_DATA_DIR: &str = "./data";

/// The listen address when `BIND_ADDR` is unset: loopback. The container image sets 0.0.0.0:8080
/// explicitly (ADR-048).
const DEFAULT_BIND_ADDR: &str = "127.0.0.1:8080";

/// `BIND_ADDR` alone, for `loreforge healthcheck`. The probe reads no other variable, so a value
/// that only a newer version accepts (an installed update runs a newer binary than the image's)
/// can't fail the image binary's container health check.
pub fn bind_addr_from_env() -> Result<SocketAddr, ConfigError> {
    require_unicode("BIND_ADDR")?;
    bind_addr_from_lookup(|key| std::env::var(key).ok())
}

/// `BIND_ADDR` from any key lookup, with the same default and parsing as [`Config::from_lookup`].
pub fn bind_addr_from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<SocketAddr, ConfigError> {
    parse_bind_addr(present(get("BIND_ADDR")))
}

/// `DATA_DIR` alone, for the update launcher, which runs before the full configuration is read:
/// a newer version it starts may accept settings this one refuses.
pub fn data_dir_from_env() -> Result<PathBuf, ConfigError> {
    require_unicode("DATA_DIR")?;
    Ok(data_dir_from_lookup(|key| std::env::var(key).ok()))
}

/// `DATA_DIR` from any key lookup, with the same default as [`Config::from_lookup`].
pub fn data_dir_from_lookup(get: impl Fn(&str) -> Option<String>) -> PathBuf {
    PathBuf::from(present(get("DATA_DIR")).unwrap_or_else(|| DEFAULT_DATA_DIR.to_owned()))
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        for &name in ENV_VARS.iter().chain(MODULE_ENV_VARS) {
            require_unicode(name)?;
        }
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Builds the configuration from any key lookup (the environment in production, a map in tests).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let var = |name: &str| present(get(name));

        let data_dir = data_dir_from_lookup(&get);
        let bind_addr = parse_bind_addr(var("BIND_ADDR"))?;

        let public_url =
            parse_public_url(&var("PUBLIC_URL").unwrap_or_else(|| "http://localhost:8080".to_owned()))?;
        let public_origin = public_url.origin().ascii_serialization();

        let max_upload_mb = parse_int("MAX_UPLOAD_MB", var("MAX_UPLOAD_MB"), 20, 1..=1024)?;
        let max_map_upload_mb = parse_int("MAX_MAP_UPLOAD_MB", var("MAX_MAP_UPLOAD_MB"), 200, 1..=4096)?;
        let session_ttl_days = parse_int("SESSION_TTL_DAYS", var("SESSION_TTL_DAYS"), 30, 1..=365)?;

        let trusted_proxies = match var("TRUSTED_PROXIES") {
            None => Vec::new(),
            Some(list) => list
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(parse_net)
                .collect::<Result<_, _>>()?,
        };

        let log_format = match var("LOG_FORMAT").as_deref() {
            None | Some("pretty") => LogFormat::Pretty,
            Some("json") => LogFormat::Json,
            Some(other) => {
                return Err(ConfigError::new(
                    "LOG_FORMAT",
                    format!("expected \"pretty\" or \"json\", got {other:?}"),
                ));
            }
        };

        let log_filter = var("RUST_LOG").unwrap_or_else(|| "info".to_owned());
        EnvFilter::try_new(&log_filter)
            .map_err(|err| ConfigError::new("RUST_LOG", format!("{err} (got {log_filter:?})")))?;

        let update_check = match var("UPDATE_CHECK") {
            None => UpdateCheckMode::default(),
            Some(raw) => UpdateCheckMode::parse(&raw).ok_or_else(|| {
                ConfigError::new(
                    "UPDATE_CHECK",
                    format!("expected \"off\", \"manual\" or \"daily\", got {raw:?}"),
                )
            })?,
        };

        let modman = crate::module_manager::config::from_lookup(&var)?;
        let assistant_managed_possible = modman.is_some();
        let assistant_cloud_allowed = match var("ASSISTANT_CLOUD").as_deref() {
            None | Some("allowed") => true,
            Some("off") => false,
            Some(other) => {
                return Err(ConfigError::new(
                    "ASSISTANT_CLOUD",
                    format!("expected \"allowed\" or \"off\", got {other:?}"),
                ));
            }
        };
        let (assistant, assistant_tuning) = assistant_from_lookup(&var, assistant_managed_possible)?;

        Ok(Self {
            data_dir,
            bind_addr,
            public_url,
            public_origin,
            max_upload_bytes: max_upload_mb * MB,
            max_map_upload_bytes: max_map_upload_mb * MB,
            session_ttl: Duration::from_secs(session_ttl_days * 24 * 60 * 60),
            trusted_proxies,
            log_format,
            log_filter,
            update_check,
            assistant,
            assistant_tuning,
            assistant_cloud_allowed,
            modman,
            assistant_managed_possible,
            #[cfg(feature = "rag")]
            rag: crate::rag::config::from_lookup(&var)?,
        })
    }

    pub fn uses_tls(&self) -> bool {
        self.public_url.scheme() == "https"
    }

    /// True when `PUBLIC_URL` points at this machine (localhost or a loopback address).
    pub fn is_loopback(&self) -> bool {
        match self.public_url.host() {
            Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
    }

    /// OAuth for `/mcp` (ADR-151) is offered only over HTTPS, or on this machine (tests, local use).
    pub fn oauth_transport_ok(&self) -> bool {
        self.uses_tls() || self.is_loopback()
    }

    /// The OAuth issuer: the public origin, with no trailing slash and no path.
    pub fn issuer(&self) -> &str {
        &self.public_origin
    }

    /// The protected resource tokens are bound to: this instance's `/mcp`.
    pub fn mcp_resource(&self) -> String {
        format!("{}/mcp", self.public_origin)
    }

    /// Where the protected-resource metadata (RFC 9728) for `/mcp` is served.
    pub fn prm_url(&self) -> String {
        format!("{}/.well-known/oauth-protected-resource/mcp", self.public_origin)
    }

    pub fn database_path(&self) -> PathBuf {
        self.data_dir.join(DATABASE_FILE)
    }
}

/// `OLLAMA_URL` and the `ASSISTANT_*` settings: the hand-set endpoint (`None` when `OLLAMA_URL` is
/// unset) and the tuning, which is always read. Another `ASSISTANT_*` variable without a URL is a
/// mistake, unless the module manager can install the model (`managed_possible`, ADR-155).
/// `var` yields trimmed, non-empty values.
fn assistant_from_lookup(
    var: &impl Fn(&str) -> Option<String>,
    managed_possible: bool,
) -> Result<(Option<AssistantSettings>, AssistantTuning), ConfigError> {
    const OTHERS: &[&str] = &[
        "ASSISTANT_MODEL",
        "ASSISTANT_CONCURRENCY",
        "ASSISTANT_TURN_TIMEOUT_SECS",
        "ASSISTANT_MAX_TOOL_CALLS",
        "ASSISTANT_NUM_CTX",
        "ASSISTANT_THINK",
    ];
    let raw_url = var("OLLAMA_URL");
    if raw_url.is_none()
        && !managed_possible
        && let Some(&name) = OTHERS.iter().find(|name| var(name).is_some())
    {
        return Err(ConfigError::new(
            name,
            "is set but OLLAMA_URL is not; set OLLAMA_URL to turn the assistant on",
        ));
    }
    let url = raw_url
        .map(|raw| parse_service_url("OLLAMA_URL", &raw, "http://ollama:11434", "the server needs none"))
        .transpose()?;
    let tuning = tuning_from_lookup(var)?;
    Ok((url.map(|url| tuning.with_url(url)), tuning))
}

fn tuning_from_lookup(var: &impl Fn(&str) -> Option<String>) -> Result<AssistantTuning, ConfigError> {
    let model = var("ASSISTANT_MODEL").unwrap_or_else(|| DEFAULT_ASSISTANT_MODEL.to_owned());
    if model.len() > 128 || model.chars().any(char::is_whitespace) {
        return Err(ConfigError::new(
            "ASSISTANT_MODEL",
            format!("must be a model name of at most 128 characters without spaces, got {model:?}"),
        ));
    }
    let concurrency = parse_int("ASSISTANT_CONCURRENCY", var("ASSISTANT_CONCURRENCY"), 1, 1..=8)?;
    let turn_timeout = parse_int(
        "ASSISTANT_TURN_TIMEOUT_SECS",
        var("ASSISTANT_TURN_TIMEOUT_SECS"),
        300,
        10..=1800,
    )?;
    let max_tool_calls = parse_int(
        "ASSISTANT_MAX_TOOL_CALLS",
        var("ASSISTANT_MAX_TOOL_CALLS"),
        8,
        1..=20,
    )?;
    let num_ctx = parse_int(
        "ASSISTANT_NUM_CTX",
        var("ASSISTANT_NUM_CTX"),
        DEFAULT_ASSISTANT_NUM_CTX.into(),
        0..=131_072,
    )?;
    if num_ctx < u64::from(MIN_ASSISTANT_NUM_CTX) {
        return Err(ConfigError::new(
            "ASSISTANT_NUM_CTX",
            format!(
                "must be between {MIN_ASSISTANT_NUM_CTX} and 131072, got {num_ctx}: the assistant's tools and prompt need that much room"
            ),
        ));
    }
    let think = parse_thinking(var("ASSISTANT_THINK"), &model)?;
    Ok(AssistantTuning {
        model,
        concurrency: concurrency as usize,
        turn_timeout: Duration::from_secs(turn_timeout),
        max_tool_calls: max_tool_calls as usize,
        num_ctx: num_ctx as u32,
        think,
        model_set_by_host: var("ASSISTANT_MODEL").is_some(),
        think_set_by_host: var("ASSISTANT_THINK").is_some(),
    })
}

/// What a model is asked about thinking when the host set nothing: what its entry in the model list
/// says (ADR-161; `true` for the default model, ADR-159), and nothing for any other, because Ollama
/// refuses `think: true` for a model that can't think.
fn thinking_of(model: &str) -> Thinking {
    match local_models::by_tag(model).map(|entry| entry.think) {
        Some(Think::Default) => Thinking::On,
        Some(Think::Level(level)) => Thinking::Level(level.to_owned()),
        Some(Think::Never) | None => Thinking::ModelDefault,
    }
}

/// `ASSISTANT_THINK`: `false`, `true`, `default` (send nothing) or a level name. Unset, see
/// [`thinking_of`].
fn parse_thinking(raw: Option<String>, model: &str) -> Result<Thinking, ConfigError> {
    let Some(raw) = raw else {
        return Ok(thinking_of(model));
    };
    let value = raw.to_ascii_lowercase();
    match value.as_str() {
        "false" => Ok(Thinking::Off),
        "true" => Ok(Thinking::On),
        "default" => Ok(Thinking::ModelDefault),
        level
            if (1..=16).contains(&level.len())
                && level.chars().all(|c| c.is_ascii_lowercase() || c == '-') =>
        {
            Ok(Thinking::Level(level.to_owned()))
        }
        _ => Err(ConfigError::new(
            "ASSISTANT_THINK",
            format!("must be false, true, default or a level name such as low, got {raw:?}"),
        )),
    }
}

/// The base URL of a service reached on the internal network (`RAG_URL`, `OLLAMA_URL`): plain
/// `http`, a host, no credentials, query or fragment. A path is allowed (a service behind a
/// prefix); calls go below it, so a trailing slash is added.
///
/// An error shows the value without its credentials, query and fragment (the logs may be shipped
/// elsewhere); `credentials_hint` says where a secret belongs instead.
pub(crate) fn parse_service_url(
    var: &'static str,
    raw: &str,
    example: &str,
    credentials_hint: &str,
) -> Result<Url, ConfigError> {
    let invalid = |problem: &str| match redacted(raw) {
        Some(shown) => ConfigError::new(var, format!("{problem} (got {shown:?})")),
        None => ConfigError::new(var, problem.to_owned()),
    };
    let mut url = Url::parse(raw).map_err(|_| invalid(&format!("expected a URL like {example}")))?;
    if url.scheme() != "http" {
        return Err(invalid(
            "must start with http:// (the service is reached on the internal network)",
        ));
    }
    if url.host().is_none() {
        return Err(invalid("must include a host name"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid(&format!(
            "must not contain credentials ({credentials_hint})"
        )));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("must not have a query or fragment"));
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

/// A URL as it may be shown in an error: no user, password, query or fragment. `None` when it
/// does not parse, because then nothing says which part is secret.
fn redacted(raw: &str) -> Option<String> {
    let mut url = Url::parse(raw).ok()?;
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}

fn require_unicode(name: &'static str) -> Result<(), ConfigError> {
    match std::env::var(name) {
        Err(std::env::VarError::NotUnicode(_)) => Err(ConfigError::new(name, "must be valid UTF-8")),
        _ => Ok(()),
    }
}

/// A set variable's value without surrounding whitespace; blank counts as unset.
fn present(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn parse_bind_addr(raw: Option<String>) -> Result<SocketAddr, ConfigError> {
    let raw = raw.unwrap_or_else(|| DEFAULT_BIND_ADDR.to_owned());
    SocketAddr::from_str(&raw).map_err(|_| {
        ConfigError::new(
            "BIND_ADDR",
            format!("expected an address like 0.0.0.0:8080, got {raw:?}"),
        )
    })
}

fn parse_public_url(raw: &str) -> Result<Url, ConfigError> {
    let invalid = |problem: &str| ConfigError::new("PUBLIC_URL", format!("{problem} (got {raw:?})"));
    let url = Url::parse(raw).map_err(|_| invalid("expected a URL like https://wiki.example.com"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid("must start with http:// or https://"));
    }
    if url.host().is_none() {
        return Err(invalid("must include a host name"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("must not contain credentials"));
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err(invalid(
            "must be an origin without a path, e.g. https://wiki.example.com",
        ));
    }
    Ok(url)
}

fn parse_int(
    var: &'static str,
    raw: Option<String>,
    default: u64,
    range: std::ops::RangeInclusive<u64>,
) -> Result<u64, ConfigError> {
    let Some(raw) = raw else {
        return Ok(default);
    };
    let value: u64 = raw
        .parse()
        .map_err(|_| ConfigError::new(var, format!("expected a whole number, got {raw:?}")))?;
    if !range.contains(&value) {
        return Err(ConfigError::new(
            var,
            format!(
                "must be between {} and {}, got {value}",
                range.start(),
                range.end()
            ),
        ));
    }
    Ok(value)
}

fn parse_net(entry: &str) -> Result<IpNet, ConfigError> {
    if let Ok(net) = IpNet::from_str(entry) {
        return Ok(net);
    }
    IpAddr::from_str(entry).map(IpNet::from).map_err(|_| {
        ConfigError::new(
            "TRUSTED_PROXIES",
            format!("expected IP addresses or CIDR ranges separated by commas, got {entry:?}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn config(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::from_lookup(|key| map.get(key).cloned())
    }

    #[test]
    fn a_bad_service_url_never_shows_its_secrets() {
        for raw in [
            "http://user:hunter2@ollama:11434",
            "http://ollama:11434/?key=hunter2",
            "http://ollama:11434/#hunter2",
            "https://user:hunter2@ollama:11434",
        ] {
            let err = config(&[("OLLAMA_URL", raw)]).expect_err(raw).to_string();
            assert!(!err.contains("hunter2"), "{raw}: {err}");
            assert!(err.contains("OLLAMA_URL"), "{err}");
        }
        let err = config(&[("OLLAMA_URL", "http://user:hunter2@")])
            .expect_err("no host")
            .to_string();
        assert!(!err.contains("hunter2"), "{err}");
    }

    #[test]
    fn defaults() {
        let config = config(&[]).expect("defaults are valid");
        assert_eq!(config.data_dir, PathBuf::from("./data"));
        assert_eq!(config.bind_addr.to_string(), "127.0.0.1:8080");
        assert_eq!(config.log_filter, "info");
        assert!(config.database_path().ends_with(DATABASE_FILE));
        assert_eq!(config.public_origin, "http://localhost:8080");
        assert_eq!(config.max_upload_bytes, 20 * MB);
        assert_eq!(config.max_map_upload_bytes, 200 * MB);
        assert_eq!(config.session_ttl, Duration::from_secs(30 * 86_400));
        assert!(config.trusted_proxies.is_empty());
        assert_eq!(config.log_format, LogFormat::Pretty);
        assert_eq!(config.update_check, UpdateCheckMode::Manual);
        assert!(config.assistant.is_none());
        assert!(!config.uses_tls());
        assert!(config.is_loopback());
    }

    #[test]
    fn public_url_must_be_an_origin() {
        for bad in [
            "wiki.example.com",
            "ftp://wiki.example.com",
            "https://wiki.example.com/sub",
            "https://user:pw@wiki.example.com",
            "https://wiki.example.com/?q=1",
        ] {
            let err = config(&[("PUBLIC_URL", bad)]).expect_err(bad);
            assert_eq!(err.var, "PUBLIC_URL");
        }
        let ok = config(&[("PUBLIC_URL", "https://Wiki.Example.com:8443/")]).expect("valid");
        assert_eq!(ok.public_origin, "https://wiki.example.com:8443");
        assert!(ok.uses_tls());
        assert!(!ok.is_loopback());
    }

    #[test]
    fn numbers_are_validated() {
        assert_eq!(
            config(&[("MAX_UPLOAD_MB", "0")]).expect_err("zero").var,
            "MAX_UPLOAD_MB"
        );
        assert_eq!(
            config(&[("SESSION_TTL_DAYS", "abc")]).expect_err("nan").var,
            "SESSION_TTL_DAYS"
        );
        let ok = config(&[("MAX_MAP_UPLOAD_MB", "512")]).expect("valid");
        assert_eq!(ok.max_map_upload_bytes, 512 * MB);
    }

    #[test]
    fn trusted_proxies_accept_ips_and_cidrs() {
        let ok = config(&[("TRUSTED_PROXIES", "172.16.0.0/12, 10.0.0.5,::1")]).expect("valid");
        assert_eq!(ok.trusted_proxies.len(), 3);
        assert_eq!(
            config(&[("TRUSTED_PROXIES", "nope")]).expect_err("bad").var,
            "TRUSTED_PROXIES"
        );
    }

    #[test]
    fn rust_log_is_validated() {
        assert_eq!(
            config(&[("RUST_LOG", "info,loreforge_server=debug")])
                .expect("valid")
                .log_filter,
            "info,loreforge_server=debug"
        );
        assert_eq!(
            config(&[("RUST_LOG", "info,[[[")]).expect_err("invalid").var,
            "RUST_LOG"
        );
    }

    fn bind_addr(vars: &[(&str, &str)]) -> Result<SocketAddr, ConfigError> {
        let map: HashMap<&str, &str> = vars.iter().copied().collect();
        bind_addr_from_lookup(|key| map.get(key).map(|value| (*value).to_owned()))
    }

    #[test]
    fn bind_addr_alone_parses_like_the_full_configuration() {
        assert_eq!(
            bind_addr(&[]).expect("default"),
            config(&[]).expect("defaults").bind_addr
        );
        assert_eq!(
            bind_addr(&[("BIND_ADDR", " [::]:9000 ")]).expect("trimmed"),
            "[::]:9000".parse::<SocketAddr>().expect("valid")
        );
        assert_eq!(
            bind_addr(&[("BIND_ADDR", "  ")]).expect("blank is unset"),
            config(&[]).expect("defaults").bind_addr
        );
        let alone = bind_addr(&[("BIND_ADDR", "8080")]).expect_err("no host");
        let full = config(&[("BIND_ADDR", "8080")]).expect_err("no host");
        assert_eq!((alone.var, alone.problem), (full.var, full.problem));
    }

    #[test]
    fn data_dir_alone_reads_like_the_full_configuration() {
        let alone = |vars: &[(&str, &str)]| {
            let map: HashMap<&str, &str> = vars.iter().copied().collect();
            data_dir_from_lookup(|key| map.get(key).map(|value| (*value).to_owned()))
        };
        for vars in [
            &[][..],
            &[("DATA_DIR", "  ")],
            &[("DATA_DIR", " /srv/loreforge ")],
        ] {
            assert_eq!(alone(vars), config(vars).expect("valid").data_dir, "{vars:?}");
        }
        assert_eq!(
            alone(&[("DATA_DIR", " /srv/loreforge ")]),
            PathBuf::from("/srv/loreforge")
        );
    }

    #[test]
    fn update_check_is_validated() {
        for (value, mode) in [
            ("off", UpdateCheckMode::Off),
            ("manual", UpdateCheckMode::Manual),
            ("daily", UpdateCheckMode::Daily),
            (" daily ", UpdateCheckMode::Daily),
            ("  ", UpdateCheckMode::Manual),
        ] {
            assert_eq!(
                config(&[("UPDATE_CHECK", value)]).expect(value).update_check,
                mode,
                "{value:?}"
            );
        }
        for bad in ["Daily", "weekly", "on", "0", "manual,daily"] {
            let err = config(&[("UPDATE_CHECK", bad)]).expect_err(bad);
            assert_eq!(err.var, "UPDATE_CHECK");
            assert!(
                err.problem.contains("\"off\", \"manual\" or \"daily\""),
                "{}",
                err.problem
            );
        }
    }

    #[test]
    fn log_format_is_validated() {
        assert_eq!(
            config(&[("LOG_FORMAT", "json")]).expect("json").log_format,
            LogFormat::Json
        );
        assert_eq!(
            config(&[("LOG_FORMAT", "xml")]).expect_err("xml").var,
            "LOG_FORMAT"
        );
    }

    #[test]
    fn the_assistant_is_off_without_ollama_url() {
        assert!(
            config(&[("OLLAMA_URL", "  ")])
                .expect("blank is unset")
                .assistant
                .is_none()
        );
        for var in [
            "ASSISTANT_MODEL",
            "ASSISTANT_CONCURRENCY",
            "ASSISTANT_TURN_TIMEOUT_SECS",
            "ASSISTANT_MAX_TOOL_CALLS",
            "ASSISTANT_NUM_CTX",
            "ASSISTANT_THINK",
        ] {
            let err = config(&[(var, "2")]).expect_err(var);
            assert_eq!(err.var, var);
            assert!(err.problem.contains("OLLAMA_URL"), "{}", err.problem);
        }
    }

    #[test]
    fn the_assistant_has_documented_defaults() {
        let settings = config(&[("OLLAMA_URL", "http://ollama:11434")])
            .expect("valid")
            .assistant
            .expect("configured");
        assert_eq!(settings.url.as_str(), "http://ollama:11434/");
        assert_eq!(settings.model, DEFAULT_ASSISTANT_MODEL);
        assert_eq!(settings.concurrency, 1);
        assert_eq!(settings.turn_timeout, Duration::from_secs(300));
        assert_eq!(settings.max_tool_calls, 8);
        assert_eq!(settings.num_ctx, DEFAULT_ASSISTANT_NUM_CTX);
        assert_eq!(settings.think, Thinking::On);
        let custom = config(&[
            ("OLLAMA_URL", "http://10.0.0.5:11434/ollama"),
            ("ASSISTANT_MODEL", "qwen3:8b"),
            ("ASSISTANT_CONCURRENCY", "2"),
            ("ASSISTANT_TURN_TIMEOUT_SECS", "10"),
            ("ASSISTANT_MAX_TOOL_CALLS", "20"),
            ("ASSISTANT_NUM_CTX", "12288"),
        ])
        .expect("valid")
        .assistant
        .expect("configured");
        assert_eq!(custom.url.as_str(), "http://10.0.0.5:11434/ollama/");
        assert_eq!(custom.model, "qwen3:8b");
        assert_eq!(
            (custom.concurrency, custom.max_tool_calls, custom.num_ctx),
            (2, 20, 12_288)
        );
        // Another model may not think at all, and Ollama refuses `think: true` for it.
        assert_eq!(custom.think, Thinking::ModelDefault);
    }

    /// The DM's pick (ADR-161) sets the model and its thinking, unless the host set them.
    #[test]
    fn a_picked_model_applies_unless_the_host_named_one() {
        let gemma = local_models::find("gemma-4-12b").expect("listed");
        let tuning = AssistantTuning::default();
        let picked = tuning.for_model(gemma);
        assert_eq!(
            (picked.model.as_str(), &picked.think),
            ("gemma4:12b-it-q4_K_M", &Thinking::On)
        );
        // A model whose own default is too much names a level.
        let glimmer = local_models::find("muse-glimmer-1-5").expect("listed");
        assert_eq!(
            tuning.for_model(glimmer).think,
            Thinking::Level("medium".to_owned())
        );
        let host = config(&[("ASSISTANT_MODEL", "qwen3:8b"), ("MODMAN_URL", "http://m:8090")])
            .expect("valid")
            .assistant_tuning;
        assert!(host.model_set_by_host && !host.think_set_by_host);
        assert_eq!(host.for_model(gemma).model, "qwen3:8b");
        assert_eq!(host.for_model(gemma).think, Thinking::ModelDefault);
        let think_low = config(&[("ASSISTANT_THINK", "low"), ("MODMAN_URL", "http://m:8090")])
            .expect("valid")
            .assistant_tuning;
        let picked = think_low.for_model(gemma);
        assert_eq!(picked.model, gemma.tag);
        assert_eq!(picked.think, Thinking::Level("low".to_owned()));
        // The default model's tag is the list's default.
        assert_eq!(local_models::default_model().tag, DEFAULT_ASSISTANT_MODEL);
    }

    #[test]
    fn the_default_model_thinks_unless_the_host_says_otherwise() {
        let think = |value: &str| {
            config(&[("OLLAMA_URL", "http://ollama:11434"), ("ASSISTANT_THINK", value)])
                .map(|config| config.assistant_tuning.think)
        };
        assert_eq!(think("false").expect("valid"), Thinking::Off);
        assert_eq!(
            config(&[("OLLAMA_URL", "http://ollama:11434")])
                .expect("valid")
                .assistant_tuning
                .think,
            Thinking::On
        );
        let other = config(&[
            ("OLLAMA_URL", "http://ollama:11434"),
            ("ASSISTANT_MODEL", "qwen2.5:14b-instruct-q4_K_M"),
            ("ASSISTANT_THINK", "low"),
        ])
        .expect("valid");
        assert_eq!(other.assistant_tuning.think, Thinking::Level("low".to_owned()));
        assert_eq!(Thinking::On.request_value(), Some(serde_json::json!(true)));
        assert_eq!(think("TRUE").expect("valid"), Thinking::On);
        assert_eq!(think("default").expect("valid"), Thinking::ModelDefault);
        assert_eq!(think("low").expect("valid"), Thinking::Level("low".to_owned()));
        for bad in ["0.5", "very high", &"x".repeat(17)] {
            assert_eq!(think(bad).expect_err(bad).var, "ASSISTANT_THINK");
        }
        assert_eq!(Thinking::Off.request_value(), Some(serde_json::json!(false)));
        assert_eq!(
            Thinking::Level("low".to_owned()).request_value(),
            Some(serde_json::json!("low"))
        );
        assert_eq!(Thinking::ModelDefault.request_value(), None);
    }

    #[test]
    fn a_context_too_small_for_the_dm_tools_says_what_it_needs() {
        let err = config(&[
            ("OLLAMA_URL", "http://ollama:11434"),
            ("ASSISTANT_NUM_CTX", "8192"),
        ])
        .expect_err("too small");
        assert_eq!(err.var, "ASSISTANT_NUM_CTX");
        assert!(err.problem.contains("12288"), "{}", err.problem);
        assert!(
            config(&[
                ("OLLAMA_URL", "http://ollama:11434"),
                ("ASSISTANT_NUM_CTX", "12288")
            ])
            .is_ok()
        );
    }

    #[test]
    fn bad_assistant_values_name_their_variable() {
        let base = ("OLLAMA_URL", "http://ollama:11434");
        for bad in [
            "ollama:11434",
            "https://ollama:11434",
            "http://user:pw@ollama:11434",
            "http://ollama:11434/?x=1",
            "http://ollama:11434/#top",
        ] {
            assert_eq!(config(&[("OLLAMA_URL", bad)]).expect_err(bad).var, "OLLAMA_URL");
        }
        for (var, bad) in [
            ("ASSISTANT_MODEL", "two words"),
            ("ASSISTANT_MODEL", &"m".repeat(129)),
            ("ASSISTANT_CONCURRENCY", "0"),
            ("ASSISTANT_CONCURRENCY", "9"),
            ("ASSISTANT_TURN_TIMEOUT_SECS", "9"),
            ("ASSISTANT_TURN_TIMEOUT_SECS", "1801"),
            ("ASSISTANT_MAX_TOOL_CALLS", "0"),
            ("ASSISTANT_MAX_TOOL_CALLS", "21"),
            ("ASSISTANT_NUM_CTX", "2047"),
            ("ASSISTANT_NUM_CTX", "8192"),
            ("ASSISTANT_NUM_CTX", "12287"),
            ("ASSISTANT_NUM_CTX", "131073"),
            ("ASSISTANT_NUM_CTX", "big"),
        ] {
            assert_eq!(
                config(&[base, (var, bad)]).expect_err(bad).var,
                var,
                "{var}={bad}"
            );
        }
    }

    #[test]
    fn assistant_tuning_is_parsed_without_ollama_url_when_a_manager_exists() {
        // A server with the module manager accepts the tuning without a hand-set URL (compose
        // always sets MODMAN_URL), in every build.
        let config = config(&[
            ("MODMAN_URL", "http://module-manager:8090"),
            ("ASSISTANT_NUM_CTX", "12288"),
        ])
        .expect("accepted with a manager");
        assert!(config.assistant.is_none());
        assert!(config.assistant_managed_possible);
        assert!(config.modman.is_some());
        assert_eq!(config.assistant_tuning.num_ctx, 12_288);
    }

    #[test]
    fn assistant_vars_without_url_or_manager_fail() {
        let err = config(&[("ASSISTANT_MODEL", "qwen3:8b")]).expect_err("no URL, no manager");
        assert_eq!(err.var, "ASSISTANT_MODEL");
        // The tuning exists either way, and the hand-set endpoint is built from it.
        let configured = config(&[
            ("OLLAMA_URL", "http://ollama:11434"),
            ("ASSISTANT_MODEL", "qwen3:8b"),
        ])
        .expect("valid");
        assert_eq!(configured.assistant_tuning.model, "qwen3:8b");
        assert_eq!(configured.assistant.expect("set").model, "qwen3:8b");
        assert_eq!(
            config(&[]).expect("defaults").assistant_tuning,
            AssistantTuning::default()
        );
    }

    #[test]
    fn assistant_cloud_env_is_allowed_or_off_and_strict() {
        assert!(config(&[]).expect("default").assistant_cloud_allowed);
        assert!(
            config(&[("ASSISTANT_CLOUD", "allowed")])
                .expect("allowed")
                .assistant_cloud_allowed
        );
        assert!(
            !config(&[("ASSISTANT_CLOUD", " off ")])
                .expect("off")
                .assistant_cloud_allowed
        );
        for bad in ["on", "Off", "true", "0"] {
            assert_eq!(
                config(&[("ASSISTANT_CLOUD", bad)]).expect_err(bad).var,
                "ASSISTANT_CLOUD"
            );
        }
    }
}

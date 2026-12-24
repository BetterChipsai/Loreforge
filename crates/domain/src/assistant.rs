//! The Assistant module's views (Admin → Modules, ADR-155): whether the Assistant is on, which
//! model answers (one on this server, or the Claude API) and the facts a DM needs to set either
//! up. DM only: a handler needs an [`AdminGrant`].
//!
//! Nothing here holds a secret. The cloud key lives in a file on the server; a view carries only
//! whether one is set and, as a named exception (ADR-155), its last four characters.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::admin::AdminGrant;
use crate::visibility::Projected;

/// Which model answers chats now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum AssistantProvider {
    /// A model on this server (Ollama).
    Local,
    /// The Claude API: chats leave the network.
    Cloud,
    /// None: the Assistant is off or not set up.
    None,
}

/// Where the local model's address comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum LocalSource {
    /// The host set `OLLAMA_URL`.
    Env,
    /// A DM gave the address of a model server on another computer (ADR-161).
    Remote,
    /// The module manager installed it.
    Manager,
    /// Not set up.
    None,
}

/// What a probe of the local model server found. Fields are `None` while unknown (no server is
/// set up, or the probe was not made).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AssistantLocalView {
    pub source: LocalSource,
    /// `host:port` of the model server; never a path, credentials or a query.
    pub host: Option<String>,
    /// The model name asked of the server.
    pub model: String,
    /// The context size asked of the server, in tokens.
    pub num_ctx: u32,
    /// Whether the server answered.
    pub reachable: Option<bool>,
    pub version: Option<String>,
    /// Whether the server is new enough for tool calls (Ollama 0.8.0 or later).
    pub tools_supported: Option<bool>,
    /// Whether the model is downloaded on the server.
    pub model_ready: Option<bool>,
    /// The id of the model in use from [`crate::local_models`]; `None` when the host set
    /// `ASSISTANT_MODEL` to a model that isn't in the list.
    pub model_id: Option<String>,
    /// The host set `ASSISTANT_MODEL`, which wins over the DM's pick.
    pub model_set_by_host: bool,
    /// The model the DM picked is no longer in this version's list: the default answers.
    pub choice_removed: bool,
    /// The models a DM can pick from (ADR-161).
    pub models: Vec<crate::local_models::LocalModelOptionView>,
    /// The address a DM saved for a model server on another computer, such as
    /// `http://192.168.1.50:11434/`; `None` for this server's own.
    pub remote_url: Option<String>,
}

/// Which model the Assistant asks for, and where (ADR-161). Both fields are set each time.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetAssistantLocalRequest {
    /// An id from the model list.
    pub model: String,
    /// A model server on another computer: an IP address or host name, with a port when it isn't
    /// Ollama's 11434, such as `192.168.1.50` or `http://gpu-box.lan:11434`. `null` for this
    /// server's own.
    pub remote_url: Option<String>,
}

/// The state the cloud section shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum AssistantCloudState {
    Off,
    On,
    /// Switched on, but the key file is gone (a restored backup carries none).
    KeyMissing,
    /// The API refused the key.
    KeyRejected,
    RateLimited,
    ModelNotFound,
    /// The day's token ceiling is used up.
    OverCeiling,
}

/// The cloud model's settings and state, without the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AssistantCloudView {
    /// The host's switch (`ASSISTANT_CLOUD`): false means the cloud model cannot be turned on.
    pub allowed: bool,
    pub enabled: bool,
    pub key_set: bool,
    /// The key's last four characters (ADR-155: the one thing derived from the key).
    pub key_hint: Option<String>,
    pub model: String,
    pub model_choices: Vec<String>,
    /// Whether Sourcebooks text may be sent to the cloud.
    pub include_sourcebooks: bool,
    pub daily_token_ceiling: u32,
    pub state: AssistantCloudState,
    /// The context budget of one cloud turn, in tokens.
    pub budget_tokens: u32,
}

/// The Assistant module as a DM sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AssistantModuleView {
    /// The master switch.
    pub enabled: bool,
    /// Whether chats can be answered now.
    pub available: bool,
    pub provider: AssistantProvider,
    pub local: AssistantLocalView,
    pub cloud: AssistantCloudView,
}

/// Changes to the cloud model. Every field is optional; what is left out stays as it is.
#[derive(Clone, Default, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetAssistantCloudRequest {
    pub enabled: Option<bool>,
    /// A new API key. Write only: no response carries it.
    pub key: Option<String>,
    pub model: Option<String>,
    pub include_sourcebooks: Option<bool>,
    pub daily_token_ceiling: Option<u32>,
    /// The DM's consent to what leaves the network, needed with every change that widens it.
    pub acknowledge: Option<bool>,
}

impl fmt::Debug for SetAssistantCloudRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SetAssistantCloudRequest")
            .field("enabled", &self.enabled)
            .field("key", &self.key.as_ref().map(|_| "[redacted]"))
            .field("model", &self.model)
            .field("include_sourcebooks", &self.include_sourcebooks)
            .field("daily_token_ceiling", &self.daily_token_ceiling)
            .field("acknowledge", &self.acknowledge)
            .finish()
    }
}

/// What a test of the stored key found. No tokens are spent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AssistantCloudTestView {
    pub ok: bool,
    pub state: AssistantCloudState,
    pub max_input_tokens: Option<u32>,
}

/// The Assistant module's view, for the DM holding the grant.
pub fn project_assistant_module(
    _grant: &AdminGrant,
    view: AssistantModuleView,
) -> Projected<AssistantModuleView> {
    Projected::new(view)
}

/// The result of a key test, for the DM holding the grant.
pub fn project_assistant_cloud_test(
    _grant: &AdminGrant,
    view: AssistantCloudTestView,
) -> Projected<AssistantCloudTestView> {
    Projected::new(view)
}

/// The first Ollama version that streams tool calls (ADR-149).
pub const MIN_TOOLS_VERSION: (u32, u32, u32) = (0, 8, 0);

/// Whether an Ollama version string (`0.9.1`, `v0.9.1`, `0.9.1-rc1`) can stream tool calls.
/// `None` when it does not parse.
pub fn tools_supported(version: &str) -> Option<bool> {
    let numbers = version.trim().trim_start_matches('v');
    let numbers = numbers.split(['-', '+']).next().unwrap_or(numbers);
    let mut parts = numbers.split('.');
    let mut next = || parts.next()?.parse::<u32>().ok();
    let found = (next()?, next()?, next()?);
    Some(found >= MIN_TOOLS_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_below_the_tools_release_are_refused() {
        assert_eq!(tools_supported("0.5.4"), Some(false));
        assert_eq!(tools_supported("0.7.9"), Some(false));
        assert_eq!(tools_supported("0.8.0"), Some(true));
        assert_eq!(tools_supported("v0.9.1"), Some(true));
        assert_eq!(tools_supported("0.40.17"), Some(true));
        assert_eq!(tools_supported("1.0.0-rc1"), Some(true));
        assert_eq!(tools_supported("0.8"), None);
        assert_eq!(tools_supported("latest"), None);
    }

    #[test]
    fn the_request_never_prints_its_key() {
        let request = SetAssistantCloudRequest {
            key: Some("sk-ant-SECRET".to_owned()),
            ..SetAssistantCloudRequest::default()
        };
        let shown = format!("{request:?}");
        assert!(!shown.contains("SECRET"), "{shown}");
    }
}

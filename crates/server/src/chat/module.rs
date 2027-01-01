//! The Assistant's switch and the choice of model (ADR-155), kept in the shared `modules` table
//! (ADR-144) under two keys:
//!
//! - [`KEY`]: the master switch. `installed` is on, any other state is off. `installing` and
//!   `uninstalling` say the module manager is at work on the model server. Without a row the
//!   Assistant is on exactly when `OLLAMA_URL` is set by hand, so every install from before the
//!   switch keeps working.
//! - [`CLOUD_KEY`]: the cloud model. `installed` is on. It is written only by the cloud routes
//!   and never changes the master switch.
//!
//! The DM's choice of local model and of a model server on another computer (ADR-161) is the
//! `assistant_local` row ([`crate::repo::assistant_local`]).
//!
//! [`select`] turns the rows, the key file and the configuration into the [`Active`] model; it is
//! pure. [`refresh`] reads them and installs the result, and every writer of an input calls it.

use std::sync::Arc;

use sqlx::{SqliteConnection, SqliteExecutor};

use super::cloud::{self, ClaudeProvider, CloudFile, FileError};
use super::spend::CloudSpend;
use super::{Active, ActiveSource, CLOUD_CONCURRENCY, CLOUD_NUM_CTX, ChatLimits, ChatProvider, ollama};
use crate::app::AppState;
use loreforge_domain::local_models::{self, Resolved};

use crate::config::{AssistantSettings, AssistantTuning, Config};
use crate::repo::assistant_local::LocalChoice;
use crate::repo::{assistant_local, modules};

/// The master switch's key in the `modules` table.
pub const KEY: &str = "assistant";
/// The cloud model's key in the `modules` table.
pub const CLOUD_KEY: &str = "assistant_cloud";
/// Where the module manager runs the model server: its name on the modules' networks (ADR-163).
pub const MANAGED_URL: &str = "http://mod-ollama:11434";

/// Whether the Assistant is switched on: a row decides, and without one the hand-set URL does.
pub fn decide(stored: Option<&str>, manual: bool) -> bool {
    match stored {
        Some(state) => state == "installed",
        None => manual,
    }
}

/// Whether the Assistant is switched on. `manual`: `OLLAMA_URL` is set.
pub async fn enabled(exec: impl SqliteExecutor<'_>, manual: bool) -> Result<bool, sqlx::Error> {
    Ok(decide(modules::find_state(exec, KEY).await?.as_deref(), manual))
}

/// Switches the Assistant on or off: the row decides from now on.
pub async fn set_enabled(conn: &mut SqliteConnection, on: bool, now: i64) -> Result<(), sqlx::Error> {
    modules::set_state(conn, KEY, if on { "installed" } else { "not_installed" }, now).await
}

/// Whether the cloud row says the cloud model is on.
pub fn cloud_row_on(stored: Option<&str>) -> bool {
    stored == Some("installed")
}

/// What [`select`] decides from.
pub struct Inputs {
    /// The master switch's row.
    pub row: Option<String>,
    pub cloud_row: Option<String>,
    /// Whether the module manager reported the Assistant's model as installed.
    pub managed_installed: bool,
    /// Whether the Assistant was on when the running job started; read only while the row waits.
    pub on_before_job: bool,
    /// The cloud key file: read, absent, or damaged.
    pub cloud_file: Result<Option<CloudFile>, FileError>,
    /// The hand-set endpoint (`OLLAMA_URL`).
    pub manual: Option<AssistantSettings>,
    /// Whether the module manager may install the model (a build with it, and `MODMAN_URL`).
    pub managed: bool,
    pub tuning: AssistantTuning,
    /// `ASSISTANT_CLOUD` is not `off`.
    pub cloud_allowed: bool,
    /// The counters the cloud provider reports to.
    pub spend: Arc<CloudSpend>,
    /// Where the cloud provider connects instead of the API: tests, and `LOREFORGE_DEV_CLOUD_URL`
    /// in `dev-tools` builds. Never set in a release.
    pub cloud_base: Option<url::Url>,
    /// The model a DM picked and the model server on another computer they named (ADR-161).
    pub local_choice: LocalChoice,
    /// Where the module manager's model server is reached: [`MANAGED_URL`] but in tests.
    pub managed_url: url::Url,
}

impl Inputs {
    /// What the configuration alone says: no rows, no key file, no manager answer yet.
    pub fn from_config(config: &Config, spend: Arc<CloudSpend>) -> Self {
        Self {
            row: None,
            cloud_row: None,
            managed_installed: false,
            on_before_job: false,
            cloud_file: Ok(None),
            manual: config.assistant.clone(),
            managed: config.assistant_managed_possible,
            tuning: config.assistant_tuning.clone(),
            cloud_allowed: config.assistant_cloud_allowed,
            spend,
            cloud_base: None,
            local_choice: LocalChoice::default(),
            managed_url: managed_url(),
        }
    }

    /// The model the DM picked from the list, or the default (ADR-161).
    pub fn picked(&self) -> Resolved {
        local_models::resolve(self.local_choice.model.as_deref())
    }

    /// The `ASSISTANT_*` settings with the picked model, unless the host named one.
    pub fn tuning_now(&self) -> AssistantTuning {
        self.tuning.for_model(self.picked().model())
    }

    /// The model server on another computer a DM named; an address that no longer reads as one is
    /// ignored (it was checked when it was saved).
    pub fn remote(&self) -> Option<url::Url> {
        parse_remote_url(self.local_choice.remote_url.as_deref()?).ok()
    }

    /// The cloud file, when the cloud is on: the row says so, the host allows it and the key is
    /// there. A row without a file is off (fail closed).
    pub fn cloud_on(&self) -> Option<&CloudFile> {
        if !self.cloud_allowed || !cloud_row_on(self.cloud_row.as_deref()) {
            return None;
        }
        self.cloud_file.as_ref().ok().and_then(Option::as_ref)
    }

    /// Whether the Assistant is on: the switch decides, and while the manager installs or removes
    /// the local model (the row is `installing` or `uninstalling`) a cloud-powered Assistant stays
    /// on only if it was on when the job started. The local model is never chosen during a job;
    /// without the cloud it is off.
    pub fn on(&self) -> bool {
        decide(self.row.as_deref(), self.manual.is_some())
            || (waiting(self.row.as_deref()) && self.on_before_job && self.cloud_on().is_some())
    }

    /// The local model server, if one is set up, and who set it up, with the picked model. A
    /// hand-set URL wins over a DM's server on another computer, which wins over the module
    /// manager's.
    pub fn local(&self) -> Option<(ActiveSource, AssistantSettings)> {
        let tuning = self.tuning_now();
        if let Some(settings) = &self.manual {
            return Some((ActiveSource::LocalEnv, tuning.with_url(settings.url.clone())));
        }
        if let Some(url) = self.remote() {
            return Some((ActiveSource::LocalRemote, tuning.with_url(url)));
        }
        if self.managed && self.managed_installed {
            return Some((
                ActiveSource::LocalManaged,
                tuning.with_url(self.managed_url.clone()),
            ));
        }
        None
    }
}

/// The module manager's model server, as a base URL.
pub fn managed_url() -> url::Url {
    MANAGED_URL
        .parse::<url::Url>()
        .and_then(|url| url.join("/"))
        .expect("the managed URL is a URL")
}

/// Why an address for a model server on another computer was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("expected an address such as 192.168.1.50, 192.168.1.50:11434 or http://gpu-box.lan:11434")]
pub struct RemoteUrlError;

/// Ollama's own port, for an address typed without a scheme or a port.
pub const OLLAMA_PORT: u16 = 11434;
/// The longest address a DM may save.
pub const MAX_REMOTE_URL: usize = 255;

/// The address of a model server on another computer (ADR-161), as a DM types it: an IP address or
/// host name with an optional port (`192.168.1.50`, `gpu-box.lan:11434`, `[fd00::5]`), or a URL
/// with `http` or `https`. Without a scheme it is `http` on Ollama's port 11434, as Ollama's own
/// `OLLAMA_HOST` reads it; with one, the scheme's port unless one is given. No credentials, path,
/// query or fragment. Returns the base URL, such as `http://192.168.1.50:11434/`.
pub fn parse_remote_url(raw: &str) -> Result<url::Url, RemoteUrlError> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.len() > MAX_REMOTE_URL
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(RemoteUrlError);
    }
    let with_scheme = raw.contains("://");
    let text = if with_scheme {
        raw.to_owned()
    } else {
        format!("http://{raw}")
    };
    let mut url = url::Url::parse(&text).map_err(|_| RemoteUrlError)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err(RemoteUrlError);
    }
    if !with_scheme && !has_port(raw) {
        url.set_port(Some(OLLAMA_PORT)).map_err(|_| RemoteUrlError)?;
    }
    url.set_path("/");
    Ok(url)
}

/// Whether `host[:port][/]` names a port (an IPv6 address is in brackets).
fn has_port(authority: &str) -> bool {
    let authority = authority.trim_end_matches('/');
    match authority.rsplit_once(']') {
        Some((_, rest)) => rest.starts_with(':'),
        None => authority.contains(':'),
    }
}

fn cloud_limits(tuning: &AssistantTuning) -> ChatLimits {
    ChatLimits {
        concurrent_turns: CLOUD_CONCURRENCY,
        turn_budget: tuning.turn_timeout,
        max_tool_calls: tuning.max_tool_calls,
        num_ctx: CLOUD_NUM_CTX,
        ..ChatLimits::default()
    }
}

/// The model that is set up, from what is stored (ADR-155). The switch gates the chat, not the
/// model: the model is resolved whatever the switch says, so a module that needs a model but not
/// the chat (DM suggestions) keeps it ([`super::Chat::model_available`]).
///
/// 1. The cloud is on: the cloud. A DM's explicit choice beats the local model, and neither falls
///    back to the other on its own (that would send data out, or change quality, unannounced).
/// 2. Unless the row is `installing` or `uninstalling` (the local model is never chosen during a
///    job), a hand-set `OLLAMA_URL`: that server.
/// 3. Likewise the module manager's model (the manager said it is installed): the managed server.
/// 4. Otherwise none.
///
/// `available` (the chat can answer) is [`Inputs::on`] and a model: with the switch off the model
/// is described but `available` is false, so no chat, status or cloud note shows it.
///
/// The id is set by [`super::Chat::install`]. Slots are those of `previous` when it has the same
/// source and number of turns, so turns running or waiting keep their place.
pub fn select(inputs: &Inputs, previous: Option<&Active>) -> Active {
    let on = inputs.on();
    let mut active = if let Some(file) = inputs.cloud_on() {
        let provider = match &inputs.cloud_base {
            Some(base) => ClaudeProvider::serving(file, base.clone()),
            None => ClaudeProvider::new(file),
        };
        let provider = Arc::new(provider.with_spend(Arc::clone(&inputs.spend)));
        let limits = cloud_limits(&inputs.tuning);
        Active {
            id: 0,
            provider: Arc::clone(&provider) as Arc<dyn ChatProvider>,
            limits,
            slots: Arc::new(tokio::sync::Semaphore::new(limits.concurrent_turns)),
            available: on,
            source: ActiveSource::Cloud,
            cloud: Some(provider),
            rulebooks_withheld: !file.include_sourcebooks,
        }
    } else if let Some((source, settings)) = inputs.local().filter(|_| !waiting(inputs.row.as_deref())) {
        let limits = ChatLimits::from_settings(&settings);
        Active {
            id: 0,
            provider: Arc::new(ollama::OllamaProvider::new(&settings)),
            limits,
            slots: Arc::new(tokio::sync::Semaphore::new(limits.concurrent_turns)),
            available: on,
            source,
            cloud: None,
            rulebooks_withheld: false,
        }
    } else {
        Active::none(ChatLimits::from_tuning(&inputs.tuning))
    };
    if let Some(previous) = previous
        && previous.source == active.source
        && previous.limits.concurrent_turns == active.limits.concurrent_turns
        && active.source != ActiveSource::None
    {
        active.slots = Arc::clone(&previous.slots);
    }
    active
}

pub use crate::module_manager::waiting;

/// What the configuration, the rows, the key file and the manager's last word say now.
pub async fn load_inputs(state: &AppState) -> Result<Inputs, sqlx::Error> {
    let chat = &state.chat;
    let mut inputs = Inputs::from_config(&state.config, Arc::clone(chat.spend()));
    inputs.row = modules::find_state(&state.db.reader, KEY).await?;
    inputs.cloud_row = modules::find_state(&state.db.reader, CLOUD_KEY).await?;
    inputs.managed_installed = chat.managed_installed();
    inputs.on_before_job = chat.on_before_job();
    inputs.cloud_file = cloud::read(&state.config.data_dir);
    inputs.cloud_base = chat.cloud_base();
    inputs.local_choice = assistant_local::find(&state.db.reader).await?;
    inputs.managed_url = chat.managed_url();
    Ok(inputs)
}

/// Reads the rows and the key file, picks the model and installs it. A test that pinned its own
/// provider or limits is left alone. Every writer of a row, of the key file or of the manager's
/// state calls this after the change; it is cheap.
pub async fn refresh(state: &AppState) {
    let chat = &state.chat;
    let _one_at_a_time = chat.refresh_gate().lock().await;
    if chat.is_pinned() {
        return;
    }
    let inputs = match load_inputs(state).await {
        Ok(inputs) => inputs,
        Err(err) => {
            tracing::error!(
                ?err,
                "reading the Assistant's switch failed; the chat is left as it is"
            );
            return;
        }
    };
    if let Err(err) = &inputs.cloud_file {
        tracing::warn!(%err, "the cloud model is off: its key file can't be used");
    }
    let active = select(&inputs, Some(&chat.active()));
    chat.install_unless_pinned(active);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::chat::cloud::CloudKey;

    fn manual() -> AssistantSettings {
        AssistantTuning::default().with_url("http://ollama.example:11434/".parse().expect("url"))
    }

    fn file() -> CloudFile {
        CloudFile {
            key: CloudKey::new("sk-ant-0123456789abcdefghij"),
            hint: "ghij".to_owned(),
            model: "claude-opus-5-5".to_owned(),
            include_sourcebooks: false,
            daily_token_ceiling: 2_000_000,
            acknowledged_at: 1,
        }
    }

    fn inputs() -> Inputs {
        Inputs {
            row: None,
            cloud_row: None,
            managed_installed: false,
            on_before_job: false,
            cloud_file: Ok(None),
            manual: None,
            managed: false,
            tuning: AssistantTuning::default(),
            cloud_allowed: true,
            spend: Arc::default(),
            cloud_base: None,
            local_choice: LocalChoice::default(),
            managed_url: managed_url(),
        }
    }

    fn source(inputs: &Inputs) -> (ActiveSource, bool) {
        let active = select(inputs, None);
        (active.source, active.available)
    }

    #[test]
    fn a_row_decides_and_without_one_a_hand_set_url_does() {
        for manual in [false, true] {
            assert_eq!(decide(None, manual), manual);
            for state in crate::repo::modules::STATES {
                assert_eq!(decide(Some(state), manual), state == "installed", "{state}");
            }
        }
    }

    /// ADR-161: a DM's server on another computer answers with the picked model; a hand-set
    /// `OLLAMA_URL` still wins, and the managed server comes last.
    #[test]
    fn a_remote_server_and_a_picked_model() {
        let mut inputs = inputs();
        inputs.managed = true;
        inputs.managed_installed = true;
        inputs.row = Some("installed".to_owned());
        inputs.local_choice = LocalChoice {
            model: Some("gemma-4-12b".to_owned()),
            remote_url: Some("http://192.168.1.50:11434/".to_owned()),
        };
        let (source, settings) = inputs.local().expect("set up");
        assert_eq!(source, ActiveSource::LocalRemote);
        assert_eq!(settings.url.as_str(), "http://192.168.1.50:11434/");
        assert_eq!(settings.model, "gemma4:12b-it-q4_K_M");
        assert_eq!(select(&inputs, None).source, ActiveSource::LocalRemote);
        // During a job no local model is chosen, the remote one included.
        inputs.row = Some("installing".to_owned());
        assert_eq!(source_of(&inputs), ActiveSource::None);
        inputs.row = Some("installed".to_owned());

        inputs.manual = Some(manual());
        let (source, settings) = inputs.local().expect("set up");
        assert_eq!(source, ActiveSource::LocalEnv);
        assert_eq!(settings.url.as_str(), "http://ollama.example:11434/");
        assert_eq!(settings.model, "gemma4:12b-it-q4_K_M");

        inputs.manual = None;
        inputs.local_choice.remote_url = None;
        let (source, settings) = inputs.local().expect("set up");
        assert_eq!(source, ActiveSource::LocalManaged);
        assert_eq!(settings.url.as_str(), "http://mod-ollama:11434/");

        // A key this version no longer lists: the default model.
        inputs.local_choice.model = Some("gone-1b".to_owned());
        assert_eq!(
            inputs.local().expect("set up").1.model,
            crate::config::DEFAULT_ASSISTANT_MODEL
        );
        assert!(matches!(inputs.picked(), Resolved::Removed(_)));
    }

    fn source_of(inputs: &Inputs) -> ActiveSource {
        select(inputs, None).source
    }

    #[test]
    fn remote_addresses_as_a_dm_types_them() {
        for (raw, expected) in [
            ("192.168.1.50", "http://192.168.1.50:11434/"),
            (" 192.168.1.50:8080 ", "http://192.168.1.50:8080/"),
            ("gpu-box.lan", "http://gpu-box.lan:11434/"),
            ("gpu-box.lan/", "http://gpu-box.lan:11434/"),
            ("[fd00::5]", "http://[fd00::5]:11434/"),
            ("[fd00::5]:9000", "http://[fd00::5]:9000/"),
            ("http://192.168.1.50:11434", "http://192.168.1.50:11434/"),
            ("http://gpu-box.lan", "http://gpu-box.lan/"),
            ("https://ollama.example.com", "https://ollama.example.com/"),
            ("HTTP://Host:11434/", "http://host:11434/"),
        ] {
            assert_eq!(
                parse_remote_url(raw).map(String::from).as_deref(),
                Ok(expected),
                "{raw}"
            );
        }
        for raw in [
            "",
            "   ",
            "ftp://host",
            "file:///etc/passwd",
            "http://user:pass@host:11434",
            "user@host",
            "http://host:11434/api",
            "host/api",
            "http://host?x=1",
            "http://host#x",
            "host:99999",
            "host name",
            "http://",
            &"a".repeat(MAX_REMOTE_URL + 1),
        ] {
            assert_eq!(parse_remote_url(raw), Err(RemoteUrlError), "{raw:?}");
        }
    }

    #[test]
    fn nothing_is_set_up_by_default() {
        assert_eq!(source(&inputs()), (ActiveSource::None, false));
    }

    #[test]
    fn a_hand_set_url_with_no_row_is_on_and_local() {
        let mut inputs = inputs();
        inputs.manual = Some(manual());
        assert_eq!(source(&inputs), (ActiveSource::LocalEnv, true));
        // The row can still switch the chat off, but the model stays set up; during a job the
        // local model is not chosen at all.
        for state in ["not_installed", "failed"] {
            inputs.row = Some(state.to_owned());
            assert_eq!(source(&inputs), (ActiveSource::LocalEnv, false), "{state}");
        }
        for state in ["installing", "uninstalling"] {
            inputs.row = Some(state.to_owned());
            assert_eq!(source(&inputs), (ActiveSource::None, false), "{state}");
        }
        inputs.row = Some("installed".to_owned());
        assert_eq!(source(&inputs), (ActiveSource::LocalEnv, true));
    }

    #[test]
    fn the_cloud_beats_a_hand_set_url_and_needs_the_switch_the_row_and_the_key() {
        let mut inputs = inputs();
        inputs.manual = Some(manual());
        inputs.cloud_row = Some("installed".to_owned());
        inputs.cloud_file = Ok(Some(file()));
        let active = select(&inputs, None);
        assert_eq!(active.source, ActiveSource::Cloud);
        assert_eq!(active.provider.kind(), "claude");
        assert_eq!(active.limits.num_ctx, CLOUD_NUM_CTX);
        assert_eq!(active.limits.concurrent_turns, CLOUD_CONCURRENCY);
        assert!(active.rulebooks_withheld);
        assert!(active.cloud.is_some());

        // A row without a file is off, and says nothing else: the local model answers.
        inputs.cloud_file = Ok(None);
        assert_eq!(source(&inputs), (ActiveSource::LocalEnv, true));
        inputs.cloud_file = Err(FileError::Damaged);
        assert_eq!(source(&inputs), (ActiveSource::LocalEnv, true));
        // A file without the row is off.
        inputs.cloud_file = Ok(Some(file()));
        inputs.cloud_row = Some("not_installed".to_owned());
        assert_eq!(source(&inputs), (ActiveSource::LocalEnv, true));
        // The host's switch beats the row.
        inputs.cloud_row = Some("installed".to_owned());
        inputs.cloud_allowed = false;
        assert_eq!(source(&inputs), (ActiveSource::LocalEnv, true));
    }

    #[test]
    fn the_cloud_is_never_a_fallback_and_the_switch_gates_only_the_chat() {
        let mut inputs = inputs();
        inputs.cloud_row = Some("installed".to_owned());
        inputs.cloud_file = Ok(Some(file()));
        // No row and no hand-set URL: the chat is off, but the cloud model is still resolved.
        assert_eq!(source(&inputs), (ActiveSource::Cloud, false));
        inputs.row = Some("not_installed".to_owned());
        assert_eq!(source(&inputs), (ActiveSource::Cloud, false));
        let off = select(&inputs, None);
        assert!(off.cloud.is_some());
        assert!(off.rulebooks_withheld);
        inputs.row = Some("installed".to_owned());
        assert_eq!(source(&inputs), (ActiveSource::Cloud, true));
        // Sourcebooks text goes only when a DM allowed it.
        let mut allowed = file();
        allowed.include_sourcebooks = true;
        inputs.cloud_file = Ok(Some(allowed));
        assert!(!select(&inputs, None).rulebooks_withheld);
    }

    #[test]
    fn a_hand_set_url_beats_the_module_managers() {
        let mut inputs = inputs();
        inputs.managed = true;
        inputs.managed_installed = true;
        inputs.row = Some("installed".to_owned());
        assert_eq!(source(&inputs), (ActiveSource::LocalManaged, true));
        let active = select(&inputs, None);
        assert_eq!(active.provider.kind(), "ollama");
        inputs.manual = Some(manual());
        assert_eq!(source(&inputs), (ActiveSource::LocalEnv, true));
    }

    #[test]
    fn the_managed_model_needs_the_manager_the_row_and_its_word() {
        let mut inputs = inputs();
        inputs.row = Some("installed".to_owned());
        inputs.managed_installed = true;
        // The base build, or a build with no MODMAN_URL, has no manager.
        assert_eq!(source(&inputs), (ActiveSource::None, false));
        inputs.managed = true;
        assert_eq!(source(&inputs), (ActiveSource::LocalManaged, true));
        // Until the manager has answered, "set up" is not assumed.
        inputs.managed_installed = false;
        assert_eq!(source(&inputs), (ActiveSource::None, false));
        // The row switches the chat off, not the model; a job leaves no local model.
        inputs.managed_installed = true;
        for state in ["not_installed", "failed"] {
            inputs.row = Some(state.to_owned());
            assert_eq!(source(&inputs), (ActiveSource::LocalManaged, false), "{state}");
        }
        for state in ["installing", "uninstalling"] {
            inputs.row = Some(state.to_owned());
            assert_eq!(source(&inputs), (ActiveSource::None, false), "{state}");
        }
        // No row at all: the chat is off, the model is there.
        inputs.row = None;
        assert_eq!(source(&inputs), (ActiveSource::LocalManaged, false));
    }

    #[test]
    fn the_cloud_stays_on_after_the_local_model_is_uninstalled_and_then_nothing_is_left() {
        let mut inputs = inputs();
        inputs.managed = true;
        inputs.managed_installed = true;
        inputs.row = Some("installed".to_owned());
        inputs.cloud_row = Some("installed".to_owned());
        inputs.cloud_file = Ok(Some(file()));
        assert_eq!(source(&inputs), (ActiveSource::Cloud, true));
        // An uninstall settles with the cloud on: the row stays `installed`, the manager says the
        // model is gone.
        inputs.managed_installed = false;
        assert_eq!(source(&inputs), (ActiveSource::Cloud, true));
        // Turning the cloud off then leaves no model, not a local one that was removed.
        inputs.cloud_row = Some("not_installed".to_owned());
        assert_eq!(source(&inputs), (ActiveSource::None, false));
    }

    #[test]
    fn a_local_job_leaves_a_cloud_assistant_on_and_never_picks_the_local_model() {
        let mut inputs = inputs();
        inputs.managed = true;
        inputs.managed_installed = true;
        inputs.manual = Some(manual());
        inputs.on_before_job = true;
        for state in ["installing", "uninstalling"] {
            inputs.row = Some(state.to_owned());
            // Without the cloud: off, as before.
            inputs.cloud_row = None;
            inputs.cloud_file = Ok(None);
            assert_eq!(
                source(&inputs),
                (ActiveSource::None, false),
                "{state} without cloud"
            );
            // A cloud row without a key, or a key without the row: still off.
            inputs.cloud_row = Some("installed".to_owned());
            assert_eq!(
                source(&inputs),
                (ActiveSource::None, false),
                "{state} without key"
            );
            inputs.cloud_row = Some("not_installed".to_owned());
            inputs.cloud_file = Ok(Some(file()));
            assert_eq!(
                source(&inputs),
                (ActiveSource::None, false),
                "{state} cloud row off"
            );
            // With the cloud on: the cloud answers.
            inputs.cloud_row = Some("installed".to_owned());
            assert_eq!(source(&inputs), (ActiveSource::Cloud, true), "{state} with cloud");
            // The host's switch still wins.
            inputs.cloud_allowed = false;
            assert_eq!(
                source(&inputs),
                (ActiveSource::None, false),
                "{state} cloud not allowed"
            );
            inputs.cloud_allowed = true;
        }
        // A failed or switched-off row is not a job: the cloud is still the model, the chat off.
        for state in ["failed", "not_installed"] {
            inputs.row = Some(state.to_owned());
            assert_eq!(source(&inputs), (ActiveSource::Cloud, false), "{state}");
        }
    }

    #[test]
    fn the_model_is_resolved_whatever_the_switch_says() {
        let model_available = |inputs: &Inputs| select(inputs, None).source != ActiveSource::None;
        // Switch off, cloud on.
        let mut cloud = inputs();
        cloud.row = Some("not_installed".to_owned());
        cloud.cloud_row = Some("installed".to_owned());
        cloud.cloud_file = Ok(Some(file()));
        assert_eq!(source(&cloud), (ActiveSource::Cloud, false));
        assert!(model_available(&cloud));
        // Switch off, hand-set URL.
        let mut env = inputs();
        env.row = Some("not_installed".to_owned());
        env.manual = Some(manual());
        assert_eq!(source(&env), (ActiveSource::LocalEnv, false));
        assert!(model_available(&env));
        // Switch off, managed model installed.
        let mut managed = inputs();
        managed.row = Some("not_installed".to_owned());
        managed.managed = true;
        managed.managed_installed = true;
        assert_eq!(source(&managed), (ActiveSource::LocalManaged, false));
        assert!(model_available(&managed));
        // Waiting, cloud off: no model.
        managed.row = Some("installing".to_owned());
        assert_eq!(source(&managed), (ActiveSource::None, false));
        assert!(!model_available(&managed));
        // Waiting, cloud on, not on before the job: the cloud is the model, the chat is off.
        managed.cloud_row = Some("installed".to_owned());
        managed.cloud_file = Ok(Some(file()));
        managed.on_before_job = false;
        assert_eq!(source(&managed), (ActiveSource::Cloud, false));
        assert!(model_available(&managed));
        managed.on_before_job = true;
        assert_eq!(source(&managed), (ActiveSource::Cloud, true));
    }

    #[test]
    fn a_job_keeps_the_cloud_assistant_on_only_if_it_was_on_when_the_job_started() {
        let mut inputs = inputs();
        inputs.managed = true;
        inputs.row = Some("installing".to_owned());
        for state in ["installing", "uninstalling"] {
            inputs.row = Some(state.to_owned());
            for (before, cloud, on) in [
                (true, true, true),
                (true, false, false),
                (false, true, false),
                (false, false, false),
            ] {
                inputs.on_before_job = before;
                inputs.cloud_row = cloud.then(|| "installed".to_owned());
                inputs.cloud_file = Ok(cloud.then(file));
                assert_eq!(inputs.on(), on, "{state} before={before} cloud={cloud}");
            }
        }
        // The flag means nothing once the row is not waiting.
        inputs.on_before_job = true;
        inputs.cloud_row = Some("installed".to_owned());
        inputs.cloud_file = Ok(Some(file()));
        for state in ["not_installed", "failed"] {
            inputs.row = Some(state.to_owned());
            assert!(!inputs.on(), "{state}");
        }
    }

    #[test]
    fn slots_are_kept_for_the_same_source_and_count() {
        let mut inputs = inputs();
        inputs.manual = Some(manual());
        let first = select(&inputs, None);
        let again = select(&inputs, Some(&first));
        assert!(Arc::ptr_eq(&first.slots, &again.slots));
        inputs.tuning.concurrency = 2;
        inputs.manual = Some(
            inputs
                .tuning
                .with_url("http://ollama.example:11434/".parse().expect("url")),
        );
        let wider = select(&inputs, Some(&first));
        assert!(!Arc::ptr_eq(&first.slots, &wider.slots));
        assert_eq!(wider.slots.available_permits(), 2);
        // Another source never shares them.
        inputs.cloud_row = Some("installed".to_owned());
        inputs.cloud_file = Ok(Some(file()));
        let cloud = select(&inputs, Some(&first));
        assert!(!Arc::ptr_eq(&first.slots, &cloud.slots));
    }

    #[test]
    fn the_cloud_budget_holds_the_dm_prompt() {
        use crate::chat::prompt_chars;
        assert!(
            prompt_chars(CLOUD_NUM_CTX as usize)
                >= prompt_chars(crate::config::MIN_ASSISTANT_NUM_CTX as usize)
        );
        let limits = cloud_limits(&AssistantTuning::default());
        assert_eq!(limits.num_ctx, 32_768);
        assert_eq!(limits.turn_budget, Duration::from_secs(300));
    }
}

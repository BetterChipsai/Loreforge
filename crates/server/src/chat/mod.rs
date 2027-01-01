//! The built-in assistant chat (ADR-149): a language model that reads the wiki through the shared
//! tool layer (`crate::agent`), in-process, as the person asking.
//!
//! This module holds the pieces a turn is built from: the provider trait and its implementations
//! ([`provider`], [`ollama`], [`fake`]) and the chat's state on the application ([`Chat`]). The
//! model only ever sees the fixed system prompt, the owner's own messages, the model's earlier
//! answers in the conversation and tool results produced for the effective viewer in this turn.

pub mod card;
pub mod cleanup;
pub mod cloud;
pub mod fake;
pub mod module;
pub mod ollama;
pub mod provider;
pub mod queue;
pub mod spend;
pub mod tools;
pub mod turn;

use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio_util::task::TaskTracker;
use uuid::Uuid;

pub use provider::{ChatProvider, ModelError};
use queue::{InFlight, Line};
pub use spend::{CLOUD_TURNS_PER_ACCOUNT_PER_DAY, CloudError, CloudSpend};

use crate::config::{AssistantSettings, Config};
use crate::http::ApiError;

/// The limits a turn runs under. Defaults match the configuration's defaults; tests shorten them
/// with [`Chat::set_limits`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatLimits {
    /// Model turns running at once.
    pub concurrent_turns: usize,
    /// How long one turn may take from the moment it holds a model slot.
    pub turn_budget: Duration,
    /// Tool calls the model may make in one turn.
    pub max_tool_calls: usize,
    /// How long a turn waits for a model slot before giving up.
    pub queue_wait: Duration,
    /// The prompt budget in tokens (the model's context size); the history sent is a fraction of it.
    pub num_ctx: u32,
    /// How long a confirmation card waits for the DM's click (ADR-150).
    pub confirm_ttl: Duration,
    /// What a turn keeps for its final answer when it asks Sourcebooks (ADR-154).
    pub sourcebooks_answer_reserve: Duration,
    /// A Sourcebooks question is not started with less than the reserve plus this left.
    pub sourcebooks_min_wait: Duration,
}

/// The share of the context the prompt may take, in percent; the rest is for the answer.
pub const PROMPT_SHARE_PERCENT: usize = 75;
/// Characters per token assumed when budgeting: JSON-heavy tool text is the densest.
pub const CHARS_PER_TOKEN: usize = 3;
/// What a turn must have left for history and tool results after the fixed prompt, in characters,
/// at the smallest context a deployment may configure (`MIN_ASSISTANT_NUM_CTX`).
pub const MIN_ROOM_CHARS: usize = 12_000;

/// The characters of prompt a context of `num_ctx` tokens allows, before the answer's share.
pub fn prompt_chars(num_ctx: usize) -> usize {
    num_ctx * PROMPT_SHARE_PERCENT / 100 * CHARS_PER_TOKEN
}

/// The prompt budget of a cloud turn, in tokens. A budget, not the model's window: every round of a
/// turn sends the prompt again and input is billed.
pub const CLOUD_NUM_CTX: u32 = 32_768;
/// Cloud turns running at once: a cloud call does not need one at a time.
pub const CLOUD_CONCURRENCY: usize = 4;

/// The most confirmation cards one turn may make (ADR-150).
pub const MAX_PENDING_PER_TURN: usize = 3;

impl Default for ChatLimits {
    fn default() -> Self {
        Self {
            concurrent_turns: 1,
            turn_budget: Duration::from_secs(300),
            max_tool_calls: 8,
            queue_wait: Duration::from_secs(300),
            num_ctx: crate::config::DEFAULT_ASSISTANT_NUM_CTX,
            confirm_ttl: Duration::from_secs(15 * 60),
            sourcebooks_answer_reserve: Duration::from_secs(60),
            sourcebooks_min_wait: Duration::from_secs(20),
        }
    }
}

impl ChatLimits {
    pub(crate) fn from_settings(settings: &AssistantSettings) -> Self {
        Self {
            concurrent_turns: settings.concurrency,
            turn_budget: settings.turn_timeout,
            max_tool_calls: settings.max_tool_calls,
            num_ctx: settings.num_ctx,
            ..Self::default()
        }
    }

    pub(crate) fn from_tuning(tuning: &crate::config::AssistantTuning) -> Self {
        Self {
            concurrent_turns: tuning.concurrency,
            turn_budget: tuning.turn_timeout,
            max_tool_calls: tuning.max_tool_calls,
            num_ctx: tuning.num_ctx,
            ..Self::default()
        }
    }
}

/// Where the model that answers comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActiveSource {
    /// No model: the Assistant is off or not set up (or a test provider stands in).
    None,
    /// A model server the host named with `OLLAMA_URL`.
    LocalEnv,
    /// A model server on another computer, whose address a DM saved (ADR-161).
    LocalRemote,
    /// The model server the module manager installed.
    LocalManaged,
    /// The Claude API.
    Cloud,
}

/// Everything a turn needs from the chat's model, as one consistent set: a turn reads it once, so
/// it never pairs one model's limits with another model's provider (ADR-155).
pub struct Active {
    /// Changes whenever the chat is given a new set.
    pub id: u64,
    pub provider: Arc<dyn ChatProvider>,
    pub limits: ChatLimits,
    /// One permit per concurrent model turn. Tokio's semaphore queues waiters first in, first
    /// out, which is the fair queue.
    pub slots: Arc<Semaphore>,
    /// Whether a model is set up and the Assistant's switch is on: the chat can answer. `source`
    /// and the rest describe the model even while the switch is off.
    pub available: bool,
    /// The model that is set up, whatever the switch says.
    pub source: ActiveSource,
    /// The cloud provider, when `source` is [`ActiveSource::Cloud`] (the same object as `provider`).
    pub cloud: Option<Arc<cloud::ClaudeProvider>>,
    /// Whether Sourcebooks results are kept from this model (the cloud, unless a DM allowed it).
    pub rulebooks_withheld: bool,
}

impl fmt::Debug for Active {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Active")
            .field("id", &self.id)
            .field("provider", &self.provider.kind())
            .field("available", &self.available)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl Active {
    /// The source of the model that answers chats now: `None` unless the chat is [`Active::available`].
    /// What the chat, its status and the admin views report.
    pub fn answering_source(&self) -> ActiveSource {
        if self.available {
            self.source
        } else {
            ActiveSource::None
        }
    }

    /// Whether a model is set up, whatever the Assistant's switch says (a provider a test pinned
    /// counts too).
    pub fn has_model(&self) -> bool {
        self.available || self.source != ActiveSource::None
    }

    /// No model: every call fails as unreachable.
    pub fn none(limits: ChatLimits) -> Self {
        Self {
            id: 0,
            provider: Arc::new(fake::Unscripted),
            limits,
            slots: Arc::new(Semaphore::new(limits.concurrent_turns)),
            available: false,
            source: ActiveSource::None,
            cloud: None,
            rulebooks_withheld: false,
        }
    }
}

/// `LOREFORGE_DEV_CLOUD_URL`, in `dev-tools` builds only (development and end-to-end tests, never
/// the release image): an `http` or `https` base URL that answers like the Claude API. A release
/// build has no code that reads it, so no setting can send the key anywhere else (ADR-155).
#[cfg(feature = "dev-tools")]
fn dev_cloud_base() -> Option<url::Url> {
    const ENV: &str = "LOREFORGE_DEV_CLOUD_URL";
    let raw = std::env::var_os(ENV)?;
    let parsed = raw
        .to_str()
        .and_then(|text| url::Url::parse(text.trim()).ok())
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        });
    match parsed {
        Some(url) => {
            tracing::warn!("the cloud model connects to a development address, not the Claude API ({ENV})");
            Some(url)
        }
        None => {
            tracing::warn!("{ENV} can't be used, so the cloud model is not reachable");
            // A closed port on this machine: the key goes nowhere.
            url::Url::parse("http://127.0.0.1:1/").ok()
        }
    }
}

#[cfg(not(feature = "dev-tools"))]
fn dev_cloud_base() -> Option<url::Url> {
    None
}

/// The chat on the application state. Cheap to clone; every clone shares the same state.
#[derive(Clone)]
pub struct Chat {
    inner: Arc<Inner>,
}

struct Inner {
    /// Replaced as a whole and cloned out before every use: no lock is held across an await.
    active: Mutex<Arc<Active>>,
    /// The last id given to an [`Active`].
    last_id: AtomicU64,
    /// Set by a test that installs its own provider or limits: [`module::refresh`] then leaves the
    /// chat alone until [`Chat::unpin`].
    pinned: AtomicBool,
    /// Whether the module manager reported the Assistant's model as installed. False until it
    /// first answers: "set up" without proof is never assumed (ADR-155).
    managed_installed: AtomicBool,
    /// Whether the Assistant was on when the running module-manager job started (ADR-155). Only
    /// read while the row waits; false after a restart, which keeps the Assistant off (fail closed).
    on_before_job: AtomicBool,
    /// One refresh at a time.
    refresh_gate: tokio::sync::Mutex<()>,
    /// What the cloud has cost today, shared by every cloud provider this chat makes.
    spend: Arc<CloudSpend>,
    /// Where the cloud provider connects instead of the API (tests; `LOREFORGE_DEV_CLOUD_URL` in
    /// `dev-tools` builds).
    cloud_base: Mutex<Option<url::Url>>,
    /// Where the module manager's model server is reached instead of `http://mod-ollama:11434` (tests).
    managed_base: Mutex<Option<url::Url>>,
    /// Lets one player's turn at a time stand in the model queue, so the DM's turn never waits
    /// behind more than one player (ADR-149).
    player_gate: Arc<Semaphore>,
    /// The turns running now, one per person.
    in_flight: Arc<InFlight>,
    /// The turns waiting for a model slot.
    line: Arc<Line>,
    /// The running turn tasks and confirmed changes, so a shutdown can wait for them to store what
    /// they have.
    tasks: TaskTracker,
    /// Held by a test to keep confirmed changes from starting (see [`Chat::hold_confirmations`]).
    confirm_gate: Arc<tokio::sync::Mutex<()>>,
}

impl fmt::Debug for Chat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chat")
            .field("available", &self.available())
            .field("provider", &self.provider().kind())
            .finish_non_exhaustive()
    }
}

impl Chat {
    /// The Ollama provider when `OLLAMA_URL` is set, otherwise a chat that is unavailable. It never
    /// starts as the cloud: [`module::refresh`] settles the rest from the module rows.
    pub fn new(config: &Config) -> Self {
        let spend = Arc::new(CloudSpend::default());
        let inputs = module::Inputs::from_config(config, spend.clone());
        let mut first = module::select(&inputs, None);
        first.id = 1;
        Self {
            inner: Arc::new(Inner {
                active: Mutex::new(Arc::new(first)),
                last_id: AtomicU64::new(1),
                pinned: AtomicBool::new(false),
                managed_installed: AtomicBool::new(false),
                on_before_job: AtomicBool::new(false),
                refresh_gate: tokio::sync::Mutex::new(()),
                spend,
                cloud_base: Mutex::new(dev_cloud_base()),
                managed_base: Mutex::new(None),
                player_gate: Arc::new(Semaphore::new(1)),
                in_flight: Arc::default(),
                line: Arc::default(),
                tasks: TaskTracker::new(),
                confirm_gate: Arc::default(),
            }),
        }
    }

    /// The model, its limits and its slots, as one set. A turn takes this once.
    pub fn active(&self) -> Arc<Active> {
        Arc::clone(&self.inner.active.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Whether a model is set up and the Assistant's switch is on. When not, the chat endpoints
    /// report unavailable and the UI hides the chat.
    pub fn available(&self) -> bool {
        self.active().available
    }

    /// Whether a model is set up, whatever the Assistant's switch says: for modules that need a
    /// model but not the chat (DM suggestions). The switch gates only the chat. A provider a test
    /// pinned with [`Chat::use_provider`] counts too.
    pub fn model_available(&self) -> bool {
        self.active().has_model()
    }

    /// The provider to call. A clone: callers hold no lock while they wait on the model.
    pub fn provider(&self) -> Arc<dyn ChatProvider> {
        Arc::clone(&self.active().provider)
    }

    pub fn limits(&self) -> ChatLimits {
        self.active().limits
    }

    /// The semaphore of model slots; a turn holds one permit while it talks to the model.
    pub fn model_slots(&self) -> Arc<Semaphore> {
        Arc::clone(&self.active().slots)
    }

    /// The gate a player's turn passes before it joins the model queue.
    pub fn player_gate(&self) -> Arc<Semaphore> {
        Arc::clone(&self.inner.player_gate)
    }

    /// The turns running now.
    pub fn in_flight(&self) -> &Arc<InFlight> {
        &self.inner.in_flight
    }

    /// Points the cloud model at `base` instead of the Claude API, from the next
    /// [`module::refresh`] on (tests; plain http to a fake is allowed through this only).
    pub fn use_cloud_endpoint(&self, base: url::Url) {
        *self
            .inner
            .cloud_base
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(base);
    }

    /// The address the cloud model is pointed at instead of the API, if any.
    pub fn cloud_base(&self) -> Option<url::Url> {
        self.inner
            .cloud_base
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Reaches the module manager's model server at `base` instead of `http://mod-ollama:11434`, from
    /// the next [`module::refresh`] on (tests: a fake Ollama on the loopback address).
    pub fn use_managed_endpoint(&self, base: url::Url) {
        *self
            .inner
            .managed_base
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(base);
    }

    /// Where the module manager's model server is reached.
    pub fn managed_url(&self) -> url::Url {
        self.inner
            .managed_base
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_else(module::managed_url)
    }

    /// What the cloud has cost today.
    pub fn spend(&self) -> &Arc<CloudSpend> {
        &self.inner.spend
    }

    /// Runs a turn as a task the shutdown waits for ([`Chat::finish_turns`]).
    pub fn spawn_turn(&self, turn: impl Future<Output = ()> + Send + 'static) {
        self.inner.tasks.spawn(turn);
    }

    /// Runs the work of a confirmed change as a task the shutdown waits for, and gives back what
    /// it returns. A client that leaves does not cancel it (the tool call and its outcome are
    /// stored whatever happens to the request), and a graceful shutdown waits for it like a turn.
    pub fn spawn_tracked<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> tokio::task::JoinHandle<T> {
        self.inner.tasks.spawn(work)
    }

    /// Waits until no test holds the confirmation gate: every confirmed change passes it before it
    /// runs its tool (tests, to keep one in flight).
    pub async fn confirmation_gate(&self) {
        drop(self.inner.confirm_gate.lock().await);
    }

    /// Keeps confirmed changes from running their tool until the guard drops (tests).
    pub async fn hold_confirmations(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.inner.confirm_gate).lock_owned().await
    }

    /// Waits up to `patience` for the turns still running to end. Called once the shutdown token
    /// is cancelled: each turn then stores what it has and ends, even when its client is gone
    /// and no open connection holds the graceful drain back.
    pub async fn finish_turns(&self, patience: Duration) {
        self.inner.tasks.close();
        if tokio::time::timeout(patience, self.inner.tasks.wait())
            .await
            .is_err()
        {
            tracing::warn!("chat turns were still running at shutdown");
        }
    }

    /// The line of turns waiting for a model slot.
    pub fn line(&self) -> &Arc<Line> {
        &self.inner.line
    }

    /// Changes whenever the model or limits are replaced.
    pub fn generation(&self) -> u64 {
        self.active().id
    }

    /// Makes `active` the chat's model from now on, under a new id. A cloud provider the new set no
    /// longer holds is revoked: running answers stop at once.
    pub fn install(&self, active: Active) -> Arc<Active> {
        self.install_with(active, false)
            .expect("an install that ignores the pin is always made")
    }

    /// As [`Chat::install`], unless a test pinned the chat (checked under the same lock, so a pin
    /// that is set before this takes the lock is never overwritten). `None` when pinned.
    pub fn install_unless_pinned(&self, active: Active) -> Option<Arc<Active>> {
        self.install_with(active, true)
    }

    fn install_with(&self, mut active: Active, unless_pinned: bool) -> Option<Arc<Active>> {
        let mut slot = self.inner.active.lock().unwrap_or_else(PoisonError::into_inner);
        if unless_pinned && self.is_pinned() {
            return None;
        }
        let previous = Arc::clone(&slot);
        active.id = self.inner.last_id.fetch_add(1, Ordering::SeqCst) + 1;
        let installed = Arc::new(active);
        *slot = Arc::clone(&installed);
        drop(slot);
        if let Some(old) = &previous.cloud
            && installed.cloud.is_none()
        {
            old.revoke();
        }
        Some(installed)
    }

    /// Uses `provider` from now on, makes the chat available and stops [`module::refresh`] from
    /// replacing it until [`Chat::unpin`] (tests).
    pub fn use_provider(&self, provider: Arc<dyn ChatProvider>) {
        self.inner.pinned.store(true, Ordering::SeqCst);
        let current = self.active();
        self.install(Active {
            id: 0,
            provider,
            limits: current.limits,
            slots: Arc::clone(&current.slots),
            available: true,
            source: ActiveSource::None,
            cloud: None,
            rulebooks_withheld: false,
        });
    }

    /// Replaces the limits, and with them the model slots, and stops [`module::refresh`] from
    /// replacing them until [`Chat::unpin`] (tests). Turns already holding a permit of the old
    /// semaphore finish under the old count.
    pub fn set_limits(&self, limits: ChatLimits) {
        self.inner.pinned.store(true, Ordering::SeqCst);
        let current = self.active();
        self.install(Active {
            id: 0,
            provider: Arc::clone(&current.provider),
            limits,
            slots: Arc::new(Semaphore::new(limits.concurrent_turns)),
            available: current.available,
            source: current.source,
            cloud: current.cloud.clone(),
            rulebooks_withheld: current.rulebooks_withheld,
        });
    }

    /// Lets [`module::refresh`] settle the chat from the module rows again (tests).
    pub fn unpin(&self) {
        self.inner.pinned.store(false, Ordering::SeqCst);
    }

    pub fn is_pinned(&self) -> bool {
        self.inner.pinned.load(Ordering::SeqCst)
    }

    /// Whether the module manager reported the Assistant's model as installed.
    pub fn managed_installed(&self) -> bool {
        self.inner.managed_installed.load(Ordering::SeqCst)
    }

    /// Records what the module manager last reported about the Assistant's model.
    pub fn set_managed_installed(&self, installed: bool) {
        self.inner.managed_installed.store(installed, Ordering::SeqCst);
    }

    /// Whether the Assistant was on when the running job started.
    pub fn on_before_job(&self) -> bool {
        self.inner.on_before_job.load(Ordering::SeqCst)
    }

    /// Records whether the Assistant is on as a job starts.
    pub fn set_on_before_job(&self, on: bool) {
        self.inner.on_before_job.store(on, Ordering::SeqCst);
    }

    pub(crate) fn refresh_gate(&self) -> &tokio::sync::Mutex<()> {
        &self.inner.refresh_gate
    }

    /// Counts a turn against the account's cloud allowance for the day. Only a cloud model counts:
    /// a local one is free. 429 `chat_cloud_daily_limit` (with `Retry-After`) when the account has used its turns (ADR-155).
    pub fn admit(&self, user: Uuid, now_ms: i64) -> Result<(), ApiError> {
        if self.active().answering_source() != ActiveSource::Cloud {
            return Ok(());
        }
        self.inner
            .spend
            .admit(user, now_ms)
            .map_err(ApiError::chat_cloud_daily_limit)
    }
}

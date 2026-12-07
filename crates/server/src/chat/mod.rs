//! The built-in assistant chat (ADR-149): a language model that reads the wiki through the shared
//! tool layer (`crate::agent`), in-process, as the person asking.
//!
//! This module holds the pieces a turn is built from: the provider trait and its implementations
//! ([`provider`], [`ollama`], [`fake`]) and the chat's state on the application ([`Chat`]). The
//! model only ever sees the fixed system prompt, the owner's own messages, the model's earlier
//! answers in the conversation and tool results produced for the effective viewer in this turn.

pub mod card;
pub mod fake;
pub mod ollama;
pub mod provider;
pub mod queue;
pub mod tools;
pub mod turn;

use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio_util::task::TaskTracker;

pub use provider::{ChatProvider, ModelError};
use queue::{InFlight, Line};

use crate::config::{AssistantSettings, Config};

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
    /// The model's context size in tokens; the history sent is a fraction of it.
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
    fn from_settings(settings: &AssistantSettings) -> Self {
        Self {
            concurrent_turns: settings.concurrency,
            turn_budget: settings.turn_timeout,
            max_tool_calls: settings.max_tool_calls,
            num_ctx: settings.num_ctx,
            ..Self::default()
        }
    }
}

/// The chat on the application state. Cheap to clone; every clone shares the same state.
#[derive(Clone)]
pub struct Chat {
    inner: Arc<Inner>,
}

struct Inner {
    /// Cloned out before every call: no lock is held across an await.
    provider: Mutex<Arc<dyn ChatProvider>>,
    /// Whether a model is set up: `OLLAMA_URL`, or a test provider installed.
    available: AtomicBool,
    /// Bumped whenever the provider or the limits are replaced (tests).
    generation: AtomicU64,
    limits: Mutex<ChatLimits>,
    /// One permit per concurrent model turn. Tokio's semaphore queues waiters first in, first
    /// out, which is the fair queue.
    model_slots: Mutex<Arc<Semaphore>>,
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
    /// The Ollama provider when `OLLAMA_URL` is set, otherwise a chat that is unavailable.
    pub fn new(config: &Config) -> Self {
        let (provider, available, limits): (Arc<dyn ChatProvider>, bool, ChatLimits) = match &config.assistant
        {
            Some(settings) => (
                Arc::new(ollama::OllamaProvider::new(settings)),
                true,
                ChatLimits::from_settings(settings),
            ),
            None => (Arc::new(fake::Unscripted), false, ChatLimits::default()),
        };
        Self {
            inner: Arc::new(Inner {
                provider: Mutex::new(provider),
                available: AtomicBool::new(available),
                generation: AtomicU64::new(0),
                model_slots: Mutex::new(Arc::new(Semaphore::new(limits.concurrent_turns))),
                limits: Mutex::new(limits),
                player_gate: Arc::new(Semaphore::new(1)),
                in_flight: Arc::default(),
                line: Arc::default(),
                tasks: TaskTracker::new(),
                confirm_gate: Arc::default(),
            }),
        }
    }

    /// Whether a model is set up. When not, the chat endpoints report unavailable and the UI hides
    /// the chat.
    pub fn available(&self) -> bool {
        self.inner.available.load(Ordering::SeqCst)
    }

    /// The provider to call. A clone: callers hold no lock while they wait on the model.
    pub fn provider(&self) -> Arc<dyn ChatProvider> {
        Arc::clone(&self.inner.provider.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn limits(&self) -> ChatLimits {
        *self.inner.limits.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The semaphore of model slots; a turn holds one permit while it talks to the model.
    pub fn model_slots(&self) -> Arc<Semaphore> {
        Arc::clone(
            &self
                .inner
                .model_slots
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    /// The gate a player's turn passes before it joins the model queue.
    pub fn player_gate(&self) -> Arc<Semaphore> {
        Arc::clone(&self.inner.player_gate)
    }

    /// The turns running now.
    pub fn in_flight(&self) -> &Arc<InFlight> {
        &self.inner.in_flight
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

    /// Changes whenever the provider or limits are replaced (tests).
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::SeqCst)
    }

    /// Uses `provider` from now on and makes the chat available (tests).
    pub fn use_provider(&self, provider: Arc<dyn ChatProvider>) {
        *self.inner.provider.lock().unwrap_or_else(PoisonError::into_inner) = provider;
        self.inner.available.store(true, Ordering::SeqCst);
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// Replaces the limits, and with them the model slots (tests). Turns already holding a permit
    /// of the old semaphore finish under the old count.
    pub fn set_limits(&self, limits: ChatLimits) {
        *self
            .inner
            .model_slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(Semaphore::new(limits.concurrent_turns));
        *self.inner.limits.lock().unwrap_or_else(PoisonError::into_inner) = limits;
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
    }
}

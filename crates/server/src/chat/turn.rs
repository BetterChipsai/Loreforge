//! One answer of the assistant (ADR-149): the turn loop.
//!
//! What the model receives, in every round of a turn: the fixed system prompt, this conversation's
//! user messages and earlier assistant replies, and the results of the tools it called in this
//! turn. The tools run in-process through [`crate::agent::call_tool`] as the effective viewer (a DM
//! viewing as a player is that player), with read scope only, so a result holds exactly what that
//! viewer may read right now. Tool results are never stored: the next turn runs the tools again.
//!
//! This is the only code that makes chat stream events and the only caller of the tool layer from
//! the chat. Because the model's whole input is a function of the viewer's own projection, its
//! output counts as derived from it, like a search snippet.
//!
//! A turn is a spawned task that outlives the request: a client that leaves (a phone going to
//! sleep) does not cancel it. The turn stops sending events, still stores its rows and frees its
//! slot. It ends early only on Stop or delete, its time budget, a model failure or shutdown, and
//! then stores what it has as `interrupted`.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{FutureExt, StreamExt};
use loreforge_domain::accounts::Role;
#[cfg(feature = "rag")]
use loreforge_domain::agents::AgentScope;
use loreforge_domain::audience_change::{AudienceChange, audience_card_text};
use loreforge_domain::chat::{
    AUDIENCE_UNCHANGED_TEXT, ChatCapability, ChatEvent, ChatGrant, ConfirmRecord, ConfirmState,
    HistoryMessage, HistoryRole, MessageStatus, StepRecord, StepTarget, TOO_MANY_CARDS_TEXT, WAITING_TEXT,
    WriteGrant, authorize_chat_writes, card_text, clean_label, confirm_note, excerpts, history_window,
    order_history, project_confirm, project_message, project_step, refusal_description, touched_words,
    truncate_tool_text,
};
use loreforge_domain::viewer::Viewer;
use serde_json::{Map, Value};
use tokio::sync::{OwnedSemaphorePermit, mpsc};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::card::{restore_facts, target_of};
use super::provider::{ModelEvent, ModelMessage, ModelRequest, ModelTool, ModelToolCall};
use super::queue::InFlightGuard;
use super::tools::{SET_AUDIENCE, chat_description, chat_schema, model_actor, offered_now, publish_actor};
use super::{Active, MAX_PENDING_PER_TURN, prompt_chars};
use crate::agent::{self, AgentActor, CallContext, SubjectKind, ToolDef, ToolError};
use crate::app::AppState;
use crate::auth::AuthSession;
use crate::clock::now_ms;
use crate::http::ApiError;
use crate::repo::chat as repo;
use crate::repo::{sessions, users};
use crate::services::accounts::{begin_account_write, begin_dm_write};

/// The result of a call after rulebook text was read in this turn: nothing that is not a read runs.
#[cfg(feature = "rag")]
const SOURCEBOOKS_TAINTED_TEXT: &str = "Not allowed after reading rulebook text in this turn. Tell the DM what you would change and ask them to say so in their next message.";
#[cfg(feature = "rag")]
const SOURCEBOOKS_NO_TIME_TEXT: &str = "Not enough time is left in this turn to ask Sourcebooks. Answer with what you have, and tell the DM they can ask again.";
#[cfg(feature = "rag")]
const SOURCEBOOKS_TOO_SLOW_TEXT: &str =
    "Sourcebooks took too long and may still be busy. Tell the DM to try again in a minute.";
/// The result a call gets when the model has used up its tool calls.
const TOOL_LIMIT_TEXT: &str = "Tool limit reached. Answer with what you already have.";
const INVALID_ARGUMENTS_TEXT: &str = "Invalid arguments.";
const OMITTED_TEXT: &str = "Result omitted: too much text already read.";
/// The tool name stored for a call to a tool that is not offered: never the model's own words.
const UNKNOWN_TOOL: &str = "unknown";

/// A prompt of more than `num_ctx - num_ctx / this` tokens is taken to have been cut.
const CONTEXT_MARGIN_DIVISOR: usize = 16;
/// How long a send to a connected but stalled client may take before the client counts as gone.
const SEND_PATIENCE: Duration = Duration::from_secs(30);
/// How often a waiting turn looks at its place in line.
const LINE_CHECK: Duration = Duration::from_secs(1);

/// Everything a turn needs. The person's message is already stored.
pub struct TurnInput {
    pub state: AppState,
    /// The signed-in session, for the write transactions (re-checked under the write lock).
    pub session: AuthSession,
    /// The signed-in account, who owns the conversation.
    pub owner: Uuid,
    /// The effective viewer: the account itself, or the player a DM is viewing as.
    pub viewer: Viewer,
    pub conversation: Uuid,
    pub grant: ChatGrant,
    pub events: mpsc::Sender<ChatEvent>,
    /// Cancelled by Stop, by deleting the conversation and by shutdown (it is a child of the
    /// shutdown token). A client that leaves does not cancel it.
    pub cancel: CancellationToken,
    /// The person's slot in the in-flight registry, held until the turn is over.
    pub slot: InFlightGuard,
}

/// What a tool call came to, in a turn that may write.
enum Done {
    /// The tool ran.
    Output(agent::ToolOutput),
    /// A fixed text for the model, nothing ran.
    Text(&'static str),
    /// The tool layer refused the call only because it would change what players see.
    Refused(Map<String, Value>),
    /// A `set_audience` call and the change it would make.
    Preview(Map<String, Value>, AudienceChange),
}

/// Why a turn ended early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// Stopped by the person, by deleting the conversation or by shutdown.
    Cancelled,
    /// The account lost what the turn runs with (demoted, signed out, deactivated, or the player
    /// viewed as is gone): nothing more is read, stored or sent.
    Revoked,
    /// The time budget ran out.
    Budget,
    /// No model slot came free in time.
    QueueFull,
    /// The model failed or answered nothing.
    Model,
    /// The Assistant was switched off, or its model taken away, while the turn waited.
    Unavailable,
    /// The server failed (a read from the database).
    Internal,
}

/// How many times a turn that waited for a slot starts the wait again because the model changed.
const MAX_SLOT_RETRIES: usize = 3;

/// How long the last event of a cancelled turn may wait for a stalled client.
const CANCELLED_PATIENCE: Duration = Duration::from_secs(2);

/// Sends events to the client until it is gone; then the turn goes on silently.
struct Emitter {
    tx: Option<mpsc::Sender<ChatEvent>>,
    cancel: CancellationToken,
    /// The end of the turn's time budget, once it runs.
    deadline: Option<Instant>,
}

impl Emitter {
    /// Sends an event of the running turn. A stalled client never holds up a Stop, a delete,
    /// shutdown or the end of the time budget: the event is dropped then.
    async fn send(&mut self, event: Option<ChatEvent>) {
        let (Some(tx), Some(event)) = (&self.tx, event) else {
            return;
        };
        let budget_end = async {
            match self.deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        let sent = tokio::select! {
            biased;
            () = self.cancel.cancelled() => return,
            () = budget_end => return,
            sent = tokio::time::timeout(SEND_PATIENCE, tx.send(event)) => sent,
        };
        if !matches!(sent, Ok(Ok(()))) {
            self.tx = None;
        }
    }

    /// Sends the last event, which still goes out after a cancel (the person who pressed Stop reads
    /// it), but only for a short while to a client that has stopped reading.
    async fn send_last(&mut self, event: Option<ChatEvent>) {
        let (Some(tx), Some(event)) = (&self.tx, event) else {
            return;
        };
        let patience = if self.cancel.is_cancelled() || self.deadline.is_some_and(|d| d <= Instant::now()) {
            CANCELLED_PATIENCE
        } else {
            SEND_PATIENCE
        };
        let _ = tokio::time::timeout(patience, tx.send(event)).await;
        self.tx = None;
    }

    fn hang_up(&mut self) {
        self.tx = None;
    }
}

struct Turn {
    state: AppState,
    session: AuthSession,
    viewer: Viewer,
    conversation: Uuid,
    grant: ChatGrant,
    emitter: Emitter,
    cancel: CancellationToken,
    /// The model, its limits and its slots, as one set (ADR-155). Replaced once, when the turn has
    /// won a slot; every later read of the model or its limits uses this one.
    active: Arc<Active>,
    /// The steps of this turn, in order.
    steps: Vec<repo::NewStep>,
    /// How many of `steps` are stored already (a card stores the ones before it).
    flushed: usize,
    /// The words of the round being written. A round that ends in tool calls moves them to
    /// `aside`: only the last round's words are the answer (ADR-160).
    answer: String,
    /// The words the model wrote before its latest tool calls, kept only for an answer that ends
    /// with no words of its own.
    aside: String,
    /// Set in the DM's own view only (ADR-150): the assistant may write there, and cards exist.
    writes: Option<WriteGrant>,
    /// The calls that became cards in this turn, to answer a repeat with the same text.
    proposed: Vec<(String, Map<String, Value>)>,
    /// A Sourcebooks tool returned text in this turn: nothing but reads runs for the rest of it
    /// (ADR-154), because the model has read text the DM did not write.
    #[cfg(feature = "rag")]
    sourcebooks_read: bool,
    /// An `ask_sourcebooks` was started in this turn (its session is forgotten if the turn is revoked).
    #[cfg(feature = "rag")]
    asked_sourcebooks: bool,
}

/// Runs one turn to its end. Always releases the person's slot and the model slot, and ends the
/// stream with one terminal event unless the client left.
pub async fn run_turn(input: TurnInput) {
    let TurnInput {
        state,
        session,
        owner: _,
        viewer,
        conversation,
        grant,
        events,
        cancel,
        slot,
    } = input;
    let writes = authorize_chat_writes(&viewer, viewer.user_id == session.user_id);
    let state_active = state.chat.active();
    let mut turn = Turn {
        state,
        session,
        viewer,
        conversation,
        grant,
        emitter: Emitter {
            tx: Some(events),
            cancel: cancel.clone(),
            deadline: None,
        },
        cancel,
        active: state_active,
        steps: Vec::new(),
        flushed: 0,
        answer: String::new(),
        aside: String::new(),
        writes,
        proposed: Vec::new(),
        #[cfg(feature = "rag")]
        sourcebooks_read: false,
        #[cfg(feature = "rag")]
        asked_sourcebooks: false,
    };
    let outcome = turn.run().await;
    let terminal = turn.finish(outcome).await;
    // The answer is stored: the person's slot frees now, not after a client that stopped reading
    // has had its last event.
    drop(slot);
    turn.emitter.send_last(terminal).await;
}

/// The rows without the turns that used a Sourcebooks tool. A turn runs from one `user` row to
/// the next; it is dropped whole (the question, the answer, the cards and the notes).
fn without_rulebook_turns(rows: Vec<repo::MessageRow>) -> Vec<repo::MessageRow> {
    let mut turns: Vec<Vec<repo::MessageRow>> = Vec::new();
    for row in rows {
        if row.role == "user" || turns.is_empty() {
            turns.push(Vec::new());
        }
        if let Some(turn) = turns.last_mut() {
            turn.push(row);
        }
    }
    turns
        .into_iter()
        .filter(|turn| {
            !turn.iter().any(|row| {
                matches!(row.role.as_str(), "step" | "action")
                    && row.tool.as_deref().is_some_and(agent::is_module_tool)
            })
        })
        .flatten()
        .collect()
}

/// Runs `fut` unless the turn is cancelled or its deadline passes first.
async fn guarded<T>(
    cancel: &CancellationToken,
    deadline: Instant,
    fut: impl Future<Output = T>,
) -> Result<T, Stop> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Stop::Cancelled),
        result = tokio::time::timeout_at(deadline, fut) => result.map_err(|_| Stop::Budget),
    }
}

impl Turn {
    async fn run(&mut self) -> Result<(), Stop> {
        let _permit = self.take_a_slot().await?;
        let active = Arc::clone(&self.active);
        if !active.available {
            return Err(Stop::Unavailable);
        }
        let limits = active.limits;
        let deadline = Instant::now() + limits.turn_budget;
        self.emitter.deadline = Some(deadline);
        // The turn may have waited a long time in line: who it runs as is read again.
        self.still_allowed().await?;

        let capability = self
            .writes
            .as_ref()
            .map_or(ChatCapability::ReadOnly, WriteGrant::capability);
        let actor = model_actor(
            capability,
            self.viewer.user_id,
            self.viewer.role,
            self.session.token_hash,
        );
        let offered: Vec<&'static ToolDef> = offered_now(
            &self.state,
            capability,
            self.viewer.user_id,
            self.viewer.role,
            active.rulebooks_withheld,
        )
        .await;
        let tools: Vec<ModelTool> = offered
            .iter()
            .map(|tool| match capability {
                // The player's schema: `viewAs` is never advertised.
                ChatCapability::ReadOnly => ModelTool {
                    name: tool.name.to_owned(),
                    description: tool.description.to_owned(),
                    parameters: tool.input_schema(Role::Player),
                },
                // 28 full schemas would crowd a small model's context: the chat's are short.
                ChatCapability::Writes => ModelTool {
                    name: tool.name.to_owned(),
                    description: chat_description(tool).to_owned(),
                    parameters: chat_schema(tool),
                },
            })
            .collect();
        let system: std::borrow::Cow<'static, str> = {
            #[cfg(feature = "rag")]
            {
                let sourcebooks = offered.iter().any(|tool| agent::is_module_tool(tool.name));
                loreforge_domain::chat::system_prompt_with(capability, sourcebooks)
            }
            #[cfg(not(feature = "rag"))]
            {
                std::borrow::Cow::Borrowed(loreforge_domain::chat::system_prompt(capability))
            }
        };

        // What the prompt may hold, in characters (the context is counted in tokens): a share of the
        // context, with room left for the answer, less the system prompt and tool schemas that go
        // with every round. History gets a third of what is left, tool results the rest.
        let fixed_chars = system.chars().count()
            + tools
                .iter()
                .map(|tool| tool.name.len() + tool.description.len() + tool.parameters.to_string().len())
                .sum::<usize>();
        let num_ctx = limits.num_ctx as usize;
        let room = prompt_chars(num_ctx).saturating_sub(fixed_chars).max(num_ctx);
        let history_budget = room / 3;
        let mut messages = self.history(history_budget).await?;
        let provider = Arc::clone(&active.provider);
        let mut tool_text_left = room - history_budget;
        let per_call_cap = tool_text_left / 2;
        let mut calls_used = 0usize;

        for _round in 0..limits.max_tool_calls + 2 {
            self.still_allowed().await?;
            let request = ModelRequest {
                system: system.to_string(),
                messages: messages.clone(),
                tools: if calls_used >= limits.max_tool_calls {
                    Vec::new()
                } else {
                    tools.clone()
                },
            };
            let mut stream = match guarded(&self.cancel, deadline, provider.stream(request)).await? {
                Ok(stream) => stream,
                Err(err) => {
                    tracing::warn!(provider = provider.kind(), error = ?err, "the chat model failed");
                    return Err(Stop::Model);
                }
            };
            let mut calls: Vec<ModelToolCall> = Vec::new();
            let mut finished = false;
            while let Some(item) = guarded(&self.cancel, deadline, stream.next()).await? {
                match item {
                    Ok(ModelEvent::Text(text)) => {
                        self.answer.push_str(&text);
                        let event = ChatEvent::delta(&self.grant, &text);
                        self.emitter.send(event).await;
                    }
                    Ok(ModelEvent::ToolCall(call)) => calls.push(call),
                    Ok(ModelEvent::Done { usage }) => {
                        // A prompt that fills the context was cut at its start by the model server:
                        // the answer would rest on a prompt that lost its beginning.
                        if let Some(usage) = usage
                            && usage.prompt_tokens as usize >= num_ctx - num_ctx / CONTEXT_MARGIN_DIVISOR
                        {
                            tracing::warn!(
                                provider = provider.kind(),
                                prompt_tokens = usage.prompt_tokens,
                                num_ctx,
                                "the chat prompt filled the model's context"
                            );
                            return Err(Stop::Model);
                        }
                        finished = true;
                        break;
                    }
                    Err(err) => {
                        tracing::warn!(provider = provider.kind(), error = ?err, "the chat model failed");
                        return Err(Stop::Model);
                    }
                }
            }
            drop(stream);
            if !finished {
                tracing::warn!(
                    provider = provider.kind(),
                    "the chat model's stream ended without done"
                );
                return Err(Stop::Model);
            }
            if calls.is_empty() {
                return if self.answer().trim().is_empty() {
                    tracing::warn!(provider = provider.kind(), "the chat model answered with no text");
                    Err(Stop::Model)
                } else {
                    Ok(())
                };
            }
            // What the model writes before a tool call ("let me look that up") is not the answer:
            // the step line already says what it did, and a small model often writes it in another
            // language. It goes back to the model but not into the answer (ADR-160); the client
            // clears its live text at the step that follows.
            let words = std::mem::take(&mut self.answer);
            messages.push(ModelMessage::Assistant {
                text: words.clone(),
                tool_calls: calls.clone(),
            });
            if !words.trim().is_empty() {
                self.aside = words;
            }
            for call in calls {
                calls_used += 1;
                let content = if calls_used > limits.max_tool_calls {
                    TOOL_LIMIT_TEXT.to_owned()
                } else {
                    self.run_tool(
                        &actor,
                        &offered,
                        &call,
                        deadline,
                        per_call_cap,
                        &mut tool_text_left,
                    )
                    .await?
                };
                messages.push(ModelMessage::Tool {
                    call_id: call.id,
                    name: call.name,
                    content,
                });
            }
        }
        tracing::warn!("the chat model kept calling tools past the limit");
        Err(Stop::Model)
    }

    /// Whether the account still holds what the turn started with: a live session of the same role
    /// and, under view-as, a player who is still active.
    async fn still_allowed(&self) -> Result<(), Stop> {
        let session = sessions::find_active(&self.state.db.reader, &self.session.token_hash, now_ms())
            .await
            .map_err(|err| {
                tracing::error!(?err, "re-checking the chat's session failed");
                Stop::Internal
            })?;
        let same_role = session
            .as_ref()
            .is_some_and(|row| Role::parse(&row.role) == Some(self.session.role));
        if !same_role {
            return Err(Stop::Revoked);
        }
        if self.viewer.user_id != self.session.user_id {
            let active = users::is_active_player(&self.state.db.reader, self.viewer.user_id)
                .await
                .map_err(|err| {
                    tracing::error!(?err, "re-checking the viewed player failed");
                    Stop::Internal
                })?;
            if !active {
                return Err(Stop::Revoked);
            }
        }
        Ok(())
    }

    /// Waits for a model slot of the chat's model as it is now. When the model was replaced while
    /// the turn waited (the Assistant's provider changed), the permit is of a semaphore nobody
    /// uses any more: it is dropped and the turn waits for the new model's slot, within the one
    /// deadline it started with, so the provider and the limits it runs with are always a pair.
    async fn take_a_slot(&mut self) -> Result<OwnedSemaphorePermit, Stop> {
        let mut active = self.state.chat.active();
        let give_up = Instant::now() + active.limits.queue_wait;
        let mut changes = 0;
        loop {
            let permit = self.wait_for_a_slot(Arc::clone(&active.slots), give_up).await?;
            let latest = self.state.chat.active();
            if Arc::ptr_eq(&latest.slots, &active.slots) {
                // The same model (or the same slots, kept across a refresh): run on the newest.
                self.active = latest;
                return Ok(permit);
            }
            changes += 1;
            if changes > MAX_SLOT_RETRIES {
                // It keeps changing: run on what was waited for.
                self.active = active;
                return Ok(permit);
            }
            drop(permit);
            active = latest;
        }
    }

    /// Waits for a slot of `slots`, telling the client where it stands in line.
    async fn wait_for_a_slot(
        &mut self,
        slots: Arc<tokio::sync::Semaphore>,
        give_up_at: Instant,
    ) -> Result<OwnedSemaphorePermit, Stop> {
        // A player's turn passes a one-at-a-time gate first, so the DM's turn waits behind at most
        // one player's, however many accounts line up. The gate is held until the slot is won.
        let is_dm = self.viewer.is_dm();
        let gate = (!is_dm).then(|| self.state.chat.player_gate());
        let mut acquire = Box::pin(async move {
            let held = match gate {
                Some(gate) => Some(gate.acquire_owned().await.map_err(|_| Stop::Internal)?),
                None => None,
            };
            let permit = slots.acquire_owned().await.map_err(|_| Stop::Internal)?;
            drop(held);
            Ok::<_, Stop>(permit)
        });
        // The first poll gets a place in the semaphore's queue; the ticket follows at once.
        match (&mut acquire).now_or_never() {
            Some(Ok(permit)) => return Ok(permit),
            Some(Err(stop)) => return Err(stop),
            None => {}
        }
        let ticket = self.state.chat.line().enter();
        let give_up = tokio::time::sleep_until(give_up_at);
        tokio::pin!(give_up);
        let mut check = tokio::time::interval(LINE_CHECK);
        let mut told: Option<u32> = None;
        loop {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return Err(Stop::Cancelled),
                permit = &mut acquire => return permit,
                () = &mut give_up => return Err(Stop::QueueFull),
                _ = check.tick() => {
                    // A player is told only that they wait (position 0): a number would show how
                    // busy the others, the DM among them, are (INV-4).
                    let position = if is_dm { ticket.position() } else { 0 };
                    if told != Some(position) {
                        told = Some(position);
                        let event = ChatEvent::waiting(&self.grant, position);
                        self.emitter.send(Some(event)).await;
                    }
                }
            }
        }
    }

    /// This conversation's user messages and the assistant's earlier replies, newest that fit, and
    /// the wiki's notes on the cards the DM answered.
    async fn history(&self, budget: usize) -> Result<Vec<ModelMessage>, Stop> {
        let rows = repo::list_messages(&self.state.db.reader, self.conversation)
            .await
            .map_err(|err| {
                tracing::error!(?err, "reading the chat history failed");
                Stop::Internal
            })?;
        // Rulebook text is not sent to a model that must not have it: a turn that asked
        // Sourcebooks leaves the history whole (ADR-155).
        let rows = if self.active.rulebooks_withheld {
            without_rulebook_turns(rows)
        } else {
            rows
        };
        let now = now_ms();
        let history: Vec<HistoryMessage> = rows
            .into_iter()
            .filter_map(|row| match row.role.as_str() {
                "user" => Some(HistoryMessage {
                    role: HistoryRole::User,
                    text: row.text,
                }),
                "assistant" => Some(HistoryMessage {
                    role: HistoryRole::Assistant,
                    text: row.text,
                }),
                // How the DM answered a card: a fixed line, no arguments, no tool output.
                "action" => {
                    // A claimed card (running) has no outcome yet: nothing is said about it.
                    if row.state.as_deref() == Some("running") {
                        return None;
                    }
                    let record = row.record(now).ok()?.confirm?;
                    (record.state != ConfirmState::Pending).then(|| HistoryMessage {
                        role: HistoryRole::Note,
                        text: confirm_note(&record),
                    })
                }
                _ => None,
            })
            .collect();
        Ok(history_window(&order_history(history), budget)
            .into_iter()
            .map(|message| match message.role {
                HistoryRole::User | HistoryRole::Note => ModelMessage::User(message.text),
                HistoryRole::Assistant => ModelMessage::Assistant {
                    text: message.text,
                    tool_calls: Vec::new(),
                },
            })
            .collect())
    }

    /// Runs one tool call as the effective viewer and records its step. Returns the text the model
    /// reads.
    async fn run_tool(
        &mut self,
        actor: &AgentActor,
        offered: &[&'static ToolDef],
        call: &ModelToolCall,
        deadline: Instant,
        per_call_cap: usize,
        tool_text_left: &mut usize,
    ) -> Result<String, Stop> {
        // The role and the view the turn runs as are checked again before every call, so a demotion,
        // a sign-out or a deactivation stops what the turn reads (INV-1).
        self.still_allowed().await?;
        let known = offered.iter().find(|tool| tool.name == call.name);
        let mut label = None;
        let mut target = None;
        let mut card = false;
        #[cfg(feature = "rag")]
        let mut stored_card: Option<(String, Value)> = None;
        let content = match &call.arguments {
            // Only what the model was offered runs: a name outside the list (a DM-only read tool,
            // a write tool) reads like any unknown tool, whatever the actor could call otherwise.
            _ if known.is_none() => ToolError::UnknownTool.to_string(),
            Value::Object(arguments) => {
                let mut arguments: Map<String, Value> = arguments.clone();
                // A model never steers a call into another view.
                arguments.remove("viewAs");
                // Never run: `set_audience` always asks the DM first, narrowing included.
                let result = if let Some(text) = self.taint_text(known.copied()) {
                    Ok(Done::Text(text))
                } else if self.writes.is_some() && call.name == SET_AUDIENCE {
                    guarded(
                        &self.cancel,
                        deadline,
                        self.preview_audience(&call.name, arguments),
                    )
                    .await?
                } else {
                    self.call_one(actor, &call.name, &arguments, deadline)
                        .await?
                        .or_else(|err| {
                            if self.writes.is_some() && err.is_publish_refusal() {
                                Ok(Done::Refused(arguments))
                            } else {
                                Err(err)
                            }
                        })
                };
                match result {
                    Ok(Done::Output(output)) => {
                        // Rulebook text now lies in the model's context: no write runs after it.
                        #[cfg(feature = "rag")]
                        if agent::is_module_tool(&call.name) {
                            self.sourcebooks_read = true;
                            if self.writes.is_some()
                                && let Some(value) = output.card()
                                && let Some(json) = repo::card_json(value)
                            {
                                stored_card = Some((json, value.clone()));
                            }
                        }
                        if let Some(subject) = output.subject() {
                            label = clean_label(subject.label());
                            target = Some((
                                match subject.kind() {
                                    SubjectKind::Page => StepTarget::Page,
                                    SubjectKind::Map => StepTarget::Map,
                                },
                                subject.id(),
                            ));
                        }
                        if *tool_text_left == 0 {
                            OMITTED_TEXT.to_owned()
                        } else {
                            let text = truncate_tool_text(output.text(), per_call_cap.min(*tool_text_left));
                            *tool_text_left = tool_text_left.saturating_sub(text.chars().count());
                            text
                        }
                    }
                    Ok(Done::Text(text)) => text.to_owned(),
                    // The call would change what players see: it waits for the DM's click.
                    Ok(Done::Refused(arguments)) => {
                        card = true;
                        self.propose(&call.name, arguments, None).await?
                    }
                    Ok(Done::Preview(arguments, change)) => {
                        card = true;
                        self.propose(&call.name, arguments, Some(change)).await?
                    }
                    // Hidden and missing read the same here, and make the same step.
                    Err(err) => err.to_string(),
                }
            }
            _ => INVALID_ARGUMENTS_TEXT.to_owned(),
        };
        // Revoked while the tool ran: its result goes nowhere.
        self.still_allowed().await?;
        if card {
            // The card is the line for this call.
            return Ok(content);
        }
        #[cfg(feature = "rag")]
        let (card_text, card_value) = match stored_card {
            Some((json, value)) => (Some(json), Some(value)),
            None => (None, None),
        };
        #[cfg(not(feature = "rag"))]
        let card_text: Option<String> = None;
        let record = StepRecord {
            tool: known.map_or(UNKNOWN_TOOL, |tool| tool.name).to_owned(),
            label,
            target,
            #[cfg(feature = "rag")]
            card: card_value,
        };
        let projected = project_step(&self.grant, &record, |_, _| true, self.writes.as_ref());
        self.steps.push(repo::NewStep {
            tool: record.tool,
            label: record.label,
            target: record.target,
            card: card_text,
        });
        let event = ChatEvent::step(&self.grant, projected);
        self.emitter.send(Some(event)).await;
        Ok(content)
    }

    /// The fixed text a call gets instead of running, when rulebook text was read earlier in this
    /// turn and the tool is not a read (ADR-154).
    #[cfg(feature = "rag")]
    fn taint_text(&self, tool: Option<&ToolDef>) -> Option<&'static str> {
        (self.sourcebooks_read && tool.is_some_and(|tool| tool.scope != AgentScope::Read))
            .then_some(SOURCEBOOKS_TAINTED_TEXT)
    }

    #[cfg(not(feature = "rag"))]
    #[allow(clippy::unused_self)]
    fn taint_text(&self, _tool: Option<&ToolDef>) -> Option<&'static str> {
        None
    }

    /// Runs one tool through the tool layer. `ask_sourcebooks` gets its own deadline, which leaves
    /// room for the final answer (ADR-154).
    async fn call_one(
        &mut self,
        actor: &AgentActor,
        name: &str,
        arguments: &Map<String, Value>,
        deadline: Instant,
    ) -> Result<Result<Done, ToolError>, Stop> {
        let ctx = CallContext {
            conversation: Some(self.conversation),
        };
        // A model may name a module tool it saw in an earlier round or made up: while the model
        // may not have rulebook text, the name reads like any unknown tool (ADR-155).
        #[cfg(feature = "rag")]
        if self.active.rulebooks_withheld && agent::is_module_tool(name) {
            return Ok(Err(ToolError::UnknownTool));
        }
        #[cfg(feature = "rag")]
        if name == "ask_sourcebooks" {
            self.asked_sourcebooks = true;
            let limits = self.active.limits;
            let left = deadline.saturating_duration_since(Instant::now());
            if left < limits.sourcebooks_answer_reserve + limits.sourcebooks_min_wait {
                return Ok(Ok(Done::Text(SOURCEBOOKS_NO_TIME_TEXT)));
            }
            let ask_deadline = deadline - limits.sourcebooks_answer_reserve;
            let call = agent::call_tool_in(&self.state, actor, &ctx, name, Some(arguments.clone()));
            return Ok(
                match guarded(
                    &self.cancel,
                    deadline,
                    tokio::time::timeout_at(ask_deadline, call),
                )
                .await?
                {
                    Ok(result) => result.map(Done::Output),
                    Err(_elapsed) => Ok(Done::Text(SOURCEBOOKS_TOO_SLOW_TEXT)),
                },
            );
        }
        Ok(guarded(
            &self.cancel,
            deadline,
            agent::call_tool_in(&self.state, actor, &ctx, name, Some(arguments.clone())),
        )
        .await?
        .map(Done::Output))
    }

    /// Describes a `set_audience` call without making it: a dry run that is rolled back. `Done::Text`
    /// when nothing would change.
    async fn preview_audience(&self, name: &str, arguments: Map<String, Value>) -> Result<Done, ToolError> {
        debug_assert_eq!(name, SET_AUDIENCE);
        let actor = publish_actor(self.session.user_id, self.session.token_hash);
        // The stored call names players by id, not by name: the click reaches whom the card named.
        let mut arguments = arguments;
        agent::pin_audience_players(&self.state, &mut arguments).await?;
        let change = agent::preview_audience(&self.state, &actor, arguments.clone()).await?;
        if !change.changed {
            return Ok(Done::Text(AUDIENCE_UNCHANGED_TEXT));
        }
        Ok(Done::Preview(arguments, change))
    }

    /// Turns a call into a confirmation card: stores it with the steps so far, tells the DM and
    /// returns what the model is told (that the change waits). Nothing is changed. A call that
    /// repeats a card of this turn makes no new card; a fourth card is refused.
    async fn propose(
        &mut self,
        tool: &str,
        arguments: Map<String, Value>,
        change: Option<AudienceChange>,
    ) -> Result<String, Stop> {
        let Some(writes) = self.writes.as_ref() else {
            return Ok(WAITING_TEXT.to_owned());
        };
        if self
            .proposed
            .iter()
            .any(|(name, args)| name == tool && *args == arguments)
        {
            return Ok(WAITING_TEXT.to_owned());
        }
        if self.proposed.len() >= MAX_PENDING_PER_TURN {
            return Ok(TOO_MANY_CARDS_TEXT.to_owned());
        }
        // What the card names is read from the database as the DM, never taken from the call.
        let found = target_of(&self.state, self.session.user_id, tool, &arguments).await;
        let (label, target) = match &found {
            Some((kind, id, title)) => (clean_label(title), Some((*kind, *id))),
            None => (None, None),
        };
        // A relation has no title of its own: its card carries the two ends, "A – B".
        let change = change.map(|mut change| {
            if matches!(change.target.as_str(), "relation" | "relationNote") && change.label.is_none() {
                change.label = label.clone();
            }
            change
        });
        let restore = if tool == "restore_revision" {
            restore_facts(&self.state, self.session.user_id, &arguments).await
        } else {
            None
        };
        let description = match &change {
            Some(change) => card_text(&audience_card_text(change)),
            None => refusal_description(
                tool,
                label.as_deref(),
                &touched_words(arguments.keys().map(String::as_str)),
                &excerpts(&arguments),
                restore.as_ref(),
            ),
        };
        let label = change
            .as_ref()
            .and_then(|change| change.label.as_deref().and_then(clean_label))
            .or(label);
        let ttl = self.active.limits.confirm_ttl;
        let now = now_ms();
        let expires_at = now.saturating_add(i64::try_from(ttl.as_millis()).unwrap_or(i64::MAX));
        let content = serde_json::json!({"v": 1, "tool": tool, "arguments": arguments});
        let new_card = repo::NewCard {
            tool: tool.to_owned(),
            description: description.clone(),
            label: label.clone(),
            target,
            content_json: content.to_string(),
            expires_at,
        };
        // One small transaction, re-checking the session under the write lock: a signed-out or
        // demoted DM gets no card.
        let mut tx = begin_dm_write(&self.state, &self.session)
            .await
            .map_err(|_| Stop::Revoked)?;
        let stored = repo::insert_card(
            &mut tx,
            self.conversation,
            &self.steps[self.flushed..],
            &new_card,
            now,
        )
        .await
        .map_err(|err| {
            tracing::error!(?err, "storing a confirmation card failed");
            Stop::Internal
        })?;
        let Some(row) = stored else {
            // The conversation was deleted meanwhile.
            return Err(Stop::Cancelled);
        };
        tx.commit().await.map_err(|err| {
            tracing::error!(?err, "storing a confirmation card failed");
            Stop::Internal
        })?;
        self.flushed = self.steps.len();
        self.proposed.push((tool.to_owned(), arguments));
        let record = ConfirmRecord {
            state: ConfirmState::Pending,
            tool: tool.to_owned(),
            description,
            label,
            target,
            expires_at,
            outcome: None,
        };
        let view = project_confirm(writes, &record, |_, _| true);
        self.emitter
            .send(Some(ChatEvent::confirm(writes, row.id, view)))
            .await;
        Ok(WAITING_TEXT.to_owned())
    }

    /// Stores what the turn produced and returns the one terminal event to send, if any.
    async fn finish(&mut self, outcome: Result<(), Stop>) -> Option<ChatEvent> {
        // Whoever lost their access gets nothing more: no rows, no last event.
        if outcome == Err(Stop::Revoked) || self.still_allowed().await == Err(Stop::Revoked) {
            // A demotion races the forget of a conversation's Sourcebooks session: do it again here.
            #[cfg(feature = "rag")]
            if self.asked_sourcebooks {
                agent::forget_conversation(&self.state, self.session.user_id, self.conversation);
            }
            self.emitter.hang_up();
            return None;
        }
        let status = if outcome.is_ok() {
            MessageStatus::Complete
        } else {
            MessageStatus::Interrupted
        };
        let stored = self.store(status).await;
        match (outcome, stored) {
            (Ok(()), Ok(Some(row))) => match row.record(now_ms()) {
                Ok(record) => self.done_event(&record),
                Err(err) => Some(self.error_event(&err)),
            },
            // The conversation was deleted while the answer was written, or the model said nothing.
            (Ok(()), Ok(None)) => None,
            (Ok(()), Err(err)) => Some(self.error_event(&err)),
            (Err(Stop::Cancelled), stored) => {
                if self.state.shutdown.is_cancelled() {
                    Some(self.error_event(&ApiError::chat_unavailable()))
                } else if let Ok(Some(row)) = stored
                    && let Ok(record) = row.record(now_ms())
                {
                    // Stopped by the person: the partial answer, as stored.
                    self.done_event(&record)
                } else {
                    None
                }
            }
            (Err(Stop::Budget), _) => Some(self.error_event(&ApiError::chat_timeout())),
            (Err(Stop::QueueFull), _) => Some(self.error_event(&ApiError::busy())),
            (Err(Stop::Model), _) => Some(self.error_event(&ApiError::chat_model_failed())),
            (Err(Stop::Unavailable), _) => Some(self.error_event(&ApiError::chat_unavailable())),
            (Err(Stop::Internal | Stop::Revoked), _) => {
                Some(self.error_event(&ApiError::internal("chat turn")))
            }
        }
    }

    /// The answer to keep: the last round's words, or, when it has none, the words written before
    /// the last tool calls (a model that answered first and then called a tool).
    fn answer(&self) -> &str {
        if self.answer.trim().is_empty() && !self.aside.trim().is_empty() {
            &self.aside
        } else {
            &self.answer
        }
    }

    fn done_event(&self, record: &loreforge_domain::chat::MessageRecord) -> Option<ChatEvent> {
        project_message(&self.grant, self.writes.as_ref(), record, |_, _| false)
            .map(|message| ChatEvent::done(&self.grant, message))
    }

    fn error_event(&self, err: &ApiError) -> ChatEvent {
        ChatEvent::error(&self.grant, err.code(), err.message())
    }

    /// Writes the steps and the answer in one transaction. `None` when there is nothing to keep
    /// (no conversation any more, or no text).
    async fn store(&self, status: MessageStatus) -> Result<Option<repo::MessageRow>, ApiError> {
        let answer = self.answer();
        if self.steps[self.flushed..].is_empty() && answer.is_empty() {
            return Ok(None);
        }
        let mut tx = begin_account_write(&self.state, &self.session).await?;
        let stored = repo::insert_turn_rows(
            &mut tx,
            self.conversation,
            &self.steps[self.flushed..],
            answer,
            status,
            now_ms(),
        )
        .await?;
        tx.commit().await?;
        Ok(stored.and_then(|turn| turn.assistant))
    }
}

//! The assistant chat (ADR-149): conversations that belong to one person, and the answer to each
//! message streamed as server-sent events.
//!
//! A conversation is found with its owner (the signed-in account, never the player a DM views as)
//! and the view it was bound to in one query, so someone else's conversation, or one held under
//! another view, is the same 404 as a missing one. What the assistant may read is decided by the
//! tool layer for the effective viewer; nothing here reads wiki content.

use std::collections::HashSet;

use axum::extract::State;
use loreforge_domain::chat::ChatStatusView;
use loreforge_domain::chat::{
    ChatEventView, ChatStatusFacts, ConfirmOutcome, ConfirmState, ConversationDetailView,
    ConversationListView, ConversationRecord, ConversationView, MAX_MESSAGE_CHARS, MessageRecord,
    MessageRole, MessageView, StepTarget, answer_refs, authorize_chat, authorize_chat_writes, clean_label,
    project_conversation, project_conversation_detail, project_conversations, project_message,
    project_status,
};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use tokio::sync::mpsc;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::agent::{self, ToolError};
use crate::api_routes;
use crate::app::AppState;
use crate::chat::ActiveSource;
use crate::chat::tools::publish_actor;
use crate::chat::turn::{TurnInput, run_turn};
use crate::clock::now_ms;
use crate::http::{ApiError, ApiJson, ApiPath, ChatStream, CurrentViewer, NoContent, Reply};
use crate::repo::audience::ViewerKey;
use crate::repo::chat as repo;
use crate::repo::users;
use crate::services::accounts::{begin_account_write, begin_dm_write};

/// Events waiting for a slow client before the turn pauses.
const EVENT_BUFFER: usize = 32;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(get_chat_status))
        .routes(api_routes!(list_conversations, create_conversation))
        .routes(api_routes!(get_conversation, delete_conversation))
        .routes(api_routes!(send_message))
        .routes(api_routes!(stop_turn))
        .routes(api_routes!(confirm_chat_action))
        .routes(api_routes!(decline_chat_action))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendMessageRequest {
    /// What the person writes, 1 to 2000 characters after trimming.
    pub message: String,
}

/// The player a DM is viewing as, for binding a conversation to that view. `None` is the
/// account's own view.
fn bound_view(current: &CurrentViewer) -> Option<Uuid> {
    (current.viewer.user_id != current.session.user_id).then_some(current.viewer.user_id)
}

fn require_available(state: &AppState) -> Result<(), ApiError> {
    if state.chat.available() {
        Ok(())
    } else {
        Err(ApiError::chat_unavailable())
    }
}

/// Whether the assistant is set up.
#[utoipa::path(
    get, path = "/chat/status", tag = "chat", operation_id = "getChatStatus",
    security(("session" = [])),
    responses(
        (status = 200, description = "Whether the assistant is available, and the longest message.", body = ChatStatusView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
    ),
)]
pub async fn get_chat_status(
    State(state): State<AppState>,
    current: CurrentViewer,
) -> Result<Reply<ChatStatusView>, ApiError> {
    let grant = authorize_chat(&current.viewer);
    let active = state.chat.active();
    // Only a DM in their own view is told that Sourcebooks text is kept from the model: the
    // effective viewer is a player under view-as.
    let facts = ChatStatusFacts {
        available: active.available,
        cloud: active.answering_source() == ActiveSource::Cloud,
        rulebooks_withheld: active.available && active.rulebooks_withheld && current.viewer.is_dm(),
    };
    Ok(Reply::ok(project_status(&grant, facts)))
}

/// The signed-in person's conversations under the current view, newest first.
#[utoipa::path(
    get, path = "/chat/conversations", tag = "chat", operation_id = "listConversations",
    security(("session" = [])),
    responses(
        (status = 200, description = "Up to 100 conversations, newest first.", body = ConversationListView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
    ),
)]
pub async fn list_conversations(
    State(state): State<AppState>,
    current: CurrentViewer,
) -> Result<Reply<ConversationListView>, ApiError> {
    let grant = authorize_chat(&current.viewer);
    let rows =
        repo::list_conversations(&state.db.reader, current.session.user_id, bound_view(&current)).await?;
    let records: Vec<ConversationRecord> = rows.iter().map(repo::ConversationRow::record).collect();
    Ok(Reply::ok(project_conversations(&grant, &records)))
}

/// Starts an empty conversation, bound to the current view.
#[utoipa::path(
    post, path = "/chat/conversations", tag = "chat", operation_id = "createConversation",
    security(("session" = [])),
    responses(
        (status = 201, description = "The new conversation; its title stays empty until the first message.", body = ConversationView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 429, description = "Too many chat requests.", body = ErrorEnvelope),
        (status = 503, description = "No assistant is set up.", body = ErrorEnvelope),
    ),
)]
pub async fn create_conversation(
    State(state): State<AppState>,
    current: CurrentViewer,
) -> Result<Reply<ConversationView>, ApiError> {
    require_available(&state)?;
    state.limits.check_chat(current.session.user_id)?;
    let grant = authorize_chat(&current.viewer);
    let bound = bound_view(&current);
    let mut tx = begin_account_write(&state, &current.session).await?;
    require_bound_player(&mut tx, bound).await?;
    let dropped = repo::make_room_for_conversation(&mut tx, current.session.user_id, bound).await?;
    let row =
        repo::insert_conversation(&mut tx, Uuid::now_v7(), current.session.user_id, bound, now_ms()).await?;
    tx.commit().await?;
    // A conversation that made room is deleted like any other: its running answer stops.
    for gone in &dropped {
        state.chat.in_flight().cancel(current.session.user_id, *gone);
    }
    // Their Sourcebooks sessions go too (best effort, ADR-154): only the DM's own view has any.
    #[cfg(feature = "rag")]
    if bound.is_none() && current.session.role == loreforge_domain::accounts::Role::Dm {
        agent::forget_conversations(&state, current.session.user_id, &dropped);
    }
    Ok(Reply::created(project_conversation(&grant, &row.record())))
}

/// One conversation with its messages. Steps link to a page or map only when the viewer can see it
/// now.
#[utoipa::path(
    get, path = "/chat/conversations/{id}", tag = "chat", operation_id = "getConversation",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Conversation id")),
    responses(
        (status = 200, description = "The conversation, its messages and whether an answer is being written.", body = ConversationDetailView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 404, description = "No such conversation of the signed-in person under this view.", body = ErrorEnvelope),
    ),
)]
pub async fn get_conversation(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<ConversationDetailView>, ApiError> {
    let grant = authorize_chat(&current.viewer);
    let owner = current.session.user_id;
    let row = repo::find_conversation(&state.db.reader, owner, bound_view(&current), id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let rows = repo::list_messages(&state.db.reader, id).await?;
    let now = now_ms();
    let messages = rows
        .into_iter()
        .map(|row| row.record(now))
        .collect::<Result<Vec<MessageRecord>, _>>()?;
    // Cards exist only in the DM's own view (ADR-150).
    let writes = authorize_chat_writes(&current.viewer, bound_view(&current).is_none());

    // One batched check each for the pages and maps the steps, cards and answers point to, as this
    // viewer, now.
    let mut pages = Vec::new();
    let mut maps = Vec::new();
    let targets = messages
        .iter()
        .filter_map(|m| {
            m.step
                .as_ref()
                .and_then(|step| step.target)
                .or_else(|| m.confirm.as_ref()?.target)
        })
        .chain(
            messages
                .iter()
                .filter(|m| m.role == MessageRole::Assistant)
                .flat_map(|m| answer_refs(&m.text)),
        );
    for (kind, target) in targets {
        match kind {
            StepTarget::Page => pages.push(target),
            StepTarget::Map => maps.push(target),
        }
    }
    let viewer = ViewerKey::of(&current.viewer);
    let visible_pages: HashSet<Uuid> = repo::visible_page_ids(&state.db.reader, &viewer, &pages).await?;
    let visible_maps: HashSet<Uuid> = repo::visible_map_ids(&state.db.reader, &viewer, &maps).await?;
    let answering = state.chat.in_flight().is_running(owner, id);
    Ok(Reply::ok(project_conversation_detail(
        &grant,
        writes.as_ref(),
        &row.record(),
        &messages,
        answering,
        |kind, target| match kind {
            StepTarget::Page => visible_pages.contains(&target),
            StepTarget::Map => visible_maps.contains(&target),
        },
    )))
}

/// Deletes a conversation and its messages; an answer being written for it is cancelled.
#[utoipa::path(
    delete, path = "/chat/conversations/{id}", tag = "chat", operation_id = "deleteConversation",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Conversation id")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 404, description = "No such conversation of the signed-in person under this view.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_conversation(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    let owner = current.session.user_id;
    let mut tx = begin_account_write(&state, &current.session).await?;
    if !repo::delete_conversation(&mut tx, owner, bound_view(&current), id).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    state.chat.in_flight().cancel(owner, id);
    #[cfg(feature = "rag")]
    if bound_view(&current).is_none() && current.session.role == loreforge_domain::accounts::Role::Dm {
        agent::forget_conversation(&state, owner, id);
    }
    Ok(NoContent::new())
}

/// Sends a message and streams the answer as server-sent events: `waiting`, `step`, `delta`, then
/// `done` or `error`. Closing the connection does not stop the answer; Stop does.
#[utoipa::path(
    post, path = "/chat/conversations/{id}/messages", tag = "chat", operation_id = "sendMessage",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Conversation id")),
    request_body = SendMessageRequest,
    responses(
        (status = 200, description = "The answer as a stream of events; each frame's data is a ChatEventView.",
            content_type = "text/event-stream", body = ChatEventView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 404, description = "No such conversation of the signed-in person under this view.", body = ErrorEnvelope),
        (status = 409, description = "An answer is already being written for this person.", body = ErrorEnvelope),
        (status = 422, description = "The message is empty or longer than 2000 characters.", body = ErrorEnvelope),
        (status = 429, description = "Too many chat requests.", body = ErrorEnvelope),
        (status = 503, description = "No assistant is set up.", body = ErrorEnvelope),
    ),
)]
pub async fn send_message(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<SendMessageRequest>,
) -> Result<ChatStream, ApiError> {
    require_available(&state)?;
    let text = request.message.trim();
    if text.is_empty() {
        return Err(ApiError::invalid_field(
            "invalid_body",
            "The request body is missing fields or has fields of the wrong type.",
            "message",
        ));
    }
    if text.chars().count() > MAX_MESSAGE_CHARS {
        return Err(ApiError::chat_message_too_long());
    }
    let owner = current.session.user_id;
    state.limits.check_chat(owner)?;
    let bound = bound_view(&current);
    repo::find_conversation(&state.db.reader, owner, bound, id)
        .await?
        .ok_or_else(ApiError::not_found)?;

    // One answer at a time per person; the claim is kept by the task, not by the response.
    let cancel = state.shutdown.child_token();
    let slot = state
        .chat
        .in_flight()
        .try_begin(owner, id, bound, cancel.clone())
        .ok_or_else(ApiError::chat_turn_in_progress)?;
    // A cloud turn counts against the account's allowance for the day (ADR-155); the claim above
    // is released when the request ends here.
    state.chat.admit(owner, state.clock.now_ms())?;

    let mut tx = begin_account_write(&state, &current.session).await?;
    require_bound_player(&mut tx, bound).await?;
    // The conversation again, under the write lock: a delete that raced this request wins.
    repo::find_conversation(&mut *tx, owner, bound, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    // A new message ends the cards still waiting: the DM moved on (ADR-150).
    repo::expire_pending(&mut tx, id).await?;
    repo::insert_user_message(&mut tx, id, text, now_ms()).await?;
    tx.commit().await?;

    let grant = authorize_chat(&current.viewer);
    let (events, receiver) = mpsc::channel(EVENT_BUFFER);
    let stream = ChatStream::new(&grant, receiver);
    let chat = state.chat.clone();
    chat.spawn_turn(run_turn(TurnInput {
        state,
        session: current.session,
        owner,
        viewer: current.viewer,
        conversation: id,
        grant,
        events,
        cancel,
        slot,
    }));
    Ok(stream)
}

/// Stops the answer being written for a conversation. What was written so far is kept, marked
/// interrupted. Nothing running is not an error.
#[utoipa::path(
    post, path = "/chat/conversations/{id}/stop", tag = "chat", operation_id = "stopTurn",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Conversation id")),
    responses(
        (status = 204, description = "Stopped, or nothing was running."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 404, description = "No such conversation of the signed-in person under this view.", body = ErrorEnvelope),
    ),
)]
pub async fn stop_turn(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    let owner = current.session.user_id;
    repo::find_conversation(&state.db.reader, owner, bound_view(&current), id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    state.chat.in_flight().cancel(owner, id);
    Ok(NoContent::new())
}

/// Under view-as, re-checks under the write lock that the player is still an active player.
async fn require_bound_player(
    conn: &mut sqlx::SqliteConnection,
    bound: Option<Uuid>,
) -> Result<(), ApiError> {
    if let Some(player) = bound
        && !users::is_active_player(&mut *conn, player).await?
    {
        return Err(ApiError::bad_request(
            "view_as_invalid",
            "Choose an active player to view the wiki as.",
        ));
    }
    Ok(())
}

// ---- confirmation cards (ADR-150) ---------------------------------------------------------------

/// The card as the reply to a click, after it changed.
async fn card_reply(
    state: &AppState,
    current: &CurrentViewer,
    conversation: Uuid,
    action: Uuid,
) -> Result<Reply<MessageView>, ApiError> {
    let writes = authorize_chat_writes(&current.viewer, bound_view(current).is_none())
        .ok_or_else(ApiError::not_found)?;
    let grant = authorize_chat(&current.viewer);
    let row = repo::find_message(&state.db.reader, conversation, action)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let record = row.record(now_ms())?;
    let viewer = ViewerKey::of(&current.viewer);
    let pages: Vec<Uuid> = record
        .confirm
        .iter()
        .filter_map(|c| {
            c.target
                .filter(|(kind, _)| *kind == StepTarget::Page)
                .map(|(_, id)| id)
        })
        .collect();
    let maps: Vec<Uuid> = record
        .confirm
        .iter()
        .filter_map(|c| {
            c.target
                .filter(|(kind, _)| *kind == StepTarget::Map)
                .map(|(_, id)| id)
        })
        .collect();
    let visible_pages: HashSet<Uuid> = repo::visible_page_ids(&state.db.reader, &viewer, &pages).await?;
    let visible_maps: HashSet<Uuid> = repo::visible_map_ids(&state.db.reader, &viewer, &maps).await?;
    let message = project_message(&grant, Some(&writes), &record, |kind, target| match kind {
        StepTarget::Page => visible_pages.contains(&target),
        StepTarget::Map => visible_maps.contains(&target),
    })
    .ok_or_else(ApiError::not_found)?;
    Ok(Reply::ok(message))
}

/// Claims the card for one click: the checks every click shares, under the write lock.
async fn claim(
    state: &AppState,
    current: &CurrentViewer,
    conversation: Uuid,
    action: Uuid,
    claim_as: repo::ClaimAs,
) -> Result<repo::PendingCall, ApiError> {
    state.limits.check_chat(current.session.user_id)?;
    // A signed-in account that is not a DM, or no longer one, is refused under the write lock.
    let mut tx = begin_dm_write(state, &current.session).await?;
    // The card lives in the DM's own view only; the view-as middleware already refused the header.
    if bound_view(current).is_some() || authorize_chat_writes(&current.viewer, true).is_none() {
        return Err(ApiError::not_found());
    }
    let claimed = repo::claim_pending(
        &mut tx,
        current.session.user_id,
        conversation,
        action,
        now_ms(),
        claim_as,
    )
    .await?;
    // The refusals that changed a row (a card found past its time) keep that change.
    tx.commit().await?;
    match claimed {
        repo::Claim::Claimed(call) => Ok(call),
        repo::Claim::NotFound => Err(ApiError::not_found()),
        repo::Claim::NotPending => Err(ApiError::chat_action_not_pending()),
        repo::Claim::Expired => Err(ApiError::chat_action_expired()),
    }
}

/// How a call that failed at confirm time is told to the DM: a fixed set of outcomes.
fn outcome_of(err: &ToolError) -> ConfirmOutcome {
    match err {
        ToolError::VersionConflict { .. } => ConfirmOutcome::Conflict,
        ToolError::UnknownTool => ConfirmOutcome::NotAllowed,
        ToolError::InvalidArgs(_) | ToolError::NotFound => ConfirmOutcome::Invalid,
        // Sourcebooks tools never write, so they cannot occur on a confirm.
        #[cfg(feature = "rag")]
        ToolError::Busy | ToolError::Unavailable => ConfirmOutcome::Internal,
        // A publish refusal cannot happen with a publish actor; it counts as a server fault.
        ToolError::NeedsPublishScope { .. } | ToolError::PublishRefusal { .. } | ToolError::Internal => {
            ConfirmOutcome::Internal
        }
    }
}

/// Confirms a change the assistant proposed: runs the stored call once, with publish rights, as
/// the signed-in DM. Only the DM's own view can do this; the click is the only way the assistant's
/// changes reach what players see.
#[utoipa::path(
    post, path = "/chat/conversations/{id}/actions/{actionId}/confirm", tag = "chat",
    operation_id = "confirmChatAction",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "Conversation id"),
        ("actionId" = Uuid, Path, description = "The card's message id"),
    ),
    responses(
        (status = 200, description = "The card after the click: confirmed, or failed with the reason.", body = MessageView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Not a DM, or viewing as a player.", body = ErrorEnvelope),
        (status = 404, description = "No such card of the signed-in DM's own-view conversation.", body = ErrorEnvelope),
        (status = 409, description = "The card was answered already, or ran out of time.", body = ErrorEnvelope),
        (status = 429, description = "Too many chat requests.", body = ErrorEnvelope),
    ),
)]
pub async fn confirm_chat_action(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath((conversation, action)): ApiPath<(Uuid, Uuid)>,
) -> Result<Reply<MessageView>, ApiError> {
    let call = claim(&state, &current, conversation, action, repo::ClaimAs::Running).await?;
    // From here on the card is `running`: whatever happens, the outcome is stored. The run and
    // the outcome are detached from the request, so a client that goes away cannot cancel them,
    // and the outcome needs no live session (it was checked at the claim and in the tool's own
    // write transaction).
    let worker = {
        let (state, current) = (state.clone(), current.clone());
        // Tracked, so a graceful shutdown waits for the change and its outcome.
        state.chat.clone().spawn_tracked(async move {
            state.chat.confirmation_gate().await;
            let (outcome, step) = run_confirmed(&state, &current, &call).await;
            settle(&state, conversation, call.id, outcome, step).await
        })
    };
    worker
        .await
        .map_err(|_| ApiError::internal("confirming a chat action"))??;
    card_reply(&state, &current, conversation, action).await
}

/// How long the outcome write waits before its one retry.
const OUTCOME_RETRY_AFTER: std::time::Duration = std::time::Duration::from_millis(300);

/// Stores what a confirmed call came to. The card's state is what matters, so it is written first
/// and alone, and once more if that failed; the step line that links the changed page follows in
/// a transaction of its own and is best effort. A card that is gone (its conversation was deleted
/// while the change ran) answers 404, not a server error.
async fn settle(
    state: &AppState,
    conversation: Uuid,
    action: Uuid,
    outcome: Result<(), ConfirmOutcome>,
    step: Option<repo::NewStep>,
) -> Result<(), ApiError> {
    let (card_state, why) = match outcome {
        Ok(()) => (ConfirmState::Confirmed, None),
        Err(why) => (ConfirmState::Failed, Some(why)),
    };
    let mut attempt = 0;
    let stored = loop {
        attempt += 1;
        let result = async {
            let mut tx = state.db.write().await?;
            let found = repo::finish_action(&mut tx, action, card_state, why).await?;
            tx.commit().await?;
            Ok::<bool, ApiError>(found)
        }
        .await;
        match result {
            Ok(found) => break found,
            Err(err) if attempt == 1 => {
                tracing::warn!(error = ?err, "storing a chat change's outcome failed, trying once more");
                tokio::time::sleep(OUTCOME_RETRY_AFTER).await;
            }
            Err(err) => {
                tracing::error!(error = ?err, "storing a chat change's outcome failed");
                return Err(err);
            }
        }
    };
    if !stored {
        return Err(ApiError::not_found());
    }
    if let Some(step) = step {
        for attempt in 1..=2 {
            let result = async {
                let mut tx = state.db.write().await?;
                repo::insert_step(&mut tx, conversation, &step, now_ms()).await?;
                tx.commit().await?;
                Ok::<(), ApiError>(())
            }
            .await;
            match result {
                Ok(()) => break,
                Err(err) if attempt == 1 => {
                    tracing::warn!(error = ?err, "storing a chat change's step failed, trying once more");
                    tokio::time::sleep(OUTCOME_RETRY_AFTER).await;
                }
                Err(err) => tracing::warn!(error = ?err, "a chat change's step line was not stored"),
            }
        }
    }
    Ok(())
}

/// Runs the stored call with a publish actor in the DM's session. The tool's own write
/// transaction re-checks the session and the DM's role under the lock.
async fn run_confirmed(
    state: &AppState,
    current: &CurrentViewer,
    call: &repo::PendingCall,
) -> (Result<(), ConfirmOutcome>, Option<repo::NewStep>) {
    let stored: serde_json::Value = match serde_json::from_str(&call.content_json) {
        Ok(value) => value,
        Err(_) => return (Err(ConfirmOutcome::Internal), None),
    };
    let tool = stored
        .get("tool")
        .and_then(|tool| tool.as_str())
        .unwrap_or_default();
    let Some(serde_json::Value::Object(mut arguments)) = stored.get("arguments").cloned() else {
        return (Err(ConfirmOutcome::Internal), None);
    };
    if tool != call.tool {
        return (Err(ConfirmOutcome::Internal), None);
    }
    if tool == "restore_revision" {
        // The one place the stored call is altered: the DM's click is the confirmation.
        arguments.insert("confirmWidening".to_owned(), serde_json::Value::Bool(true));
    }
    let actor = publish_actor(current.session.user_id, current.session.token_hash);
    match agent::call_tool(state, &actor, tool, Some(arguments)).await {
        Ok(output) => {
            let (label, target) = match output.subject() {
                Some(subject) => (
                    clean_label(subject.label()),
                    Some((
                        match subject.kind() {
                            agent::SubjectKind::Page => StepTarget::Page,
                            agent::SubjectKind::Map => StepTarget::Map,
                        },
                        subject.id(),
                    )),
                ),
                None => (call.label.clone(), None),
            };
            let step = repo::NewStep {
                tool: tool.to_owned(),
                label,
                target,
                card: None,
            };
            (Ok(()), Some(step))
        }
        Err(err) => (Err(outcome_of(&err)), None),
    }
}

/// Declines a change the assistant proposed: nothing is changed.
#[utoipa::path(
    post, path = "/chat/conversations/{id}/actions/{actionId}/decline", tag = "chat",
    operation_id = "declineChatAction",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "Conversation id"),
        ("actionId" = Uuid, Path, description = "The card's message id"),
    ),
    responses(
        (status = 200, description = "The card, declined.", body = MessageView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Not a DM, or viewing as a player.", body = ErrorEnvelope),
        (status = 404, description = "No such card of the signed-in DM's own-view conversation.", body = ErrorEnvelope),
        (status = 409, description = "The card was answered already, or ran out of time.", body = ErrorEnvelope),
        (status = 429, description = "Too many chat requests.", body = ErrorEnvelope),
    ),
)]
pub async fn decline_chat_action(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath((conversation, action)): ApiPath<(Uuid, Uuid)>,
) -> Result<Reply<MessageView>, ApiError> {
    claim(&state, &current, conversation, action, repo::ClaimAs::Declined).await?;
    card_reply(&state, &current, conversation, action).await
}

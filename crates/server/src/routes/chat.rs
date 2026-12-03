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
    ChatEventView, ConversationDetailView, ConversationListView, ConversationRecord, ConversationView,
    MAX_MESSAGE_CHARS, MessageRecord, StepTarget, authorize_chat, project_conversation,
    project_conversation_detail, project_conversations, project_status,
};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use tokio::sync::mpsc;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::chat::turn::{TurnInput, run_turn};
use crate::clock::now_ms;
use crate::http::{ApiError, ApiJson, ApiPath, ChatStream, CurrentViewer, NoContent, Reply};
use crate::repo::audience::ViewerKey;
use crate::repo::chat as repo;
use crate::repo::users;
use crate::services::accounts::begin_account_write;

/// Events waiting for a slow client before the turn pauses.
const EVENT_BUFFER: usize = 32;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(get_chat_status))
        .routes(api_routes!(list_conversations, create_conversation))
        .routes(api_routes!(get_conversation, delete_conversation))
        .routes(api_routes!(send_message))
        .routes(api_routes!(stop_turn))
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
    Ok(Reply::ok(project_status(&grant, state.chat.available())))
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
    for gone in dropped {
        state.chat.in_flight().cancel(current.session.user_id, gone);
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
    let messages = rows
        .into_iter()
        .map(repo::MessageRow::record)
        .collect::<Result<Vec<MessageRecord>, _>>()?;

    // One batched check each for the pages and maps the steps point to, as this viewer, now.
    let mut pages = Vec::new();
    let mut maps = Vec::new();
    for (kind, target) in messages.iter().filter_map(|m| m.step.as_ref()?.target) {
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

    let mut tx = begin_account_write(&state, &current.session).await?;
    require_bound_player(&mut tx, bound).await?;
    // The conversation again, under the write lock: a delete that raced this request wins.
    repo::find_conversation(&mut *tx, owner, bound, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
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

//! The assistant chat's conversations and messages (ADR-149). Every lookup carries the owner and
//! the view the conversation is bound to, so another account's conversation, or one held under a
//! different view, is absent exactly like a missing one.

use std::collections::HashSet;

use loreforge_domain::chat::{
    ConfirmOutcome, ConfirmRecord, ConfirmState, ConversationRecord, MessageRecord, MessageRole,
    MessageStatus, StepRecord, StepTarget, title_from,
};
use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use super::audience::ViewerKey;
use super::pages::id_list;
use crate::http::ApiError;

/// Messages read back for one conversation (the newest ones).
pub const MAX_MESSAGES: i64 = 500;
/// Rows a turn may add (its steps and its answer) that are left room for under [`MAX_MESSAGES`].
const MESSAGE_ROOM_PER_TURN: i64 = 50;
/// Conversations in a list.
pub const MAX_CONVERSATIONS: i64 = 100;

/// A conversation row. `bound_viewer` is the player a DM chatted as, or `None` for the owner's own
/// view.
#[derive(Debug)]
pub struct ConversationRow {
    pub id: Uuid,
    pub bound_viewer: Option<Uuid>,
    pub title: String,
    pub updated_at: i64,
}

impl ConversationRow {
    pub fn record(&self) -> ConversationRecord {
        ConversationRecord {
            id: self.id,
            title: self.title.clone(),
            updated_at: self.updated_at,
        }
    }
}

#[derive(Debug)]
pub struct MessageRow {
    pub id: Uuid,
    pub seq: i64,
    pub role: String,
    pub text: String,
    pub status: String,
    pub tool: Option<String>,
    pub label: Option<String>,
    pub target_kind: Option<String>,
    pub target_id: Option<Uuid>,
    pub created_at: i64,
    pub state: Option<String>,
    pub expires_at: Option<i64>,
    pub outcome: Option<String>,
    /// A step's stored Sourcebooks card (ADR-154). Read for `step` rows only: an action row's
    /// `content_json` is the exact validated call, which no view ever shows.
    pub content_json: Option<String>,
}

impl MessageRow {
    /// The row as a record. A card still pending past its expiry reads as expired (no write
    /// needed); `now` is the clock the caller reads it by.
    pub fn record(self, now: i64) -> Result<MessageRecord, ApiError> {
        let role = match self.role.as_str() {
            "user" => MessageRole::User,
            "assistant" => MessageRole::Assistant,
            "step" => MessageRole::Step,
            "action" => MessageRole::Action,
            _ => return Err(ApiError::internal("chat message with an unknown role")),
        };
        let status = match self.status.as_str() {
            "complete" => MessageStatus::Complete,
            "interrupted" => MessageStatus::Interrupted,
            _ => return Err(ApiError::internal("chat message with an unknown status")),
        };
        let target = match (self.target_kind.as_deref(), self.target_id) {
            (Some("page"), Some(id)) => Some((StepTarget::Page, id)),
            (Some("map"), Some(id)) => Some((StepTarget::Map, id)),
            (None, None) => None,
            _ => return Err(ApiError::internal("chat step with an unknown target")),
        };
        let step = match (role, self.tool.clone()) {
            (MessageRole::Step, Some(tool)) => Some(StepRecord {
                #[cfg(feature = "rag")]
                card: self
                    .content_json
                    .as_deref()
                    .and_then(|json| parse_card(&tool, json)),
                tool,
                label: self.label.clone(),
                target,
            }),
            (MessageRole::Step, None) => return Err(ApiError::internal("chat step without a tool")),
            _ => None,
        };
        let confirm = match (role, self.tool.as_deref(), self.state.as_deref(), self.expires_at) {
            (MessageRole::Action, Some(_), Some(state), Some(expires_at)) => {
                // A claimed card (running) is already answered: it shows as confirmed until the
                // outcome lands (a crash in between is swept to failed at start).
                let mut state = if state == "running" {
                    ConfirmState::Confirmed
                } else {
                    ConfirmState::parse(state)
                        .ok_or_else(|| ApiError::internal("chat action with an unknown state"))?
                };
                if state == ConfirmState::Pending && expires_at <= now {
                    state = ConfirmState::Expired;
                }
                let expired_by_time = state == ConfirmState::Expired && self.outcome.is_none();
                let outcome = match self.outcome.as_deref() {
                    None if expired_by_time => Some(ConfirmOutcome::Timeout),
                    Some(text) => Some(
                        ConfirmOutcome::parse(text)
                            .ok_or_else(|| ApiError::internal("chat action with an unknown outcome"))?,
                    ),
                    None => None,
                };
                Some(ConfirmRecord {
                    state,
                    tool: self.tool.clone().unwrap_or_default(),
                    description: self.text.clone(),
                    label: self.label.clone(),
                    target,
                    expires_at,
                    outcome,
                })
            }
            (MessageRole::Action, ..) => return Err(ApiError::internal("chat action without its parts")),
            _ => None,
        };
        let step = if confirm.is_some() { None } else { step };
        Ok(MessageRecord {
            id: self.id,
            role,
            text: self.text,
            status,
            created_at: self.created_at,
            step,
            confirm,
        })
    }
}

/// A step to store with a finished or interrupted turn.
#[derive(Debug, Clone)]
pub struct NewStep {
    pub tool: String,
    pub label: Option<String>,
    pub target: Option<(StepTarget, Uuid)>,
    /// A Sourcebooks card, already serialized by [`card_json`] (ADR-154).
    pub card: Option<String>,
}

/// The most a stored card may take: it is read on every poll of a running conversation.
#[cfg(feature = "rag")]
const MAX_CARD_BYTES: usize = 65_536;

/// A card as stored: the object with `"v":1` added. `None` when it is not an object or is too large
/// (the step then stays a plain line).
#[cfg(feature = "rag")]
pub fn card_json(payload: &serde_json::Value) -> Option<String> {
    let object = payload.as_object()?;
    let mut card = object.clone();
    card.insert("v".to_owned(), serde_json::Value::from(1));
    let text = serde_json::Value::Object(card).to_string();
    (text.len() <= MAX_CARD_BYTES).then_some(text)
}

/// A stored card: only for a Sourcebooks tool, only an object with `"v":1`; the rest reads as no card.
#[cfg(feature = "rag")]
fn parse_card(tool: &str, text: &str) -> Option<serde_json::Value> {
    if !crate::agent::is_module_tool(tool) {
        return None;
    }
    let mut card = serde_json::from_str::<serde_json::Value>(text).ok()?;
    let object = card.as_object_mut()?;
    if object.get("v") != Some(&serde_json::Value::from(1)) {
        return None;
    }
    object.remove("v");
    Some(card)
}

/// What a turn stored.
#[derive(Debug)]
pub struct StoredTurn {
    /// The assistant's message; absent when the model produced no text.
    pub assistant: Option<MessageRow>,
}

fn target_parts(target: Option<(StepTarget, Uuid)>) -> (Option<&'static str>, Option<Uuid>) {
    match target {
        Some((StepTarget::Page, id)) => (Some("page"), Some(id)),
        Some((StepTarget::Map, id)) => (Some("map"), Some(id)),
        None => (None, None),
    }
}

/// The owner's conversations under one view, newest first.
pub async fn list_conversations(
    exec: impl SqliteExecutor<'_>,
    owner: Uuid,
    bound: Option<Uuid>,
) -> Result<Vec<ConversationRow>, sqlx::Error> {
    sqlx::query_as!(
        ConversationRow,
        r#"SELECT id AS "id: Uuid", bound_viewer AS "bound_viewer?: Uuid", title, updated_at
           FROM conversations WHERE user_id = ? AND bound_viewer IS ?
           ORDER BY updated_at DESC, id DESC LIMIT ?"#,
        owner,
        bound,
        MAX_CONVERSATIONS
    )
    .fetch_all(exec)
    .await
}

/// One conversation, only if it is this owner's and was held under this view.
pub async fn find_conversation(
    exec: impl SqliteExecutor<'_>,
    owner: Uuid,
    bound: Option<Uuid>,
    id: Uuid,
) -> Result<Option<ConversationRow>, sqlx::Error> {
    sqlx::query_as!(
        ConversationRow,
        r#"SELECT id AS "id: Uuid", bound_viewer AS "bound_viewer?: Uuid", title, updated_at
           FROM conversations WHERE id = ? AND user_id = ? AND bound_viewer IS ?"#,
        id,
        owner,
        bound
    )
    .fetch_optional(exec)
    .await
}

/// A conversation's messages, oldest first (the newest [`MAX_MESSAGES`]).
pub async fn list_messages(
    exec: impl SqliteExecutor<'_>,
    conversation: Uuid,
) -> Result<Vec<MessageRow>, sqlx::Error> {
    let mut rows = sqlx::query_as!(
        MessageRow,
        r#"SELECT id AS "id: Uuid", seq, role, text, status, tool, label, target_kind,
                  target_id AS "target_id?: Uuid", created_at, state, expires_at, outcome,
                  CASE WHEN role = 'step' THEN content_json END AS "content_json?"
           FROM messages WHERE conversation_id = ? ORDER BY seq DESC LIMIT ?"#,
        conversation,
        MAX_MESSAGES
    )
    .fetch_all(exec)
    .await?;
    rows.reverse();
    Ok(rows)
}

/// Makes room for one more conversation under this view: the owner's oldest ones beyond what
/// [`list_conversations`] shows go, with their messages, so nothing stays that the list cannot
/// reach and nobody can delete. The ids that went, so a running answer in one can be cancelled.
pub async fn make_room_for_conversation(
    conn: &mut SqliteConnection,
    owner: Uuid,
    bound: Option<Uuid>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let keep = MAX_CONVERSATIONS - 1;
    let gone = sqlx::query!(
        r#"DELETE FROM conversations WHERE user_id = ? AND bound_viewer IS ? AND id NOT IN (
               SELECT id FROM conversations WHERE user_id = ? AND bound_viewer IS ?
               ORDER BY updated_at DESC, id DESC LIMIT ?)
           RETURNING id AS "id: Uuid""#,
        owner,
        bound,
        owner,
        bound,
        keep
    )
    .fetch_all(conn)
    .await?;
    Ok(gone.into_iter().map(|row| row.id).collect())
}

pub async fn insert_conversation(
    conn: &mut SqliteConnection,
    id: Uuid,
    owner: Uuid,
    bound: Option<Uuid>,
    now: i64,
) -> Result<ConversationRow, sqlx::Error> {
    sqlx::query!(
        r#"INSERT INTO conversations (id, user_id, bound_viewer, title, created_at, updated_at)
           VALUES (?, ?, ?, '', ?, ?)"#,
        id,
        owner,
        bound,
        now,
        now
    )
    .execute(conn)
    .await?;
    Ok(ConversationRow {
        id,
        bound_viewer: bound,
        title: String::new(),
        updated_at: now,
    })
}

async fn next_seq(conn: &mut SqliteConnection, conversation: Uuid) -> Result<i64, sqlx::Error> {
    let last = sqlx::query_scalar!(
        r#"SELECT max(seq) AS "last?: i64" FROM messages WHERE conversation_id = ?"#,
        conversation
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(last.unwrap_or(0) + 1)
}

async fn touch(conn: &mut SqliteConnection, conversation: Uuid, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE conversations SET updated_at = ? WHERE id = ?",
        now,
        conversation
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Stores the person's message, names the conversation after its first message and bumps its
/// time. The conversation must exist (the caller found it in this transaction).
pub async fn insert_user_message(
    conn: &mut SqliteConnection,
    conversation: Uuid,
    text: &str,
    now: i64,
) -> Result<MessageRow, sqlx::Error> {
    let id = Uuid::now_v7();
    let seq = next_seq(conn, conversation).await?;
    sqlx::query!(
        r#"INSERT INTO messages (id, conversation_id, seq, role, text, created_at)
           VALUES (?, ?, ?, 'user', ?, ?)"#,
        id,
        conversation,
        seq,
        text,
        now
    )
    .execute(&mut *conn)
    .await?;
    let title = title_from(text);
    sqlx::query!(
        "UPDATE conversations SET title = ? WHERE id = ? AND title = ''",
        title,
        conversation
    )
    .execute(&mut *conn)
    .await?;
    touch(conn, conversation, now).await?;
    // Only the newest rows are ever read back (and fit the model), so the oldest go: a conversation
    // stays within what its reader shows, leaving room for the rows of this turn.
    let oldest_kept = seq - (MAX_MESSAGES - MESSAGE_ROOM_PER_TURN);
    sqlx::query!(
        "DELETE FROM messages WHERE conversation_id = ? AND seq <= ?",
        conversation,
        oldest_kept
    )
    .execute(&mut *conn)
    .await?;
    Ok(MessageRow {
        id,
        seq,
        role: "user".to_owned(),
        text: text.to_owned(),
        status: "complete".to_owned(),
        tool: None,
        label: None,
        target_kind: None,
        target_id: None,
        created_at: now,
        state: None,
        expires_at: None,
        outcome: None,
        content_json: None,
    })
}

/// Stores a turn's steps and, when the model said anything, its answer, in one go. `None` when the
/// conversation was deleted while the turn ran: nothing is stored then.
pub async fn insert_turn_rows(
    conn: &mut SqliteConnection,
    conversation: Uuid,
    steps: &[NewStep],
    assistant_text: &str,
    status: MessageStatus,
    now: i64,
) -> Result<Option<StoredTurn>, sqlx::Error> {
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM conversations WHERE id = ?) AS "yes!: bool""#,
        conversation
    )
    .fetch_one(&mut *conn)
    .await?;
    if !exists {
        return Ok(None);
    }
    let mut seq = next_seq(conn, conversation).await?;
    for step in steps {
        let id = Uuid::now_v7();
        let (kind, target) = target_parts(step.target);
        sqlx::query!(
            r#"INSERT INTO messages (id, conversation_id, seq, role, tool, label, target_kind, target_id, content_json, created_at)
               VALUES (?, ?, ?, 'step', ?, ?, ?, ?, ?, ?)"#,
            id,
            conversation,
            seq,
            step.tool,
            step.label,
            kind,
            target,
            step.card,
            now
        )
        .execute(&mut *conn)
        .await?;
        seq += 1;
    }
    let assistant = if assistant_text.is_empty() {
        None
    } else {
        let id = Uuid::now_v7();
        let status_text = match status {
            MessageStatus::Complete => "complete",
            MessageStatus::Interrupted => "interrupted",
        };
        sqlx::query!(
            r#"INSERT INTO messages (id, conversation_id, seq, role, text, status, created_at)
               VALUES (?, ?, ?, 'assistant', ?, ?, ?)"#,
            id,
            conversation,
            seq,
            assistant_text,
            status_text,
            now
        )
        .execute(&mut *conn)
        .await?;
        Some(MessageRow {
            id,
            seq,
            role: "assistant".to_owned(),
            text: assistant_text.to_owned(),
            status: status_text.to_owned(),
            tool: None,
            label: None,
            target_kind: None,
            target_id: None,
            created_at: now,
            state: None,
            expires_at: None,
            outcome: None,
            content_json: None,
        })
    };
    touch(conn, conversation, now).await?;
    Ok(Some(StoredTurn { assistant }))
}

/// A card to store: a call the DM is asked to confirm (ADR-150).
#[derive(Debug, Clone)]
pub struct NewCard {
    pub tool: String,
    /// The card text: fixed templates and database labels only.
    pub description: String,
    pub label: Option<String>,
    pub target: Option<(StepTarget, Uuid)>,
    /// `{"v":1,"tool":..,"arguments":..}`: the exact validated call. Never shown by any view.
    pub content_json: String,
    pub expires_at: i64,
}

/// Stores the steps a turn has collected so far and then the card, in one go, so the thread reads
/// in the order things happened. `None` when the conversation was deleted meanwhile.
pub async fn insert_card(
    conn: &mut SqliteConnection,
    conversation: Uuid,
    steps: &[NewStep],
    card: &NewCard,
    now: i64,
) -> Result<Option<MessageRow>, sqlx::Error> {
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM conversations WHERE id = ?) AS "yes!: bool""#,
        conversation
    )
    .fetch_one(&mut *conn)
    .await?;
    if !exists {
        return Ok(None);
    }
    for step in steps {
        insert_step(conn, conversation, step, now).await?;
    }
    let seq = next_seq(conn, conversation).await?;
    let id = Uuid::now_v7();
    let (kind, target) = target_parts(card.target);
    sqlx::query!(
        r#"INSERT INTO messages (id, conversation_id, seq, role, kind, text, tool, label, target_kind,
                                 target_id, content_json, created_at, state, expires_at)
           VALUES (?, ?, ?, 'action', 'confirm', ?, ?, ?, ?, ?, ?, ?, 'pending', ?)"#,
        id,
        conversation,
        seq,
        card.description,
        card.tool,
        card.label,
        kind,
        target,
        card.content_json,
        now,
        card.expires_at
    )
    .execute(&mut *conn)
    .await?;
    touch(conn, conversation, now).await?;
    Ok(Some(MessageRow {
        id,
        seq,
        role: "action".to_owned(),
        text: card.description.clone(),
        status: "complete".to_owned(),
        tool: Some(card.tool.clone()),
        label: card.label.clone(),
        target_kind: kind.map(str::to_owned),
        target_id: target,
        created_at: now,
        state: Some("pending".to_owned()),
        expires_at: Some(card.expires_at),
        outcome: None,
        content_json: None,
    }))
}

/// Stores one step row at the end of the conversation.
pub async fn insert_step(
    conn: &mut SqliteConnection,
    conversation: Uuid,
    step: &NewStep,
    now: i64,
) -> Result<(), sqlx::Error> {
    let seq = next_seq(conn, conversation).await?;
    let id = Uuid::now_v7();
    let (kind, target) = target_parts(step.target);
    sqlx::query!(
        r#"INSERT INTO messages (id, conversation_id, seq, role, tool, label, target_kind, target_id, content_json, created_at)
           VALUES (?, ?, ?, 'step', ?, ?, ?, ?, ?, ?)"#,
        id,
        conversation,
        seq,
        step.tool,
        step.label,
        kind,
        target,
        step.card,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Marks every pending card of the conversation expired: a new message from the DM ends them.
pub async fn expire_pending(conn: &mut SqliteConnection, conversation: Uuid) -> Result<u64, sqlx::Error> {
    let done = sqlx::query!(
        "UPDATE messages SET state = 'expired', outcome = 'superseded' WHERE conversation_id = ? AND state = 'pending'",
        conversation
    )
    .execute(conn)
    .await?;
    Ok(done.rows_affected())
}

/// A card's call, once claimed.
#[derive(Debug)]
pub struct PendingCall {
    pub id: Uuid,
    pub tool: String,
    pub label: Option<String>,
    pub content_json: String,
}

/// The result of a click on a card.
#[derive(Debug)]
pub enum Claim {
    Claimed(PendingCall),
    /// No such card of this owner's own-view conversation: the same answer for every other case.
    NotFound,
    /// The card was answered already.
    NotPending,
    /// The card ran out of time (or a new message ended it).
    Expired,
}

/// What a click does to the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimAs {
    /// Confirm: the card is `running` until the change has been made.
    Running,
    Declined,
}

/// Claims a pending card for one click. One UPDATE decides: of two clicks, one claims. The lookup
/// carries the owner, the conversation and the own-view binding, so a foreign card, one of
/// another conversation or one held under a view is absent.
pub async fn claim_pending(
    conn: &mut SqliteConnection,
    owner: Uuid,
    conversation: Uuid,
    action: Uuid,
    now: i64,
    claim_as: ClaimAs,
) -> Result<Claim, sqlx::Error> {
    let found = sqlx::query!(
        r#"SELECT m.state AS "state!", m.expires_at AS "expires_at!", m.content_json, m.tool AS "tool!", m.label
           FROM messages m JOIN conversations c ON c.id = m.conversation_id
           WHERE m.id = ? AND m.conversation_id = ? AND m.role = 'action'
             AND c.user_id = ? AND c.bound_viewer IS NULL"#,
        action,
        conversation,
        owner
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(found) = found else {
        return Ok(Claim::NotFound);
    };
    match found.state.as_str() {
        "pending" => {}
        "expired" => return Ok(Claim::Expired),
        _ => return Ok(Claim::NotPending),
    }
    if found.expires_at <= now {
        sqlx::query!(
            "UPDATE messages SET state = 'expired', outcome = 'timeout' WHERE id = ? AND state = 'pending'",
            action
        )
        .execute(&mut *conn)
        .await?;
        return Ok(Claim::Expired);
    }
    let to = match claim_as {
        ClaimAs::Running => "running",
        ClaimAs::Declined => "declined",
    };
    let done = sqlx::query!(
        "UPDATE messages SET state = ? WHERE id = ? AND state = 'pending' AND expires_at > ?",
        to,
        action,
        now
    )
    .execute(&mut *conn)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(Claim::NotPending);
    }
    Ok(Claim::Claimed(PendingCall {
        id: action,
        tool: found.tool,
        label: found.label,
        content_json: found.content_json.unwrap_or_default(),
    }))
}

/// Records how a claimed card ended: `confirmed`, or `failed` with the reason.
/// Stores a running card's outcome. `false` when no running card has this id any more (its
/// conversation was deleted meanwhile).
pub async fn finish_action(
    conn: &mut SqliteConnection,
    action: Uuid,
    state: ConfirmState,
    outcome: Option<ConfirmOutcome>,
) -> Result<bool, sqlx::Error> {
    let state = state.as_str();
    let outcome = outcome.map(ConfirmOutcome::as_str);
    let done = sqlx::query!(
        "UPDATE messages SET state = ?, outcome = ? WHERE id = ? AND state = 'running'",
        state,
        outcome,
        action
    )
    .execute(conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// A server that stopped between a click and its outcome leaves cards `running`: they fail, with
/// the outcome `unknown`, because the change may or may not have been applied.
pub async fn sweep_running(exec: impl SqliteExecutor<'_>) -> Result<u64, sqlx::Error> {
    let done =
        sqlx::query!("UPDATE messages SET state = 'failed', outcome = 'unknown' WHERE state = 'running'")
            .execute(exec)
            .await?;
    Ok(done.rows_affected())
}

/// One message of a conversation.
pub async fn find_message(
    exec: impl SqliteExecutor<'_>,
    conversation: Uuid,
    id: Uuid,
) -> Result<Option<MessageRow>, sqlx::Error> {
    sqlx::query_as!(
        MessageRow,
        r#"SELECT id AS "id: Uuid", seq, role, text, status, tool, label, target_kind,
                  target_id AS "target_id?: Uuid", created_at, state, expires_at, outcome,
                  CASE WHEN role = 'step' THEN content_json END AS "content_json?"
           FROM messages WHERE conversation_id = ? AND id = ?"#,
        conversation,
        id
    )
    .fetch_optional(exec)
    .await
}

/// Deletes one of the owner's conversations (and its messages, by cascade).
pub async fn delete_conversation(
    conn: &mut SqliteConnection,
    owner: Uuid,
    bound: Option<Uuid>,
    id: Uuid,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "DELETE FROM conversations WHERE id = ? AND user_id = ? AND bound_viewer IS ?",
        id,
        owner,
        bound
    )
    .execute(conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// The ids of a user's own-view conversations: only those can hold a Sourcebooks session (ADR-154).
#[cfg(feature = "rag")]
pub async fn own_view_conversation_ids(
    conn: &mut SqliteConnection,
    user_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT id AS "id: Uuid" FROM conversations WHERE user_id = ? AND bound_viewer IS NULL"#,
        user_id
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|row| row.id).collect())
}

/// Deletes every conversation of a user: a DM who stops being one (their chats may hold DM-only
/// text), in the same transaction that revokes their sessions and tokens.
pub async fn delete_for_user(conn: &mut SqliteConnection, user_id: Uuid) -> Result<u64, sqlx::Error> {
    let done = sqlx::query!("DELETE FROM conversations WHERE user_id = ?", user_id)
        .execute(conn)
        .await?;
    Ok(done.rows_affected())
}

/// Which of these pages the viewer can see now: the same audience predicate as
/// `pages::find_visible` (universe and page, not trashed), over a list.
pub async fn visible_page_ids(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    ids: &[Uuid],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let ids = id_list(ids);
    let found = sqlx::query_scalar!(
        r#"SELECT p.id AS "id: Uuid"
           FROM pages p JOIN universes u ON u.id = p.universe_id
           WHERE p.id IN (SELECT unhex(value) FROM json_each(?3)) AND p.deleted_at IS NULL
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (p.audience_kind = 'all' OR (p.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(p.audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player,
        ids
    )
    .fetch_all(exec)
    .await?;
    Ok(found.into_iter().collect())
}

/// Which of these maps the viewer can see now: the predicate of `maps::find_visible` over a list.
pub async fn visible_map_ids(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    ids: &[Uuid],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let ids = id_list(ids);
    let found = sqlx::query_scalar!(
        r#"SELECT m.id AS "id: Uuid"
           FROM maps m JOIN universes u ON u.id = m.universe_id
           WHERE m.id IN (SELECT unhex(value) FROM json_each(?3))
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (m.audience_kind = 'all' OR (m.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(m.audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player,
        ids
    )
    .fetch_all(exec)
    .await?;
    Ok(found.into_iter().collect())
}

#[cfg(all(test, feature = "rag"))]
#[allow(clippy::unwrap_used)]
mod card_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn card_json_adds_the_version_and_caps_the_size() {
        let text = card_json(&json!({"text": "x"})).unwrap();
        assert!(text.contains(r#""v":1"#), "{text}");
        assert!(card_json(&json!("string")).is_none());
        assert!(card_json(&json!({"text": "x".repeat(MAX_CARD_BYTES)})).is_none());
    }

    #[test]
    fn parse_card_rejects_other_versions_non_objects_and_other_tools() {
        assert_eq!(
            parse_card("lookup_rules", r#"{"v":1,"text":"x"}"#),
            Some(json!({"text": "x"}))
        );
        assert!(parse_card("lookup_rules", r#"{"v":2,"text":"x"}"#).is_none());
        assert!(parse_card("lookup_rules", r#"{"text":"x"}"#).is_none());
        assert!(parse_card("lookup_rules", "[1]").is_none());
        assert!(parse_card("lookup_rules", "not json").is_none());
        assert!(parse_card("get_page", r#"{"v":1,"text":"x"}"#).is_none());
    }
}

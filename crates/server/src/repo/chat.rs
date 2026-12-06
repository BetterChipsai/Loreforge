//! The assistant chat's conversations and messages (ADR-149). Every lookup carries the owner and
//! the view the conversation is bound to, so another account's conversation, or one held under a
//! different view, is absent exactly like a missing one.

use std::collections::HashSet;

use loreforge_domain::chat::{
    ConversationRecord, MessageRecord, MessageRole, MessageStatus, StepRecord, StepTarget, title_from,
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
}

impl MessageRow {
    pub fn record(self) -> Result<MessageRecord, ApiError> {
        let role = match self.role.as_str() {
            "user" => MessageRole::User,
            "assistant" => MessageRole::Assistant,
            "step" => MessageRole::Step,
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
        let step = match (role, self.tool) {
            (MessageRole::Step, Some(tool)) => Some(StepRecord {
                tool,
                label: self.label,
                target,
            }),
            (MessageRole::Step, None) => return Err(ApiError::internal("chat step without a tool")),
            _ => None,
        };
        Ok(MessageRecord {
            id: self.id,
            role,
            text: self.text,
            status,
            created_at: self.created_at,
            step,
        })
    }
}

/// A step to store with a finished or interrupted turn.
#[derive(Debug, Clone)]
pub struct NewStep {
    pub tool: String,
    pub label: Option<String>,
    pub target: Option<(StepTarget, Uuid)>,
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
                  target_id AS "target_id?: Uuid", created_at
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
            r#"INSERT INTO messages (id, conversation_id, seq, role, tool, label, target_kind, target_id, created_at)
               VALUES (?, ?, ?, 'step', ?, ?, ?, ?, ?)"#,
            id,
            conversation,
            seq,
            step.tool,
            step.label,
            kind,
            target,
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
        })
    };
    touch(conn, conversation, now).await?;
    Ok(Some(StoredTurn { assistant }))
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

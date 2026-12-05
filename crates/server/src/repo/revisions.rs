use loreforge_domain::pages::{RevisionRecord, RevisionSnapshot};
use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use crate::clock::datetime;
use crate::http::ApiError;
use crate::services::actor::TokenRef;

/// The newest revision of a page, for coalescing autosaves.
#[derive(Debug)]
pub struct LatestRevision {
    pub id: Uuid,
    pub author_id: Option<Uuid>,
    pub via_token_id: Option<Uuid>,
    pub created_at: i64,
    pub snapshot: String,
}

pub async fn latest(
    exec: impl SqliteExecutor<'_>,
    page_id: Uuid,
) -> Result<Option<LatestRevision>, sqlx::Error> {
    sqlx::query_as!(
        LatestRevision,
        r#"SELECT id AS "id: Uuid", author_id AS "author_id?: Uuid",
                  via_token_id AS "via_token_id?: Uuid", created_at, snapshot
           FROM page_revisions WHERE page_id = ?
           ORDER BY created_at DESC, id DESC LIMIT 1"#,
        page_id
    )
    .fetch_optional(exec)
    .await
}

pub async fn insert(
    conn: &mut SqliteConnection,
    page_id: Uuid,
    author: Uuid,
    via: Option<&TokenRef>,
    now: i64,
    snapshot: &RevisionSnapshot,
) -> Result<(), ApiError> {
    let id = Uuid::now_v7();
    let snapshot = serde_json::to_string(snapshot).map_err(ApiError::internal)?;
    let via_id = via.map(|via| via.id);
    let via_name = via.map(|via| via.name.as_str());
    sqlx::query!(
        r#"INSERT INTO page_revisions (id, page_id, author_id, via_token_id, via_token_name, created_at, updated_at, snapshot)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?)"#,
        id,
        page_id,
        author,
        via_id,
        via_name,
        now,
        now,
        snapshot
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn replace_snapshot(
    conn: &mut SqliteConnection,
    id: Uuid,
    now: i64,
    snapshot: &RevisionSnapshot,
) -> Result<(), ApiError> {
    let snapshot = serde_json::to_string(snapshot).map_err(ApiError::internal)?;
    sqlx::query!(
        r#"UPDATE page_revisions SET snapshot = ?, updated_at = ? WHERE id = ?"#,
        snapshot,
        now,
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

#[derive(Debug)]
pub struct RevisionRow {
    pub id: Uuid,
    pub page_id: Uuid,
    pub created_at: i64,
    pub updated_at: i64,
    pub author: Option<String>,
    pub via_token_name: Option<String>,
    pub snapshot: String,
}

impl RevisionRow {
    pub fn into_record(self) -> Result<RevisionRecord, ApiError> {
        Ok(RevisionRecord {
            id: self.id,
            page_id: self.page_id,
            created_at: datetime(self.created_at),
            updated_at: datetime(self.updated_at),
            author: self.author,
            via_token_name: self.via_token_name,
            snapshot: serde_json::from_str(&self.snapshot).map_err(ApiError::internal)?,
        })
    }
}

/// A page's revisions, newest first.
pub async fn list(exec: impl SqliteExecutor<'_>, page_id: Uuid) -> Result<Vec<RevisionRow>, sqlx::Error> {
    sqlx::query_as!(
        RevisionRow,
        r#"SELECT r.id AS "id: Uuid", r.page_id AS "page_id: Uuid", r.created_at, r.updated_at,
                  u.display_name AS "author?", r.via_token_name, r.snapshot
           FROM page_revisions r LEFT JOIN users u ON u.id = r.author_id
           WHERE r.page_id = ?
           ORDER BY r.created_at DESC, r.id DESC"#,
        page_id
    )
    .fetch_all(exec)
    .await
}

pub async fn find(
    exec: impl SqliteExecutor<'_>,
    page_id: Uuid,
    id: Uuid,
) -> Result<Option<RevisionRow>, sqlx::Error> {
    sqlx::query_as!(
        RevisionRow,
        r#"SELECT r.id AS "id: Uuid", r.page_id AS "page_id: Uuid", r.created_at, r.updated_at,
                  u.display_name AS "author?", r.via_token_name, r.snapshot
           FROM page_revisions r LEFT JOIN users u ON u.id = r.author_id
           WHERE r.page_id = ? AND r.id = ?"#,
        page_id,
        id
    )
    .fetch_optional(exec)
    .await
}

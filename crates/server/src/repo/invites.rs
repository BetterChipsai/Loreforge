use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

#[derive(Debug)]
pub struct InviteRow {
    pub id: Uuid,
    pub preset_display_name: Option<String>,
    pub created_by_name: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug)]
pub struct OpenInvite {
    pub id: Uuid,
    pub preset_display_name: Option<String>,
}

#[allow(clippy::too_many_arguments)]
pub async fn insert(
    conn: &mut SqliteConnection,
    id: Uuid,
    token_hash: &[u8; 32],
    preset_display_name: Option<&str>,
    created_by: Uuid,
    now: i64,
    expires_at: i64,
) -> Result<(), sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query!(
        r#"INSERT INTO invites (id, token_hash, preset_display_name, created_by, created_at, expires_at)
           VALUES (?, ?, ?, ?, ?, ?)"#,
        id,
        token_hash,
        preset_display_name,
        created_by,
        now,
        expires_at
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn find_row(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<InviteRow>, sqlx::Error> {
    sqlx::query_as!(
        InviteRow,
        r#"SELECT i.id AS "id: Uuid", i.preset_display_name, u.display_name AS "created_by_name!",
                  i.created_at, i.expires_at
           FROM invites i JOIN users u ON u.id = i.created_by
           WHERE i.id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

/// Invites that can still be accepted, newest first.
pub async fn list_open(exec: impl SqliteExecutor<'_>, now: i64) -> Result<Vec<InviteRow>, sqlx::Error> {
    sqlx::query_as!(
        InviteRow,
        r#"SELECT i.id AS "id: Uuid", i.preset_display_name, u.display_name AS "created_by_name!",
                  i.created_at, i.expires_at
           FROM invites i JOIN users u ON u.id = i.created_by
           WHERE i.used_at IS NULL AND i.revoked_at IS NULL AND i.expires_at > ?
           ORDER BY i.created_at DESC"#,
        now
    )
    .fetch_all(exec)
    .await
}

pub async fn find_open_by_token(
    exec: impl SqliteExecutor<'_>,
    token_hash: &[u8; 32],
    now: i64,
) -> Result<Option<OpenInvite>, sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query_as!(
        OpenInvite,
        r#"SELECT id AS "id: Uuid", preset_display_name
           FROM invites
           WHERE token_hash = ? AND used_at IS NULL AND revoked_at IS NULL AND expires_at > ?"#,
        token_hash,
        now
    )
    .fetch_optional(exec)
    .await
}

/// Marks an open invite as used; returns false if it was no longer open.
pub async fn mark_used(
    conn: &mut SqliteConnection,
    id: Uuid,
    user_id: Uuid,
    now: i64,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        r#"UPDATE invites SET used_at = ?, used_by = ?
           WHERE id = ? AND used_at IS NULL AND revoked_at IS NULL"#,
        now,
        user_id,
        id
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Revokes every open invite a DM created, for when they lose DM rights.
pub async fn revoke_created_by(
    conn: &mut SqliteConnection,
    creator: Uuid,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE invites SET revoked_at = ?
           WHERE created_by = ? AND used_at IS NULL AND revoked_at IS NULL"#,
        now,
        creator
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Revokes an open invite; returns false if there was no open invite with this id.
pub async fn revoke(conn: &mut SqliteConnection, id: Uuid, now: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        r#"UPDATE invites SET revoked_at = ?
           WHERE id = ? AND used_at IS NULL AND revoked_at IS NULL AND expires_at > ?"#,
        now,
        id,
        now
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

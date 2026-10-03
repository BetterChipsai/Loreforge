use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

/// A live session joined with its (active) user.
#[derive(Debug)]
pub struct SessionUserRow {
    pub user_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub last_seen_at: i64,
    /// The account's last recorded activity, for visits (ADR-119).
    pub active_at: Option<i64>,
}

pub async fn insert(
    conn: &mut SqliteConnection,
    token_hash: &[u8; 32],
    user_id: Uuid,
    now: i64,
    expires_at: i64,
) -> Result<(), sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query!(
        r#"INSERT INTO sessions (token_hash, user_id, created_at, last_seen_at, expires_at)
           VALUES (?, ?, ?, ?, ?)"#,
        token_hash,
        user_id,
        now,
        now,
        expires_at
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The session for `token_hash` if it has not expired and its account is active.
pub async fn find_active(
    exec: impl SqliteExecutor<'_>,
    token_hash: &[u8; 32],
    now: i64,
) -> Result<Option<SessionUserRow>, sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query_as!(
        SessionUserRow,
        r#"SELECT s.user_id AS "user_id: Uuid", u.username AS "username!", u.display_name AS "display_name!",
                  u.role AS "role!", s.last_seen_at, u.active_at
           FROM sessions s JOIN users u ON u.id = s.user_id
           WHERE s.token_hash = ? AND s.expires_at > ? AND u.active = 1"#,
        token_hash,
        now
    )
    .fetch_optional(exec)
    .await
}

/// Slides the session's expiry forward and records the user's last activity.
pub async fn touch(
    conn: &mut SqliteConnection,
    token_hash: &[u8; 32],
    user_id: Uuid,
    now: i64,
    expires_at: i64,
) -> Result<(), sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query!(
        r#"UPDATE sessions SET last_seen_at = ?, expires_at = ? WHERE token_hash = ?"#,
        now,
        expires_at,
        token_hash
    )
    .execute(&mut *conn)
    .await?;
    super::users::touch_last_seen(&mut *conn, user_id, now).await
}

pub async fn delete(conn: &mut SqliteConnection, token_hash: &[u8; 32]) -> Result<(), sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query!(r#"DELETE FROM sessions WHERE token_hash = ?"#, token_hash)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn delete_for_user(conn: &mut SqliteConnection, user_id: Uuid) -> Result<u64, sqlx::Error> {
    let result = sqlx::query!(r#"DELETE FROM sessions WHERE user_id = ?"#, user_id)
        .execute(conn)
        .await?;
    Ok(result.rows_affected())
}

pub async fn delete_for_user_except(
    conn: &mut SqliteConnection,
    user_id: Uuid,
    keep: &[u8; 32],
) -> Result<u64, sqlx::Error> {
    let keep = keep.as_slice();
    let result = sqlx::query!(
        r#"DELETE FROM sessions WHERE user_id = ? AND token_hash <> ?"#,
        user_id,
        keep
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}

pub async fn delete_expired(conn: &mut SqliteConnection, now: i64) -> Result<u64, sqlx::Error> {
    let result = sqlx::query!(r#"DELETE FROM sessions WHERE expires_at <= ?"#, now)
        .execute(conn)
        .await?;
    Ok(result.rows_affected())
}

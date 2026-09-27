use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

#[derive(Debug)]
pub struct OpenReset {
    pub user_id: Uuid,
    pub username: String,
}

pub async fn insert(
    conn: &mut SqliteConnection,
    token_hash: &[u8; 32],
    user_id: Uuid,
    created_by: Option<Uuid>,
    now: i64,
    expires_at: i64,
) -> Result<(), sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query!(
        r#"INSERT INTO password_resets (token_hash, user_id, created_by, created_at, expires_at)
           VALUES (?, ?, ?, ?, ?)"#,
        token_hash,
        user_id,
        created_by,
        now,
        expires_at
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Voids every unused reset link of a user (a new link replaces older ones).
pub async fn invalidate_for_user(
    conn: &mut SqliteConnection,
    user_id: Uuid,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE password_resets SET used_at = ? WHERE user_id = ? AND used_at IS NULL"#,
        now,
        user_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Voids every unused reset link a DM created, for when they lose DM rights: a link they kept
/// must not let them take over the account afterwards.
pub async fn invalidate_created_by(
    conn: &mut SqliteConnection,
    creator: Uuid,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE password_resets SET used_at = ? WHERE created_by = ? AND used_at IS NULL"#,
        now,
        creator
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// A reset link that is unused, unexpired, and belongs to an active account.
pub async fn find_open(
    exec: impl SqliteExecutor<'_>,
    token_hash: &[u8; 32],
    now: i64,
) -> Result<Option<OpenReset>, sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query_as!(
        OpenReset,
        r#"SELECT r.user_id AS "user_id: Uuid", u.username AS "username!"
           FROM password_resets r JOIN users u ON u.id = r.user_id
           WHERE r.token_hash = ? AND r.used_at IS NULL AND r.expires_at > ? AND u.active = 1"#,
        token_hash,
        now
    )
    .fetch_optional(exec)
    .await
}

pub async fn mark_used(
    conn: &mut SqliteConnection,
    token_hash: &[u8; 32],
    now: i64,
) -> Result<bool, sqlx::Error> {
    let token_hash = token_hash.as_slice();
    let result = sqlx::query!(
        r#"UPDATE password_resets SET used_at = ? WHERE token_hash = ? AND used_at IS NULL"#,
        now,
        token_hash
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

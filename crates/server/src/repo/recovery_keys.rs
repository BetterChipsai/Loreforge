//! DM recovery keys (ADR-157): one row per account, the key stored as SHA-256.

use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

/// Gives `user_id` a new key, replacing the one it had: the old key stops working.
pub async fn replace(
    conn: &mut SqliteConnection,
    user_id: Uuid,
    key_hash: &[u8; 32],
    now: i64,
) -> Result<(), sqlx::Error> {
    let key_hash = key_hash.as_slice();
    sqlx::query!(
        r#"INSERT INTO recovery_keys (user_id, key_hash, created_at) VALUES (?, ?, ?)
           ON CONFLICT (user_id) DO UPDATE SET key_hash = excluded.key_hash, created_at = excluded.created_at"#,
        user_id,
        key_hash,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// When the account's current key was made, if it has one.
pub async fn created_at(exec: impl SqliteExecutor<'_>, user_id: Uuid) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT created_at FROM recovery_keys WHERE user_id = ?"#,
        user_id
    )
    .fetch_optional(exec)
    .await
}

/// Removes the account's key: it lost DM rights, or its password was reset without it. Returns
/// whether there was one.
pub async fn delete_for_user(conn: &mut SqliteConnection, user_id: Uuid) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(r#"DELETE FROM recovery_keys WHERE user_id = ?"#, user_id)
        .execute(conn)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// The account named `username` if `key_hash` is its key and it is an active DM right now. Every
/// other case (no such account, a wrong key, no key, a player, a deactivated account) is `None`.
pub async fn find_dm(
    exec: impl SqliteExecutor<'_>,
    username: &str,
    key_hash: &[u8; 32],
) -> Result<Option<Uuid>, sqlx::Error> {
    let key_hash = key_hash.as_slice();
    sqlx::query_scalar!(
        r#"SELECT u.id AS "id: Uuid"
           FROM recovery_keys k JOIN users u ON u.id = k.user_id
           WHERE u.username = ? AND k.key_hash = ? AND u.active = 1 AND u.role = 'dm'"#,
        username,
        key_hash
    )
    .fetch_optional(exec)
    .await
}

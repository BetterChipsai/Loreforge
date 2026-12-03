//! AI agent tokens (ADR-144). Only the SHA-256 of a secret is stored; revoking deletes the row.

use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

/// Tokens a `last_used_at` write is skipped for: it is refreshed at most once per minute.
pub const TOUCH_INTERVAL_MS: i64 = 60_000;

/// A token row without its hash.
#[derive(Debug)]
pub struct TokenRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub scopes: String,
    pub tool_set: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub last_used_at: Option<i64>,
    /// Set for an OAuth grant: the client, the end of the grant (refresh horizon) and the
    /// client's registered redirect URIs (JSON). `expires_at` is then the access token's.
    pub client_id: Option<Uuid>,
    pub grant_expires_at: Option<i64>,
    pub redirect_uris: Option<String>,
}

/// A token with its owner's names, for the admin list.
#[derive(Debug)]
pub struct AdminTokenRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub scopes: String,
    pub tool_set: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub last_used_at: Option<i64>,
    pub client_id: Option<Uuid>,
    pub grant_expires_at: Option<i64>,
    pub redirect_uris: Option<String>,
    pub owner_username: String,
    pub owner_display_name: String,
}

/// A live token joined with its (active) owner. The role is the owner's current one.
#[derive(Debug)]
pub struct ActiveToken {
    pub id: Uuid,
    pub user_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub scopes: String,
    pub tool_set: String,
    pub last_used_at: Option<i64>,
    /// Set for an OAuth access token, with the resource it is bound to.
    pub client_id: Option<Uuid>,
    pub resource: Option<String>,
}

/// A token as it stands inside a write transaction.
#[derive(Debug)]
pub struct LiveToken {
    pub name: String,
    pub role: String,
    pub scopes: String,
}

#[allow(clippy::too_many_arguments)]
pub async fn insert(
    conn: &mut SqliteConnection,
    id: Uuid,
    user_id: Uuid,
    name: &str,
    token_hash: &[u8; 32],
    scopes: &str,
    tool_set: &str,
    now: i64,
    expires_at: i64,
) -> Result<(), sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query!(
        r#"INSERT INTO api_tokens (id, user_id, name, token_hash, scopes, tool_set, created_at, expires_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?)"#,
        id,
        user_id,
        name,
        token_hash,
        scopes,
        tool_set,
        now,
        expires_at
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn find(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<TokenRow>, sqlx::Error> {
    sqlx::query_as!(
        TokenRow,
        r#"SELECT t.id AS "id: Uuid", t.user_id AS "user_id: Uuid", t.name, t.scopes, t.tool_set,
                  t.created_at, t.expires_at, t.last_used_at, t.client_id AS "client_id: Uuid",
                  t.grant_expires_at, c.redirect_uris AS "redirect_uris?"
           FROM api_tokens t LEFT JOIN oauth_clients c ON c.id = t.client_id
           WHERE t.id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

pub async fn count_for_user(exec: impl SqliteExecutor<'_>, user_id: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!: i64" FROM api_tokens WHERE user_id = ? AND client_id IS NULL"#,
        user_id
    )
    .fetch_one(exec)
    .await
}

/// One account's tokens, newest first.
pub async fn list_for_user(
    exec: impl SqliteExecutor<'_>,
    user_id: Uuid,
) -> Result<Vec<TokenRow>, sqlx::Error> {
    sqlx::query_as!(
        TokenRow,
        r#"SELECT t.id AS "id: Uuid", t.user_id AS "user_id: Uuid", t.name, t.scopes, t.tool_set,
                  t.created_at, t.expires_at, t.last_used_at, t.client_id AS "client_id: Uuid",
                  t.grant_expires_at, c.redirect_uris AS "redirect_uris?"
           FROM api_tokens t LEFT JOIN oauth_clients c ON c.id = t.client_id
           WHERE t.user_id = ?
           ORDER BY t.created_at DESC, t.id DESC"#,
        user_id
    )
    .fetch_all(exec)
    .await
}

/// Every account's tokens with their owners, newest first.
pub async fn list_all(exec: impl SqliteExecutor<'_>) -> Result<Vec<AdminTokenRow>, sqlx::Error> {
    sqlx::query_as!(
        AdminTokenRow,
        r#"SELECT t.id AS "id: Uuid", t.user_id AS "user_id: Uuid", t.name, t.scopes, t.tool_set,
                  t.created_at, t.expires_at, t.last_used_at, t.client_id AS "client_id: Uuid",
                  t.grant_expires_at, c.redirect_uris AS "redirect_uris?",
                  u.username AS "owner_username!", u.display_name AS "owner_display_name!"
           FROM api_tokens t JOIN users u ON u.id = t.user_id
                LEFT JOIN oauth_clients c ON c.id = t.client_id
           ORDER BY t.created_at DESC, t.id DESC"#
    )
    .fetch_all(exec)
    .await
}

/// The token for `token_hash` if it has not expired (a grant's previous access token counts until
/// its short overlap ends) and its owner is active. The role is read
/// live, so a demotion applies to the next request.
pub async fn find_active(
    exec: impl SqliteExecutor<'_>,
    token_hash: &[u8; 32],
    now: i64,
) -> Result<Option<ActiveToken>, sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query_as!(
        ActiveToken,
        r#"SELECT t.id AS "id: Uuid", t.user_id AS "user_id: Uuid", u.username AS "username!",
                  u.display_name AS "display_name!", u.role AS "role!",
                  CASE WHEN t.token_hash = ? THEN COALESCE(t.access_scopes, t.scopes)
                       ELSE COALESCE(t.prev_access_scopes, t.scopes) END AS "scopes!: String", t.tool_set,
                  t.last_used_at, t.client_id AS "client_id: Uuid", t.resource
           FROM api_tokens t JOIN users u ON u.id = t.user_id
           WHERE ((t.token_hash = ? AND t.expires_at > ?)
                  OR (t.prev_token_hash = ? AND t.prev_expires_at > ?)) AND u.active = 1"#,
        token_hash,
        token_hash,
        now,
        token_hash,
        now
    )
    .fetch_optional(exec)
    .await
}

/// One token by id if it still exists, has not expired and its owner is active, with the owner's
/// role as it is now. Called under the write lock, so a revocation, demotion or deactivation that
/// committed while a tool call waited for the writer wins.
pub async fn find_live_by_id(
    exec: impl SqliteExecutor<'_>,
    id: Uuid,
    now: i64,
) -> Result<Option<LiveToken>, sqlx::Error> {
    sqlx::query_as!(
        LiveToken,
        r#"SELECT t.name, u.role AS "role!", COALESCE(t.access_scopes, t.scopes) AS "scopes!: String"
           FROM api_tokens t JOIN users u ON u.id = t.user_id
           WHERE t.id = ? AND t.expires_at > ? AND u.active = 1"#,
        id,
        now
    )
    .fetch_optional(exec)
    .await
}

/// Records a use, at most once per minute per token. Best effort: callers ignore failures.
pub async fn touch_last_used(conn: &mut SqliteConnection, id: Uuid, now: i64) -> Result<(), sqlx::Error> {
    let stale_before = now - TOUCH_INTERVAL_MS;
    sqlx::query!(
        r#"UPDATE api_tokens SET last_used_at = ?
           WHERE id = ? AND (last_used_at IS NULL OR last_used_at <= ?)"#,
        now,
        id,
        stale_before
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Revokes one of a person's own tokens. False when it is not theirs or does not exist.
pub async fn delete_own(conn: &mut SqliteConnection, id: Uuid, user_id: Uuid) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        r#"DELETE FROM api_tokens WHERE id = ? AND user_id = ?"#,
        id,
        user_id
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Revokes any token (DM). False when it does not exist.
pub async fn delete(conn: &mut SqliteConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(r#"DELETE FROM api_tokens WHERE id = ?"#, id)
        .execute(conn)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Removes every token and grant of a person, and the authorization codes they have pending.
pub async fn delete_for_user(conn: &mut SqliteConnection, user_id: Uuid) -> Result<u64, sqlx::Error> {
    sqlx::query!(r#"DELETE FROM oauth_codes WHERE user_id = ?"#, user_id)
        .execute(&mut *conn)
        .await?;
    let result = sqlx::query!(r#"DELETE FROM api_tokens WHERE user_id = ?"#, user_id)
        .execute(conn)
        .await?;
    Ok(result.rows_affected())
}

/// Removes tokens that expired at or before `cutoff`.
pub async fn delete_expired_before(conn: &mut SqliteConnection, cutoff: i64) -> Result<u64, sqlx::Error> {
    let result = sqlx::query!(
        r#"DELETE FROM api_tokens WHERE expires_at <= ? AND client_id IS NULL"#,
        cutoff
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}

/// Removes OAuth grants whose refresh horizon has passed.
pub async fn delete_expired_grants(conn: &mut SqliteConnection, now: i64) -> Result<u64, sqlx::Error> {
    let result = sqlx::query!(
        r#"DELETE FROM api_tokens WHERE client_id IS NOT NULL AND grant_expires_at <= ?"#,
        now
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}

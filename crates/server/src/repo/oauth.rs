//! OAuth 2.1 storage (ADR-151): registered clients, authorization codes and refresh tokens. A
//! grant itself is an `api_tokens` row with a client (see `repo::api_tokens`). Only SHA-256 hashes
//! of codes and refresh tokens are stored. Every write takes the writer connection.

use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

/// Registered clients, all together.
pub const MAX_OAUTH_CLIENTS: i64 = 1000;
/// Grants one person may hold; the consent screen refuses a new one at this count.
pub const MAX_OAUTH_GRANTS_PER_USER: i64 = 20;
/// Retired refresh tokens kept per grant, for reuse detection.
pub const RETIRED_REFRESH_KEPT: i64 = 5;

#[derive(Debug)]
pub struct ClientRow {
    pub id: Uuid,
    pub name: String,
    pub redirect_uris: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

pub async fn count_clients(exec: impl SqliteExecutor<'_>) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT COUNT(*) AS "count!: i64" FROM oauth_clients"#)
        .fetch_one(exec)
        .await
}

pub async fn insert_client(
    conn: &mut SqliteConnection,
    id: Uuid,
    name: &str,
    redirect_uris: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"INSERT INTO oauth_clients (id, name, redirect_uris, created_at) VALUES (?, ?, ?, ?)"#,
        id,
        name,
        redirect_uris,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn find_client(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<ClientRow>, sqlx::Error> {
    sqlx::query_as!(
        ClientRow,
        r#"SELECT id AS "id: Uuid", name, redirect_uris, created_at, last_used_at
           FROM oauth_clients WHERE id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

/// A client registered less than this long ago is never evicted: its person may still be reading
/// the consent screen, and a flood of registrations must not be able to take it away.
pub const EVICTION_GRACE_MS: i64 = 60 * 60_000;

/// Makes room for one more client: removes a client that never had a token issued and was
/// registered before `now - EVICTION_GRACE_MS` (oldest first), else one that was used but has no grant (least
/// recently used first). Never a client with a grant, never a young one. False when nothing can go.
pub async fn evict_one_client(conn: &mut SqliteConnection, now: i64) -> Result<bool, sqlx::Error> {
    let young = now - EVICTION_GRACE_MS;
    let unused = sqlx::query!(
        r#"DELETE FROM oauth_clients WHERE id = (
               SELECT id FROM oauth_clients WHERE last_used_at IS NULL AND created_at < ?
               ORDER BY created_at, id LIMIT 1)"#,
        young
    )
    .execute(&mut *conn)
    .await?;
    if unused.rows_affected() > 0 {
        return Ok(true);
    }
    let grantless = sqlx::query!(
        r#"DELETE FROM oauth_clients WHERE id = (
               SELECT c.id FROM oauth_clients c
               WHERE c.last_used_at IS NOT NULL
                 AND NOT EXISTS (SELECT 1 FROM api_tokens t WHERE t.client_id = c.id)
               ORDER BY c.last_used_at, c.id LIMIT 1)"#
    )
    .execute(conn)
    .await?;
    Ok(grantless.rows_affected() > 0)
}

pub async fn touch_client(conn: &mut SqliteConnection, id: Uuid, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE oauth_clients SET last_used_at = ? WHERE id = ?"#,
        now,
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Removes clients that never had a token issued and were registered before `cutoff`.
pub async fn delete_unused_clients_before(
    conn: &mut SqliteConnection,
    cutoff: i64,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query!(
        r#"DELETE FROM oauth_clients WHERE last_used_at IS NULL AND created_at < ?"#,
        cutoff
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}

/// Removes clients without a grant that were last used before `cutoff`.
pub async fn delete_idle_clients_before(
    conn: &mut SqliteConnection,
    cutoff: i64,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query!(
        r#"DELETE FROM oauth_clients
           WHERE last_used_at < ?
             AND NOT EXISTS (SELECT 1 FROM api_tokens t WHERE t.client_id = oauth_clients.id)"#,
        cutoff
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}

// ---------------------------------------------------------------------------------------------
// Authorization codes

#[derive(Debug)]
pub struct CodeRow {
    pub client_id: Uuid,
    pub user_id: Uuid,
    pub redirect_uri: String,
    pub scopes: String,
    pub code_challenge: String,
    pub resource: String,
    pub expires_at: i64,
    pub used_at: Option<i64>,
    pub grant_id: Option<Uuid>,
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_code(
    conn: &mut SqliteConnection,
    code_hash: &[u8; 32],
    client_id: Uuid,
    user_id: Uuid,
    redirect_uri: &str,
    scopes: &str,
    code_challenge: &str,
    resource: &str,
    now: i64,
    expires_at: i64,
) -> Result<(), sqlx::Error> {
    let code_hash = code_hash.as_slice();
    sqlx::query!(
        r#"INSERT INTO oauth_codes
               (code_hash, client_id, user_id, redirect_uri, scopes, code_challenge, resource, created_at, expires_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
        code_hash,
        client_id,
        user_id,
        redirect_uri,
        scopes,
        code_challenge,
        resource,
        now,
        expires_at
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn find_code(
    conn: &mut SqliteConnection,
    code_hash: &[u8; 32],
) -> Result<Option<CodeRow>, sqlx::Error> {
    let code_hash = code_hash.as_slice();
    sqlx::query_as!(
        CodeRow,
        r#"SELECT client_id AS "client_id: Uuid", user_id AS "user_id: Uuid", redirect_uri, scopes,
                  code_challenge, resource, expires_at, used_at, grant_id AS "grant_id: Uuid"
           FROM oauth_codes WHERE code_hash = ?"#,
        code_hash
    )
    .fetch_optional(conn)
    .await
}

pub async fn mark_code_used(
    conn: &mut SqliteConnection,
    code_hash: &[u8; 32],
    now: i64,
) -> Result<(), sqlx::Error> {
    let code_hash = code_hash.as_slice();
    sqlx::query!(
        r#"UPDATE oauth_codes SET used_at = ? WHERE code_hash = ?"#,
        now,
        code_hash
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn set_code_grant(
    conn: &mut SqliteConnection,
    code_hash: &[u8; 32],
    grant_id: Uuid,
) -> Result<(), sqlx::Error> {
    let code_hash = code_hash.as_slice();
    sqlx::query!(
        r#"UPDATE oauth_codes SET grant_id = ? WHERE code_hash = ?"#,
        grant_id,
        code_hash
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Removes a person's codes that expired before `cutoff`. Used codes stay until then, so a replay
/// of one still revokes its grant (RFC 6749 4.1.2).
pub async fn delete_stale_codes_for_user(
    conn: &mut SqliteConnection,
    user_id: Uuid,
    cutoff: i64,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query!(
        r#"DELETE FROM oauth_codes WHERE user_id = ? AND expires_at <= ?"#,
        user_id,
        cutoff
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}

/// Removes codes that expired before `cutoff` (housekeeping).
pub async fn delete_codes_expired_before(
    conn: &mut SqliteConnection,
    cutoff: i64,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query!(r#"DELETE FROM oauth_codes WHERE expires_at < ?"#, cutoff)
        .execute(conn)
        .await?;
    Ok(result.rows_affected())
}

// ---------------------------------------------------------------------------------------------
// Grants (api_tokens rows with a client) and refresh tokens

#[allow(clippy::too_many_arguments)]
pub async fn insert_grant(
    conn: &mut SqliteConnection,
    id: Uuid,
    user_id: Uuid,
    name: &str,
    access_hash: &[u8; 32],
    scopes: &str,
    client_id: Uuid,
    resource: &str,
    now: i64,
    access_expires_at: i64,
    grant_expires_at: i64,
) -> Result<(), sqlx::Error> {
    let access_hash = access_hash.as_slice();
    sqlx::query!(
        r#"INSERT INTO api_tokens
               (id, user_id, name, token_hash, scopes, tool_set, created_at, expires_at,
                client_id, resource, grant_expires_at)
           VALUES (?, ?, ?, ?, ?, 'full', ?, ?, ?, ?, ?)"#,
        id,
        user_id,
        name,
        access_hash,
        scopes,
        now,
        access_expires_at,
        client_id,
        resource,
        grant_expires_at
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn count_grants_for_user(conn: &mut SqliteConnection, user_id: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!: i64" FROM api_tokens WHERE user_id = ? AND client_id IS NOT NULL"#,
        user_id
    )
    .fetch_one(conn)
    .await
}

/// A person's grants of other clients than `client_id`: what stays when this client connects again.
pub async fn count_grants_of_other_clients(
    conn: &mut SqliteConnection,
    user_id: Uuid,
    client_id: Uuid,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!: i64" FROM api_tokens
           WHERE user_id = ? AND client_id IS NOT NULL AND client_id <> ?"#,
        user_id,
        client_id
    )
    .fetch_one(conn)
    .await
}

/// Removes a person's grants of one client (connecting again replaces the old grant).
pub async fn delete_grants_of_client_for_user(
    conn: &mut SqliteConnection,
    user_id: Uuid,
    client_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query!(
        r#"DELETE FROM api_tokens WHERE user_id = ? AND client_id = ?"#,
        user_id,
        client_id
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}

pub async fn delete_grant(conn: &mut SqliteConnection, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"DELETE FROM api_tokens WHERE id = ? AND client_id IS NOT NULL"#,
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn insert_refresh(
    conn: &mut SqliteConnection,
    token_hash: &[u8; 32],
    grant_id: Uuid,
    now: i64,
    expires_at: i64,
) -> Result<(), sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query!(
        r#"INSERT INTO oauth_refresh_tokens (token_hash, grant_id, created_at, expires_at) VALUES (?, ?, ?, ?)"#,
        token_hash,
        grant_id,
        now,
        expires_at
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// A refresh token with its grant and owner.
#[derive(Debug)]
pub struct RefreshRow {
    pub grant_id: Uuid,
    pub user_id: Uuid,
    pub client_id: Uuid,
    pub scopes: String,
    pub resource: String,
    pub refresh_expires_at: i64,
    pub used_at: Option<i64>,
    pub grant_expires_at: i64,
    pub owner_active: bool,
    pub owner_role: String,
}

pub async fn find_refresh(
    conn: &mut SqliteConnection,
    token_hash: &[u8; 32],
) -> Result<Option<RefreshRow>, sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query_as!(
        RefreshRow,
        r#"SELECT t.id AS "grant_id: Uuid", t.user_id AS "user_id: Uuid", t.client_id AS "client_id!: Uuid",
                  t.scopes, t.resource AS "resource!", r.expires_at AS refresh_expires_at, r.used_at,
                  t.grant_expires_at AS "grant_expires_at!", u.active AS "owner_active: bool",
                  u.role AS "owner_role!"
           FROM oauth_refresh_tokens r
                JOIN api_tokens t ON t.id = r.grant_id
                JOIN users u ON u.id = t.user_id
           WHERE r.token_hash = ? AND t.client_id IS NOT NULL"#,
        token_hash
    )
    .fetch_optional(conn)
    .await
}

pub async fn mark_refresh_used(
    conn: &mut SqliteConnection,
    token_hash: &[u8; 32],
    now: i64,
) -> Result<(), sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query!(
        r#"UPDATE oauth_refresh_tokens SET used_at = ? WHERE token_hash = ?"#,
        now,
        token_hash
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Keeps the newest [`RETIRED_REFRESH_KEPT`] retired refresh tokens of a grant.
pub async fn prune_retired_refresh(conn: &mut SqliteConnection, grant_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"DELETE FROM oauth_refresh_tokens
           WHERE grant_id = ? AND used_at IS NOT NULL AND token_hash NOT IN (
               SELECT token_hash FROM oauth_refresh_tokens
               WHERE grant_id = ? AND used_at IS NOT NULL
               ORDER BY used_at DESC, created_at DESC LIMIT ?)"#,
        grant_id,
        grant_id,
        RETIRED_REFRESH_KEPT
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// How long the access token a refresh replaced stays good (never past its own expiry).
pub const PREVIOUS_ACCESS_OVERLAP_MS: i64 = 5 * 60_000;

/// Puts a new access token into a grant, extends it and sets that token's scopes (a refresh); the
/// grant's own `scopes` stay as granted. The replaced access token keeps working for
/// [`PREVIOUS_ACCESS_OVERLAP_MS`] (or until it expires, if sooner).
pub async fn rotate_grant(
    conn: &mut SqliteConnection,
    grant_id: Uuid,
    access_hash: &[u8; 32],
    scopes: &str,
    now: i64,
    access_expires_at: i64,
    grant_expires_at: i64,
) -> Result<(), sqlx::Error> {
    let access_hash = access_hash.as_slice();
    let overlap_ends = now + PREVIOUS_ACCESS_OVERLAP_MS;
    // The replaced token keeps what both it and the refresh allow: it never gets wider.
    let replaced = sqlx::query_scalar!(
        r#"SELECT COALESCE(access_scopes, scopes) AS "scopes!: String" FROM api_tokens
           WHERE id = ? AND client_id IS NOT NULL"#,
        grant_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(replaced) = replaced else {
        return Ok(());
    };
    let new_scopes = loreforge_domain::agents::AgentScopes::from_stored(scopes);
    let prev_scopes = loreforge_domain::agents::AgentScopes::normalize(
        &loreforge_domain::agents::AgentScopes::from_stored(&replaced)
            .iter()
            .filter(|scope| new_scopes.has(*scope))
            .collect::<Vec<_>>(),
    )
    .to_json();
    sqlx::query!(
        r#"UPDATE api_tokens
           SET prev_token_hash = token_hash, prev_expires_at = MIN(expires_at, ?),
               prev_access_scopes = ?,
               token_hash = ?, access_scopes = ?, expires_at = ?, grant_expires_at = ?
           WHERE id = ? AND client_id IS NOT NULL"#,
        overlap_ends,
        prev_scopes,
        access_hash,
        scopes,
        access_expires_at,
        grant_expires_at,
        grant_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The grant and client behind an access or refresh token, for revocation.
#[derive(Debug)]
pub struct GrantRef {
    pub grant_id: Uuid,
    pub client_id: Uuid,
}

pub async fn find_grant_by_access(
    conn: &mut SqliteConnection,
    token_hash: &[u8; 32],
) -> Result<Option<GrantRef>, sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query_as!(
        GrantRef,
        r#"SELECT id AS "grant_id: Uuid", client_id AS "client_id!: Uuid"
           FROM api_tokens WHERE (token_hash = ? OR prev_token_hash = ?) AND client_id IS NOT NULL"#,
        token_hash,
        token_hash
    )
    .fetch_optional(conn)
    .await
}

/// Whether `token_hash` is, or was until recently, the access token of a grant, whatever its
/// expiry. An expired but known token is a client that has to refresh, not a guess.
pub async fn access_token_known(
    exec: impl SqliteExecutor<'_>,
    token_hash: &[u8; 32],
) -> Result<bool, sqlx::Error> {
    let token_hash = token_hash.as_slice();
    let found = sqlx::query_scalar!(
        r#"SELECT 1 AS "one!: i64" FROM api_tokens
           WHERE (token_hash = ? OR prev_token_hash = ?) AND client_id IS NOT NULL LIMIT 1"#,
        token_hash,
        token_hash
    )
    .fetch_optional(exec)
    .await?;
    Ok(found.is_some())
}

pub async fn find_grant_by_refresh(
    conn: &mut SqliteConnection,
    token_hash: &[u8; 32],
) -> Result<Option<GrantRef>, sqlx::Error> {
    let token_hash = token_hash.as_slice();
    sqlx::query_as!(
        GrantRef,
        r#"SELECT t.id AS "grant_id: Uuid", t.client_id AS "client_id!: Uuid"
           FROM oauth_refresh_tokens r JOIN api_tokens t ON t.id = r.grant_id
           WHERE r.token_hash = ? AND t.client_id IS NOT NULL"#,
        token_hash
    )
    .fetch_optional(conn)
    .await
}

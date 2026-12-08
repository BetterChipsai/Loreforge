//! Account use cases: creating accounts and signing people in.

use axum::http::header;
use loreforge_domain::accounts::{
    DisplayName, MeView, Role, SignedInWithKeyView, UserRecord, Username, project_me,
    project_signed_in_with_key,
};
use loreforge_domain::agents::{AgentScope, AgentScopes};
use loreforge_domain::viewer::Viewer;
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::agent::AgentActor;
use crate::app::AppState;
use crate::auth::recovery::RecoveryKey;
use crate::auth::tokens::Token;
use crate::auth::{AuthSession, session};
use crate::clock::{datetime, now_ms};
use crate::http::{ApiError, Reply};
use crate::repo::{api_tokens, modules, sessions, users};
use crate::services::actor::{ASSISTANT_NAME, ASSISTANT_TOKEN_ID, TokenRef};

/// A validated account to create. The password is already hashed, so the caller can hash it
/// before opening the write transaction (argon2 must not hold the single writer).
pub struct NewAccount {
    pub username: Username,
    pub display_name: DisplayName,
    pub role: Role,
    pub password_hash: String,
}

pub fn username_taken() -> ApiError {
    ApiError::conflict(
        "username_taken",
        "That username is already taken. Choose another one.",
    )
}

/// Inserts the account and its password inside the caller's transaction.
pub async fn insert_account(
    conn: &mut SqliteConnection,
    account: &NewAccount,
) -> Result<UserRecord, ApiError> {
    if users::username_taken(&mut *conn, account.username.as_str()).await? {
        return Err(username_taken());
    }
    let id = Uuid::now_v7();
    let now = now_ms();
    users::insert(
        &mut *conn,
        id,
        account.username.as_str(),
        account.display_name.as_str(),
        account.role,
        now,
    )
    .await?;
    users::set_password(&mut *conn, id, &account.password_hash, now).await?;
    if account.role == Role::Player {
        // The background job builds their search and feed (ADR-117).
        crate::services::derive::player_added(&mut *conn, now).await?;
    }
    Ok(UserRecord {
        id,
        username: account.username.as_str().to_owned(),
        display_name: account.display_name.as_str().to_owned(),
        role: account.role,
        active: true,
        created_at: datetime(now),
        last_seen_at: None,
    })
}

/// Loads a user as a domain record.
pub async fn load_user(
    conn: impl sqlx::SqliteExecutor<'_>,
    id: Uuid,
) -> Result<Option<UserRecord>, ApiError> {
    match users::find(conn, id).await? {
        None => Ok(None),
        Some(row) => row
            .into_record()
            .map(Some)
            .ok_or_else(|| ApiError::internal("user with an unknown role")),
    }
}

/// Opens the write transaction for a DM action and re-checks, under the write lock, that the actor
/// is still a signed-in, active DM. A demotion, deactivation or sign-out that committed while this
/// request waited for the writer then wins.
pub async fn begin_dm_write(
    state: &AppState,
    auth: &AuthSession,
) -> Result<sqlx::Transaction<'static, sqlx::Sqlite>, ApiError> {
    let mut tx = state.db.write().await?;
    let role = live_role(&mut tx, auth).await?;
    if role != Role::Dm {
        return Err(ApiError::forbidden());
    }
    Ok(tx)
}

/// Opens the write transaction for a change to the actor's own account, re-checking under the
/// write lock that their session is still live.
pub async fn begin_account_write(
    state: &AppState,
    auth: &AuthSession,
) -> Result<sqlx::Transaction<'static, sqlx::Sqlite>, ApiError> {
    let mut tx = state.db.write().await?;
    live_role(&mut tx, auth).await?;
    Ok(tx)
}

/// Opens the write transaction for an agent's write and re-checks, under the write lock, that its
/// token is still live, its owner is still an active DM and the token still holds `need` (and
/// `write`, for `publish`). Any failure is `None`: the caller answers exactly as for an unknown
/// tool, so a revoked, expired, demoted or under-scoped token learns nothing. Returns the
/// transaction, the token's name (for attributing revisions) and its scopes as they are now.
pub async fn begin_agent_write(
    state: &AppState,
    actor: &AgentActor,
    need: AgentScope,
) -> Result<Option<(sqlx::Transaction<'static, sqlx::Sqlite>, TokenRef, AgentScopes)>, ApiError> {
    let mut tx = state.db.write().await?;
    if !modules::agent_access_enabled(&mut *tx).await? {
        return Ok(None);
    }
    let Some(live) = api_tokens::find_live_by_id(&mut *tx, actor.token_id, state.clock.now_ms()).await?
    else {
        return Ok(None);
    };
    let scopes = AgentScopes::from_stored(&live.scopes);
    let allowed = Role::parse(&live.role) == Some(Role::Dm)
        && scopes.has(need)
        && (need != AgentScope::Publish || scopes.has(AgentScope::Write));
    if !allowed {
        return Ok(None);
    }
    Ok(Some((
        tx,
        TokenRef {
            id: actor.token_id,
            name: live.name,
        },
        scopes,
    )))
}

/// Opens the write transaction for the built-in assistant's write (ADR-150) and re-checks, under
/// the write lock and in this order: the session is live and its account active; it is the
/// actor's account and a DM right now (not the role the turn started with); the actor's scopes
/// hold `need` (and `write`, for `publish`). Any failure is `None`: the caller answers as for an
/// unknown tool and nothing is written. There is no token and no `agent_access` switch here; the
/// switch governs `/mcp` tokens only.
pub async fn begin_assistant_write(
    state: &AppState,
    actor: &AgentActor,
    session: &[u8; 32],
    need: AgentScope,
) -> Result<Option<(sqlx::Transaction<'static, sqlx::Sqlite>, TokenRef)>, ApiError> {
    let mut tx = state.db.write().await?;
    let Some(live) = sessions::find_active(&mut *tx, session, now_ms()).await? else {
        return Ok(None);
    };
    let allowed = live.user_id == actor.user_id
        && Role::parse(&live.role) == Some(Role::Dm)
        && actor.scopes.has(need)
        && (need != AgentScope::Publish || actor.scopes.has(AgentScope::Write));
    if !allowed {
        return Ok(None);
    }
    Ok(Some((
        tx,
        TokenRef {
            id: ASSISTANT_TOKEN_ID,
            name: ASSISTANT_NAME.to_owned(),
        },
    )))
}

/// Like [`begin_account_write`], also returning the role the actor has right now.
pub async fn begin_account_write_with_role(
    state: &AppState,
    auth: &AuthSession,
) -> Result<(sqlx::Transaction<'static, sqlx::Sqlite>, Role), ApiError> {
    let mut tx = state.db.write().await?;
    let role = live_role(&mut tx, auth).await?;
    Ok((tx, role))
}

async fn live_role(conn: &mut SqliteConnection, auth: &AuthSession) -> Result<Role, ApiError> {
    let row = sessions::find_active(&mut *conn, &auth.token_hash, now_ms())
        .await?
        .ok_or_else(ApiError::unauthenticated)?;
    Role::parse(&row.role).ok_or_else(|| ApiError::internal("user with an unknown role"))
}

/// The response after signing in: the user's own account plus the session cookie.
pub fn signed_in(state: &AppState, token: &Token, user: &UserRecord) -> Result<Reply<MeView>, ApiError> {
    let viewer = Viewer::new(user.id, user.role);
    let me = project_me(&viewer, user).map_err(|_| ApiError::internal("projecting own account"))?;
    Ok(Reply::ok(me).with_header(
        header::SET_COOKIE,
        session::set_cookie(&state.config, token.raw()),
    ))
}

/// The response after signing in as a DM who has just been given a recovery key (first-run setup,
/// or a reset with the old key): their account, the key to save, and the session cookie.
pub fn signed_in_with_key(
    state: &AppState,
    token: &Token,
    user: &UserRecord,
    key: &RecoveryKey,
) -> Result<Reply<SignedInWithKeyView>, ApiError> {
    let viewer = Viewer::new(user.id, user.role);
    let view = project_signed_in_with_key(&viewer, user, key.display().to_owned())
        .map_err(|_| ApiError::internal("projecting own account"))?;
    Ok(Reply::ok(view).no_store().with_header(
        header::SET_COOKIE,
        session::set_cookie(&state.config, token.raw()),
    ))
}

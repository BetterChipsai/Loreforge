//! OAuth 2.1 for `/mcp` (ADR-151): registering clients, checking authorization requests, issuing
//! codes, and exchanging codes and refresh tokens for access tokens. The HTTP shapes are in
//! `http::oauth` (the protocol endpoints) and `routes::oauth` (the consent screen's API).
//!
//! A grant is an `api_tokens` row with a client; everything after authentication is the same as
//! for a pasted token. All times come from `state.clock`, so tests can move them.

use loreforge_domain::accounts::Role;
use loreforge_domain::agents::{AgentScope, AgentScopes};
use loreforge_domain::oauth::{
    self as rules, MAX_REDIRECT_URIS, MAX_STATE_CHARS, OAuthConsentPreview, OAuthConsentReady,
    OAuthConsentRejected, OAuthSignedInAs,
};
use serde_json::Value;
use sqlx::SqliteConnection;
use url::Url;
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::AuthSession;
use crate::auth::tokens::{
    OAUTH_ACCESS_PREFIX, OAUTH_CODE_PREFIX, OAUTH_REFRESH_PREFIX, Token, parse_prefixed, prefixed_secret,
};
use crate::clock::{DAY_MS, HOUR_MS};
use crate::http::ApiError;
use crate::repo::oauth::{self, ClientRow, MAX_OAUTH_CLIENTS, MAX_OAUTH_GRANTS_PER_USER};
use crate::repo::{modules, users};
use crate::services::accounts::begin_account_write_with_role;

/// An authorization code works for a minute, once.
pub const CODE_TTL_MS: i64 = 60_000;
/// Used codes stay this long past expiry so a replay still revokes the grant it minted.
pub const CODE_RETAIN_MS: i64 = 10 * 60_000;
/// An access token works for an hour.
pub const ACCESS_TOKEN_TTL_MS: i64 = HOUR_MS;
/// A grant lasts 90 days from its last refresh.
pub const REFRESH_TTL_MS: i64 = 90 * DAY_MS;
/// A client nobody ever got a token for is forgotten after 30 days.
pub const UNUSED_CLIENT_TTL_MS: i64 = 30 * DAY_MS;

/// `GRANT_DAYS` of the domain must stay what [`REFRESH_TTL_MS`] says.
const _: () = assert!(rules::GRANT_DAYS as i64 * DAY_MS == REFRESH_TTL_MS);

// ---------------------------------------------------------------------------------------------
// Gates

/// Both gates of ADR-151: HTTPS (or loopback) and the Admin switch. `Ok(())` when OAuth is on.
pub async fn require_enabled(state: &AppState) -> Result<(), ApiError> {
    if !state.config.oauth_transport_ok() {
        return Err(ApiError::conflict(
            "oauth_unavailable",
            "Connecting apps needs this site to be served over HTTPS.",
        ));
    }
    if !modules::agent_access_enabled(&state.db.reader).await? {
        return Err(ApiError::conflict(
            "agent_access_disabled",
            "AI agent access is switched off. Ask your DM to turn it on.",
        ));
    }
    Ok(())
}

pub fn oauth_request_invalid() -> ApiError {
    ApiError::bad_request("oauth_request_invalid", "This connection link is not valid.")
}

// ---------------------------------------------------------------------------------------------
// Registration (RFC 7591)

/// A client registration that passed validation.
#[derive(Debug)]
pub struct Registration {
    pub name: String,
    pub redirect_uris: Vec<String>,
    pub grant_types: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum RegisterError {
    #[error("invalid redirect URI")]
    RedirectUri,
    #[error("invalid client metadata")]
    Metadata,
    #[error("the client table is full")]
    Full,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// A registered client, as answered to the registrant.
#[derive(Debug)]
pub struct Registered {
    pub id: Uuid,
    pub issued_at_secs: i64,
    pub name: String,
    pub redirect_uris: Vec<String>,
    pub grant_types: Vec<String>,
}

/// Checks the registration document. Unknown fields are ignored. `token_endpoint_auth_method` is
/// not looked at: every client is public, and the answer says `none` whatever was asked (D5).
pub fn parse_registration(body: &Value) -> Result<Registration, RegisterError> {
    let object = body.as_object().ok_or(RegisterError::Metadata)?;

    let uris = object
        .get("redirect_uris")
        .and_then(Value::as_array)
        .ok_or(RegisterError::RedirectUri)?;
    if uris.is_empty() || uris.len() > MAX_REDIRECT_URIS {
        return Err(RegisterError::RedirectUri);
    }
    let mut redirect_uris: Vec<String> = Vec::new();
    for uri in uris {
        let uri = uri.as_str().ok_or(RegisterError::RedirectUri)?;
        rules::validate_redirect_uri(uri).map_err(|_| RegisterError::RedirectUri)?;
        if !redirect_uris.iter().any(|known| known == uri) {
            redirect_uris.push(uri.to_owned());
        }
    }

    let name = match object.get("client_name") {
        None | Some(Value::Null) => rules::UNNAMED_APP.to_owned(),
        Some(Value::String(name)) => rules::sanitize_client_name(name),
        Some(_) => return Err(RegisterError::Metadata),
    };

    let grant_types = match object.get("grant_types") {
        None | Some(Value::Null) => vec!["authorization_code".to_owned(), "refresh_token".to_owned()],
        Some(Value::Array(types)) => {
            let mut listed: Vec<String> = Vec::new();
            for kind in types {
                let kind = kind.as_str().ok_or(RegisterError::Metadata)?;
                if !matches!(kind, "authorization_code" | "refresh_token") {
                    return Err(RegisterError::Metadata);
                }
                if !listed.iter().any(|known| known == kind) {
                    listed.push(kind.to_owned());
                }
            }
            if !listed.iter().any(|kind| kind == "authorization_code") {
                return Err(RegisterError::Metadata);
            }
            listed
        }
        Some(_) => return Err(RegisterError::Metadata),
    };

    match object.get("response_types") {
        None | Some(Value::Null) => {}
        Some(Value::Array(types)) if types.len() == 1 && types[0] == "code" => {}
        Some(_) => return Err(RegisterError::Metadata),
    }

    match object.get("scope") {
        None | Some(Value::Null) => {}
        Some(Value::String(scope)) => {
            rules::parse_scope_param(scope).map_err(|_| RegisterError::Metadata)?;
        }
        Some(_) => return Err(RegisterError::Metadata),
    }

    Ok(Registration {
        name,
        redirect_uris,
        grant_types,
    })
}

/// Stores a client. At the cap it first evicts a client that never had a token issued (and is
/// over an hour old), then one without a grant; never one with a grant or a young one.
pub async fn register(state: &AppState, registration: Registration) -> Result<Registered, RegisterError> {
    register_with_cap(state, registration, MAX_OAUTH_CLIENTS).await
}

pub async fn register_with_cap(
    state: &AppState,
    registration: Registration,
    cap: i64,
) -> Result<Registered, RegisterError> {
    let now = state.clock.now_ms();
    let id = Uuid::now_v7();
    let uris_json =
        serde_json::to_string(&registration.redirect_uris).map_err(|_| RegisterError::Metadata)?;
    let mut tx = state.db.write().await?;
    while oauth::count_clients(&mut *tx).await? >= cap {
        if !oauth::evict_one_client(&mut tx, now).await? {
            return Err(RegisterError::Full);
        }
    }
    oauth::insert_client(&mut tx, id, &registration.name, &uris_json, now).await?;
    tx.commit().await?;
    Ok(Registered {
        id,
        issued_at_secs: now / 1000,
        name: registration.name,
        redirect_uris: registration.redirect_uris,
        grant_types: registration.grant_types,
    })
}

// ---------------------------------------------------------------------------------------------
// Authorization requests

/// A client id as the protocol writes it: a hyphenated UUID.
pub fn parse_client_id(raw: &str) -> Option<Uuid> {
    if raw.len() != 36 {
        return None;
    }
    Uuid::parse_str(raw).ok()
}

/// A client that exists and is not an unused one past its 30 days.
async fn find_usable_client(
    conn: &mut SqliteConnection,
    id: Uuid,
    now: i64,
) -> Result<Option<ClientRow>, sqlx::Error> {
    Ok(oauth::find_client(&mut *conn, id)
        .await?
        .filter(|client| client.last_used_at.is_some() || client.created_at + UNUSED_CLIENT_TTL_MS > now))
}

/// An authorization request that passed every check.
#[derive(Debug)]
pub struct ValidRequest {
    pub client: ClientRow,
    /// The URI to return to: the registered one, or a loopback variation of its port.
    pub redirect_uri: String,
    pub code_challenge: String,
    pub state: Option<String>,
    pub requested_scopes: Vec<AgentScope>,
    pub resource: String,
}

/// What an authorization request came to.
#[derive(Debug)]
pub enum Validated {
    Ready(Box<ValidRequest>),
    /// The client and redirect URI are good, something else is not: the client is sent an error.
    Rejected(OAuthConsentRejected),
}

/// The redirect carrying an error (RFC 6749 4.1.2.1, with `iss` from RFC 9207).
fn error_redirect(
    config: &crate::config::Config,
    redirect_uri: &str,
    error: &str,
    state: Option<&str>,
) -> Option<String> {
    let mut params: Vec<(&str, &str)> = vec![("error", error)];
    if let Some(state) = state {
        params.push(("state", state));
    }
    params.push(("iss", config.issuer()));
    rules::build_redirect(redirect_uri, &params)
}

fn once<'a>(pairs: &'a [(String, String)], key: &str) -> Result<Option<&'a str>, ()> {
    let mut found = pairs.iter().filter(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let first = found.next();
    if found.next().is_some() {
        Err(())
    } else {
        Ok(first)
    }
}

/// Checks the query string of an authorization request, in this order: the client and the exact
/// redirect URI (failing either is `oauth_request_invalid` and never redirects), then the rest
/// (failing is [`Validated::Rejected`]). Both gates must have been checked.
pub async fn validate_authorization_request(
    state: &AppState,
    conn: &mut SqliteConnection,
    query: &str,
    now: i64,
) -> Result<Validated, ApiError> {
    let query = query.strip_prefix('?').unwrap_or(query);
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    let client_id = once(&pairs, "client_id")
        .ok()
        .flatten()
        .and_then(parse_client_id)
        .ok_or_else(oauth_request_invalid)?;
    let client = find_usable_client(conn, client_id, now)
        .await?
        .ok_or_else(oauth_request_invalid)?;
    let requested_uri = once(&pairs, "redirect_uri")
        .ok()
        .flatten()
        .ok_or_else(oauth_request_invalid)?;
    let registered: Vec<String> = serde_json::from_str(&client.redirect_uris).map_err(ApiError::internal)?;
    if !registered
        .iter()
        .any(|known| rules::redirect_matches(known, requested_uri))
    {
        return Err(oauth_request_invalid());
    }
    let redirect_uri = requested_uri.to_owned();
    let redirect_url = Url::parse(&redirect_uri).map_err(|_| oauth_request_invalid())?;
    let redirect_host = rules::redirect_host(&redirect_url);

    let state_param = once(&pairs, "state");
    let echoed_state = state_param
        .ok()
        .flatten()
        .filter(|value| rules::is_acceptable_state(value));

    let reject = |error: &'static str| -> Result<Validated, ApiError> {
        let redirect_url = error_redirect(&state.config, &redirect_uri, error, echoed_state)
            .ok_or_else(oauth_request_invalid)?;
        Ok(Validated::Rejected(OAuthConsentRejected {
            error: error.to_owned(),
            client_name: client.name.clone(),
            redirect_host: redirect_host.clone(),
            redirect_url,
        }))
    };

    // Any known parameter given twice, or a state that cannot be echoed.
    let duplicated = [
        "response_type",
        "code_challenge",
        "code_challenge_method",
        "scope",
        "resource",
    ]
    .iter()
    .any(|key| once(&pairs, key).is_err());
    let bad_state = match state_param {
        Err(()) => true,
        Ok(Some(value)) => value.chars().count() > MAX_STATE_CHARS || value.chars().any(char::is_control),
        Ok(None) => false,
    };
    if duplicated || bad_state {
        return reject("invalid_request");
    }
    let get = |key: &str| once(&pairs, key).ok().flatten();

    match get("response_type") {
        None => return reject("invalid_request"),
        Some("code") => {}
        Some(_) => return reject("unsupported_response_type"),
    }
    let challenge = get("code_challenge").filter(|value| rules::is_valid_code_challenge(value));
    let Some(challenge) = challenge else {
        return reject("invalid_request");
    };
    if get("code_challenge_method") != Some("S256") {
        return reject("invalid_request");
    }
    let canonical = state.config.mcp_resource();
    if let Some(resource) = get("resource")
        && !rules::resource_matches(resource, &canonical)
    {
        return reject("invalid_target");
    }
    let requested_scopes = match get("scope") {
        None => Vec::new(),
        Some(scope) => match rules::parse_scope_param(scope) {
            Ok(scopes) => scopes,
            Err(_) => return reject("invalid_scope"),
        },
    };

    Ok(Validated::Ready(Box::new(ValidRequest {
        client,
        redirect_uri,
        code_challenge: challenge.to_owned(),
        state: echoed_state.map(str::to_owned),
        requested_scopes,
        resource: canonical,
    })))
}

/// Whether `user` already holds the most grants allowed and none of them is this client's.
async fn at_grant_limit(conn: &mut SqliteConnection, user: Uuid, client: Uuid) -> Result<bool, sqlx::Error> {
    let held = oauth::count_grants_for_user(&mut *conn, user).await?;
    if held < MAX_OAUTH_GRANTS_PER_USER {
        return Ok(false);
    }
    let same: i64 = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!: i64" FROM api_tokens WHERE user_id = ? AND client_id = ?"#,
        user,
        client
    )
    .fetch_one(conn)
    .await?;
    Ok(same == 0)
}

fn grant_limit_error() -> ApiError {
    ApiError::conflict(
        "oauth_grant_limit",
        "You already have 20 connected apps. Revoke one under Account, AI agents, then connect again.",
    )
}

/// The consent screen's data for a raw authorization query.
pub async fn preview(
    state: &AppState,
    auth: &AuthSession,
    query: &str,
) -> Result<OAuthConsentPreview, ApiError> {
    require_enabled(state).await?;
    let now = state.clock.now_ms();
    let mut conn = state.db.reader.acquire().await?;
    match validate_authorization_request(state, &mut conn, query, now).await? {
        Validated::Rejected(rejected) => Ok(OAuthConsentPreview::Rejected(rejected)),
        Validated::Ready(request) => {
            if at_grant_limit(&mut conn, auth.user_id, request.client.id).await? {
                return Err(grant_limit_error());
            }
            let url = Url::parse(&request.redirect_uri).map_err(ApiError::internal)?;
            Ok(OAuthConsentPreview::Ready(OAuthConsentReady {
                client_name: request.client.name.clone(),
                redirect_uri: request.redirect_uri.clone(),
                redirect_host: rules::redirect_host(&url),
                redirect_is_loopback: rules::is_loopback_host(&url),
                resource: request.resource.clone(),
                signed_in_as: OAuthSignedInAs {
                    username: auth.username.clone(),
                    display_name: auth.display_name.clone(),
                    role: auth.role,
                },
                requested_scopes: request
                    .requested_scopes
                    .iter()
                    .copied()
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect(),
                allowed_scopes: rules::allowed_scopes(auth.role),
                default_scopes: vec![AgentScope::Read],
                grant_days: rules::GRANT_DAYS,
            }))
        }
    }
}

/// The person said no: the redirect carrying `access_denied`.
pub async fn deny(state: &AppState, query: &str) -> Result<String, ApiError> {
    require_enabled(state).await?;
    let now = state.clock.now_ms();
    let mut conn = state.db.reader.acquire().await?;
    match validate_authorization_request(state, &mut conn, query, now).await? {
        Validated::Rejected(_) => Err(oauth_request_invalid()),
        Validated::Ready(request) => error_redirect(
            &state.config,
            &request.redirect_uri,
            "access_denied",
            request.state.as_deref(),
        )
        .ok_or_else(oauth_request_invalid),
    }
}

/// The person said yes with `scopes`: stores a code and returns the redirect carrying it. The
/// session, the role, the gates and the client are checked again under the write lock.
pub async fn approve(
    state: &AppState,
    auth: &AuthSession,
    query: &str,
    scopes: &AgentScopes,
    scope_refused: fn() -> ApiError,
) -> Result<String, ApiError> {
    require_enabled(state).await?;
    scopes.permits_role(auth.role).map_err(|_| scope_refused())?;
    let now = state.clock.now_ms();
    let (mut tx, live_role) = begin_account_write_with_role(state, auth).await?;
    scopes.permits_role(live_role).map_err(|_| scope_refused())?;
    require_enabled_in(state, &mut tx).await?;
    let request = match validate_authorization_request(state, &mut tx, query, now).await? {
        Validated::Ready(request) => request,
        Validated::Rejected(_) => return Err(oauth_request_invalid()),
    };
    if at_grant_limit(&mut tx, auth.user_id, request.client.id).await? {
        return Err(grant_limit_error());
    }
    let token = Token::generate();
    oauth::delete_stale_codes_for_user(&mut tx, auth.user_id, now - CODE_RETAIN_MS).await?;
    oauth::insert_code(
        &mut tx,
        &token.hash(),
        request.client.id,
        auth.user_id,
        &request.redirect_uri,
        &scopes.to_json(),
        &request.code_challenge,
        &request.resource,
        now,
        now + CODE_TTL_MS,
    )
    .await?;
    tx.commit().await?;
    let code = prefixed_secret(OAUTH_CODE_PREFIX, &token);
    let mut params: Vec<(&str, &str)> = vec![("code", &code)];
    if let Some(echo) = request.state.as_deref() {
        params.push(("state", echo));
    }
    params.push(("iss", state.config.issuer()));
    rules::build_redirect(&request.redirect_uri, &params).ok_or_else(oauth_request_invalid)
}

/// The gates, read on the writer's own connection.
async fn require_enabled_in(state: &AppState, conn: &mut SqliteConnection) -> Result<(), ApiError> {
    if !state.config.oauth_transport_ok() {
        return Err(ApiError::conflict(
            "oauth_unavailable",
            "Connecting apps needs this site to be served over HTTPS.",
        ));
    }
    if !modules::agent_access_enabled(conn).await? {
        return Err(ApiError::conflict(
            "agent_access_disabled",
            "AI agent access is switched off. Ask your DM to turn it on.",
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The token endpoint (RFC 6749, 7636, 8707)

/// Why a token request failed. The HTTP layer picks the status and the OAuth error code.
#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    #[error("invalid_request")]
    InvalidRequest,
    #[error("invalid_client")]
    InvalidClient,
    #[error("invalid_grant")]
    InvalidGrant,
    /// A retired refresh token or a used code was presented: `invalid_grant` like any bad grant,
    /// but of a token that exists, so it is not counted as a guess against the caller's address.
    #[error("invalid_grant")]
    Retired,
    #[error("invalid_scope")]
    InvalidScope,
    #[error("invalid_target")]
    InvalidTarget,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// The secrets of a new token pair, shown once.
#[derive(Debug)]
pub struct Issued {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in_secs: i64,
    pub scope: String,
}

pub struct CodeRequest<'a> {
    pub client_id: &'a str,
    pub code: &'a str,
    pub redirect_uri: &'a str,
    pub code_verifier: &'a str,
    pub resource: Option<&'a str>,
}

pub struct RefreshRequest<'a> {
    pub client_id: &'a str,
    pub refresh_token: &'a str,
    pub scope: Option<&'a str>,
    pub resource: Option<&'a str>,
}

/// The scopes a grant may hold for an owner with `role`: what was stored, or read only when the
/// owner is no longer a DM.
fn fold_role(stored: &AgentScopes, role: &str) -> AgentScopes {
    match Role::parse(role) {
        Some(role) if stored.permits_role(role).is_ok() => stored.clone(),
        _ => AgentScopes::read_only(),
    }
}

fn check_resource(state: &AppState, supplied: Option<&str>) -> Result<(), TokenError> {
    match supplied {
        Some(value) if !rules::resource_matches(value, &state.config.mcp_resource()) => {
            Err(TokenError::InvalidTarget)
        }
        _ => Ok(()),
    }
}

/// Puts a fresh access and refresh token behind a grant. Used by both grant types.
struct Minted {
    access: Token,
    refresh: Token,
}

fn issued(minted: &Minted, scopes: &AgentScopes) -> Issued {
    Issued {
        access_token: prefixed_secret(OAUTH_ACCESS_PREFIX, &minted.access),
        refresh_token: prefixed_secret(OAUTH_REFRESH_PREFIX, &minted.refresh),
        expires_in_secs: ACCESS_TOKEN_TTL_MS / 1000,
        scope: rules::scope_string(scopes),
    }
}

/// Exchanges an authorization code (with its PKCE verifier) for a grant. The code is marked used
/// before anything else is checked, and that mark is kept even when a check fails, so one
/// presented code allows one verifier guess. Presenting a used code revokes the grant it made.
pub async fn exchange_code(state: &AppState, request: CodeRequest<'_>) -> Result<Issued, TokenError> {
    let client_id = parse_client_id(request.client_id).ok_or(TokenError::InvalidClient)?;
    let code_hash = parse_prefixed(OAUTH_CODE_PREFIX, request.code).ok_or(TokenError::InvalidGrant)?;
    if !rules::is_valid_code_verifier(request.code_verifier) {
        return Err(TokenError::InvalidRequest);
    }
    let now = state.clock.now_ms();
    let mut tx = state.db.write().await?;
    if find_usable_client(&mut tx, client_id, now).await?.is_none() {
        return Err(TokenError::InvalidClient);
    }
    let Some(code) = oauth::find_code(&mut tx, &code_hash).await? else {
        return Err(TokenError::InvalidGrant);
    };
    if code.used_at.is_some() {
        if let Some(grant) = code.grant_id {
            oauth::delete_grant(&mut tx, grant).await?;
        }
        tx.commit().await?;
        return Err(TokenError::InvalidGrant);
    }
    oauth::mark_code_used(&mut tx, &code_hash, now).await?;
    match redeem(state, &mut tx, now, &code, client_id, &code_hash, &request).await {
        Ok(issued) => {
            tx.commit().await?;
            Ok(issued)
        }
        Err(TokenError::Db(err)) => Err(TokenError::Db(err)),
        Err(failure) => {
            tx.commit().await?;
            Err(failure)
        }
    }
}

async fn redeem(
    state: &AppState,
    conn: &mut SqliteConnection,
    now: i64,
    code: &oauth::CodeRow,
    client_id: Uuid,
    code_hash: &[u8; 32],
    request: &CodeRequest<'_>,
) -> Result<Issued, TokenError> {
    if now >= code.expires_at
        || client_id != code.client_id
        || request.redirect_uri != code.redirect_uri
        || !rules::pkce_matches(&code.code_challenge, request.code_verifier)
    {
        return Err(TokenError::InvalidGrant);
    }
    check_resource(state, request.resource)?;
    if request.resource.is_none() && code.resource != state.config.mcp_resource() {
        return Err(TokenError::InvalidGrant);
    }
    let Some(client) = oauth::find_client(&mut *conn, client_id).await? else {
        return Err(TokenError::InvalidClient);
    };
    let Some(owner) = users::find(&mut *conn, code.user_id)
        .await?
        .filter(|user| user.active)
    else {
        return Err(TokenError::InvalidGrant);
    };
    if !state.config.oauth_transport_ok() || !modules::agent_access_enabled(&mut *conn).await? {
        return Err(TokenError::InvalidGrant);
    }
    let scopes = fold_role(&AgentScopes::from_stored(&code.scopes), &owner.role);

    // Connecting again replaces this client's earlier grant; nothing else is ever evicted.
    // Count what stays first: a refusal must not have deleted the grant it would have replaced.
    if oauth::count_grants_of_other_clients(&mut *conn, owner.id, client.id).await?
        >= MAX_OAUTH_GRANTS_PER_USER
    {
        return Err(TokenError::InvalidGrant);
    }
    oauth::delete_grants_of_client_for_user(&mut *conn, owner.id, client.id).await?;
    let minted = Minted {
        access: Token::generate(),
        refresh: Token::generate(),
    };
    let grant_id = Uuid::now_v7();
    oauth::insert_grant(
        &mut *conn,
        grant_id,
        owner.id,
        &client.name,
        &minted.access.hash(),
        &scopes.to_json(),
        client.id,
        &code.resource,
        now,
        now + ACCESS_TOKEN_TTL_MS,
        now + REFRESH_TTL_MS,
    )
    .await?;
    oauth::insert_refresh(
        &mut *conn,
        &minted.refresh.hash(),
        grant_id,
        now,
        now + REFRESH_TTL_MS,
    )
    .await?;
    oauth::set_code_grant(&mut *conn, code_hash, grant_id).await?;
    oauth::touch_client(&mut *conn, client.id, now).await?;
    Ok(issued(&minted, &scopes))
}

/// Exchanges a refresh token for a new pair. The presented token is retired and the grant's
/// access token replaced in place (the grant keeps its id; the replaced access token works for a
/// few more minutes, so parallel workers that still hold it do not fail). Presenting a retired token revokes
/// the whole grant: strict rotation with no grace window (ADR-151).
pub async fn refresh(state: &AppState, request: RefreshRequest<'_>) -> Result<Issued, TokenError> {
    let client_id = parse_client_id(request.client_id).ok_or(TokenError::InvalidClient)?;
    // A value that is not a refresh token of ours is a bad grant (RFC 6749 5.2), not a bad request.
    let hash = parse_prefixed(OAUTH_REFRESH_PREFIX, request.refresh_token).ok_or(TokenError::InvalidGrant)?;
    let narrowed = match request.scope.filter(|scope| !scope.trim().is_empty()) {
        None => None,
        Some(scope) => Some(rules::parse_scope_param(scope).map_err(|_| TokenError::InvalidScope)?),
    };
    let now = state.clock.now_ms();
    let mut tx = state.db.write().await?;
    if find_usable_client(&mut tx, client_id, now).await?.is_none() {
        return Err(TokenError::InvalidClient);
    }
    let Some(row) = oauth::find_refresh(&mut tx, &hash).await? else {
        return Err(TokenError::InvalidGrant);
    };
    // A retired token ends the grant even when its own expiry has passed (only the newest few
    // retired tokens are kept, so this holds for those).
    if row.used_at.is_some() {
        oauth::delete_grant(&mut tx, row.grant_id).await?;
        tx.commit().await?;
        return Err(TokenError::Retired);
    }
    if row.grant_expires_at <= now || row.refresh_expires_at <= now {
        return Err(TokenError::InvalidGrant);
    }
    if row.client_id != client_id {
        return Err(TokenError::InvalidGrant);
    }
    check_resource(state, request.resource)?;
    // A changed PUBLIC_URL strands the grant: /mcp would refuse every token it gets.
    if row.resource != state.config.mcp_resource() {
        return Err(TokenError::InvalidGrant);
    }
    if !row.owner_active
        || !state.config.oauth_transport_ok()
        || !modules::agent_access_enabled(&mut *tx).await?
    {
        return Err(TokenError::InvalidGrant);
    }
    let stored = AgentScopes::from_stored(&row.scopes);
    let scopes = match narrowed {
        None => stored,
        Some(wanted) => {
            if wanted.iter().any(|scope| !stored.has(*scope)) {
                return Err(TokenError::InvalidScope);
            }
            AgentScopes::normalize(&wanted)
        }
    };
    let scopes = fold_role(&scopes, &row.owner_role);
    let minted = Minted {
        access: Token::generate(),
        refresh: Token::generate(),
    };
    oauth::mark_refresh_used(&mut tx, &hash, now).await?;
    oauth::insert_refresh(
        &mut tx,
        &minted.refresh.hash(),
        row.grant_id,
        now,
        now + REFRESH_TTL_MS,
    )
    .await?;
    oauth::rotate_grant(
        &mut tx,
        row.grant_id,
        &minted.access.hash(),
        &scopes.to_json(),
        now,
        now + ACCESS_TOKEN_TTL_MS,
        now + REFRESH_TTL_MS,
    )
    .await?;
    oauth::prune_retired_refresh(&mut tx, row.grant_id).await?;
    oauth::touch_client(&mut tx, row.client_id, now).await?;
    tx.commit().await?;
    Ok(issued(&minted, &scopes))
}

/// RFC 7009: revokes the grant behind a live access or refresh token that belongs to
/// `client_id`. Anything else changes nothing; the caller answers the same either way.
pub async fn revoke(state: &AppState, client_id: &str, token: &str) -> Result<(), sqlx::Error> {
    let Some(client_id) = parse_client_id(client_id) else {
        return Ok(());
    };
    let mut tx = state.db.write().await?;
    let found = if let Some(hash) = parse_prefixed(OAUTH_ACCESS_PREFIX, token) {
        oauth::find_grant_by_access(&mut tx, &hash).await?
    } else if let Some(hash) = parse_prefixed(OAUTH_REFRESH_PREFIX, token) {
        oauth::find_grant_by_refresh(&mut tx, &hash).await?
    } else {
        None
    };
    if let Some(grant) = found.filter(|grant| grant.client_id == client_id) {
        oauth::delete_grant(&mut tx, grant.grant_id).await?;
        tx.commit().await?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn registrations_are_validated() {
        let ok = parse_registration(&json!({
            "redirect_uris": ["https://a.example/cb", "https://a.example/cb"],
            "client_name": "  My\u{202E} app ",
            "token_endpoint_auth_method": "client_secret_basic",
            "logo_uri": "https://x.example/logo.png",
            "unknown": 1
        }))
        .unwrap();
        assert_eq!(ok.redirect_uris, vec!["https://a.example/cb"]);
        assert_eq!(ok.name, "My app");
        assert_eq!(ok.grant_types, vec!["authorization_code", "refresh_token"]);

        let refused = |body: Value| parse_registration(&body).unwrap_err();
        assert!(matches!(refused(json!({})), RegisterError::RedirectUri));
        assert!(matches!(
            refused(json!({"redirect_uris": []})),
            RegisterError::RedirectUri
        ));
        assert!(matches!(
            refused(json!({"redirect_uris": ["http://evil.example/cb"]})),
            RegisterError::RedirectUri
        ));
        let six: Vec<String> = (0..6).map(|n| format!("https://a.example/{n}")).collect();
        assert!(matches!(
            refused(json!({"redirect_uris": six})),
            RegisterError::RedirectUri
        ));
        let base = |extra: (&str, Value)| {
            let mut body = json!({"redirect_uris": ["https://a.example/cb"]});
            body[extra.0] = extra.1;
            body
        };
        for bad in [
            base(("grant_types", json!(["implicit"]))),
            base(("grant_types", json!(["refresh_token"]))),
            base(("grant_types", json!("authorization_code"))),
            base(("response_types", json!(["token"]))),
            base(("scope", json!("read admin"))),
            base(("client_name", json!(5))),
        ] {
            assert!(matches!(refused(bad), RegisterError::Metadata));
        }
        assert!(matches!(refused(json!([1])), RegisterError::Metadata));
        let unnamed =
            parse_registration(&json!({"redirect_uris": ["https://a.example/cb"], "client_name": ""}));
        assert_eq!(unnamed.unwrap().name, "Unnamed app");
    }

    #[test]
    fn client_ids_must_be_hyphenated_uuids() {
        let id = Uuid::now_v7();
        assert_eq!(parse_client_id(&id.to_string()), Some(id));
        assert_eq!(parse_client_id(&id.simple().to_string()), None);
        assert_eq!(parse_client_id("nope"), None);
        assert_eq!(parse_client_id(""), None);
    }

    #[test]
    fn a_demoted_owner_keeps_read_only() {
        let stored = AgentScopes::normalize(&[AgentScope::Publish]);
        assert_eq!(fold_role(&stored, "dm").to_json(), stored.to_json());
        assert_eq!(
            fold_role(&stored, "player").to_json(),
            AgentScopes::read_only().to_json()
        );
        assert_eq!(
            fold_role(&stored, "weird").to_json(),
            AgentScopes::read_only().to_json()
        );
    }
}

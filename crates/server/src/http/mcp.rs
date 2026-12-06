//! The `/mcp` endpoint (ADR-144): the MCP streamable-HTTP transport behind bearer-token
//! authentication. Only here may routes be registered by hand; the tools themselves live in
//! `crate::agent` and answer with projected data only.
//!
//! The transport runs stateless: every POST is one JSON-RPC exchange answered as plain JSON, so
//! there are no sessions to hold, GET and DELETE are 405 and nothing streams.
//!
//! Authentication is the `Authorization: Bearer …` header and nothing else (a pasted `lf_` token or
//! an OAuth `lfo_` access token, ADR-151): the cookie is never read here and a token is never read
//! anywhere else, so neither can stand in for the other (and CSRF cannot apply, as no credential is
//! sent by the browser on its own).

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use loreforge_domain::accounts::Role;
use loreforge_domain::agents::{AgentScopes, AgentToolSet};
use loreforge_domain::brand::brand;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use super::ApiError;
use crate::agent::AgentActor;
use crate::app::AppState;
use crate::auth::limits::ClientIp;
use crate::auth::tokens::{BearerKind, parse_bearer};
use crate::mcp::LoreforgeMcp;
use crate::repo::oauth as oauth_repo;
use crate::repo::{api_tokens, modules};

/// JSON-RPC requests are small.
const MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// How long a request waits for the writer to record a token's use before skipping that.
const TOUCH_WRITER_WAIT: Duration = Duration::from_millis(50);

type Service = StreamableHttpService<LoreforgeMcp, NeverSessionManager>;

/// The hosts the endpoint answers to: the public address (with and without its port) and loopback.
/// rmcp refuses any other `Host` header, which closes DNS rebinding.
fn allowed_hosts(state: &AppState) -> Vec<String> {
    let mut hosts: Vec<String> = ["localhost", "127.0.0.1", "::1"].map(str::to_owned).into();
    if let Some(host) = state.config.public_url.host_str() {
        hosts.push(host.trim_matches(['[', ']']).to_owned());
        if let Some(port) = state.config.public_url.port_or_known_default() {
            hosts.push(format!("{host}:{port}"));
        }
    }
    hosts
}

fn service(state: &AppState) -> Service {
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_allowed_hosts(allowed_hosts(state))
        // Checked only when a request carries an Origin (browsers do; agents don't).
        .with_allowed_origins([state.config.public_origin.clone()])
        .with_max_request_body_bytes(MAX_REQUEST_BYTES)
        .with_cancellation_token(state.shutdown.child_token());
    let handler_state = state.clone();
    StreamableHttpService::new(
        move || Ok(LoreforgeMcp::new(handler_state.clone())),
        Arc::new(NeverSessionManager::default()),
        config,
    )
}

/// `/mcp`, behind the bearer-token check. Merge it into the application router.
pub fn router(state: &AppState) -> Router<AppState> {
    let service = service(state);
    #[allow(clippy::disallowed_methods)]
    Router::new()
        .route(
            "/mcp",
            any(move |request: Request| {
                let service = service.clone();
                async move { endpoint(&service, request).await }
            })
            .layer(axum::middleware::from_fn_with_state(state.clone(), authenticate))
            // Outermost, so the 401, 404, 405 and 429 answers carry it too.
            .layer(axum::middleware::map_response(no_store)),
        )
        .route("/mcp/{*rest}", any(super::error::api_not_found))
}

async fn endpoint(service: &Service, request: Request) -> Response {
    if request.method() != Method::POST {
        let mut response = ApiError::method_not_allowed().into_response();
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("POST"));
        return response;
    }
    service.handle(request).await.map(Body::new)
}

async fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The `WWW-Authenticate` challenge, naming the product. Where OAuth is on (ADR-151) it also
/// points at the protected-resource metadata, and says `invalid_token` when a bearer credential
/// was presented and failed. Where it is off the challenge is the plain one, for every failure.
fn challenge(state: &AppState, failed_credential: bool) -> HeaderValue {
    let realm: String = brand()
        .product_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-')
        .collect();
    let mut value = format!("Bearer realm=\"{realm}\"");
    if state.config.oauth_transport_ok() {
        value.push_str(&format!(", resource_metadata=\"{}\"", state.config.prm_url()));
        if failed_credential {
            value.push_str(", error=\"invalid_token\"");
        }
    }
    HeaderValue::from_str(&value).unwrap_or_else(|_| HeaderValue::from_static("Bearer"))
}

fn unauthorized(state: &AppState, failed_credential: bool) -> Response {
    let mut response = ApiError::unauthenticated().into_response();
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, challenge(state, failed_credential));
    response
}

/// The secret from a single `Authorization: Bearer <secret>` header.
fn bearer(request: &Request) -> Option<&str> {
    let mut values = request.headers().get_all(header::AUTHORIZATION).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    let (scheme, secret) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then_some(secret.trim())
}

/// Switch off: 404. No token, a malformed, unknown, expired or deactivated one: a 401 for each (with
/// OAuth on the challenge differs only by `error="invalid_token"`, present when a bearer was
/// presented), and each failure counts against the caller's address (in a bucket apart from sign-in's), except an
/// expired OAuth access token of a grant that exists: that is a client about to refresh. Otherwise the token's owner, with
/// their role as it is now, is handed to the tools as an [`AgentActor`].
async fn authenticate(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    if !modules::agent_access_enabled(&state.db.reader).await? {
        return Err(ApiError::not_found());
    }
    let now = state.clock.now_ms();
    let presented = bearer(&request);
    let parsed = presented.and_then(parse_bearer);
    let token = match parsed {
        Some((kind, hash)) => api_tokens::find_active(&state.db.reader, &hash, now)
            .await?
            // The prefix and the row must agree, and an OAuth token is good only for this
            // instance's /mcp: otherwise one kind's body would work under the other's prefix.
            .filter(|token| match kind {
                BearerKind::Manual => token.client_id.is_none(),
                BearerKind::OAuth => {
                    token.client_id.is_some()
                        && token.resource.as_deref() == Some(state.config.mcp_resource().as_str())
                }
            }),
        None => None,
    };
    let Some(token) = token else {
        // An OAuth access token of a grant that exists (it has only expired) is a client that is
        // about to refresh, not a guess: it gets the plain challenge and costs nothing, so a
        // shared address full of such clients cannot turn the refresh trigger into a 429.
        if let Some((BearerKind::OAuth, hash)) = parsed
            && oauth_repo::access_token_known(&state.db.reader, &hash).await?
        {
            return Ok(unauthorized(&state, true));
        }
        state.limits.check_agent_failure(ip)?;
        return Ok(unauthorized(&state, presented.is_some()));
    };
    let role =
        Role::parse(&token.role).ok_or_else(|| ApiError::internal("token owner with an unknown role"))?;
    let tool_set = AgentToolSet::parse(&token.tool_set)
        .ok_or_else(|| ApiError::internal("token with an unknown tool set"))?;
    state.limits.check_token(token.id, token.user_id)?;

    // Record the use at most once a minute; a busy writer just skips it for now.
    if token
        .last_used_at
        .is_none_or(|at| now - at >= api_tokens::TOUCH_INTERVAL_MS || now < at)
        && let Ok(Ok(mut conn)) = tokio::time::timeout(TOUCH_WRITER_WAIT, state.db.writer.acquire()).await
        && let Err(err) = api_tokens::touch_last_used(&mut conn, token.id, now).await
    {
        tracing::warn!(error = %err, "could not record the use of an agent token");
    }

    // A demoted owner keeps the row's scopes, so fold the role in: write scopes belong to DMs only.
    let scopes = AgentScopes::from_stored(&token.scopes);
    let scopes = if scopes.permits_role(role).is_ok() {
        scopes
    } else {
        AgentScopes::read_only()
    };
    request.extensions_mut().insert(AgentActor {
        token_id: token.id,
        user_id: token.user_id,
        role,
        tool_set,
        scopes,
        channel: crate::agent::Channel::Token,
    });
    Ok(next.run(request).await)
}

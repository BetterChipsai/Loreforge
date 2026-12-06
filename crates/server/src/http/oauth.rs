//! The OAuth endpoints of `/mcp` (ADR-151): the discovery documents under `/.well-known/`, client
//! registration, the token endpoint and revocation. Registered by hand here, like `/mcp`, because
//! they speak the OAuth wire format (RFC 6749 error bodies, form requests) and not the API's.
//!
//! None of them reads the session cookie or an `Authorization` header for authentication. Every
//! route answers 404 (the API's own 404) while OAuth is off: the instance is not on HTTPS, or
//! agent access is switched off. The consent screen is a page of the SPA; its API is in
//! `routes::oauth`.

use axum::Router;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use loreforge_domain::brand::brand;
use serde_json::{Value, json};

use super::ApiError;
use crate::app::AppState;
use crate::auth::limits::ClientIp;
use crate::services::oauth::{self, CodeRequest, RefreshRequest, RegisterError, TokenError};

/// A registration document is small.
const MAX_REGISTER_BYTES: usize = 16 * 1024;
/// So is a token or revocation request.
const MAX_FORM_BYTES: usize = 8 * 1024;

const GENERIC_GRANT_ERROR: &str = "The grant is invalid or has expired.";

/// The routes. Merge them into the application router.
pub fn router() -> Router<AppState> {
    #[allow(clippy::disallowed_methods)]
    Router::new()
        .route("/.well-known/oauth-protected-resource", any(protected_resource))
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            any(protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            any(authorization_server),
        )
        .route(
            "/.well-known/oauth-authorization-server/mcp",
            any(authorization_server),
        )
        .route("/.well-known", any(super::error::api_not_found))
        .route("/.well-known/{*rest}", any(super::error::api_not_found))
        .route("/oauth/register", any(register))
        .route("/oauth/token", any(token))
        .route("/oauth/revoke", any(revoke))
}

// ---------------------------------------------------------------------------------------------
// Response helpers

fn json_response(status: StatusCode, body: &Value) -> Response {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let mut response = (status, bytes).into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

/// Adds what browser-based clients need to call a protocol endpoint: any origin, no credentials.
fn with_cors(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    headers.insert(
        HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("cross-origin"),
    );
    response
}

fn no_store(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response
}

fn preflight() -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type, Authorization, MCP-Protocol-Version"),
    );
    headers.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("600"));
    response
}

fn method_not_allowed(allow: &'static str) -> Response {
    let mut response = ApiError::method_not_allowed().into_response();
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allow));
    response
}

/// The standard 404 when OAuth is off. `None` when it is on.
async fn gate(state: &AppState) -> Option<Response> {
    match state.oauth_enabled().await {
        Ok(true) => None,
        Ok(false) => Some(ApiError::not_found().into_response()),
        Err(err) => Some(ApiError::from(err).into_response()),
    }
}

/// An RFC 6749 error body.
fn oauth_error(status: StatusCode, code: &str, description: &str) -> Response {
    no_store(with_cors(json_response(
        status,
        &json!({"error": code, "error_description": description}),
    )))
}

/// The limiter's 429 in the OAuth shape, with its `Retry-After`.
fn limited(limit: ApiError) -> Response {
    let retry = limit.into_response().headers().get(header::RETRY_AFTER).cloned();
    let mut response = no_store(with_cors(json_response(
        StatusCode::TOO_MANY_REQUESTS,
        &json!({"error": "temporarily_unavailable"}),
    )));
    if let Some(retry) = retry {
        response.headers_mut().insert(header::RETRY_AFTER, retry);
    }
    response
}

fn server_error(err: impl std::fmt::Display) -> Response {
    tracing::error!(error = %err, "OAuth request failed");
    no_store(with_cors(json_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &json!({"error": "server_error"}),
    )))
}

// ---------------------------------------------------------------------------------------------
// Discovery

const SCOPES: [&str; 3] = ["read", "write", "publish"];

async fn protected_resource(State(state): State<AppState>, request: Request) -> Response {
    metadata(&state, request.method(), |config| {
        json!({
            "resource": config.mcp_resource(),
            "authorization_servers": [config.issuer()],
            "bearer_methods_supported": ["header"],
            "scopes_supported": SCOPES,
            "resource_name": brand().product_name,
        })
    })
    .await
}

async fn authorization_server(State(state): State<AppState>, request: Request) -> Response {
    metadata(&state, request.method(), |config| {
        let issuer = config.issuer();
        json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/oauth/authorize"),
            "token_endpoint": format!("{issuer}/oauth/token"),
            "registration_endpoint": format!("{issuer}/oauth/register"),
            "revocation_endpoint": format!("{issuer}/oauth/revoke"),
            "response_types_supported": ["code"],
            "response_modes_supported": ["query"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "token_endpoint_auth_methods_supported": ["none"],
            "revocation_endpoint_auth_methods_supported": ["none"],
            "code_challenge_methods_supported": ["S256"],
            "scopes_supported": SCOPES,
            "authorization_response_iss_parameter_supported": true,
        })
    })
    .await
}

async fn metadata(
    state: &AppState,
    method: &Method,
    document: impl FnOnce(&crate::config::Config) -> Value,
) -> Response {
    if let Some(off) = gate(state).await {
        return off;
    }
    if method == Method::OPTIONS {
        return with_cors(preflight());
    }
    if method != Method::GET && method != Method::HEAD {
        return with_cors(method_not_allowed("GET, HEAD, OPTIONS"));
    }
    let mut response = json_response(StatusCode::OK, &document(&state.config));
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=60"),
    );
    with_cors(response)
}

// ---------------------------------------------------------------------------------------------
// Request parsing

fn content_type_is(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case(expected))
}

/// A form body whose parameters each appear at most once.
struct Form(Vec<(String, String)>);

impl Form {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let pairs: Vec<(String, String)> = url::form_urlencoded::parse(bytes)
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let unique = pairs
            .iter()
            .enumerate()
            .all(|(at, (key, _))| pairs[..at].iter().all(|(other, _)| other != key));
        unique.then_some(Self(pairs))
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

/// The form of a token or revocation request, or the error response for why it is not one.
async fn read_form(request: Request) -> Result<Form, Box<Response>> {
    let bad = |description: &str| {
        Box::new(oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            description,
        ))
    };
    if !content_type_is(request.headers(), "application/x-www-form-urlencoded") {
        return Err(bad("Send the request as application/x-www-form-urlencoded."));
    }
    let bytes = to_bytes(request.into_body(), MAX_FORM_BYTES)
        .await
        .map_err(|_| bad("The request body is too large or unreadable."))?;
    Form::parse(&bytes).ok_or_else(|| bad("A parameter was given more than once."))
}

// ---------------------------------------------------------------------------------------------
// Registration

async fn register(State(state): State<AppState>, ClientIp(ip): ClientIp, request: Request) -> Response {
    if let Some(off) = gate(&state).await {
        return off;
    }
    match *request.method() {
        Method::OPTIONS => return with_cors(preflight()),
        Method::POST => {}
        _ => return with_cors(method_not_allowed("POST, OPTIONS")),
    }
    if let Err(limit) = state.limits.check_oauth_register(ip) {
        return limited(limit);
    }
    let invalid = |status: StatusCode, code: &str, description: &str| oauth_error(status, code, description);
    if !content_type_is(request.headers(), "application/json") {
        return invalid(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "Send the registration as application/json.",
        );
    }
    let Ok(bytes) = to_bytes(request.into_body(), MAX_REGISTER_BYTES).await else {
        return invalid(
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_client_metadata",
            "The registration is too large.",
        );
    };
    let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
        return invalid(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "The registration is not valid JSON.",
        );
    };
    let registration = match oauth::parse_registration(&body) {
        Ok(registration) => registration,
        Err(RegisterError::RedirectUri) => {
            return invalid(
                StatusCode::BAD_REQUEST,
                "invalid_redirect_uri",
                "Register 1 to 5 https redirect URIs (http only for localhost), without credentials or fragments.",
            );
        }
        Err(_) => {
            return invalid(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "The client metadata is not acceptable.",
            );
        }
    };
    match oauth::register(&state, registration).await {
        Ok(client) => no_store(with_cors(json_response(
            StatusCode::CREATED,
            &json!({
                "client_id": client.id.to_string(),
                "client_id_issued_at": client.issued_at_secs,
                "client_name": client.name,
                "redirect_uris": client.redirect_uris,
                // Every client is public, whatever it asked for (RFC 7591 3.2.1).
                "token_endpoint_auth_method": "none",
                "grant_types": client.grant_types,
                "response_types": ["code"],
                "scope": SCOPES.join(" "),
            }),
        ))),
        Err(RegisterError::Full) => no_store(with_cors(json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({"error": "temporarily_unavailable"}),
        ))),
        Err(RegisterError::Db(err)) => server_error(err),
        Err(other) => server_error(other),
    }
}

// ---------------------------------------------------------------------------------------------
// Token endpoint

/// A failed token request: counts against the caller's address, which may turn it into a 429.
fn token_failure(state: &AppState, ip: std::net::IpAddr, response: Response) -> Response {
    match state.limits.check_oauth_token_failure(ip) {
        Ok(()) => response,
        Err(limit) => limited(limit),
    }
}

async fn token(State(state): State<AppState>, ClientIp(ip): ClientIp, request: Request) -> Response {
    if let Some(off) = gate(&state).await {
        return off;
    }
    match *request.method() {
        Method::OPTIONS => return with_cors(preflight()),
        Method::POST => {}
        _ => return with_cors(method_not_allowed("POST, OPTIONS")),
    }
    let had_authorization = request.headers().contains_key(header::AUTHORIZATION);
    let form = match read_form(request).await {
        Ok(form) => form,
        Err(response) => return token_failure(&state, ip, *response),
    };
    let fail = |status: StatusCode, code: &str, description: &str| {
        token_failure(&state, ip, oauth_error(status, code, description))
    };
    if had_authorization || form.get("client_secret").is_some() {
        let mut response = fail(
            if had_authorization {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::BAD_REQUEST
            },
            "invalid_client",
            "Clients here are public: send client_id and no secret.",
        );
        if had_authorization && response.status() == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Basic realm=\"oauth\""),
            );
        }
        return response;
    }
    let required = |key: &str| form.get(key).filter(|value| !value.is_empty());
    let Some(client_id) = required("client_id") else {
        return fail(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "client_id is required.",
        );
    };
    let result = match form.get("grant_type") {
        Some("authorization_code") => {
            let (Some(code), Some(redirect_uri), Some(code_verifier)) = (
                required("code"),
                required("redirect_uri"),
                required("code_verifier"),
            ) else {
                return fail(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "code, redirect_uri and code_verifier are required.",
                );
            };
            oauth::exchange_code(
                &state,
                CodeRequest {
                    client_id,
                    code,
                    redirect_uri,
                    code_verifier,
                    resource: form.get("resource").filter(|value| !value.is_empty()),
                },
            )
            .await
        }
        Some("refresh_token") => {
            let Some(refresh_token) = required("refresh_token") else {
                return fail(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "refresh_token is required.",
                );
            };
            oauth::refresh(
                &state,
                RefreshRequest {
                    client_id,
                    refresh_token,
                    scope: form.get("scope"),
                    resource: form.get("resource").filter(|value| !value.is_empty()),
                },
            )
            .await
        }
        Some(_) | None => {
            return fail(
                StatusCode::BAD_REQUEST,
                "unsupported_grant_type",
                "Use authorization_code or refresh_token.",
            );
        }
    };
    match result {
        Ok(issued) => no_store(with_cors(json_response(
            StatusCode::OK,
            &json!({
                "access_token": issued.access_token,
                "token_type": "Bearer",
                "expires_in": issued.expires_in_secs,
                "refresh_token": issued.refresh_token,
                "scope": issued.scope,
            }),
        ))),
        Err(TokenError::Db(err)) => server_error(err),
        Err(TokenError::InvalidRequest) => fail(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "A parameter is malformed.",
        ),
        Err(TokenError::InvalidClient) => fail(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "The client is unknown or has expired.",
        ),
        Err(TokenError::InvalidGrant) => fail(StatusCode::BAD_REQUEST, "invalid_grant", GENERIC_GRANT_ERROR),
        // A retired token is a client that must connect again, not a guess: not counted.
        Err(TokenError::Retired) => {
            oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", GENERIC_GRANT_ERROR)
        }
        Err(TokenError::InvalidScope) => fail(
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            "The scope is not one the grant holds.",
        ),
        Err(TokenError::InvalidTarget) => fail(
            StatusCode::BAD_REQUEST,
            "invalid_target",
            "The resource is not this server's /mcp.",
        ),
    }
}

// ---------------------------------------------------------------------------------------------
// Revocation (RFC 7009)

async fn revoke(State(state): State<AppState>, ClientIp(ip): ClientIp, request: Request) -> Response {
    if let Some(off) = gate(&state).await {
        return off;
    }
    match *request.method() {
        Method::OPTIONS => return with_cors(preflight()),
        Method::POST => {}
        _ => return with_cors(method_not_allowed("POST, OPTIONS")),
    }
    if let Err(limit) = state.limits.check_oauth_token_failure(ip) {
        return limited(limit);
    }
    let form = match read_form(request).await {
        Ok(form) => form,
        Err(response) => return *response,
    };
    let (Some(token), Some(client_id)) = (form.get("token"), form.get("client_id")) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "token and client_id are required.",
        );
    };
    match oauth::revoke(&state, client_id, token).await {
        Ok(()) => no_store(with_cors(json_response(StatusCode::OK, &json!({})))),
        Err(err) => server_error(err),
    }
}

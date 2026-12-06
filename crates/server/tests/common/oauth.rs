//! A hand-written OAuth client for the tests (ADR-151): registration, the authorization request
//! through the consent API, the token endpoint, revocation, and `/mcp` calls with the result.

#![allow(dead_code, clippy::unwrap_used)]

use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use base64::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{Actor, TestApp, body_bytes, body_json};

pub const REDIRECT: &str = "https://client.example/cb";

/// A PKCE pair.
#[derive(Debug, Clone)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn new() -> Self {
        let verifier = format!("{}{}", Uuid::now_v7().simple(), Uuid::new_v4().simple());
        assert_eq!(verifier.len(), 64);
        let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Self { verifier, challenge }
    }
}

impl Default for Pkce {
    fn default() -> Self {
        Self::new()
    }
}

pub fn issuer(app: &TestApp) -> String {
    app.state.config.public_origin.clone()
}

pub fn resource(app: &TestApp) -> String {
    format!("{}/mcp", issuer(app))
}

/// `Host` header value of the instance.
pub fn host(app: &TestApp) -> String {
    let url = &app.state.config.public_url;
    match url.port() {
        Some(port) => format!("{}:{port}", url.host_str().unwrap()),
        None => url.host_str().unwrap().to_owned(),
    }
}

pub async fn json_post(app: &TestApp, path: &str, body: &Value) -> Response<Body> {
    app.send(
        Request::builder()
            .method(Method::POST)
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(body).unwrap()))
            .unwrap(),
    )
    .await
}

/// `POST /oauth/register` with a JSON body.
pub async fn register(app: &TestApp, body: &Value) -> (StatusCode, Value) {
    let response = json_post(app, "/oauth/register", body).await;
    let status = response.status();
    (status, body_json(response).await)
}

/// Registers a client with one redirect URI and returns its id.
pub async fn register_client(app: &TestApp, redirect: &str) -> String {
    let (status, body) = register(
        app,
        &json!({"redirect_uris": [redirect], "client_name": "Test client"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["client_id"].as_str().unwrap().to_owned()
}

/// The query string of an authorization request.
pub fn authorize_query(
    client: &str,
    redirect: &str,
    pkce: &Pkce,
    scope: Option<&str>,
    state: Option<&str>,
    resource: Option<&str>,
) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    serializer
        .append_pair("response_type", "code")
        .append_pair("client_id", client)
        .append_pair("redirect_uri", redirect)
        .append_pair("code_challenge", &pkce.challenge)
        .append_pair("code_challenge_method", "S256");
    if let Some(scope) = scope {
        serializer.append_pair("scope", scope);
    }
    if let Some(state) = state {
        serializer.append_pair("state", state);
    }
    if let Some(resource) = resource {
        serializer.append_pair("resource", resource);
    }
    serializer.finish()
}

pub async fn preview(app: &TestApp, actor: &Actor, query: &str) -> Response<Body> {
    app.post(
        "/api/v1/oauth/consent/preview",
        Some(&actor.cookie),
        json!({"query": query}),
    )
    .await
}

pub async fn decide(
    app: &TestApp,
    actor: &Actor,
    query: &str,
    decision: &str,
    scopes: &[&str],
) -> Response<Body> {
    app.post(
        "/api/v1/oauth/consent/decision",
        Some(&actor.cookie),
        json!({"query": query, "decision": decision, "scopes": scopes}),
    )
    .await
}

/// The query parameters of a redirect URL.
pub fn params(redirect_url: &str) -> Vec<(String, String)> {
    url::Url::parse(redirect_url)
        .unwrap()
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

pub fn param(redirect_url: &str, key: &str) -> Option<String> {
    params(redirect_url)
        .into_iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
}

/// Approves and returns the redirect URL of the response.
pub async fn approve(app: &TestApp, actor: &Actor, query: &str, scopes: &[&str]) -> String {
    let response = decide(app, actor, query, "approve", scopes).await;
    let status = response.status();
    let body = body_json(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["redirectUrl"].as_str().unwrap().to_owned()
}

/// A form POST to an OAuth endpoint; the status, headers and JSON body.
pub async fn form_post(
    app: &TestApp,
    path: &str,
    pairs: &[(&str, &str)],
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    raw_form(app, path, "application/x-www-form-urlencoded", body, &[]).await
}

pub async fn raw_form(
    app: &TestApp,
    path: &str,
    content_type: &str,
    body: String,
    extra_headers: &[(&str, &str)],
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut builder = Request::builder().method(Method::POST).uri(path);
    if !content_type.is_empty() {
        builder = builder.header("content-type", content_type);
    }
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    let response = app.send(builder.body(Body::from(body)).unwrap()).await;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = body_bytes(response).await;
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, value)
}

/// The authorization-code exchange.
pub async fn exchange(
    app: &TestApp,
    client: &str,
    code: &str,
    verifier: &str,
    redirect: &str,
    resource: Option<&str>,
) -> (StatusCode, Value) {
    let mut pairs = vec![
        ("grant_type", "authorization_code"),
        ("client_id", client),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect),
    ];
    if let Some(resource) = resource {
        pairs.push(("resource", resource));
    }
    let (status, _, body) = form_post(app, "/oauth/token", &pairs).await;
    (status, body)
}

pub async fn refresh(
    app: &TestApp,
    client: &str,
    refresh_token: &str,
    scope: Option<&str>,
) -> (StatusCode, Value) {
    let mut pairs = vec![
        ("grant_type", "refresh_token"),
        ("client_id", client),
        ("refresh_token", refresh_token),
    ];
    if let Some(scope) = scope {
        pairs.push(("scope", scope));
    }
    let (status, _, body) = form_post(app, "/oauth/token", &pairs).await;
    (status, body)
}

pub async fn revoke(app: &TestApp, client: &str, token: &str) -> StatusCode {
    form_post(app, "/oauth/revoke", &[("client_id", client), ("token", token)])
        .await
        .0
}

/// A full connection through the real endpoints: a new client, consent with `scopes`, the code
/// exchange. Returns the token response and the client id.
pub async fn connect(app: &TestApp, actor: &Actor, scopes: &[&str]) -> (Value, String) {
    let client = register_client(app, REDIRECT).await;
    let pkce = Pkce::new();
    let query = authorize_query(&client, REDIRECT, &pkce, None, Some("s"), None);
    let redirect = approve(app, actor, &query, scopes).await;
    let code = param(&redirect, "code").unwrap();
    let (status, body) = exchange(app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    (body, client)
}

/// The access and refresh token of a new connection.
pub async fn oauth_token(app: &TestApp, actor: &Actor, scopes: &[&str]) -> (String, String) {
    let (body, _) = connect(app, actor, scopes).await;
    (
        body["access_token"].as_str().unwrap().to_owned(),
        body["refresh_token"].as_str().unwrap().to_owned(),
    )
}

/// A JSON-RPC request to `/mcp` with the instance's own `Host`.
pub async fn mcp(app: &TestApp, bearer: Option<&str>, method: &str, params: Value) -> Response<Body> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header("host", host(app))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    if let Some(bearer) = bearer {
        builder = builder.header("authorization", format!("Bearer {bearer}"));
    }
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    app.send(
        builder
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap(),
    )
    .await
}

pub async fn mcp_status(app: &TestApp, bearer: Option<&str>) -> StatusCode {
    mcp(app, bearer, "tools/list", json!({})).await.status()
}

/// The tool names a bearer can list.
pub async fn tool_names(app: &TestApp, bearer: &str) -> Vec<String> {
    let response = mcp(app, Some(bearer), "tools/list", json!({})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

/// Counts rows with a runtime query, for assertions about storage.
pub async fn count(app: &TestApp, sql: &str) -> i64 {
    sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(&app.db.reader)
        .await
        .unwrap()
}

pub async fn exec(app: &TestApp, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&app.db.writer)
        .await
        .unwrap();
}

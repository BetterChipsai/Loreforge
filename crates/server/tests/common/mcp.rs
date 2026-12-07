//! Helpers for talking to the MCP endpoint: tokens minted through the real endpoint, and JSON-RPC
//! exchanges sent straight into the router.

#![allow(dead_code, clippy::unwrap_used)]

use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use serde_json::{Value, json};

use super::{Actor, TestApp, World, body_json};

/// The `Host` a real client sends to `PUBLIC_URL`.
pub const HOST: &str = "localhost:8080";

/// Switches agent access on, as the DM.
pub async fn enable(world: &World) {
    let response = world
        .app
        .call(
            Method::PUT,
            "/api/v1/admin/agent-access",
            Some(&world.dm.cookie),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
}

/// Mints a token for `who` through the real endpoint and returns its secret.
pub async fn mint(app: &TestApp, who: &Actor, tool_set: &str) -> String {
    let response = app
        .post(
            "/api/v1/account/agent-tokens",
            Some(&who.cookie),
            json!({"name": "test", "expiresInDays": 30, "toolSet": tool_set}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    body_json(response).await["secret"].as_str().unwrap().to_owned()
}

/// Mints a token with the given scopes (`["read", "write"]`, ...) for `who`. The name is "test".
pub async fn mint_scoped(app: &TestApp, who: &Actor, tool_set: &str, scopes: &[&str]) -> String {
    let response = app
        .post(
            "/api/v1/account/agent-tokens",
            Some(&who.cookie),
            json!({"name": "test", "expiresInDays": 30, "toolSet": tool_set, "scopes": scopes}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    body_json(response).await["secret"].as_str().unwrap().to_owned()
}

/// A world with agent access on and a full-set token each for the DM and both players.
pub struct McpWorld {
    pub world: World,
    pub dm: String,
    pub a: String,
    pub b: String,
}

impl McpWorld {
    pub async fn new() -> Self {
        let world = World::new().await;
        enable(&world).await;
        let dm = mint(&world.app, &world.dm, "full").await;
        let a = mint(&world.app, &world.a, "full").await;
        let b = mint(&world.app, &world.b, "full").await;
        Self { world, dm, a, b }
    }

    pub fn app(&self) -> &TestApp {
        &self.world.app
    }

    /// The same, with Sourcebooks configured against a fake service (ADR-154).
    #[cfg(feature = "rag")]
    pub async fn with_rag() -> (Self, std::sync::Arc<super::rag_fake::Fake>) {
        let (fake, env) = super::rag_fake::fake_env().await;
        let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let world = World::with_env(&pairs).await;
        enable(&world).await;
        let dm = mint(&world.app, &world.dm, "full").await;
        let a = mint(&world.app, &world.a, "full").await;
        let b = mint(&world.app, &world.b, "full").await;
        fake.clear();
        (Self { world, dm, a, b }, fake)
    }

    /// A new full-set token for the DM that may read and write (never publish).
    pub async fn dm_write(&self) -> String {
        mint_scoped(self.app(), &self.world.dm, "full", &["read", "write"]).await
    }

    /// A new full-set token for the DM that may read, write and publish.
    pub async fn dm_publish(&self) -> String {
        mint_scoped(self.app(), &self.world.dm, "full", &["read", "write", "publish"]).await
    }

    pub async fn tool(&self, token: &str, name: &str, arguments: Value) -> ToolResult {
        call_tool(self.app(), Some(token), name, arguments).await
    }
}

/// A JSON-RPC POST to `/mcp`, as an HTTP client would send it.
pub fn request(token: Option<&str>, body: &Value) -> Request<Body> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header("host", HOST)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    builder
        .body(Body::from(serde_json::to_vec(body).unwrap()))
        .unwrap()
}

pub fn rpc_body(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
}

/// Sends one JSON-RPC request; the response's status and JSON body.
pub async fn rpc(app: &TestApp, token: Option<&str>, method: &str, params: Value) -> (StatusCode, Value) {
    let response = app.send(request(token, &rpc_body(method, params))).await;
    let status = response.status();
    let bytes = super::body_bytes(response).await;
    let value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        panic!("not JSON ({status}): {}", String::from_utf8_lossy(&bytes));
    });
    (status, value)
}

/// What a `tools/call` answered: a tool result, or a protocol error.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub status: StatusCode,
    pub is_error: bool,
    pub text: String,
    pub structured: Option<Value>,
    /// The JSON-RPC error, when the call failed at protocol level.
    pub protocol_error: Option<Value>,
}

pub async fn call_tool(app: &TestApp, token: Option<&str>, name: &str, arguments: Value) -> ToolResult {
    let (status, body) = rpc(
        app,
        token,
        "tools/call",
        json!({"name": name, "arguments": arguments}),
    )
    .await;
    if let Some(error) = body.get("error") {
        return ToolResult {
            status,
            is_error: true,
            text: String::new(),
            structured: None,
            protocol_error: Some(error.clone()),
        };
    }
    let Some(result) = body.get("result") else {
        return ToolResult {
            status,
            is_error: true,
            text: body.to_string(),
            structured: None,
            protocol_error: None,
        };
    };
    ToolResult {
        status,
        is_error: result["isError"].as_bool().unwrap_or(false),
        text: result["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        structured: result.get("structuredContent").cloned(),
        protocol_error: None,
    }
}

pub async fn response_bytes(response: Response<Body>) -> (StatusCode, Vec<(String, String)>, Vec<u8>) {
    let status = response.status();
    let mut headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter(|(name, _)| !matches!(name.as_str(), "x-request-id" | "date"))
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
        .collect();
    headers.sort();
    (status, headers, super::body_bytes(response).await)
}

impl McpWorld {
    /// The same, on an app with the given rate limits.
    pub async fn with_limits(rate_limits: loreforge_server::auth::limits::RateLimitConfig) -> Self {
        let app = TestApp::with_options(super::Options {
            rate_limits,
            ..super::Options::default()
        })
        .await;
        let dm = app.setup_dm("gamemaster").await;
        let a = app.invite_player(&dm, "player-a", "Player A").await;
        let b = app.invite_player(&dm, "player-b", "Player B").await;
        let world = World { app, dm, a, b };
        enable(&world).await;
        let dm = mint(&world.app, &world.dm, "full").await;
        let a = mint(&world.app, &world.a, "full").await;
        let b = mint(&world.app, &world.b, "full").await;
        Self { world, dm, a, b }
    }
}

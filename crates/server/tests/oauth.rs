//! OAuth 2.1 for `/mcp` (ADR-151): discovery, registration, the consent API, the token endpoint,
//! revocation, and OAuth access tokens on `/mcp`.

#![allow(clippy::unwrap_used)]

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::mcp::enable;
use common::oauth::{self as oa, Pkce, REDIRECT};
use common::{Actor, TestApp, World, assert_error, body_json, header};
use loreforge_server::clock::{DAY_MS, HOUR_MS};
use serde_json::{Value, json};

const HTTPS: &str = "https://wiki.example.test";

/// A world on loopback http with agent access on.
async fn world() -> World {
    let world = World::new().await;
    enable(&world).await;
    world
}

/// A world on an https instance with agent access on.
async fn https_world() -> World {
    let world = World::with_public_url(HTTPS).await;
    enable(&world).await;
    world
}

async fn disable(world: &World) {
    let response = world
        .app
        .call(
            Method::PUT,
            "/api/v1/admin/agent-access",
            Some(&world.dm.cookie),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
}

fn authorize(client: &str, pkce: &Pkce) -> String {
    oa::authorize_query(client, REDIRECT, pkce, None, Some("xyz"), None)
}

// ---------------------------------------------------------------------------------------------
// 1. Metadata

#[tokio::test]
async fn the_metadata_documents_say_what_the_spec_says() {
    let w = https_world().await;
    let app = &w.app;
    let prm_paths = [
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-protected-resource",
    ];
    let mut first: Option<Value> = None;
    for path in prm_paths {
        let response = app.get(path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(header(&response, "content-type"), Some("application/json"));
        assert_eq!(header(&response, "cache-control"), Some("public, max-age=60"));
        assert_eq!(header(&response, "access-control-allow-origin"), Some("*"));
        assert_eq!(
            header(&response, "cross-origin-resource-policy"),
            Some("cross-origin")
        );
        assert!(
            response
                .headers()
                .get("access-control-allow-credentials")
                .is_none()
        );
        let body = body_json(response).await;
        assert_eq!(body["resource"], format!("{HTTPS}/mcp"));
        assert_eq!(body["authorization_servers"], json!([HTTPS]));
        assert_eq!(body["bearer_methods_supported"], json!(["header"]));
        assert_eq!(body["scopes_supported"], json!(["read", "write", "publish"]));
        assert!(body["resource_name"].is_string());
        if let Some(first) = &first {
            assert_eq!(&body, first, "{path}");
        }
        first = Some(body);
    }

    let mut first: Option<Value> = None;
    for path in [
        "/.well-known/oauth-authorization-server",
        "/.well-known/oauth-authorization-server/mcp",
    ] {
        let response = app.get(path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let body = body_json(response).await;
        assert_eq!(
            body,
            json!({
                "issuer": HTTPS,
                "authorization_endpoint": format!("{HTTPS}/oauth/authorize"),
                "token_endpoint": format!("{HTTPS}/oauth/token"),
                "registration_endpoint": format!("{HTTPS}/oauth/register"),
                "revocation_endpoint": format!("{HTTPS}/oauth/revoke"),
                "response_types_supported": ["code"],
                "response_modes_supported": ["query"],
                "grant_types_supported": ["authorization_code", "refresh_token"],
                "token_endpoint_auth_methods_supported": ["none"],
                "revocation_endpoint_auth_methods_supported": ["none"],
                "code_challenge_methods_supported": ["S256"],
                "scopes_supported": ["read", "write", "publish"],
                "authorization_response_iss_parameter_supported": true,
            }),
            "{path}"
        );
        if let Some(first) = &first {
            assert_eq!(&body, first);
        }
        first = Some(body);
    }

    // HEAD works, an unknown document is the API's 404 (not the SPA), and nothing else has CORS.
    let head = app
        .send(
            Request::builder()
                .method(Method::HEAD)
                .uri("/.well-known/oauth-authorization-server")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(head.status(), StatusCode::OK);
    for path in [
        "/.well-known/x",
        // OIDC discovery is not offered: the server issues no ID tokens.
        "/.well-known/openid-configuration",
        "/.well-known/oauth-protected-resource/other",
        "/.well-known",
    ] {
        let response = app.get(path).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(header(&response, "content-type"), Some("application/json"));
        assert_eq!(body_json(response).await["error"]["code"], "not_found");
    }
    for path in ["/oauth/authorize", "/api/v1/health"] {
        let response = app.get(path).await;
        assert!(
            response.headers().get("access-control-allow-origin").is_none(),
            "{path}"
        );
    }
    // Preflight.
    let options = app
        .send(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/oauth/token")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(options.status(), StatusCode::NO_CONTENT);
    assert_eq!(header(&options, "access-control-allow-origin"), Some("*"));
    assert_eq!(
        header(&options, "access-control-allow-methods"),
        Some("GET, POST, OPTIONS")
    );
    assert_eq!(
        header(&options, "access-control-allow-headers"),
        Some("Content-Type, Authorization, MCP-Protocol-Version")
    );
    assert_eq!(header(&options, "access-control-max-age"), Some("600"));
    // A wrong method says what is allowed.
    let post = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/.well-known/oauth-authorization-server")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(post.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(header(&post, "allow"), Some("GET, HEAD, OPTIONS"));
}

// ---------------------------------------------------------------------------------------------
// 2. Gates

#[tokio::test]
async fn nothing_is_offered_while_agent_access_is_off() {
    let w = World::new().await;
    let app = &w.app;
    for path in [
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-authorization-server",
        "/.well-known/oauth-authorization-server/mcp",
        "/.well-known/openid-configuration",
    ] {
        assert_error(app.get(path).await, StatusCode::NOT_FOUND, "not_found").await;
    }
    for path in ["/oauth/register", "/oauth/token", "/oauth/revoke"] {
        let (status, _, body) = oa::form_post(app, path, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body["error"]["code"], "not_found");
    }
    let client = "00000000-0000-7000-8000-000000000000";
    let query = oa::authorize_query(client, REDIRECT, &Pkce::new(), None, None, None);
    assert_error(
        oa::preview(app, &w.dm, &query).await,
        StatusCode::CONFLICT,
        "agent_access_disabled",
    )
    .await;
    assert_error(
        oa::decide(app, &w.dm, &query, "approve", &["read"]).await,
        StatusCode::CONFLICT,
        "agent_access_disabled",
    )
    .await;
    assert_eq!(oa::mcp_status(app, None).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_plain_http_instance_off_localhost_has_no_oauth() {
    let w = World::with_public_url("http://wiki.example.test").await;
    enable(&w).await;
    let app = &w.app;
    for path in [
        "/.well-known/oauth-authorization-server",
        "/.well-known/oauth-protected-resource/mcp",
    ] {
        assert_error(app.get(path).await, StatusCode::NOT_FOUND, "not_found").await;
    }
    let (status, body) = oa::register(app, &json!({"redirect_uris": [REDIRECT]})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let query = oa::authorize_query("x", REDIRECT, &Pkce::new(), None, None, None);
    assert_error(
        oa::preview(app, &w.dm, &query).await,
        StatusCode::CONFLICT,
        "oauth_unavailable",
    )
    .await;
    assert_error(
        oa::decide(app, &w.dm, &query, "approve", &["read"]).await,
        StatusCode::CONFLICT,
        "oauth_unavailable",
    )
    .await;
    // The 401 keeps today's challenge, byte for byte, whatever failed.
    for bearer in [None, Some(format!("lf_{}", "a".repeat(43)))] {
        let response = oa::mcp(app, bearer.as_deref(), "tools/list", json!({})).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            header(&response, "www-authenticate"),
            Some("Bearer realm=\"Loreforge\"")
        );
    }
    assert_eq!(oa::count(app, "SELECT COUNT(*) FROM oauth_clients").await, 0);
}

#[tokio::test]
async fn an_https_instance_turns_it_all_on() {
    let w = https_world().await;
    let (status, body) = oa::register(&w.app, &json!({"redirect_uris": [REDIRECT]})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let response = oa::mcp(&w.app, None, "tools/list", json!({})).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        header(&response, "www-authenticate"),
        Some(
            "Bearer realm=\"Loreforge\", resource_metadata=\"https://wiki.example.test/.well-known/oauth-protected-resource/mcp\""
        )
    );
    // The whole flow works on https too.
    let (token, _) = oa::connect(&w.app, &w.a, &["read"]).await;
    let access = token["access_token"].as_str().unwrap();
    assert_eq!(oa::mcp_status(&w.app, Some(access)).await, StatusCode::OK);
}

// ---------------------------------------------------------------------------------------------
// 3. Registration

#[tokio::test]
async fn a_client_registers_as_a_public_client() {
    let w = world().await;
    let (status, body) = oa::register(
        &w.app,
        &json!({
            "redirect_uris": [REDIRECT],
            "client_name": "Claude",
            "token_endpoint_auth_method": "client_secret_post",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "scope": "read write",
            "logo_uri": "https://x.example/logo.png",
            "something_else": [1, 2],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["client_id"].as_str().unwrap();
    assert_eq!(id.len(), 36);
    assert!(uuid::Uuid::parse_str(id).is_ok());
    assert!(body["client_id_issued_at"].as_i64().unwrap() > 1_700_000_000);
    assert_eq!(body["client_name"], "Claude");
    assert_eq!(body["redirect_uris"], json!([REDIRECT]));
    // D5: asked for a secret, answered `none`.
    assert_eq!(body["token_endpoint_auth_method"], "none");
    assert_eq!(
        body["grant_types"],
        json!(["authorization_code", "refresh_token"])
    );
    assert_eq!(body["response_types"], json!(["code"]));
    for absent in [
        "client_secret",
        "client_secret_expires_at",
        "registration_access_token",
    ] {
        assert!(body.get(absent).is_none(), "{absent}");
    }
    // The session cookie changes nothing.
    let with_cookie = w
        .app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/register")
                .header("content-type", "application/json")
                .header("cookie", &w.dm.cookie)
                .body(Body::from(json!({"redirect_uris": [REDIRECT]}).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(with_cookie.status(), StatusCode::CREATED);
    assert_eq!(header(&with_cookie, "cache-control"), Some("no-store"));
    assert_eq!(header(&with_cookie, "pragma"), Some("no-cache"));
    assert_eq!(header(&with_cookie, "access-control-allow-origin"), Some("*"));
}

#[tokio::test]
async fn registration_refuses_what_the_rules_forbid() {
    let w = world().await;
    let long = format!("https://client.example/{}", "a".repeat(2049));
    let six: Vec<String> = (0..6).map(|n| format!("https://client.example/{n}")).collect();
    for ok in [
        "https://client.example/cb",
        "http://localhost:1/cb",
        "http://127.0.0.1:1/cb",
        "http://[::1]:1/cb",
    ] {
        let (status, body) = oa::register(&w.app, &json!({"redirect_uris": [ok]})).await;
        assert_eq!(status, StatusCode::CREATED, "{ok}: {body}");
    }
    for bad in [
        json!(["http://evil.example/cb"]),
        json!(["javascript:alert(1)"]),
        json!(["data:text/html,hi"]),
        json!(["file:///etc/passwd"]),
        json!(["myapp://cb"]),
        json!(["https://client.example/cb#frag"]),
        json!(["https://user:pw@client.example/cb"]),
        json!(["/relative"]),
        json!([]),
        json!(six),
        json!([long]),
        json!([5]),
    ] {
        let (status, body) = oa::register(&w.app, &json!({"redirect_uris": bad})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(body["error"], "invalid_redirect_uri", "{bad}");
    }
    let (status, body) = oa::register(&w.app, &json!({})).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_redirect_uri"))
    );

    for extra in [
        json!({"grant_types": ["implicit"]}),
        json!({"grant_types": ["refresh_token"]}),
        json!({"grant_types": ["authorization_code", "client_credentials"]}),
        json!({"response_types": ["token"]}),
        json!({"response_types": ["code", "token"]}),
        json!({"scope": "read root"}),
    ] {
        let mut body = json!({"redirect_uris": [REDIRECT]});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (status, answer) = oa::register(&w.app, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{extra}");
        assert_eq!(answer["error"], "invalid_client_metadata", "{extra}");
    }
    // Not JSON, wrong content type, too large.
    let (status, _, body) =
        oa::raw_form(&w.app, "/oauth/register", "application/json", "{nope".into(), &[]).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_client_metadata"))
    );
    let (status, _, body) = oa::raw_form(
        &w.app,
        "/oauth/register",
        "application/x-www-form-urlencoded",
        "redirect_uris=x".into(),
        &[],
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_client_metadata"))
    );
    let big = json!({"redirect_uris": [REDIRECT], "pad": "x".repeat(17 * 1024)}).to_string();
    let (status, _, body) = oa::raw_form(&w.app, "/oauth/register", "application/json", big, &[]).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, Some("invalid_client_metadata"))
    );
}

#[tokio::test]
async fn hostile_client_names_are_made_harmless() {
    let w = world().await;
    let cases = [
        ("\u{202E}evil\u{202C}\u{200B}", "evil"),
        ("a\u{0007}b\n\tc", "ab c"),
        ("", "Unnamed app"),
        ("   ", "Unnamed app"),
        ("\u{202E}", "Unnamed app"),
    ];
    for (raw, expected) in cases {
        let (status, body) =
            oa::register(&w.app, &json!({"redirect_uris": [REDIRECT], "client_name": raw})).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["client_name"], expected, "{raw:?}");
    }
    let (_, body) = oa::register(
        &w.app,
        &json!({"redirect_uris": [REDIRECT], "client_name": "x".repeat(200)}),
    )
    .await;
    assert_eq!(body["client_name"].as_str().unwrap().chars().count(), 60);
    let (_, body) = oa::register(&w.app, &json!({"redirect_uris": [REDIRECT]})).await;
    assert_eq!(body["client_name"], "Unnamed app");
}

#[tokio::test]
async fn registration_is_limited_per_address() {
    use axum::http::HeaderMap;
    let app = TestApp::with_options(common::Options {
        rate_limits: loreforge_server::auth::limits::RateLimitConfig::default(),
        ..common::Options::default()
    })
    .await;
    // Agent access must be on: flip the module directly.
    oa::exec(
        &app,
        "INSERT INTO modules (key, state, updated_at) VALUES ('agent_access', 'installed', 0)",
    )
    .await;
    let mut last = StatusCode::CREATED;
    let mut retry = None;
    for _ in 0..12 {
        let response = oa::json_post(&app, "/oauth/register", &json!({"redirect_uris": [REDIRECT]})).await;
        last = response.status();
        if last == StatusCode::TOO_MANY_REQUESTS {
            let headers: HeaderMap = response.headers().clone();
            retry = headers.get("retry-after").cloned();
            let body = body_json(response).await;
            assert_eq!(body, json!({"error": "temporarily_unavailable"}));
            break;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS, "burst of 10, then limited");
    assert!(retry.is_some());
    // Another address is unaffected.
    let other = TestApp::with_options(common::Options {
        rate_limits: loreforge_server::auth::limits::RateLimitConfig::default(),
        peer: std::net::SocketAddr::from(([203, 0, 113, 9], 4000)),
        ..common::Options::default()
    })
    .await;
    oa::exec(
        &other,
        "INSERT INTO modules (key, state, updated_at) VALUES ('agent_access', 'installed', 0)",
    )
    .await;
    let response = oa::json_post(&other, "/oauth/register", &json!({"redirect_uris": [REDIRECT]})).await;
    assert_eq!(response.status(), StatusCode::CREATED);
}

async fn fill_clients(app: &TestApp, used: i64, unused: i64) {
    fill_clients_at(app, used, unused, app.state.clock.now_ms() - 2 * HOUR_MS).await;
}

/// Bulk clients registered from `created` on (a millisecond apart).
async fn fill_clients_at(app: &TestApp, used: i64, unused: i64, created: i64) {
    let now = app.state.clock.now_ms();
    let mut sql = String::new();
    for n in 0..(used + unused) {
        let id = uuid::Uuid::now_v7();
        let hex: String = id.as_bytes().iter().map(|b| format!("{b:02X}")).collect();
        let last_used = if n < used {
            now.to_string()
        } else {
            "NULL".to_owned()
        };
        sql.push_str(&format!(
            "INSERT INTO oauth_clients (id, name, redirect_uris, created_at, last_used_at) \
             VALUES (X'{hex}', 'bulk {n}', '[\"https://bulk.example/cb\"]', {}, {last_used});\n",
            created + n
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&app.db.writer)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_client_table_has_a_cap_with_an_eviction_order() {
    let w = world().await;
    let app = &w.app;
    // A client with a grant must never be evicted.
    let (_, granted) = oa::connect(app, &w.a, &["read"]).await;
    // 1 granted + 600 used-but-grantless + 399 never used = 1000.
    fill_clients(app, 600, 399).await;
    assert_eq!(oa::count(app, "SELECT COUNT(*) FROM oauth_clients").await, 1000);
    let oldest_unused = oa::count(app, "SELECT COUNT(*) FROM oauth_clients WHERE name = 'bulk 600'").await;
    assert_eq!(oldest_unused, 1);
    let (status, _) = oa::register(app, &json!({"redirect_uris": [REDIRECT]})).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(oa::count(app, "SELECT COUNT(*) FROM oauth_clients").await, 1000);
    // The oldest never-used client went first.
    assert_eq!(
        oa::count(app, "SELECT COUNT(*) FROM oauth_clients WHERE name = 'bulk 600'").await,
        0
    );
    assert_eq!(
        oa::count(app, "SELECT COUNT(*) FROM oauth_clients WHERE name = 'bulk 0'").await,
        1
    );

    // With no never-used client left, a grantless used one goes (least recently used first).
    oa::exec(app, "DELETE FROM oauth_clients WHERE last_used_at IS NULL").await;
    fill_clients(app, 0, 0).await;
    let missing = 1000 - oa::count(app, "SELECT COUNT(*) FROM oauth_clients").await;
    fill_clients(app, missing, 0).await;
    let (status, _) = oa::register(app, &json!({"redirect_uris": [REDIRECT]})).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        oa::count(
            app,
            &format!(
                "SELECT COUNT(*) FROM oauth_clients WHERE id = X'{}'",
                hex(&granted)
            )
        )
        .await,
        1,
        "a client with a grant stays"
    );

    // Nothing evictable: every client has a grant.
    oa::exec(
        app,
        "DELETE FROM oauth_clients WHERE name LIKE 'bulk %' OR name = 'Unnamed app'",
    )
    .await;
    let grant_row = oa::count(app, "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL").await;
    assert_eq!(grant_row, 1);
    // Lower the table's capacity by filling it with clients that have grants.
    let now = app.state.clock.now_ms();
    let owner = w.dm.id;
    let mut sql = String::new();
    for n in 0..999 {
        let client = uuid::Uuid::now_v7();
        let grant = uuid::Uuid::now_v7();
        let (chex, ghex) = (hex(&client.to_string()), hex(&grant.to_string()));
        let uhex = hex(&owner.to_string());
        sql.push_str(&format!(
            "INSERT INTO oauth_clients (id, name, redirect_uris, created_at, last_used_at) VALUES (X'{chex}', 'g{n}', '[]', {now}, {now});\n\
             INSERT INTO api_tokens (id, user_id, name, token_hash, scopes, tool_set, created_at, expires_at, client_id, resource, grant_expires_at) \
             VALUES (X'{ghex}', X'{uhex}', 'g{n}', randomblob(32), '[\"read\"]', 'full', {now}, {}, X'{chex}', 'r', {});\n",
            now + HOUR_MS,
            now + DAY_MS
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&app.db.writer)
        .await
        .unwrap();
    assert_eq!(oa::count(app, "SELECT COUNT(*) FROM oauth_clients").await, 1000);
    let response = oa::json_post(app, "/oauth/register", &json!({"redirect_uris": [REDIRECT]})).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body_json(response).await,
        json!({"error": "temporarily_unavailable"})
    );
}

#[tokio::test]
async fn a_client_registered_a_minute_ago_survives_cap_pressure() {
    let w = world().await;
    let app = &w.app;
    // The app that is mid-consent, then a full table of other young, never-used clients.
    let (status, body) = oa::register(
        app,
        &json!({"redirect_uris": [REDIRECT], "client_name": "Mid consent"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let mid = body["client_id"].as_str().unwrap().to_owned();
    let missing = 1000 - oa::count(app, "SELECT COUNT(*) FROM oauth_clients").await;
    fill_clients_at(app, 0, missing, app.state.clock.now_ms() - 60_000).await;
    for _ in 0..3 {
        let response = oa::json_post(app, "/oauth/register", &json!({"redirect_uris": [REDIRECT]})).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body_json(response).await,
            json!({"error": "temporarily_unavailable"})
        );
    }
    assert_eq!(oa::count(app, "SELECT COUNT(*) FROM oauth_clients").await, 1000);
    let still = format!("SELECT COUNT(*) FROM oauth_clients WHERE id = X'{}'", hex(&mid));
    assert_eq!(oa::count(app, &still).await, 1);
    // Once the youngest are over an hour old, the oldest of them make room again.
    oa::exec(app, "UPDATE oauth_clients SET created_at = created_at - 7200000").await;
    let (status, _) = oa::register(app, &json!({"redirect_uris": [REDIRECT]})).await;
    assert_eq!(status, StatusCode::CREATED);
}

fn hex(uuid: &str) -> String {
    uuid::Uuid::parse_str(uuid)
        .unwrap()
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect()
}

#[tokio::test]
async fn unused_clients_expire_and_are_swept() {
    let w = world().await;
    let app = &w.app;
    let unused = oa::register_client(app, REDIRECT).await;
    let (_, used) = oa::connect(app, &w.a, &["read"]).await;
    let query = authorize(&unused, &Pkce::new());
    assert_eq!(oa::preview(app, &w.dm, &query).await.status(), StatusCode::OK);
    app.state.clock.advance(31 * DAY_MS);
    // Past 30 days an unused client no longer exists, for the authorization request and the token endpoint.
    assert_error(
        oa::preview(app, &w.dm, &query).await,
        StatusCode::BAD_REQUEST,
        "oauth_request_invalid",
    )
    .await;
    let (status, body) = oa::refresh(app, &unused, &format!("lfr_{}", "a".repeat(43)), None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_client"))
    );
    let (status, body) = oa::exchange(
        app,
        &unused,
        &format!("lfc_{}", "a".repeat(43)),
        &"v".repeat(43),
        REDIRECT,
        None,
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_client"))
    );
    // The sweep removes the unused one and keeps the one with a grant.
    let mut conn = app.db.writer.acquire().await.unwrap();
    loreforge_server::commands::purge_oauth(&mut conn, app.state.clock.now_ms()).await;
    drop(conn);
    assert_eq!(
        oa::count(
            app,
            &format!(
                "SELECT COUNT(*) FROM oauth_clients WHERE id = X'{}'",
                hex(&unused)
            )
        )
        .await,
        0
    );
    assert_eq!(
        oa::count(
            app,
            &format!("SELECT COUNT(*) FROM oauth_clients WHERE id = X'{}'", hex(&used))
        )
        .await,
        1
    );
}

// ---------------------------------------------------------------------------------------------
// 4. Validation before redirect

async fn preview_json(app: &TestApp, actor: &Actor, query: &str) -> (StatusCode, Value) {
    let response = oa::preview(app, actor, query).await;
    let status = response.status();
    (status, body_json(response).await)
}

#[tokio::test]
async fn nothing_redirects_before_the_client_and_redirect_uri_check_out() {
    let w = world().await;
    let app = &w.app;
    let client = oa::register_client(app, REDIRECT).await;
    let pkce = Pkce::new();
    let good = oa::authorize_query(&client, REDIRECT, &pkce, None, Some("s"), None);
    assert_eq!(preview_json(app, &w.dm, &good).await.0, StatusCode::OK);

    let unknown = oa::authorize_query(
        &uuid::Uuid::now_v7().to_string(),
        REDIRECT,
        &pkce,
        None,
        None,
        None,
    );
    let malformed = oa::authorize_query("not-a-uuid", REDIRECT, &pkce, None, None, None);
    let simple = oa::authorize_query(&client.replace('-', ""), REDIRECT, &pkce, None, None, None);
    let no_redirect = good.replace(&format!("&redirect_uri={}", urlencode(REDIRECT)), "");
    let repeated = format!("{good}&redirect_uri={}", urlencode(REDIRECT));
    let repeated_client = format!("{good}&client_id={client}");
    let differing = oa::authorize_query(&client, "https://client.example/other", &pkce, None, None, None);
    let trailing = oa::authorize_query(&client, &format!("{REDIRECT}/"), &pkce, None, None, None);
    let cased = oa::authorize_query(&client, "https://CLIENT.example/cb", &pkce, None, None, None);
    let scheme = oa::authorize_query(&client, "http://client.example/cb", &pkce, None, None, None);
    let evil = oa::authorize_query(&client, "https://evil.example/cb", &pkce, None, None, None);
    let mut bodies = Vec::new();
    for (name, query) in [
        ("unknown", unknown),
        ("malformed", malformed),
        ("simple uuid", simple),
        ("no redirect", no_redirect),
        ("repeated redirect", repeated),
        ("repeated client", repeated_client),
        ("differing", differing),
        ("trailing slash", trailing),
        ("case", cased),
        ("scheme", scheme),
        ("evil", evil),
        ("empty", String::new()),
    ] {
        let response = oa::preview(app, &w.dm, &query).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{name}");
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "oauth_request_invalid", "{name}");
        assert!(!body.to_string().contains("redirectUrl"), "{name}");
        bodies.push(body);
        // The decision endpoint refuses the same way, for approve and deny.
        for decision in ["approve", "deny"] {
            let response = oa::decide(app, &w.dm, &query, decision, &["read"]).await;
            assert_error(response, StatusCode::BAD_REQUEST, "oauth_request_invalid").await;
        }
    }
    assert!(
        bodies.windows(2).all(|pair| pair[0] == pair[1]),
        "identical bodies"
    );
    assert_eq!(oa::count(app, "SELECT COUNT(*) FROM oauth_codes").await, 0);
}

fn urlencode(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

#[tokio::test]
async fn a_loopback_redirect_may_change_its_port_only() {
    let w = world().await;
    let app = &w.app;
    let registered = "http://127.0.0.1:5000/callback";
    let client = oa::register_client(app, registered).await;
    let pkce = Pkce::new();
    for (uri, ok) in [
        (registered, true),
        ("http://127.0.0.1:61234/callback", true),
        ("http://127.0.0.1:61234/other", false),
        ("http://localhost:5000/callback", false),
        ("https://127.0.0.1:5000/callback", false),
        ("http://127.0.0.1:5000/callback?x=1", false),
    ] {
        let query = oa::authorize_query(&client, uri, &pkce, None, None, None);
        let (status, body) = preview_json(app, &w.dm, &query).await;
        if ok {
            assert_eq!(
                (status, body["status"].as_str()),
                (StatusCode::OK, Some("ready")),
                "{uri}"
            );
            assert_eq!(body["redirectUri"], uri);
            assert_eq!(body["redirectIsLoopback"], true);
        } else {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        }
    }
    // The code goes to the port that was asked for.
    let query = oa::authorize_query(
        &client,
        "http://127.0.0.1:61234/callback",
        &pkce,
        None,
        Some("s"),
        None,
    );
    let redirect = oa::approve(app, &w.dm, &query, &["read"]).await;
    assert!(
        redirect.starts_with("http://127.0.0.1:61234/callback?"),
        "{redirect}"
    );
    let code = oa::param(&redirect, "code").unwrap();
    // It is redeemed only with that same redirect_uri.
    let (status, _) = oa::exchange(app, &client, &code, &pkce.verifier, registered, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn problems_after_the_redirect_check_go_back_to_the_app_as_errors() {
    let w = world().await;
    let app = &w.app;
    let client = oa::register_client(app, REDIRECT).await;
    let pkce = Pkce::new();
    let base = oa::authorize_query(&client, REDIRECT, &pkce, None, None, None);
    let with_state = |extra: &str| format!("{base}&state=abc&{extra}");
    let cases: Vec<(&str, String, &str, bool)> = vec![
        (
            "response_type=token",
            oa::authorize_query(&client, REDIRECT, &pkce, None, Some("abc"), None)
                .replace("response_type=code", "response_type=token"),
            "unsupported_response_type",
            true,
        ),
        (
            "no response_type",
            with_state("").replace("response_type=code&", ""),
            "invalid_request",
            true,
        ),
        (
            "no challenge",
            oa::authorize_query(&client, REDIRECT, &pkce, None, Some("abc"), None)
                .replace(&format!("&code_challenge={}", pkce.challenge), ""),
            "invalid_request",
            true,
        ),
        (
            "plain",
            oa::authorize_query(&client, REDIRECT, &pkce, None, Some("abc"), None).replace("S256", "plain"),
            "invalid_request",
            true,
        ),
        (
            "no method",
            oa::authorize_query(&client, REDIRECT, &pkce, None, Some("abc"), None)
                .replace("&code_challenge_method=S256", ""),
            "invalid_request",
            true,
        ),
        (
            "short challenge",
            oa::authorize_query(&client, REDIRECT, &pkce, None, Some("abc"), None)
                .replace(&pkce.challenge, &pkce.challenge[..42]),
            "invalid_request",
            true,
        ),
        (
            "wrong resource",
            oa::authorize_query(
                &client,
                REDIRECT,
                &pkce,
                None,
                Some("abc"),
                Some("https://evil.example/mcp"),
            ),
            "invalid_target",
            true,
        ),
        (
            "resource with query",
            oa::authorize_query(
                &client,
                REDIRECT,
                &pkce,
                None,
                Some("abc"),
                Some("http://localhost:8080/mcp?x=1"),
            ),
            "invalid_target",
            true,
        ),
        (
            "scope admin",
            oa::authorize_query(&client, REDIRECT, &pkce, Some("read admin"), Some("abc"), None),
            "invalid_scope",
            true,
        ),
        (
            "duplicate state",
            with_state("state=def"),
            "invalid_request",
            false,
        ),
        (
            "long state",
            oa::authorize_query(&client, REDIRECT, &pkce, None, Some(&"s".repeat(513)), None),
            "invalid_request",
            false,
        ),
        (
            "control state",
            oa::authorize_query(&client, REDIRECT, &pkce, None, Some("a\nb"), None),
            "invalid_request",
            false,
        ),
        (
            "duplicate scope",
            with_state("scope=read&scope=write"),
            "invalid_request",
            true,
        ),
    ];
    for (name, query, error, echoes_state) in cases {
        let (status, body) = preview_json(app, &w.dm, &query).await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
        assert_eq!(body["status"], "rejected", "{name}");
        assert_eq!(body["error"], error, "{name}");
        assert_eq!(body["redirectHost"], "client.example", "{name}");
        let url = body["redirectUrl"].as_str().unwrap();
        assert!(url.starts_with("https://client.example/cb?"), "{name}: {url}");
        assert_eq!(oa::param(url, "error").as_deref(), Some(error), "{name}");
        assert_eq!(
            oa::param(url, "iss").as_deref(),
            Some("http://localhost:8080"),
            "{name}"
        );
        assert_eq!(
            oa::param(url, "state").as_deref(),
            echoes_state.then_some("abc"),
            "{name}"
        );
        // The decision refuses a request that is not valid, redirecting nowhere.
        assert_error(
            oa::decide(app, &w.dm, &query, "approve", &["read"]).await,
            StatusCode::BAD_REQUEST,
            "oauth_request_invalid",
        )
        .await;
    }
    // No resource and no scope are fine; the canonical resource with a trailing slash too.
    for query in [
        base.clone(),
        oa::authorize_query(
            &client,
            REDIRECT,
            &pkce,
            Some(""),
            None,
            Some("http://localhost:8080/mcp/"),
        ),
        oa::authorize_query(
            &client,
            REDIRECT,
            &pkce,
            Some("read write"),
            None,
            Some("http://localhost:8080/mcp"),
        ),
    ] {
        let (status, body) = preview_json(app, &w.dm, &query).await;
        assert_eq!(
            (status, body["status"].as_str()),
            (StatusCode::OK, Some("ready")),
            "{query}"
        );
        assert_eq!(body["resource"], "http://localhost:8080/mcp");
    }
}

// ---------------------------------------------------------------------------------------------
// 5. Consent

#[tokio::test]
async fn consent_needs_a_session_the_same_origin_and_no_view_as() {
    let w = world().await;
    let app = &w.app;
    let client = oa::register_client(app, REDIRECT).await;
    let query = authorize(&client, &Pkce::new());
    let body = json!({"query": query, "decision": "approve", "scopes": ["read"]});
    let uri = "/api/v1/oauth/consent/decision";

    assert_error(
        app.post(uri, None, body.clone()).await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    )
    .await;
    assert_error(
        app.post("/api/v1/oauth/consent/preview", None, json!({"query": query}))
            .await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    )
    .await;
    for origin in [Some("https://evil.example"), None] {
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-type", "application/json")
            .header("cookie", &w.dm.cookie);
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        let response = app
            .send(builder.body(Body::from(body.to_string())).unwrap())
            .await;
        assert_error(response, StatusCode::FORBIDDEN, "csrf_rejected").await;
    }
    // A DM viewing as a player cannot consent, as the player or as themselves.
    let response = app
        .call_viewing_as(
            Method::POST,
            uri,
            Some(&w.dm.cookie),
            &w.a.id.to_string(),
            Some(body.clone()),
        )
        .await;
    assert_error(response, StatusCode::FORBIDDEN, "view_as_read_only").await;
    assert_eq!(oa::count(app, "SELECT COUNT(*) FROM oauth_codes").await, 0);
}

#[tokio::test]
async fn a_dm_chooses_scopes_and_a_player_can_only_read() {
    let w = world().await;
    let app = &w.app;
    let client = oa::register_client(app, REDIRECT).await;
    let pkce = Pkce::new();
    // The app asks for everything; only read is ticked (the preview names what is allowed).
    let query = oa::authorize_query(
        &client,
        REDIRECT,
        &pkce,
        Some("read write publish"),
        Some("s"),
        None,
    );
    let (_, body) = preview_json(app, &w.dm, &query).await;
    assert_eq!(body["status"], "ready");
    assert_eq!(body["clientName"], "Test client");
    assert_eq!(body["redirectHost"], "client.example");
    assert_eq!(body["redirectIsLoopback"], false);
    assert_eq!(body["requestedScopes"], json!(["read", "write", "publish"]));
    assert_eq!(body["allowedScopes"], json!(["read", "write", "publish"]));
    assert_eq!(body["defaultScopes"], json!(["read"]));
    assert_eq!(body["grantDays"], 90);
    assert_eq!(body["signedInAs"]["username"], "gamemaster");
    assert_eq!(body["signedInAs"]["role"], "dm");
    let (_, body) = preview_json(app, &w.a, &query).await;
    assert_eq!(body["allowedScopes"], json!(["read"]));
    assert_eq!(body["signedInAs"]["role"], "player");

    // DM matrix: publish brings write, read is always there.
    for (ticked, granted) in [
        (vec![], "read"),
        (vec!["read"], "read"),
        (vec!["write"], "read write"),
        (vec!["publish"], "read write publish"),
        (vec!["read", "write", "publish"], "read write publish"),
    ] {
        let pkce = Pkce::new();
        let query = oa::authorize_query(&client, REDIRECT, &pkce, None, None, None);
        let redirect = oa::approve(app, &w.dm, &query, &ticked).await;
        let code = oa::param(&redirect, "code").unwrap();
        let (status, token) = oa::exchange(app, &client, &code, &pkce.verifier, REDIRECT, None).await;
        assert_eq!(status, StatusCode::OK, "{ticked:?}");
        assert_eq!(token["scope"], granted, "{ticked:?}");
    }

    // A player is refused write and publish, not clipped; nothing is stored.
    let before = oa::count(app, "SELECT COUNT(*) FROM oauth_codes").await;
    for scopes in [vec!["write"], vec!["publish"], vec!["read", "write"]] {
        let response = oa::decide(app, &w.a, &query, "approve", &scopes).await;
        assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_token_scope").await;
    }
    assert_eq!(oa::count(app, "SELECT COUNT(*) FROM oauth_codes").await, before);
    let redirect = oa::approve(app, &w.a, &query, &["read"]).await;
    assert!(oa::param(&redirect, "code").is_some());
}

#[tokio::test]
async fn deny_and_approve_redirect_to_the_registered_uri_with_iss_and_state() {
    let w = world().await;
    let app = &w.app;
    let registered = "https://client.example/cb?tenant=a%20b";
    let client = oa::register_client(app, registered).await;
    let pkce = Pkce::new();
    let query = oa::authorize_query(&client, registered, &pkce, None, Some("keep me&safe"), None);
    let denied = body_json(oa::decide(app, &w.dm, &query, "deny", &[]).await).await;
    let url = denied["redirectUrl"].as_str().unwrap();
    assert!(
        url.starts_with("https://client.example/cb?tenant=a+b")
            || url.starts_with("https://client.example/cb?tenant=a%20b"),
        "{url}"
    );
    assert_eq!(oa::param(url, "tenant").as_deref(), Some("a b"));
    assert_eq!(oa::param(url, "error").as_deref(), Some("access_denied"));
    assert_eq!(oa::param(url, "state").as_deref(), Some("keep me&safe"));
    assert_eq!(oa::param(url, "iss").as_deref(), Some("http://localhost:8080"));
    assert!(oa::param(url, "code").is_none());

    let approved = oa::approve(app, &w.dm, &query, &["read"]).await;
    assert_eq!(oa::param(&approved, "tenant").as_deref(), Some("a b"));
    assert_eq!(oa::param(&approved, "state").as_deref(), Some("keep me&safe"));
    assert_eq!(
        oa::param(&approved, "iss").as_deref(),
        Some("http://localhost:8080")
    );
    assert!(oa::param(&approved, "code").unwrap().starts_with("lfc_"));
    assert!(url::Url::parse(&approved).unwrap().fragment().is_none());
    // Without a state, none is sent.
    let no_state = oa::authorize_query(&client, registered, &pkce, None, None, None);
    let denied = body_json(oa::decide(app, &w.dm, &no_state, "deny", &[]).await).await;
    assert!(oa::param(denied["redirectUrl"].as_str().unwrap(), "state").is_none());
    // Every approval is a new code.
    let second = oa::approve(app, &w.dm, &query, &["read"]).await;
    assert_ne!(oa::param(&approved, "code"), oa::param(&second, "code"));
}

#[tokio::test]
async fn switching_off_between_preview_and_decision_stops_the_approval() {
    let w = world().await;
    let client = oa::register_client(&w.app, REDIRECT).await;
    let query = authorize(&client, &Pkce::new());
    assert_eq!(oa::preview(&w.app, &w.dm, &query).await.status(), StatusCode::OK);
    disable(&w).await;
    for decision in ["approve", "deny"] {
        assert_error(
            oa::decide(&w.app, &w.dm, &query, decision, &["read"]).await,
            StatusCode::CONFLICT,
            "agent_access_disabled",
        )
        .await;
    }
    assert_eq!(oa::count(&w.app, "SELECT COUNT(*) FROM oauth_codes").await, 0);
}

#[tokio::test]
async fn a_deactivated_account_cannot_consent() {
    let w = world().await;
    let client = oa::register_client(&w.app, REDIRECT).await;
    let query = authorize(&client, &Pkce::new());
    let response = w
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/deactivate", w.a.id),
            Some(&w.dm.cookie),
            None,
        )
        .await;
    assert!(response.status().is_success());
    assert_error(
        oa::decide(&w.app, &w.a, &query, "approve", &["read"]).await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    )
    .await;
}

#[tokio::test]
async fn twenty_apps_is_the_limit_and_the_same_app_replaces_its_grant() {
    let w = world().await;
    let app = &w.app;
    let first_client = oa::register_client(app, REDIRECT).await;
    let pkce = Pkce::new();
    let query = oa::authorize_query(&first_client, REDIRECT, &pkce, None, None, None);
    let redirect = oa::approve(app, &w.a, &query, &["read"]).await;
    let (_, first) = oa::exchange(
        app,
        &first_client,
        &oa::param(&redirect, "code").unwrap(),
        &pkce.verifier,
        REDIRECT,
        None,
    )
    .await;
    let first_access = first["access_token"].as_str().unwrap().to_owned();
    assert_eq!(oa::mcp_status(app, Some(&first_access)).await, StatusCode::OK);

    // Connecting the same app again replaces its grant.
    let pkce = Pkce::new();
    let query = oa::authorize_query(&first_client, REDIRECT, &pkce, None, None, None);
    let redirect = oa::approve(app, &w.a, &query, &["read"]).await;
    let (status, second) = oa::exchange(
        app,
        &first_client,
        &oa::param(&redirect, "code").unwrap(),
        &pkce.verifier,
        REDIRECT,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        oa::mcp_status(app, Some(&first_access)).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        oa::mcp_status(app, second["access_token"].as_str()).await,
        StatusCode::OK
    );
    assert_eq!(
        oa::count(app, "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL").await,
        1
    );

    // 19 more apps make 20; a 21st is refused with a clear message, nothing is evicted.
    for _ in 0..19 {
        oa::connect(app, &w.a, &["read"]).await;
    }
    assert_eq!(
        oa::count(app, "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL").await,
        20
    );
    let extra = oa::register_client(app, REDIRECT).await;
    let query = authorize(&extra, &Pkce::new());
    assert_error(
        oa::preview(app, &w.a, &query).await,
        StatusCode::CONFLICT,
        "oauth_grant_limit",
    )
    .await;
    assert_error(
        oa::decide(app, &w.a, &query, "approve", &["read"]).await,
        StatusCode::CONFLICT,
        "oauth_grant_limit",
    )
    .await;
    assert_eq!(
        oa::count(app, "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL").await,
        20
    );
    // An app that already has a grant can still connect again.
    let query = authorize(&first_client, &Pkce::new());
    assert_eq!(oa::preview(app, &w.a, &query).await.status(), StatusCode::OK);
    // The manual 20-token cap is separate from grants.
    let response = app
        .post(
            "/api/v1/account/agent-tokens",
            Some(&w.a.cookie),
            json!({"name": "manual", "expiresInDays": 30, "toolSet": "full"}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
}

// ---------------------------------------------------------------------------------------------
// 6. The authorization code and the token endpoint

/// Consent for a fresh client; the code, its client and PKCE pair.
async fn consent(w: &World, actor: &Actor, scopes: &[&str]) -> (String, String, Pkce) {
    let client = oa::register_client(&w.app, REDIRECT).await;
    consent_for(w, actor, &client, scopes).await
}

async fn consent_for(w: &World, actor: &Actor, client: &str, scopes: &[&str]) -> (String, String, Pkce) {
    let pkce = Pkce::new();
    let query = oa::authorize_query(client, REDIRECT, &pkce, None, Some("s"), None);
    let redirect = oa::approve(&w.app, actor, &query, scopes).await;
    (oa::param(&redirect, "code").unwrap(), client.to_owned(), pkce)
}

#[tokio::test]
async fn the_code_flow_returns_the_documented_response() {
    let w = world().await;
    let (code, client, pkce) = consent(&w, &w.dm, &["write"]).await;
    let (status, headers, body) = oa::form_post(
        &w.app,
        "/oauth/token",
        &[
            ("grant_type", "authorization_code"),
            ("client_id", &client),
            ("code", &code),
            ("code_verifier", &pkce.verifier),
            ("redirect_uri", REDIRECT),
            ("resource", "http://localhost:8080/mcp"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(headers["pragma"], "no-cache");
    assert_eq!(headers["access-control-allow-origin"], "*");
    assert_eq!(body["token_type"], "Bearer");
    assert_eq!(body["expires_in"], 3600);
    assert_eq!(body["scope"], "read write");
    let access = body["access_token"].as_str().unwrap();
    let refresh = body["refresh_token"].as_str().unwrap();
    assert!(access.starts_with("lfo_") && access.len() == 47);
    assert!(refresh.starts_with("lfr_") && refresh.len() == 47);
    assert_eq!(oa::mcp_status(&w.app, Some(access)).await, StatusCode::OK);
    // The grant is one api_tokens row named after the client, with a full tool set.
    let row: (String, String, i64, i64) = sqlx::query_as(
        "SELECT name, tool_set, expires_at - created_at, grant_expires_at - created_at FROM api_tokens WHERE client_id IS NOT NULL",
    )
    .fetch_one(&w.app.db.reader)
    .await
    .unwrap();
    assert_eq!(
        row,
        ("Test client".to_owned(), "full".to_owned(), HOUR_MS, 90 * DAY_MS)
    );
}

#[tokio::test]
async fn a_code_works_once_and_a_replay_kills_the_grant() {
    let w = world().await;
    let (code, client, pkce) = consent(&w, &w.a, &["read"]).await;
    let (status, first) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(status, StatusCode::OK);
    let access = first["access_token"].as_str().unwrap().to_owned();
    assert_eq!(oa::mcp_status(&w.app, Some(&access)).await, StatusCode::OK);
    let (status, body) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    assert_eq!(body["error_description"], "The grant is invalid or has expired.");
    assert_eq!(
        oa::mcp_status(&w.app, Some(&access)).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL"
        )
        .await,
        0
    );
    // The refresh token died with it.
    let (status, body) = oa::refresh(&w.app, &client, first["refresh_token"].as_str().unwrap(), None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
}

#[tokio::test]
async fn a_wrong_verifier_burns_the_code() {
    let w = world().await;
    let (code, client, pkce) = consent(&w, &w.a, &["read"]).await;
    let (status, body) = oa::exchange(&w.app, &client, &code, &"a".repeat(64), REDIRECT, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    let (status, body) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL"
        )
        .await,
        0
    );
}

#[tokio::test]
async fn a_code_is_bound_to_everything_it_was_issued_for() {
    let w = world().await;
    let other = oa::register_client(&w.app, REDIRECT).await;
    let other_redirect = "https://client.example/other".to_owned();
    let slash_redirect = format!("{REDIRECT}/");
    for (name, redirect, resource, error) in [
        ("redirect_uri", other_redirect.as_str(), None, "invalid_grant"),
        (
            "redirect trailing slash",
            slash_redirect.as_str(),
            None,
            "invalid_grant",
        ),
        (
            "resource",
            REDIRECT,
            Some("https://evil.example/mcp"),
            "invalid_target",
        ),
    ] {
        let (code, client, pkce) = consent(&w, &w.a, &["read"]).await;
        let (status, body) = oa::exchange(&w.app, &client, &code, &pkce.verifier, redirect, resource).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some(error)),
            "{name}"
        );
    }
    // Another client's id presents the code: refused, and the code is burned.
    let (code, client, pkce) = consent(&w, &w.a, &["read"]).await;
    let (status, body) = oa::exchange(&w.app, &other, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    let (status, _) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Unknown or malformed client ids.
    let (code, _client, pkce) = consent(&w, &w.a, &["read"]).await;
    for id in ["nope", "00000000-0000-7000-8000-000000000000"] {
        let (status, body) = oa::exchange(&w.app, id, &code, &pkce.verifier, REDIRECT, None).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_client")),
            "{id}"
        );
    }
}

#[tokio::test]
async fn a_code_expires_after_a_minute() {
    let w = world().await;
    let (code, client, pkce) = consent(&w, &w.a, &["read"]).await;
    w.app.state.clock.advance(61_000);
    let (status, body) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    // 59 seconds is fine.
    let (code, client, pkce) = consent(&w, &w.a, &["read"]).await;
    w.app.state.clock.advance(59_000);
    let (status, _) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn the_token_endpoint_refuses_malformed_requests() {
    let w = world().await;
    let (code, client, pkce) = consent(&w, &w.a, &["read"]).await;
    let ok_pairs = |verifier: &str| {
        vec![
            ("grant_type".to_owned(), "authorization_code".to_owned()),
            ("client_id".to_owned(), client.clone()),
            ("code".to_owned(), code.clone()),
            ("code_verifier".to_owned(), verifier.to_owned()),
            ("redirect_uri".to_owned(), REDIRECT.to_owned()),
        ]
    };
    let send = |pairs: Vec<(String, String)>| {
        let app = &w.app;
        async move {
            let refs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            oa::form_post(app, "/oauth/token", &refs).await
        }
    };
    // Verifier shapes.
    for verifier in ["short", &"a".repeat(129), &format!("{}!", "a".repeat(50))] {
        let (status, _, body) = send(ok_pairs(verifier)).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_request")),
            "{verifier}"
        );
    }
    // Duplicate and missing parameters.
    let mut duplicated = ok_pairs(&pkce.verifier);
    duplicated.push(("code".into(), code.clone()));
    assert_eq!(send(duplicated).await.2["error"], "invalid_request");
    for missing in ["client_id", "code", "code_verifier", "redirect_uri"] {
        let pairs: Vec<_> = ok_pairs(&pkce.verifier)
            .into_iter()
            .filter(|(k, _)| k != missing)
            .collect();
        assert_eq!(send(pairs).await.2["error"], "invalid_request", "{missing}");
    }
    // Grant types.
    for grant in ["password", "client_credentials", "implicit", ""] {
        let mut pairs = ok_pairs(&pkce.verifier);
        pairs[0].1 = grant.to_owned();
        let (status, _, body) = send(pairs).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("unsupported_grant_type")),
            "{grant}"
        );
    }
    // A secret, or an Authorization header.
    let mut with_secret = ok_pairs(&pkce.verifier);
    with_secret.push(("client_secret".into(), "x".into()));
    let (status, _, body) = send(with_secret).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_client"))
    );
    let body_text = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(ok_pairs(&pkce.verifier))
        .finish();
    let (status, headers, body) = oa::raw_form(
        &w.app,
        "/oauth/token",
        "application/x-www-form-urlencoded",
        body_text.clone(),
        &[("authorization", "Basic eDp5")],
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::UNAUTHORIZED, Some("invalid_client"))
    );
    assert_eq!(headers["www-authenticate"], "Basic realm=\"oauth\"");
    // Content types: JSON, none, a charset parameter is fine.
    let (status, _, body) = oa::raw_form(&w.app, "/oauth/token", "application/json", "{}".into(), &[]).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_request"))
    );
    let (status, _, body) = oa::raw_form(&w.app, "/oauth/token", "", body_text.clone(), &[]).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_request"))
    );
    let big = format!("{body_text}&pad={}", "x".repeat(9000));
    let (status, _, body) = oa::raw_form(
        &w.app,
        "/oauth/token",
        "application/x-www-form-urlencoded",
        big,
        &[],
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_request"))
    );
    // The code survived all of that (none of those reached the code), and the charset form works.
    let (status, _, body) = oa::raw_form(
        &w.app,
        "/oauth/token",
        "application/x-www-form-urlencoded; charset=UTF-8",
        body_text,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // GET is not allowed.
    let get = w.app.get("/oauth/token").await;
    assert_eq!(get.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn failed_token_requests_are_limited_per_address() {
    let app = TestApp::with_options(common::Options {
        rate_limits: loreforge_server::auth::limits::RateLimitConfig::default(),
        ..common::Options::default()
    })
    .await;
    oa::exec(
        &app,
        "INSERT INTO modules (key, state, updated_at) VALUES ('agent_access', 'installed', 0)",
    )
    .await;
    let mut limited = None;
    for _ in 0..30 {
        let (status, headers, body) =
            oa::form_post(&app, "/oauth/token", &[("grant_type", "password")]).await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            limited = Some((headers, body));
            break;
        }
    }
    let (headers, body) = limited.expect("the 21st failure is limited");
    assert!(headers.contains_key("retry-after"));
    assert_eq!(body, json!({"error": "temporarily_unavailable"}));
}

#[tokio::test]
async fn the_owner_must_still_be_there_and_the_role_is_folded_at_redemption() {
    let w = world().await;
    // Deactivated before redemption: the account's codes are gone with its other credentials.
    let (code, client, pkce) = consent(&w, &w.a, &["read"]).await;
    let response = w
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/deactivate", w.a.id),
            Some(&w.dm.cookie),
            None,
        )
        .await;
    assert!(response.status().is_success());
    let (status, body) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    // Deactivated without the delete (the row says inactive): still refused.
    let (code, client, pkce) = consent(&w, &w.b, &["read"]).await;
    oa::exec(
        &w.app,
        &format!(
            "UPDATE users SET active = 0 WHERE id = X'{}'",
            hex(&w.b.id.to_string())
        ),
    )
    .await;
    let (status, body) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );

    // A DM whose role changed (outside the API) between consent and redemption gets read only.
    let w = world().await;
    let (code, client, pkce) = consent(&w, &w.dm, &["publish"]).await;
    oa::exec(
        &w.app,
        &format!(
            "UPDATE users SET role = 'player' WHERE id = X'{}'",
            hex(&w.dm.id.to_string())
        ),
    )
    .await;
    let (status, body) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["scope"], "read");
}

// ---------------------------------------------------------------------------------------------
// 7. Refresh tokens

#[tokio::test]
async fn a_refresh_rotates_both_tokens_and_a_replay_revokes_the_grant() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.dm, &["write"]).await;
    let (access1, refresh1) = (
        first["access_token"].as_str().unwrap(),
        first["refresh_token"].as_str().unwrap(),
    );
    let (status, second) = oa::refresh(&w.app, &client, refresh1, None).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    let (access2, refresh2) = (
        second["access_token"].as_str().unwrap(),
        second["refresh_token"].as_str().unwrap(),
    );
    assert_ne!(access1, access2);
    assert_ne!(refresh1, refresh2);
    assert_eq!(second["scope"], "read write");
    assert_eq!(second["expires_in"], 3600);
    // The new access token works, the old one only for a short overlap (see
    // the_access_token_a_refresh_replaced_works_for_a_few_minutes_only), and the grant keeps its id.
    assert_eq!(oa::mcp_status(&w.app, Some(access1)).await, StatusCode::OK);
    assert_eq!(oa::mcp_status(&w.app, Some(access2)).await, StatusCode::OK);
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL"
        )
        .await,
        1
    );

    // The retired refresh token, replayed, revokes everything.
    let (status, body) = oa::refresh(&w.app, &client, refresh1, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    assert_eq!(
        oa::mcp_status(&w.app, Some(access2)).await,
        StatusCode::UNAUTHORIZED
    );
    let (status, _) = oa::refresh(&w.app, &client, refresh2, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL"
        )
        .await,
        0
    );
    assert_eq!(
        oa::count(&w.app, "SELECT COUNT(*) FROM oauth_refresh_tokens").await,
        0
    );
}

#[tokio::test]
async fn only_five_retired_refresh_tokens_are_kept() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let mut refresh = first["refresh_token"].as_str().unwrap().to_owned();
    for _ in 0..8 {
        let (status, next) = oa::refresh(&w.app, &client, &refresh, None).await;
        assert_eq!(status, StatusCode::OK);
        refresh = next["refresh_token"].as_str().unwrap().to_owned();
    }
    assert_eq!(
        oa::count(&w.app, "SELECT COUNT(*) FROM oauth_refresh_tokens").await,
        6
    );
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM oauth_refresh_tokens WHERE used_at IS NULL"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn a_grant_lasts_ninety_days_from_its_last_use() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let mut refresh = first["refresh_token"].as_str().unwrap().to_owned();
    // 89 days later it still works and slides forward; again 89 days after that.
    for _ in 0..2 {
        w.app.state.clock.advance(89 * DAY_MS);
        let (status, next) = oa::refresh(&w.app, &client, &refresh, None).await;
        assert_eq!(status, StatusCode::OK, "{next}");
        refresh = next["refresh_token"].as_str().unwrap().to_owned();
    }
    // The listing shows the grant's end, not the access token's.
    let listed = body_json(w.app.get_as("/api/v1/account/agent-tokens", &w.a.cookie).await).await;
    let token = &listed["tokens"][0];
    assert_eq!(token["kind"], "oauth");
    assert_eq!(token["redirectHost"], "client.example");
    assert_eq!(token["name"], "Test client");
    assert_eq!(token["expired"], false);
    // Unused for 91 days: gone.
    w.app.state.clock.advance(91 * DAY_MS);
    let (status, body) = oa::refresh(&w.app, &client, &refresh, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    // And the housekeeping removes it.
    let mut conn = w.app.db.writer.acquire().await.unwrap();
    loreforge_server::commands::purge_oauth(&mut conn, w.app.state.clock.now_ms()).await;
    drop(conn);
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL"
        )
        .await,
        0
    );
}

#[tokio::test]
async fn an_access_token_lasts_an_hour_and_a_refresh_restores_it() {
    let w = world().await;
    // Stop the clock, so "an hour" is exact.
    w.app.state.clock.set(w.app.state.clock.now_ms());
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let access = first["access_token"].as_str().unwrap();
    w.app.state.clock.advance(HOUR_MS - 1);
    assert_eq!(oa::mcp_status(&w.app, Some(access)).await, StatusCode::OK);
    w.app.state.clock.advance(2);
    let response = oa::mcp(&w.app, Some(access), "tools/list", json!({})).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(
        header(&response, "www-authenticate")
            .unwrap()
            .ends_with("error=\"invalid_token\"")
    );
    let (status, next) = oa::refresh(&w.app, &client, first["refresh_token"].as_str().unwrap(), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        oa::mcp_status(&w.app, next["access_token"].as_str()).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_refresh_may_narrow_the_scope_but_never_widen_it() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.dm, &["write"]).await;
    assert_eq!(first["scope"], "read write");
    let (status, narrowed) = oa::refresh(
        &w.app,
        &client,
        first["refresh_token"].as_str().unwrap(),
        Some("read"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(narrowed["scope"], "read");
    let refresh = narrowed["refresh_token"].as_str().unwrap();
    // Widening past the grant is refused (without costing the token), and unknown scopes too.
    for scope in ["publish", "read publish", "admin"] {
        let (status, body) = oa::refresh(&w.app, &client, refresh, Some(scope)).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_scope")),
            "{scope}"
        );
    }
    // The narrowing was for that one access token: the grant keeps what the person granted.
    let (status, same) = oa::refresh(&w.app, &client, refresh, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(same["scope"], "read write");
}

#[tokio::test]
async fn a_narrowed_access_token_is_narrow_but_the_grant_keeps_its_scopes() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.dm, &["publish"]).await;
    let (_, narrowed) = oa::refresh(
        &w.app,
        &client,
        first["refresh_token"].as_str().unwrap(),
        Some("read"),
    )
    .await;
    assert_eq!(narrowed["scope"], "read");
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL AND scopes LIKE '%publish%'"
        )
        .await,
        1
    );
    // The narrow token is narrow where it counts: on /mcp it has no write or publish tool, while
    // the grant (the refresh token) can still mint one that has them.
    let narrow = oa::tool_names(&w.app, narrowed["access_token"].as_str().unwrap()).await;
    assert!(!narrow.iter().any(|n| n == "create_page" || n == "set_audience"));
    let (_, wide) = oa::refresh(&w.app, &client, narrowed["refresh_token"].as_str().unwrap(), None).await;
    let wide = oa::tool_names(&w.app, wide["access_token"].as_str().unwrap()).await;
    assert!(wide.iter().any(|n| n == "create_page") && wide.iter().any(|n| n == "set_audience"));
}

#[tokio::test]
async fn a_refresh_after_the_public_url_changed_is_an_invalid_grant() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    oa::exec(
        &w.app,
        "UPDATE api_tokens SET resource = 'https://old.example.test/mcp' WHERE client_id IS NOT NULL",
    )
    .await;
    let (status, body) = oa::refresh(&w.app, &client, first["refresh_token"].as_str().unwrap(), None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
}

#[tokio::test]
async fn a_replay_still_revokes_after_the_person_approves_another_app() {
    let w = world().await;
    let (code, client, pkce) = consent(&w, &w.a, &["read"]).await;
    let (status, first) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(status, StatusCode::OK);
    let access = first["access_token"].as_str().unwrap().to_owned();
    // Another approval by the same person must not erase the used code.
    let _ = consent(&w, &w.a, &["read"]).await;
    let (status, body) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    assert_eq!(
        oa::mcp_status(&w.app, Some(&access)).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_refresh_needs_the_right_client_the_right_resource_and_the_switch() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let refresh = first["refresh_token"].as_str().unwrap();
    let other = oa::register_client(&w.app, REDIRECT).await;
    let (status, body) = oa::refresh(&w.app, &other, refresh, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    let (status, _, body) = oa::form_post(
        &w.app,
        "/oauth/token",
        &[
            ("grant_type", "refresh_token"),
            ("client_id", &client),
            ("refresh_token", refresh),
            ("resource", "https://evil.example/mcp"),
        ],
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_target"))
    );
    // A body of another kind of secret is no refresh token.
    let (status, body) = oa::refresh(&w.app, &client, first["access_token"].as_str().unwrap(), None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    // Switched off: 404 everywhere; on again, the same refresh token still works.
    disable(&w).await;
    assert_eq!(
        oa::refresh(&w.app, &client, refresh, None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        oa::mcp_status(&w.app, first["access_token"].as_str()).await,
        StatusCode::NOT_FOUND
    );
    enable(&w).await;
    let (status, body) = oa::refresh(&w.app, &client, refresh, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn a_demoted_owner_loses_the_grant() {
    let w = world().await;
    // A second DM so the first can be demoted.
    let promoted = w
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", w.a.id),
            Some(&w.dm.cookie),
            None,
        )
        .await;
    assert!(promoted.status().is_success());
    let a = w.app.login("player-a", common::PASSWORD).await;
    let a = Actor::from_sign_in(a, "player-a").await;
    let (first, client) = oa::connect(&w.app, &a, &["publish"]).await;
    let demoted = w
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/demote", w.a.id),
            Some(&w.dm.cookie),
            None,
        )
        .await;
    assert!(demoted.status().is_success());
    let (status, body) = oa::refresh(&w.app, &client, first["refresh_token"].as_str().unwrap(), None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    assert_eq!(
        oa::mcp_status(&w.app, first["access_token"].as_str()).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn two_refreshes_at_once_let_one_through_and_revoke_the_grant() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let refresh = first["refresh_token"].as_str().unwrap();
    let ((s1, b1), (s2, b2)) = tokio::join!(
        oa::refresh(&w.app, &client, refresh, None),
        oa::refresh(&w.app, &client, refresh, None)
    );
    let mut statuses = [s1, s2];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::BAD_REQUEST]);
    let winner = if s1 == StatusCode::OK { &b1 } else { &b2 };
    // The replay revoked the grant, so even the winner's tokens are dead afterwards.
    assert_eq!(
        oa::mcp_status(&w.app, winner["access_token"].as_str()).await,
        StatusCode::UNAUTHORIZED
    );
}

// ---------------------------------------------------------------------------------------------
// 8. Revocation

#[tokio::test]
async fn revoking_a_token_ends_the_grant() {
    let w = world().await;
    for use_refresh in [false, true] {
        let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
        let token = first[if use_refresh {
            "refresh_token"
        } else {
            "access_token"
        }]
        .as_str()
        .unwrap();
        let (status, headers, body) = oa::form_post(
            &w.app,
            "/oauth/revoke",
            &[("client_id", &client), ("token", token)],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({}));
        assert_eq!(headers["cache-control"], "no-store");
        assert_eq!(headers["access-control-allow-origin"], "*");
        assert_eq!(
            oa::mcp_status(&w.app, first["access_token"].as_str()).await,
            StatusCode::UNAUTHORIZED
        );
        let (status, _) = oa::refresh(&w.app, &client, first["refresh_token"].as_str().unwrap(), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn revoking_something_else_changes_nothing_and_says_nothing() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let other = oa::register_client(&w.app, REDIRECT).await;
    let manual = common::mcp::mint(&w.app, &w.a, "full").await;
    for (client_id, token) in [
        (other.as_str(), first["access_token"].as_str().unwrap()),
        (other.as_str(), first["refresh_token"].as_str().unwrap()),
        (client.as_str(), "garbage"),
        (client.as_str(), manual.as_str()),
        (client.as_str(), &format!("lfo_{}", "a".repeat(43))),
        ("not-a-uuid", first["access_token"].as_str().unwrap()),
    ] {
        let (status, _, body) = oa::form_post(
            &w.app,
            "/oauth/revoke",
            &[("client_id", client_id), ("token", token)],
        )
        .await;
        assert_eq!((status, body), (StatusCode::OK, json!({})), "{token}");
    }
    assert_eq!(
        oa::mcp_status(&w.app, first["access_token"].as_str()).await,
        StatusCode::OK
    );
    assert_eq!(oa::mcp_status(&w.app, Some(&manual)).await, StatusCode::OK);
    let (status, _, _) = oa::form_post(&w.app, "/oauth/revoke", &[("client_id", &client)]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let preflight = w
        .app
        .send(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/oauth/revoke")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
}

// ---------------------------------------------------------------------------------------------
// 9. OAuth access tokens on /mcp

const CHALLENGE: &str = "Bearer realm=\"Loreforge\", resource_metadata=\"http://localhost:8080/.well-known/oauth-protected-resource/mcp\"";

#[tokio::test]
async fn mcp_points_unauthenticated_callers_at_the_metadata() {
    let w = world().await;
    let response = oa::mcp(&w.app, None, "tools/list", json!({})).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header(&response, "www-authenticate"), Some(CHALLENGE));
    assert_eq!(header(&response, "cache-control"), Some("no-store"));
    // A GET gets the same 401 before the 405.
    let get = w
        .app
        .send(
            Request::get("/mcp")
                .header("host", oa::host(&w.app))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(get.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header(&get, "www-authenticate"), Some(CHALLENGE));
    // Another scheme is not a failed bearer.
    let basic = w
        .app
        .send(
            Request::post("/mcp")
                .header("host", oa::host(&w.app))
                .header("authorization", "Basic eDp5")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(header(&basic, "www-authenticate"), Some(CHALLENGE));
}

#[tokio::test]
async fn every_kind_of_bad_oauth_bearer_is_invalid_token() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let access = first["access_token"].as_str().unwrap().to_owned();
    let refresh = first["refresh_token"].as_str().unwrap().to_owned();
    let manual = common::mcp::mint(&w.app, &w.a, "full").await;
    let failing = format!("{CHALLENGE}, error=\"invalid_token\"");

    // The body of an OAuth token under the manual prefix, and the reverse.
    let swapped_manual = format!("lf_{}", access.strip_prefix("lfo_").unwrap());
    let swapped_oauth = format!("lfo_{}", manual.strip_prefix("lf_").unwrap());
    let code = {
        let pkce = Pkce::new();
        let query = oa::authorize_query(&client, REDIRECT, &pkce, None, None, None);
        oa::param(&oa::approve(&w.app, &w.a, &query, &["read"]).await, "code").unwrap()
    };
    for (name, bearer) in [
        ("garbage", "Bearer-me".to_owned()),
        ("unknown", format!("lfo_{}", "a".repeat(43))),
        ("oauth body under lf_", swapped_manual),
        ("manual body under lfo_", swapped_oauth),
        ("a refresh token", refresh.clone()),
        ("a code", code),
    ] {
        let response = oa::mcp(&w.app, Some(&bearer), "tools/list", json!({})).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{name}");
        assert_eq!(
            header(&response, "www-authenticate"),
            Some(failing.as_str()),
            "{name}"
        );
    }
    // Revoked.
    oa::revoke(&w.app, &client, &access).await;
    let response = oa::mcp(&w.app, Some(&access), "tools/list", json!({})).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(header(&response, "www-authenticate"), Some(failing.as_str()));
    // The manual token is untouched by all of it.
    assert_eq!(oa::mcp_status(&w.app, Some(&manual)).await, StatusCode::OK);
}

#[tokio::test]
async fn an_access_token_is_bound_to_this_instances_resource() {
    let w = world().await;
    let (first, _) = oa::connect(&w.app, &w.a, &["read"]).await;
    let access = first["access_token"].as_str().unwrap();
    assert_eq!(oa::mcp_status(&w.app, Some(access)).await, StatusCode::OK);
    oa::exec(
        &w.app,
        "UPDATE api_tokens SET resource = 'https://elsewhere.example/mcp' WHERE client_id IS NOT NULL",
    )
    .await;
    assert_eq!(
        oa::mcp_status(&w.app, Some(access)).await,
        StatusCode::UNAUTHORIZED
    );
    // (A grant with no resource at all cannot exist: the table's check refuses it.)
}

#[tokio::test]
async fn oauth_tokens_see_the_same_tools_as_manual_tokens_with_the_same_scopes() {
    let w = world().await;
    let mut seen = Vec::new();
    for (who, scopes) in [
        (&w.dm, vec!["read"]),
        (&w.dm, vec!["write"]),
        (&w.dm, vec!["publish"]),
        (&w.a, vec!["read"]),
    ] {
        let (access, _) = oa::oauth_token(&w.app, who, &scopes).await;
        let manual = common::mcp::mint_scoped(&w.app, who, "full", &scopes).await;
        let ours = oa::tool_names(&w.app, &access).await;
        assert_eq!(ours, oa::tool_names(&w.app, &manual).await, "{scopes:?}");
        seen.push(ours.len());
    }
    assert!(
        seen[0] < seen[1] && seen[1] < seen[2],
        "write and publish add tools: {seen:?}"
    );
    assert!(
        seen[3] <= seen[0],
        "a player's read token sees no more than a DM's"
    );
}

#[tokio::test]
async fn an_oauth_write_is_attributed_to_the_grant_and_survives_a_refresh() {
    let w = world().await;
    let universe = w.universe("Faerun", common::everyone()).await;
    let (first, client) = oa::connect(&w.app, &w.dm, &["write"]).await;
    let write = |access: String, title: &'static str| {
        let app = &w.app;
        async move {
            let response = oa::mcp(
                app,
                Some(&access),
                "tools/call",
                json!({"name": "create_page", "arguments": {"universeId": universe, "kind": "site", "title": title}}),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let body = body_json(response).await;
            assert_eq!(body["result"]["isError"], false, "{body}");
        }
    };
    write(first["access_token"].as_str().unwrap().to_owned(), "One").await;
    let (status, next) = oa::refresh(&w.app, &client, first["refresh_token"].as_str().unwrap(), None).await;
    assert_eq!(status, StatusCode::OK);
    write(next["access_token"].as_str().unwrap().to_owned(), "Two").await;
    let attributed: Vec<(Vec<u8>, String)> = sqlx::query_as(
        "SELECT via_token_id, via_token_name FROM page_revisions WHERE via_token_id IS NOT NULL",
    )
    .fetch_all(&w.app.db.reader)
    .await
    .unwrap();
    assert_eq!(attributed.len(), 2);
    let grant: Vec<u8> = sqlx::query_scalar("SELECT id FROM api_tokens WHERE client_id IS NOT NULL")
        .fetch_one(&w.app.db.reader)
        .await
        .unwrap();
    assert!(
        attributed
            .iter()
            .all(|(id, name)| *id == grant && name == "Test client")
    );
    // A read-only grant cannot write.
    let (read, _) = oa::oauth_token(&w.app, &w.dm, &["read"]).await;
    let response = oa::mcp(
        &w.app,
        Some(&read),
        "tools/call",
        json!({"name": "create_page", "arguments": {"universeId": universe, "kind": "site", "title": "Three"}}),
    )
    .await;
    let body = body_json(response).await;
    assert!(
        body.get("error").is_some() || body["result"]["isError"] == true,
        "{body}"
    );
    assert_eq!(
        oa::count(&w.app, "SELECT COUNT(*) FROM pages WHERE title = 'Three'").await,
        0
    );
}

#[tokio::test]
async fn use_is_recorded_and_the_per_token_limit_applies() {
    let w = world().await;
    let (first, _) = oa::connect(&w.app, &w.a, &["read"]).await;
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL AND last_used_at IS NULL"
        )
        .await,
        1
    );
    assert_eq!(
        oa::mcp_status(&w.app, first["access_token"].as_str()).await,
        StatusCode::OK
    );
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL AND last_used_at IS NOT NULL"
        )
        .await,
        1
    );

    let limited = TestApp::with_options(common::Options {
        rate_limits: loreforge_server::auth::limits::RateLimitConfig {
            per_token: governor::Quota::per_minute(std::num::NonZeroU32::new(1).unwrap()),
            ..loreforge_server::auth::limits::RateLimitConfig::relaxed()
        },
        ..common::Options::default()
    })
    .await;
    let dm = limited.setup_dm("gamemaster").await;
    oa::exec(
        &limited,
        "INSERT INTO modules (key, state, updated_at) VALUES ('agent_access', 'installed', 0)",
    )
    .await;
    let (access, _) = oa::oauth_token(&limited, &dm, &["read"]).await;
    assert_eq!(oa::mcp_status(&limited, Some(&access)).await, StatusCode::OK);
    assert_eq!(
        oa::mcp_status(&limited, Some(&access)).await,
        StatusCode::TOO_MANY_REQUESTS
    );
}

// ---------------------------------------------------------------------------------------------
// 10. Session only elsewhere

#[tokio::test]
async fn oauth_tokens_work_on_mcp_only_and_a_cookie_never_works_there() {
    let w = world().await;
    let (access, _) = oa::oauth_token(&w.app, &w.dm, &["publish"]).await;
    for uri in [
        "/api/v1/account/agent-tokens",
        "/api/v1/universes",
        "/api/v1/auth/me",
        "/api/v1/chat/conversations",
    ] {
        let response = w
            .app
            .send(
                Request::get(uri)
                    .header("authorization", format!("Bearer {access}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }
    let cookie_only = w
        .app
        .send(
            Request::post("/mcp")
                .header("host", oa::host(&w.app))
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .header("cookie", &w.dm.cookie)
                .body(Body::from(
                    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(cookie_only.status(), StatusCode::UNAUTHORIZED);
    // The token endpoint does not read the cookie either.
    let (status, _, body) = oa::raw_form(
        &w.app,
        "/oauth/token",
        "application/x-www-form-urlencoded",
        String::new(),
        &[("cookie", w.dm.cookie.as_str())],
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_request"))
    );
}

// ---------------------------------------------------------------------------------------------
// 11. Storage and logs

#[derive(Clone, Default)]
struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = Self;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test]
async fn no_secret_is_stored_or_logged() {
    let logs = LogBuffer::default();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(logs.clone())
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .finish(),
    );
    let w = world().await;
    let client = oa::register_client(&w.app, REDIRECT).await;
    let pkce = Pkce::new();
    let state = "state-value-4711";
    let query = oa::authorize_query(&client, REDIRECT, &pkce, None, Some(state), None);
    oa::preview(&w.app, &w.dm, &query).await;
    let redirect = oa::approve(&w.app, &w.dm, &query, &["write"]).await;
    let code = oa::param(&redirect, "code").unwrap();
    let (_, tokens) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    let access = tokens["access_token"].as_str().unwrap().to_owned();
    let refresh_token = tokens["refresh_token"].as_str().unwrap().to_owned();
    let (_, rotated) = oa::refresh(&w.app, &client, &refresh_token, None).await;
    let access2 = rotated["access_token"].as_str().unwrap().to_owned();
    oa::mcp_status(&w.app, Some(&access2)).await;
    oa::mcp_status(&w.app, Some(&access)).await;
    oa::revoke(&w.app, &client, rotated["refresh_token"].as_str().unwrap()).await;
    // Failing requests too.
    oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    oa::refresh(&w.app, &client, &refresh_token, None).await;

    let secrets = [
        access.as_str(),
        refresh_token.as_str(),
        code.as_str(),
        access2.as_str(),
        rotated["refresh_token"].as_str().unwrap(),
    ];
    let log = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(!log.is_empty(), "the capture works");
    for secret in
        secrets
            .iter()
            .map(|s| &s[4..])
            .chain([pkce.verifier.as_str(), state, pkce.challenge.as_str()])
    {
        assert!(!log.contains(secret), "a secret reached the log: {secret}");
    }
    assert!(!log.contains("code_verifier") && !log.contains("code_challenge"));

    // The database holds hashes only: the raw secrets are in no table, and not in the WAL.
    let _ = sqlx::query("PRAGMA wal_checkpoint(PASSIVE)")
        .execute(&w.app.db.writer)
        .await;
    let dir = w.app.state.config.data_dir.clone();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() && path.to_string_lossy().contains("db") {
            let bytes = std::fs::read(&path).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            for secret in secrets.iter().map(|s| &s[4..]).chain([pkce.verifier.as_str()]) {
                assert!(!text.contains(secret), "{} holds a secret", path.display());
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 12. Cascades

async fn grants_and_codes_of(app: &TestApp, user: uuid::Uuid) -> (i64, i64) {
    let id = hex(&user.to_string());
    (
        oa::count(
            app,
            &format!("SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL AND user_id = X'{id}'"),
        )
        .await,
        oa::count(
            app,
            &format!("SELECT COUNT(*) FROM oauth_codes WHERE user_id = X'{id}'"),
        )
        .await,
    )
}

/// A grant and a pending code for `actor`.
async fn give_a_grant_and_a_code(w: &World, actor: &Actor) {
    oa::connect(&w.app, actor, &["read"]).await;
    let client = oa::register_client(&w.app, REDIRECT).await;
    let query = authorize(&client, &Pkce::new());
    oa::approve(&w.app, actor, &query, &["read"]).await;
    assert_eq!(grants_and_codes_of(&w.app, actor.id).await.0, 1);
    assert!(grants_and_codes_of(&w.app, actor.id).await.1 >= 1);
}

#[tokio::test]
async fn account_changes_remove_grants_and_pending_codes() {
    // Deactivation.
    let w = world().await;
    give_a_grant_and_a_code(&w, &w.a).await;
    give_a_grant_and_a_code(&w, &w.b).await;
    let response = w
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/deactivate", w.a.id),
            Some(&w.dm.cookie),
            None,
        )
        .await;
    assert!(response.status().is_success());
    assert_eq!(grants_and_codes_of(&w.app, w.a.id).await, (0, 0));
    assert_eq!(
        grants_and_codes_of(&w.app, w.b.id).await.0,
        1,
        "others are untouched"
    );

    // Logout everywhere.
    let response = w
        .app
        .call(
            Method::POST,
            "/api/v1/auth/logout-everywhere",
            Some(&w.b.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(grants_and_codes_of(&w.app, w.b.id).await, (0, 0));

    // Demotion (a second DM first).
    let w = world().await;
    let promoted = w
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", w.a.id),
            Some(&w.dm.cookie),
            None,
        )
        .await;
    assert!(promoted.status().is_success());
    let a = Actor::from_sign_in(w.app.login("player-a", common::PASSWORD).await, "player-a").await;
    give_a_grant_and_a_code(&w, &a).await;
    let response = w
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/demote", w.a.id),
            Some(&w.dm.cookie),
            None,
        )
        .await;
    assert!(response.status().is_success());
    assert_eq!(grants_and_codes_of(&w.app, w.a.id).await, (0, 0));

    // Password change.
    let w = world().await;
    give_a_grant_and_a_code(&w, &w.a).await;
    let response = w
        .app
        .post(
            "/api/v1/account/password",
            Some(&w.a.cookie),
            json!({"currentPassword": common::PASSWORD, "newPassword": "a new passphrase"}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(grants_and_codes_of(&w.app, w.a.id).await, (0, 0));

    // Reset link.
    let w = world().await;
    give_a_grant_and_a_code(&w, &w.a).await;
    let link = w
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/password-reset", w.a.id),
            Some(&w.dm.cookie),
            None,
        )
        .await;
    let token = common::token_from_url(body_json(link).await["url"].as_str().unwrap());
    let done = w
        .app
        .post(
            "/api/v1/auth/password-reset",
            None,
            json!({"token": token, "password": "a fresh passphrase"}),
        )
        .await;
    assert_eq!(done.status(), StatusCode::OK);
    assert_eq!(grants_and_codes_of(&w.app, w.a.id).await, (0, 0));
}

#[tokio::test]
async fn deleting_a_client_removes_everything_it_made_and_a_used_client_is_never_swept() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let pending_client = oa::register_client(&w.app, REDIRECT).await;
    oa::approve(&w.app, &w.a, &authorize(&pending_client, &Pkce::new()), &["read"]).await;
    // Years later the client still has a grant: neither sweep touches it.
    let mut conn = w.app.db.writer.acquire().await.unwrap();
    let now = w.app.state.clock.now_ms();
    loreforge_server::repo::oauth::delete_unused_clients_before(&mut conn, now + 1000 * DAY_MS)
        .await
        .unwrap();
    loreforge_server::repo::oauth::delete_idle_clients_before(&mut conn, now + 1000 * DAY_MS)
        .await
        .unwrap();
    drop(conn);
    assert_eq!(
        oa::count(
            &w.app,
            &format!(
                "SELECT COUNT(*) FROM oauth_clients WHERE id = X'{}'",
                hex(&client)
            )
        )
        .await,
        1
    );
    // Removing the client row cascades to grants, refresh tokens and codes.
    oa::exec(&w.app, "DELETE FROM oauth_clients").await;
    for table in [
        "api_tokens WHERE client_id IS NOT NULL",
        "oauth_refresh_tokens",
        "oauth_codes",
    ] {
        assert_eq!(
            oa::count(&w.app, &format!("SELECT COUNT(*) FROM {table}")).await,
            0,
            "{table}"
        );
    }
    assert_eq!(
        oa::mcp_status(&w.app, first["access_token"].as_str()).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn revoking_from_the_account_page_kills_the_app() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let listed = body_json(w.app.get_as("/api/v1/account/agent-tokens", &w.a.cookie).await).await;
    let id = listed["tokens"][0]["id"].as_str().unwrap().to_owned();
    let response = w
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/account/agent-tokens/{id}"),
            Some(&w.a.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        oa::mcp_status(&w.app, first["access_token"].as_str()).await,
        StatusCode::UNAUTHORIZED
    );
    let (status, body) = oa::refresh(&w.app, &client, first["refresh_token"].as_str().unwrap(), None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    assert_eq!(
        oa::count(&w.app, "SELECT COUNT(*) FROM oauth_refresh_tokens").await,
        0
    );
}

// ---------------------------------------------------------------------------------------------
// Second review

/// `n` grants of other clients for `owner`, written straight into the tables.
async fn insert_other_grants(app: &TestApp, owner: uuid::Uuid, n: i64) {
    let now = app.state.clock.now_ms();
    let mut sql = String::new();
    for i in 0..n {
        let client = uuid::Uuid::now_v7();
        let grant = uuid::Uuid::now_v7();
        let (chex, ghex, uhex) = (
            hex(&client.to_string()),
            hex(&grant.to_string()),
            hex(&owner.to_string()),
        );
        sql.push_str(&format!(
            "INSERT INTO oauth_clients (id, name, redirect_uris, created_at, last_used_at) VALUES (X'{chex}', 'other {i}', '[]', {now}, {now});\n\
             INSERT INTO api_tokens (id, user_id, name, token_hash, scopes, tool_set, created_at, expires_at, client_id, resource, grant_expires_at) \
             VALUES (X'{ghex}', X'{uhex}', 'other {i}', randomblob(32), '[\"read\"]', 'full', {now}, {}, X'{chex}', '{}', {});\n",
            now + HOUR_MS,
            oa::resource(app),
            now + DAY_MS
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&app.db.writer)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_access_token_a_refresh_replaced_works_for_a_few_minutes_only() {
    let w = world().await;
    w.app.state.clock.set(w.app.state.clock.now_ms());
    let (first, client) = oa::connect(&w.app, &w.dm, &["write"]).await;
    let old = first["access_token"].as_str().unwrap();
    let (status, second) = oa::refresh(&w.app, &client, first["refresh_token"].as_str().unwrap(), None).await;
    assert_eq!(status, StatusCode::OK);
    let new = second["access_token"].as_str().unwrap();
    // A parallel worker that still holds the old token is not refused (so it has no reason to
    // replay the retired refresh token, which would revoke the grant) ...
    assert_eq!(oa::mcp_status(&w.app, Some(old)).await, StatusCode::OK);
    assert_eq!(oa::mcp_status(&w.app, Some(new)).await, StatusCode::OK);
    // ... for the overlap only.
    w.app.state.clock.advance(5 * 60_000 - 1);
    assert_eq!(oa::mcp_status(&w.app, Some(old)).await, StatusCode::OK);
    w.app.state.clock.advance(2);
    assert_eq!(oa::mcp_status(&w.app, Some(old)).await, StatusCode::UNAUTHORIZED);
    assert_eq!(oa::mcp_status(&w.app, Some(new)).await, StatusCode::OK);

    // Only the latest replaced token is kept, and revoking by it ends the grant.
    let (_, third) = oa::refresh(&w.app, &client, second["refresh_token"].as_str().unwrap(), None).await;
    let second_access = second["access_token"].as_str().unwrap();
    assert_eq!(oa::mcp_status(&w.app, Some(second_access)).await, StatusCode::OK);
    assert_eq!(oa::mcp_status(&w.app, Some(old)).await, StatusCode::UNAUTHORIZED);
    assert_eq!(oa::revoke(&w.app, &client, second_access).await, StatusCode::OK);
    assert_eq!(
        oa::mcp_status(&w.app, third["access_token"].as_str()).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_replaced_access_token_takes_the_narrowing_of_the_refresh() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.dm, &["publish"]).await;
    let old = first["access_token"].as_str().unwrap();
    assert!(
        oa::tool_names(&w.app, old)
            .await
            .iter()
            .any(|n| n == "create_page")
    );
    let (_, narrowed) = oa::refresh(
        &w.app,
        &client,
        first["refresh_token"].as_str().unwrap(),
        Some("read"),
    )
    .await;
    // The overlap never gives the old token more than the refresh just allowed.
    for token in [old, narrowed["access_token"].as_str().unwrap()] {
        assert!(
            !oa::tool_names(&w.app, token)
                .await
                .iter()
                .any(|n| n == "create_page")
        );
    }
}

#[tokio::test]
async fn a_narrowed_access_token_is_narrow_on_mcp_and_a_plain_refresh_widens_it_again() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.dm, &["publish"]).await;
    let full = oa::tool_names(&w.app, first["access_token"].as_str().unwrap()).await;
    assert!(full.iter().any(|n| n == "create_page") && full.iter().any(|n| n == "set_audience"));

    let (_, narrowed) = oa::refresh(
        &w.app,
        &client,
        first["refresh_token"].as_str().unwrap(),
        Some("read"),
    )
    .await;
    let narrow = narrowed["access_token"].as_str().unwrap();
    let names = oa::tool_names(&w.app, narrow).await;
    for write_tool in ["create_page", "set_audience"] {
        assert!(!names.iter().any(|n| n == write_tool), "{write_tool} is listed");
    }
    // A write call on the narrowed token is refused like an unknown tool.
    let universe = w.universe("Narrow", common::everyone()).await;
    let response = oa::mcp(
        &w.app,
        Some(narrow),
        "tools/call",
        json!({"name": "create_page", "arguments": {"universeId": universe, "kind": "site", "title": "No"}}),
    )
    .await;
    let body = body_json(response).await;
    assert!(
        body.get("error").is_some() || body["result"]["isError"] == true,
        "{body}"
    );
    assert_eq!(
        oa::count(&w.app, "SELECT COUNT(*) FROM pages WHERE title = 'No'").await,
        0
    );

    // A refresh without a scope gives the grant's scopes again.
    let (_, again) = oa::refresh(&w.app, &client, narrowed["refresh_token"].as_str().unwrap(), None).await;
    let names = oa::tool_names(&w.app, again["access_token"].as_str().unwrap()).await;
    assert!(names.iter().any(|n| n == "create_page") && names.iter().any(|n| n == "set_audience"));
}

#[tokio::test]
async fn a_narrowed_access_token_stays_narrow_after_a_wider_refresh_replaces_it() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.dm, &["publish"]).await;
    let (_, narrowed) = oa::refresh(
        &w.app,
        &client,
        first["refresh_token"].as_str().unwrap(),
        Some("read"),
    )
    .await;
    let narrow = narrowed["access_token"].as_str().unwrap();
    let (_, wide) = oa::refresh(&w.app, &client, narrowed["refresh_token"].as_str().unwrap(), None).await;
    // The narrowed token is now the previous one and still works for its overlap, but not wider.
    assert_eq!(oa::mcp_status(&w.app, Some(narrow)).await, StatusCode::OK);
    let names = oa::tool_names(&w.app, narrow).await;
    for write_tool in ["create_page", "set_audience"] {
        assert!(!names.iter().any(|n| n == write_tool), "{write_tool} is listed");
    }
    let names = oa::tool_names(&w.app, wide["access_token"].as_str().unwrap()).await;
    assert!(names.iter().any(|n| n == "create_page"));
}

#[tokio::test]
async fn the_connected_apps_list_names_every_host_the_client_registered() {
    let w = world().await;
    let second = "https://other.example/cb";
    let (status, body) = oa::register(
        &w.app,
        &json!({"redirect_uris": [REDIRECT, second], "client_name": "Two hosts"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let client = body["client_id"].as_str().unwrap().to_owned();
    let pkce = Pkce::new();
    let query = oa::authorize_query(&client, second, &pkce, None, Some("s"), None);
    let redirect = oa::approve(&w.app, &w.a, &query, &["read"]).await;
    let code = oa::param(&redirect, "code").unwrap();
    let (status, body) = oa::exchange(&w.app, &client, &code, &pkce.verifier, second, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed = body_json(w.app.get_as("/api/v1/account/agent-tokens", &w.a.cookie).await).await;
    assert_eq!(
        listed["tokens"][0]["redirectHost"],
        "client.example, other.example"
    );
}

#[tokio::test]
async fn a_malformed_code_or_refresh_token_is_an_invalid_grant() {
    let w = world().await;
    let client = oa::register_client(&w.app, REDIRECT).await;
    let pkce = Pkce::new();
    for code in ["", "garbage", "lfc_short", &format!("lfr_{}", "a".repeat(43))] {
        if code.is_empty() {
            continue;
        }
        let (status, _, body) = oa::form_post(
            &w.app,
            "/oauth/token",
            &[
                ("grant_type", "authorization_code"),
                ("client_id", &client),
                ("code", code),
                ("redirect_uri", REDIRECT),
                ("code_verifier", &pkce.verifier),
            ],
        )
        .await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_grant")),
            "code {code}"
        );
    }
    for token in ["garbage", "lfr_short", &format!("lfo_{}", "a".repeat(43))] {
        let (status, body) = oa::refresh(&w.app, &client, token, None).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_grant")),
            "refresh token {token}"
        );
    }
    // A missing parameter is still a bad request.
    let (status, _, body) = oa::form_post(
        &w.app,
        "/oauth/token",
        &[("grant_type", "refresh_token"), ("client_id", &client)],
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_request"))
    );
}

#[tokio::test]
async fn expired_access_tokens_never_turn_the_refresh_trigger_into_a_429() {
    let quota = governor::Quota::per_hour(std::num::NonZeroU32::new(1).unwrap())
        .allow_burst(std::num::NonZeroU32::new(3).unwrap());
    let app = TestApp::with_options(common::Options {
        rate_limits: loreforge_server::auth::limits::RateLimitConfig {
            per_ip_agent: quota,
            ..loreforge_server::auth::limits::RateLimitConfig::relaxed()
        },
        ..common::Options::default()
    })
    .await;
    let dm = app.setup_dm("gamemaster").await;
    let a = app.invite_player(&dm, "player-a", "Player A").await;
    let b = app.invite_player(&dm, "player-b", "Player B").await;
    let w = World { app, dm, a, b };
    enable(&w).await;
    w.app.state.clock.set(w.app.state.clock.now_ms());
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let access = first["access_token"].as_str().unwrap().to_owned();
    w.app.state.clock.advance(HOUR_MS + 1);
    // Far more expired-token calls than the guessing bucket holds: each is the plain challenge.
    for n in 0..12 {
        let response = oa::mcp(&w.app, Some(&access), "tools/list", json!({})).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "call {n}");
        assert!(
            header(&response, "www-authenticate")
                .unwrap()
                .ends_with("error=\"invalid_token\""),
            "call {n}"
        );
    }
    // And the client can refresh and go on.
    let (status, next) = oa::refresh(&w.app, &client, first["refresh_token"].as_str().unwrap(), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        oa::mcp_status(&w.app, next["access_token"].as_str()).await,
        StatusCode::OK
    );
    // Real guesses are still counted.
    let guess = format!("lfo_{}", "b".repeat(43));
    let mut limited = false;
    for _ in 0..10 {
        if oa::mcp_status(&w.app, Some(&guess)).await == StatusCode::TOO_MANY_REQUESTS {
            limited = true;
            break;
        }
    }
    assert!(limited, "unknown tokens still draw from the bucket");
}

#[tokio::test]
async fn a_retired_refresh_token_is_not_a_guess_against_the_token_limit() {
    let quota = governor::Quota::per_hour(std::num::NonZeroU32::new(1).unwrap())
        .allow_burst(std::num::NonZeroU32::new(3).unwrap());
    let app = TestApp::with_options(common::Options {
        rate_limits: loreforge_server::auth::limits::RateLimitConfig {
            per_ip_oauth_token: quota,
            ..loreforge_server::auth::limits::RateLimitConfig::relaxed()
        },
        ..common::Options::default()
    })
    .await;
    let dm = app.setup_dm("gamemaster").await;
    let a = app.invite_player(&dm, "player-a", "Player A").await;
    let b = app.invite_player(&dm, "player-b", "Player B").await;
    let w = World { app, dm, a, b };
    enable(&w).await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let retired = first["refresh_token"].as_str().unwrap().to_owned();
    let (status, _) = oa::refresh(&w.app, &client, &retired, None).await;
    assert_eq!(status, StatusCode::OK);
    // Drain the failure bucket with unknown tokens: the next one is a 429.
    let mut limited = false;
    for _ in 0..10 {
        let (status, _) = oa::refresh(&w.app, &client, &format!("lfr_{}", "c".repeat(43)), None).await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            limited = true;
            break;
        }
    }
    assert!(limited);
    // The retired token of a real grant still gets its answer, and ends the grant.
    let (status, body) = oa::refresh(&w.app, &client, &retired, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL"
        )
        .await,
        0
    );
}

#[tokio::test]
async fn a_full_person_keeps_the_grant_a_failed_reconnect_would_have_replaced() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let old_access = first["access_token"].as_str().unwrap().to_owned();
    // The app connects again; between approval and exchange the person's other grants fill up.
    let (code, _, pkce) = consent_for(&w, &w.a, &client, &["read"]).await;
    insert_other_grants(&w.app, w.a.id, 20).await;
    let (status, body) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    // The working grant is still there and still works, and the code is burned.
    assert_eq!(oa::mcp_status(&w.app, Some(&old_access)).await, StatusCode::OK);
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL"
        )
        .await,
        21
    );
    let (status, _) = oa::refresh(&w.app, &client, first["refresh_token"].as_str().unwrap(), None).await;
    assert_eq!(status, StatusCode::OK);

    // With 19 other grants, the replacement fits (19 + 1 = 20) and does replace.
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let (code, _, pkce) = consent_for(&w, &w.a, &client, &["read"]).await;
    insert_other_grants(&w.app, w.a.id, 19).await;
    let (status, second) = oa::exchange(&w.app, &client, &code, &pkce.verifier, REDIRECT, None).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL"
        )
        .await,
        20
    );
    assert_eq!(
        oa::mcp_status(&w.app, first["access_token"].as_str()).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_retired_refresh_token_revokes_even_after_its_own_expiry() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let retired = first["refresh_token"].as_str().unwrap();
    let (_, second) = oa::refresh(&w.app, &client, retired, None).await;
    // The retired token's own lifetime ran out (the grant itself slid on).
    oa::exec(
        &w.app,
        "UPDATE oauth_refresh_tokens SET expires_at = 1 WHERE used_at IS NOT NULL",
    )
    .await;
    let (status, body) = oa::refresh(&w.app, &client, retired, None).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    assert_eq!(
        oa::count(
            &w.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL"
        )
        .await,
        0
    );
    let (status, _) = oa::refresh(&w.app, &client, second["refresh_token"].as_str().unwrap(), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_account_list_reads_the_clock_the_server_runs_on() {
    let w = world().await;
    w.app.state.clock.set(w.app.state.clock.now_ms());
    oa::connect(&w.app, &w.a, &["read"]).await;
    let listed = body_json(w.app.get_as("/api/v1/account/agent-tokens", &w.a.cookie).await).await;
    assert_eq!(listed["tokens"][0]["expired"], false);
    w.app.state.clock.advance(91 * DAY_MS);
    let listed = body_json(w.app.get_as("/api/v1/account/agent-tokens", &w.a.cookie).await).await;
    assert_eq!(listed["tokens"][0]["expired"], true);
    let admin = body_json(w.app.get_as("/api/v1/admin/agent-access", &w.dm.cookie).await).await;
    assert_eq!(admin["tokens"][0]["expired"], true, "{admin}");
}

#[tokio::test]
async fn the_database_refuses_half_written_grants() {
    let w = world().await;
    let (_, _) = oa::connect(&w.app, &w.a, &["read"]).await;
    let _manual = common::mcp::mint(&w.app, &w.a, "full").await;
    for sql in [
        "UPDATE api_tokens SET grant_expires_at = NULL WHERE client_id IS NOT NULL",
        "UPDATE api_tokens SET resource = NULL WHERE client_id IS NOT NULL",
        "UPDATE api_tokens SET client_id = NULL WHERE client_id IS NOT NULL",
        "UPDATE api_tokens SET grant_expires_at = 5 WHERE client_id IS NULL",
        "UPDATE api_tokens SET prev_token_hash = randomblob(32) WHERE client_id IS NOT NULL",
    ] {
        let result = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&w.app.db.writer)
            .await;
        assert!(result.is_err(), "{sql}");
    }
}

#[tokio::test]
async fn a_restore_does_not_bring_back_tokens_oauth_grants_or_pending_codes() {
    let w = world().await;
    let (first, client) = oa::connect(&w.app, &w.a, &["read"]).await;
    let _pending = consent_for(&w, &w.b, &client, &["read"]).await;
    let manual = common::mcp::mint(&w.app, &w.a, "full").await;
    let response = w.app.get_as("/api/v1/admin/backup", &w.dm.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    let archive = common::body_bytes(response).await;
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &archive).unwrap();
    let target = tempfile::tempdir().unwrap();
    loreforge_server::backup::restore(file.path(), target.path())
        .await
        .unwrap();

    let restored = TestApp::with_env(&[("DATA_DIR", target.path().to_str().unwrap())]).await;
    for (sql, expected) in [
        ("SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL", 0),
        ("SELECT COUNT(*) FROM oauth_refresh_tokens", 0),
        ("SELECT COUNT(*) FROM oauth_codes", 0),
        // A revoked lf_ token is a deleted row, so none may come back from an older backup.
        ("SELECT COUNT(*) FROM api_tokens", 0),
        // What holds no capability stays.
        ("SELECT COUNT(*) FROM oauth_clients", 1),
    ] {
        assert_eq!(oa::count(&restored, sql).await, expected, "{sql}");
    }
    let _ = (first, manual);
}

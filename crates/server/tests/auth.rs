//! M2: first-run setup, sign-in, sessions, CSRF and rate limits (SPEC §3, §11).

#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{
    Actor, ORIGIN, Options, PASSWORD, TestApp, World, assert_error, body_json, header, session_cookie,
};
use loreforge_domain::accounts::Username;
use loreforge_server::auth::limits::RateLimitConfig;
use serde_json::json;
use tower::ServiceExt;

#[tokio::test]
async fn first_run_setup_creates_the_first_dm_once() {
    let app = TestApp::new().await;
    let status = body_json(app.get("/api/v1/auth/setup-status").await).await;
    assert_eq!(status["needsSetup"], true);

    // Without the logged token, nobody can claim the instance.
    let bad = app
        .post(
            "/api/v1/auth/setup",
            None,
            json!({"token": "a".repeat(43), "username": "mallory", "displayName": "M", "password": PASSWORD}),
        )
        .await;
    assert_error(bad, StatusCode::BAD_REQUEST, "invalid_setup_token").await;

    let token = app.state.setup.arm();
    let created = app
        .post(
            "/api/v1/auth/setup",
            None,
            json!({"token": token.raw(), "username": "gamemaster", "displayName": "GM", "password": PASSWORD}),
        )
        .await;
    let dm = Actor::from_sign_in(created, "gamemaster").await;
    let me = body_json(app.get_as("/api/v1/auth/me", &dm.cookie).await).await;
    assert_eq!(me["role"], "dm");
    assert_eq!(me["username"], "gamemaster");

    let status = body_json(app.get("/api/v1/auth/setup-status").await).await;
    assert_eq!(status["needsSetup"], false);

    // The token is single-use: completing setup disarms the gate, so a replay fails.
    assert!(!app.state.setup.matches(&token.hash()));
    let again = app
        .post(
            "/api/v1/auth/setup",
            None,
            json!({"token": token.raw(), "username": "second", "displayName": "S", "password": PASSWORD}),
        )
        .await;
    assert_error(again, StatusCode::BAD_REQUEST, "invalid_setup_token").await;
}

#[tokio::test]
async fn impossible_usernames_fail_like_wrong_passwords() {
    let world = World::new().await;
    for username in ["x", &"a".repeat(10_000), "not a name"] {
        assert_error(
            world.app.login(username, PASSWORD).await,
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
        )
        .await;
    }
}

#[tokio::test]
async fn setup_rejects_an_armed_token_once_an_account_exists() {
    let app = TestApp::new().await;
    app.setup_dm("gamemaster").await;
    let token = app.state.setup.arm();
    let response = app
        .post(
            "/api/v1/auth/setup",
            None,
            json!({"token": token.raw(), "username": "second", "displayName": "S", "password": PASSWORD}),
        )
        .await;
    assert_error(response, StatusCode::CONFLICT, "already_set_up").await;
}

#[tokio::test]
async fn setup_validates_fields() {
    let app = TestApp::new().await;
    let token = app.state.setup.arm();
    for (body, code, field) in [
        (
            json!({"token": token.raw(), "username": "x", "displayName": "D", "password": PASSWORD}),
            "invalid_username",
            "username",
        ),
        (
            json!({"token": token.raw(), "username": "valid", "displayName": " ", "password": PASSWORD}),
            "invalid_display_name",
            "displayName",
        ),
        (
            json!({"token": token.raw(), "username": "valid", "displayName": "D", "password": "short"}),
            "invalid_password",
            "password",
        ),
    ] {
        let response = app.post("/api/v1/auth/setup", None, body).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let error = body_json(response).await;
        assert_eq!(error["error"]["code"], code);
        assert_eq!(error["error"]["field"], field);
    }
    let unknown_field = app
        .post(
            "/api/v1/auth/setup",
            None,
            json!({"token": token.raw(), "username": "u1", "displayName": "D", "password": PASSWORD, "role": "dm"}),
        )
        .await;
    assert_error(unknown_field, StatusCode::UNPROCESSABLE_ENTITY, "invalid_body").await;
}

#[tokio::test]
async fn login_succeeds_and_failures_look_identical() {
    let world = World::new().await;
    let app = &world.app;

    let ok = app.login("PLAYER-A", PASSWORD).await; // usernames are case-insensitive
    assert_eq!(ok.status(), StatusCode::OK);
    let cookie = session_cookie(&ok).unwrap();
    let set_cookie = header(&ok, "set-cookie").unwrap().to_owned();
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
    assert_eq!(
        body_json(app.get_as("/api/v1/auth/me", &cookie).await).await["username"],
        "player-a"
    );

    let wrong_password = body_json(app.login("player-a", "wrong password!").await).await;
    let unknown_user = body_json(app.login("nobody-here", "wrong password!").await).await;
    assert_eq!(wrong_password, unknown_user);
    assert_eq!(wrong_password["error"]["code"], "invalid_credentials");
}

#[tokio::test]
async fn a_password_replaced_while_a_login_checks_it_no_longer_signs_in() {
    let world = World::new().await;
    let app = &world.app;
    // With every hashing slot taken, a login reads the stored hash and then waits to check it.
    let held = app.state.passwords.hold().await.unwrap();
    let request = Request::post("/api/v1/auth/login")
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"username": "player-a", "password": PASSWORD}).to_string(),
        ))
        .unwrap();
    let login = tokio::spawn(app.router.clone().oneshot(request));
    tokio::time::timeout(Duration::from_secs(5), async {
        while app.state.passwords.queued() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();

    // Meanwhile the old password is replaced (here from the shell, which has its own hasher),
    // which is meant to lock out whoever knew it.
    let username = Username::parse("player-a").unwrap();
    loreforge_server::commands::reset_account_password(
        &app.db,
        &app.state.config,
        &username,
        Some("a brand new password".to_owned()),
    )
    .await
    .unwrap();
    let before = app.snapshot().await;
    drop(held);

    let response = login.await.unwrap().unwrap();
    assert_error(response, StatusCode::UNAUTHORIZED, "invalid_credentials").await;
    assert_eq!(app.snapshot().await, before, "no session was started");
    let fresh = app.login("player-a", "a brand new password").await;
    assert_eq!(fresh.status(), StatusCode::OK);
}

#[tokio::test]
async fn me_requires_a_session() {
    let app = TestApp::new().await;
    assert_error(
        app.get("/api/v1/auth/me").await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    )
    .await;
    // A forged cookie is treated like no cookie.
    let forged = app
        .get_as("/api/v1/auth/me", &format!("lf_session={}", "b".repeat(43)))
        .await;
    assert_error(forged, StatusCode::UNAUTHORIZED, "unauthenticated").await;
}

#[tokio::test]
async fn logout_ends_only_the_current_session() {
    let world = World::new().await;
    let app = &world.app;
    let second = Actor::from_sign_in(app.login("player-a", PASSWORD).await, "player-a").await;

    let response = app
        .call(Method::POST, "/api/v1/auth/logout", Some(&world.a.cookie), None)
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(header(&response, "set-cookie").unwrap().contains("Max-Age=0"));
    assert_eq!(header(&response, "clear-site-data"), Some("\"cache\""));

    assert_eq!(
        app.get_as("/api/v1/auth/me", &world.a.cookie).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.get_as("/api/v1/auth/me", &second.cookie).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn logout_everywhere_ends_every_session() {
    let world = World::new().await;
    let app = &world.app;
    let second = Actor::from_sign_in(app.login("player-a", PASSWORD).await, "player-a").await;
    let response = app
        .call(
            Method::POST,
            "/api/v1/auth/logout-everywhere",
            Some(&world.a.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    for cookie in [&world.a.cookie, &second.cookie] {
        assert_eq!(
            app.get_as("/api/v1/auth/me", cookie).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    // Other people's sessions are untouched.
    assert_eq!(
        app.get_as("/api/v1/auth/me", &world.b.cookie).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn state_changing_requests_need_a_same_origin_header() {
    let world = World::new().await;
    let app = &world.app;
    for origin in [None, Some("http://evil.example"), Some("null")] {
        let mut builder = Request::post("/api/v1/auth/logout-everywhere").header("cookie", &world.a.cookie);
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        let response = app.send(builder.body(Body::empty()).unwrap()).await;
        assert_error(response, StatusCode::FORBIDDEN, "csrf_rejected").await;
    }
    // The session survived every rejected attempt.
    assert_eq!(
        app.get_as("/api/v1/auth/me", &world.a.cookie).await.status(),
        StatusCode::OK
    );
    // Safe methods need no Origin.
    let get = app
        .send(
            Request::get("/api/v1/auth/me")
                .header("cookie", &world.a.cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(get.status(), StatusCode::OK);
    assert_eq!(ORIGIN, "http://localhost:8080");
}

#[tokio::test]
async fn login_is_rate_limited_per_ip_and_per_account() {
    let app = TestApp::with_options(Options {
        rate_limits: RateLimitConfig::default(),
        ..Options::default()
    })
    .await;
    let dm = app.setup_dm("gamemaster").await;
    drop(dm);

    // Per account and network: 5 quick attempts, then a pause.
    for _ in 0..5 {
        assert_eq!(
            app.login("gamemaster", "wrong password!").await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let limited = app.login("gamemaster", "wrong password!").await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(header(&limited, "retry-after").is_some());
    assert_error(limited, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
    // Even the right password waits: the backoff is keyed on the account, not on failures.
    assert_eq!(
        app.login("gamemaster", PASSWORD).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );

    // Per IP: the burst of 10 is used up (setup + 7 logins), other accounts are limited too.
    let mut statuses = Vec::new();
    for i in 0..4 {
        statuses.push(
            app.login(&format!("someone{i}"), "wrong password!")
                .await
                .status(),
        );
    }
    assert!(statuses.contains(&StatusCode::TOO_MANY_REQUESTS), "{statuses:?}");
}

#[tokio::test]
async fn forwarded_headers_from_untrusted_peers_are_ignored() {
    let app = TestApp::with_options(Options {
        rate_limits: RateLimitConfig::default(),
        peer: SocketAddr::from(([203, 0, 113, 50], 40_000)),
        ..Options::default()
    })
    .await;
    let mut limited = false;
    for i in 0..12 {
        let request = Request::post("/api/v1/auth/login")
            .header("origin", ORIGIN)
            .header("content-type", "application/json")
            // A client rotating spoofed addresses must still hit its own per-IP limit.
            .header("x-forwarded-for", format!("10.0.0.{i}"))
            .body(Body::from(
                json!({"username": format!("user{i}"), "password": "wrong password!"}).to_string(),
            ))
            .unwrap();
        if app.send(request).await.status() == StatusCode::TOO_MANY_REQUESTS {
            limited = true;
        }
    }
    assert!(
        limited,
        "spoofed X-Forwarded-For must not bypass the per-IP limit"
    );
}

#[tokio::test]
async fn oversized_and_malformed_bodies_use_the_error_shape() {
    let app = TestApp::new().await;
    let huge = "x".repeat(2 * 1024 * 1024);
    let response = app
        .post(
            "/api/v1/auth/login",
            None,
            json!({"username": huge, "password": "x"}),
        )
        .await;
    assert_error(response, StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large").await;

    let not_json = app
        .send(
            Request::post("/api/v1/auth/login")
                .header("origin", ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from("{nope"))
                .unwrap(),
        )
        .await;
    assert_error(not_json, StatusCode::BAD_REQUEST, "invalid_json").await;

    let no_content_type = app
        .send(
            Request::post("/api/v1/auth/login")
                .header("origin", ORIGIN)
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
    assert_error(
        no_content_type,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_media_type",
    )
    .await;
}

#[tokio::test]
async fn secure_cookie_under_https() {
    let app = TestApp::with_env(&[("PUBLIC_URL", "https://wiki.example.com")]).await;
    let token = app.state.setup.arm();
    let response = app
        .send(
            Request::post("/api/v1/auth/setup")
                .header("origin", "https://wiki.example.com")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"token": token.raw(), "username": "gamemaster", "displayName": "GM", "password": PASSWORD})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = header(&response, "set-cookie").unwrap();
    assert!(cookie.starts_with("__Host-lf_session="), "{cookie}");
    assert!(cookie.contains("; Secure"), "{cookie}");
}

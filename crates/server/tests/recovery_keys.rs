//! DM recovery keys (ADR-157): shown once at first-run setup, made again under Account, used from
//! the sign-in page to set a new password, and gone when the account stops being a DM or its
//! password is reset by someone else.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{
    Actor, Options, PASSWORD, TestApp, World, assert_error, body_json, header, session_cookie, token_from_url,
};
use loreforge_domain::accounts::Username;
use loreforge_server::auth::limits::RateLimitConfig;
use loreforge_server::cli::{CreateUserArgs, RoleArg};
use loreforge_server::commands::{create_account, reset_account_password};
use loreforge_server::db::Db;
use serde_json::{Value, json};

const NEW_PASSWORD: &str = "a brand new passphrase";

/// Completes first-run setup as `username` and returns the DM and their recovery key.
async fn setup_with_key(app: &TestApp, username: &str) -> (Actor, String) {
    let token = app.state.setup.arm();
    let response = app
        .post(
            "/api/v1/auth/setup",
            None,
            json!({"token": token.raw(), "username": username, "displayName": "GM", "password": PASSWORD}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = session_cookie(&response).unwrap();
    let body = body_json(response).await;
    assert_eq!(body["account"]["username"], username);
    assert_eq!(body["account"]["role"], "dm");
    let key = body["recoveryKey"].as_str().unwrap().to_owned();
    let actor = Actor {
        id: body["account"]["id"].as_str().unwrap().parse().unwrap(),
        username: username.to_owned(),
        cookie,
    };
    (actor, key)
}

async fn recover(app: &TestApp, username: &str, key: &str, password: &str) -> axum::response::Response {
    app.post(
        "/api/v1/auth/recover",
        None,
        json!({"username": username, "recoveryKey": key, "password": password}),
    )
    .await
}

async fn key_status(app: &TestApp, cookie: &str) -> Value {
    let response = app.get_as("/api/v1/account/recovery-key", cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    body_json(response).await
}

async fn new_key(app: &TestApp, cookie: &str, password: &str) -> axum::response::Response {
    app.post(
        "/api/v1/account/recovery-key",
        Some(cookie),
        json!({"currentPassword": password}),
    )
    .await
}

fn groups(key: &str) -> usize {
    key.split('-').filter(|group| group.len() == 5).count()
}

#[tokio::test]
async fn setup_shows_a_key_that_resets_the_password_once() {
    let app = TestApp::new().await;
    let (dm, key) = setup_with_key(&app, "gamemaster").await;
    assert_eq!(groups(&key), 6, "{key}");
    assert!(key_status(&app, &dm.cookie).await["createdAt"].is_string());

    // Case, spaces and missing hyphens don't matter.
    let typed = format!(" {} ", key.to_lowercase().replace('-', " "));
    let response = recover(&app, "GameMaster", &typed, NEW_PASSWORD).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(header(&response, "cache-control").is_some_and(|value| value.contains("no-store")));
    let cookie = session_cookie(&response).unwrap();
    let body = body_json(response).await;
    assert_eq!(body["account"]["id"], dm.id.to_string());
    let replacement = body["recoveryKey"].as_str().unwrap().to_owned();
    assert_eq!(groups(&replacement), 6);
    assert_ne!(replacement, key);

    // Signed in with the new password; every earlier session has ended.
    assert_eq!(
        app.get_as("/api/v1/auth/me", &cookie).await.status(),
        StatusCode::OK
    );
    assert_error(
        app.get_as("/api/v1/auth/me", &dm.cookie).await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    )
    .await;
    assert_eq!(
        app.login("gamemaster", PASSWORD).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.login("gamemaster", NEW_PASSWORD).await.status(),
        StatusCode::OK
    );

    // The used key is spent; the one it was replaced with works.
    assert_error(
        recover(&app, "gamemaster", &key, "yet another passphrase").await,
        StatusCode::BAD_REQUEST,
        "recovery_invalid",
    )
    .await;
    let again = recover(&app, "gamemaster", &replacement, "yet another passphrase").await;
    assert_eq!(again.status(), StatusCode::OK);
}

#[tokio::test]
async fn every_miss_looks_the_same() {
    let world = World::new().await;
    let app = &world.app;
    // The world's DM was set up through the helper, so they have a key; make one we know.
    let key = body_json(new_key(app, &world.dm.cookie, PASSWORD).await).await["recoveryKey"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = body_json(new_key(app, &world.dm.cookie, PASSWORD).await).await["recoveryKey"]
        .as_str()
        .unwrap()
        .to_owned();
    // Making a key replaced the one before.
    assert_ne!(key, other);

    for (username, typed) in [
        ("gamemaster", key.as_str()),       // replaced
        ("gamemaster", "not a key at all"), // malformed
        ("gamemaster", "00000-00000-00000-00000-00000-00000"),
        ("player-a", other.as_str()), // another account's key
        ("nobody", other.as_str()),   // no such account
        ("x", other.as_str()),        // not even a username
    ] {
        assert_error(
            recover(app, username, typed, NEW_PASSWORD).await,
            StatusCode::BAD_REQUEST,
            "recovery_invalid",
        )
        .await;
    }
    // Nothing changed on the way.
    assert_eq!(
        app.get_as("/api/v1/auth/me", &world.dm.cookie).await.status(),
        StatusCode::OK
    );
    assert_eq!(app.login("gamemaster", PASSWORD).await.status(), StatusCode::OK);

    // The new password is checked before anything else is said.
    let short = recover(app, "gamemaster", &other, "short").await;
    assert_eq!(short.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let error = body_json(short).await;
    assert_eq!(error["error"]["code"], "invalid_password");
    assert_eq!(error["error"]["field"], "password");

    let unknown_field = app
        .post(
            "/api/v1/auth/recover",
            None,
            json!({"username": "gamemaster", "recoveryKey": other, "password": NEW_PASSWORD, "role": "dm"}),
        )
        .await;
    assert_error(unknown_field, StatusCode::UNPROCESSABLE_ENTITY, "invalid_body").await;

    // The key still works after all that.
    assert_eq!(
        recover(app, "gamemaster", &other, NEW_PASSWORD).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn only_an_active_dm_can_use_a_key() {
    let world = World::new().await;
    let app = &world.app;
    let call = |method: Method, uri: String, cookie: String| async move {
        app.call(method, &uri, Some(&cookie), None).await
    };

    // A second DM, promoted from a player, has no key until they make one.
    let promoted = call(
        Method::POST,
        format!("/api/v1/users/{}/promote", world.a.id),
        world.dm.cookie.clone(),
    )
    .await;
    assert_eq!(promoted.status(), StatusCode::OK);
    assert_eq!(key_status(app, &world.a.cookie).await["createdAt"], Value::Null);
    let created = new_key(app, &world.a.cookie, PASSWORD).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let key = body_json(created).await["recoveryKey"]
        .as_str()
        .unwrap()
        .to_owned();

    // Deactivated: the key fails like a wrong one, and works again once reactivated.
    let deactivated = call(
        Method::POST,
        format!("/api/v1/users/{}/deactivate", world.a.id),
        world.dm.cookie.clone(),
    )
    .await;
    assert_eq!(deactivated.status(), StatusCode::OK);
    assert_error(
        recover(app, "player-a", &key, NEW_PASSWORD).await,
        StatusCode::BAD_REQUEST,
        "recovery_invalid",
    )
    .await;
    let reactivated = call(
        Method::POST,
        format!("/api/v1/users/{}/reactivate", world.a.id),
        world.dm.cookie.clone(),
    )
    .await;
    assert_eq!(reactivated.status(), StatusCode::OK);
    let response = recover(app, "player-a", &key, NEW_PASSWORD).await;
    assert_eq!(response.status(), StatusCode::OK);
    let a = Actor::from_sign_in(response, "player-a").await;

    // Demoted: the key is gone for good, also after being made a DM again.
    let key = body_json(new_key(app, &a.cookie, NEW_PASSWORD).await).await["recoveryKey"]
        .as_str()
        .unwrap()
        .to_owned();
    let demoted = call(
        Method::POST,
        format!("/api/v1/users/{}/demote", world.a.id),
        world.dm.cookie.clone(),
    )
    .await;
    assert_eq!(demoted.status(), StatusCode::OK);
    assert_error(
        recover(app, "player-a", &key, "yet another passphrase").await,
        StatusCode::BAD_REQUEST,
        "recovery_invalid",
    )
    .await;
    let promoted = call(
        Method::POST,
        format!("/api/v1/users/{}/promote", world.a.id),
        world.dm.cookie.clone(),
    )
    .await;
    assert_eq!(promoted.status(), StatusCode::OK);
    let a = Actor::from_sign_in(app.login("player-a", NEW_PASSWORD).await, "player-a").await;
    assert_eq!(key_status(app, &a.cookie).await["createdAt"], Value::Null);
    assert_error(
        recover(app, "player-a", &key, "yet another passphrase").await,
        StatusCode::BAD_REQUEST,
        "recovery_invalid",
    )
    .await;
}

#[tokio::test]
async fn players_and_view_as_never_reach_keys() {
    let world = World::new().await;
    let app = &world.app;
    assert_error(
        app.get_as("/api/v1/account/recovery-key", &world.a.cookie).await,
        StatusCode::FORBIDDEN,
        "forbidden",
    )
    .await;
    assert_error(
        new_key(app, &world.a.cookie, PASSWORD).await,
        StatusCode::FORBIDDEN,
        "forbidden",
    )
    .await;

    let viewing_as = world.a.id.to_string();
    let status = app
        .call_viewing_as(
            Method::GET,
            "/api/v1/account/recovery-key",
            Some(&world.dm.cookie),
            &viewing_as,
            None,
        )
        .await;
    assert_eq!(status.status(), StatusCode::FORBIDDEN);
    let create = app
        .call_viewing_as(
            Method::POST,
            "/api/v1/account/recovery-key",
            Some(&world.dm.cookie),
            &viewing_as,
            Some(json!({"currentPassword": PASSWORD})),
        )
        .await;
    assert_eq!(create.status(), StatusCode::FORBIDDEN);
    assert!(key_status(app, &world.dm.cookie).await["createdAt"].is_string());

    assert_error(
        app.get("/api/v1/account/recovery-key").await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    )
    .await;
}

#[tokio::test]
async fn a_new_key_needs_the_password_and_replaces_the_old_one() {
    let app = TestApp::new().await;
    let (dm, first) = setup_with_key(&app, "gamemaster").await;
    let before = key_status(&app, &dm.cookie).await["createdAt"].clone();

    let wrong = new_key(&app, &dm.cookie, "not my password").await;
    assert_eq!(wrong.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let error = body_json(wrong).await;
    assert_eq!(error["error"]["code"], "wrong_password");
    assert_eq!(error["error"]["field"], "currentPassword");

    let created = new_key(&app, &dm.cookie, PASSWORD).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = body_json(created).await;
    let second = created["recoveryKey"].as_str().unwrap().to_owned();
    assert_eq!(groups(&second), 6);
    assert_eq!(
        key_status(&app, &dm.cookie).await["createdAt"],
        created["createdAt"]
    );
    assert!(before.is_string());

    assert_error(
        recover(&app, "gamemaster", &first, NEW_PASSWORD).await,
        StatusCode::BAD_REQUEST,
        "recovery_invalid",
    )
    .await;
    // Making a key ends no session.
    assert_eq!(
        app.get_as("/api/v1/auth/me", &dm.cookie).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        recover(&app, "gamemaster", &second, NEW_PASSWORD).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_password_change_keeps_the_key_and_a_reset_by_someone_else_removes_it() {
    let world = World::new().await;
    let app = &world.app;
    let promoted = app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", world.a.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(promoted.status(), StatusCode::OK);
    let key = body_json(new_key(app, &world.a.cookie, PASSWORD).await).await["recoveryKey"]
        .as_str()
        .unwrap()
        .to_owned();

    // Changing their own password (they know the current one) keeps the key.
    let changed = app
        .post(
            "/api/v1/account/password",
            Some(&world.a.cookie),
            json!({"currentPassword": PASSWORD, "newPassword": NEW_PASSWORD}),
        )
        .await;
    assert_eq!(changed.status(), StatusCode::NO_CONTENT);
    assert!(key_status(app, &world.a.cookie).await["createdAt"].is_string());

    // A reset link from the other DM: whoever had the account may have made the key, so it goes.
    let link = app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/password-reset", world.a.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    let token = token_from_url(body_json(link).await["url"].as_str().unwrap());
    let reset = app
        .post(
            "/api/v1/auth/password-reset",
            None,
            json!({"token": token, "password": "reset by the link"}),
        )
        .await;
    let a = Actor::from_sign_in(reset, "player-a").await;
    assert_eq!(key_status(app, &a.cookie).await["createdAt"], Value::Null);
    assert_error(
        recover(app, "player-a", &key, NEW_PASSWORD).await,
        StatusCode::BAD_REQUEST,
        "recovery_invalid",
    )
    .await;
}

#[tokio::test]
async fn using_a_key_voids_open_reset_links() {
    let world = World::new().await;
    let app = &world.app;
    let key = body_json(new_key(app, &world.dm.cookie, PASSWORD).await).await["recoveryKey"]
        .as_str()
        .unwrap()
        .to_owned();
    // Promote A so A can make a reset link for the first DM.
    app.call(
        Method::POST,
        &format!("/api/v1/users/{}/promote", world.a.id),
        Some(&world.dm.cookie),
        None,
    )
    .await;
    let link = app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/password-reset", world.dm.id),
            Some(&world.a.cookie),
            None,
        )
        .await;
    let token = token_from_url(body_json(link).await["url"].as_str().unwrap());
    assert_eq!(
        recover(app, "gamemaster", &key, NEW_PASSWORD).await.status(),
        StatusCode::OK
    );
    assert_error(
        app.post(
            "/api/v1/auth/password-reset/inspect",
            None,
            json!({"token": token}),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "reset_invalid",
    )
    .await;
}

#[tokio::test]
async fn recovery_shares_the_sign_in_rate_limit() {
    let app = TestApp::with_options(Options {
        rate_limits: RateLimitConfig::default(),
        ..Options::default()
    })
    .await;
    let (_dm, key) = setup_with_key(&app, "gamemaster").await;
    for _ in 0..5 {
        assert_error(
            recover(
                &app,
                "gamemaster",
                "00000-00000-00000-00000-00000-00000",
                NEW_PASSWORD,
            )
            .await,
            StatusCode::BAD_REQUEST,
            "recovery_invalid",
        )
        .await;
    }
    // The account's allowance is spent: even the right key waits, and so does signing in.
    assert_error(
        recover(&app, "gamemaster", &key, NEW_PASSWORD).await,
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
    )
    .await;
    assert_eq!(
        app.login("gamemaster", PASSWORD).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

async fn cli_db(app: &TestApp) -> Db {
    Db::open(&app.state.config.database_path()).await.unwrap()
}

#[tokio::test]
async fn the_cli_prints_a_key_for_new_dms_and_removes_it_on_a_reset() {
    let app = TestApp::new().await;
    let db = cli_db(&app).await;
    let args = |username: &str, role: RoleArg| CreateUserArgs {
        username: username.to_owned(),
        display_name: None,
        role,
        password_stdin: true,
    };

    let output = create_account(&db, &args("headless-dm", RoleArg::Dm), PASSWORD.into())
        .await
        .unwrap();
    let key = output
        .lines()
        .find(|line| groups(line) == 6)
        .unwrap_or_else(|| panic!("no key in {output}"))
        .to_owned();
    let player = create_account(&db, &args("cli-player", RoleArg::Player), PASSWORD.into())
        .await
        .unwrap();
    assert!(!player.contains("Recovery key"), "{player}");

    let response = recover(&app, "headless-dm", &key, NEW_PASSWORD).await;
    let dm = Actor::from_sign_in(response, "headless-dm").await;
    let key = body_json(new_key(&app, &dm.cookie, NEW_PASSWORD).await).await["recoveryKey"]
        .as_str()
        .unwrap()
        .to_owned();

    // Setting the password from the server removes the key and says so.
    let username = Username::parse("headless-dm").unwrap();
    let output = reset_account_password(
        &db,
        &app.state.config,
        &username,
        Some("set on the server".into()),
    )
    .await
    .unwrap();
    assert!(output.contains("recovery key no longer works"), "{output}");
    assert_error(
        recover(&app, "headless-dm", &key, NEW_PASSWORD).await,
        StatusCode::BAD_REQUEST,
        "recovery_invalid",
    )
    .await;
    // Without a key there is nothing to say about one.
    let output = reset_account_password(&db, &app.state.config, &username, Some("set once more".into()))
        .await
        .unwrap();
    assert!(!output.contains("recovery key"), "{output}");
    db.close().await;
}

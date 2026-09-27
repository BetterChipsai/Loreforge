//! The account CLI commands (SPEC §2, §3): `create-user` and `reset-password`, run against the
//! database file of a live server through a second set of connections, as a separate process would.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{Actor, ORIGIN, PASSWORD, TestApp, World, assert_error, body_json, token_from_url};
use loreforge_domain::accounts::Username;
use loreforge_server::cli::{CreateUserArgs, RoleArg};
use loreforge_server::commands::{create_account, reset_account_password};
use loreforge_server::db::Db;
use serde_json::json;

async fn cli_db(app: &TestApp) -> Db {
    Db::open(&app.state.config.database_path()).await.unwrap()
}

fn args(username: &str, role: RoleArg) -> CreateUserArgs {
    CreateUserArgs {
        username: username.to_owned(),
        display_name: None,
        role,
        password_stdin: true,
    }
}

#[tokio::test]
async fn create_user_makes_accounts_that_can_sign_in() {
    let app = TestApp::new().await;
    let db = cli_db(&app).await;

    // The first account must be a DM, or nobody could manage the instance.
    let refused = create_account(&db, &args("first-player", RoleArg::Player), PASSWORD.into())
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("--role dm"), "{refused}");

    let output = create_account(&db, &args("headless-dm", RoleArg::Dm), PASSWORD.into())
        .await
        .unwrap();
    assert!(output.contains("headless-dm"), "{output}");
    assert_eq!(
        body_json(app.get("/api/v1/auth/setup-status").await).await["needsSetup"],
        false
    );
    let dm = Actor::from_sign_in(app.login("headless-dm", PASSWORD).await, "headless-dm").await;
    assert_eq!(
        body_json(app.get_as("/api/v1/auth/me", &dm.cookie).await).await["role"],
        "dm"
    );

    create_account(&db, &args("cli-player", RoleArg::Player), PASSWORD.into())
        .await
        .unwrap();
    assert_eq!(app.login("cli-player", PASSWORD).await.status(), StatusCode::OK);

    let taken = create_account(&db, &args("CLI-Player", RoleArg::Player), PASSWORD.into())
        .await
        .unwrap_err();
    assert!(taken.to_string().contains("already taken"), "{taken}");
    let short = create_account(&db, &args("another", RoleArg::Player), "short".into())
        .await
        .unwrap_err();
    assert!(short.to_string().contains("10–256"), "{short}");
    db.close().await;
}

#[tokio::test]
async fn reset_password_prints_a_working_one_time_link() {
    let world = World::new().await;
    let db = cli_db(&world.app).await;
    let username = Username::parse("player-a").unwrap();
    let output = reset_account_password(&db, &world.app.state.config, &username, None)
        .await
        .unwrap();
    let url = output.lines().last().unwrap();
    assert!(
        url.starts_with(&format!("{ORIGIN}/reset-password#token=")),
        "{output}"
    );

    let completed = world
        .app
        .post(
            "/api/v1/auth/password-reset",
            None,
            json!({"token": token_from_url(url), "password": "a fresh passphrase"}),
        )
        .await;
    Actor::from_sign_in(completed, "player-a").await;
    assert_eq!(
        world.app.login("player-a", "a fresh passphrase").await.status(),
        StatusCode::OK
    );
    db.close().await;
}

#[tokio::test]
async fn setting_a_password_directly_ends_sessions_and_voids_links() {
    let world = World::new().await;
    let app = &world.app;
    let created = app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/password-reset", world.b.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    let link_token = token_from_url(body_json(created).await["url"].as_str().unwrap());

    let db = cli_db(app).await;
    let username = Username::parse("player-b").unwrap();
    let output = reset_account_password(
        &db,
        &app.state.config,
        &username,
        Some("set by the operator".into()),
    )
    .await
    .unwrap();
    assert!(output.contains("sessions have ended"), "{output}");

    assert_error(
        app.get_as("/api/v1/auth/me", &world.b.cookie).await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    )
    .await;
    assert_eq!(
        app.login("player-b", PASSWORD).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.login("player-b", "set by the operator").await.status(),
        StatusCode::OK
    );
    assert_error(
        app.post(
            "/api/v1/auth/password-reset/inspect",
            None,
            json!({"token": link_token}),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "reset_invalid",
    )
    .await;
    db.close().await;
}

#[tokio::test]
async fn reset_links_are_refused_for_unknown_and_deactivated_accounts() {
    let world = World::new().await;
    let app = &world.app;
    app.call(
        Method::POST,
        &format!("/api/v1/users/{}/deactivate", world.b.id),
        Some(&world.dm.cookie),
        None,
    )
    .await;
    let db = cli_db(app).await;
    let config = &app.state.config;

    let inactive = reset_account_password(&db, config, &Username::parse("player-b").unwrap(), None)
        .await
        .unwrap_err();
    assert!(inactive.to_string().contains("deactivated"), "{inactive}");
    let unknown = reset_account_password(&db, config, &Username::parse("nobody").unwrap(), None)
        .await
        .unwrap_err();
    assert!(unknown.to_string().contains("no account"), "{unknown}");
    db.close().await;
}

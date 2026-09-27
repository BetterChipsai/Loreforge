//! M2: invites (SPEC §3): single use, 7-day expiry, optional preset display name.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{PASSWORD, TestApp, World, assert_error, body_json, invite_token};
use serde_json::{Value, json};

async fn create_invite(app: &TestApp, dm_cookie: &str, preset: Option<&str>) -> Value {
    let body = preset.map_or_else(|| json!({}), |name| json!({"presetDisplayName": name}));
    let response = app.post("/api/v1/invites", Some(dm_cookie), body).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    body_json(response).await
}

fn accept_body(token: &str, username: &str) -> Value {
    json!({"token": token, "username": username, "displayName": "New Player", "password": PASSWORD})
}

#[tokio::test]
async fn an_invite_turns_into_a_player_account_once() {
    let world = World::new().await;
    let app = &world.app;
    let created = create_invite(app, &world.dm.cookie, Some("Mira")).await;
    assert!(
        created["url"]
            .as_str()
            .unwrap()
            .starts_with("http://localhost:8080/invite#token=")
    );
    assert_eq!(created["invite"]["presetDisplayName"], "Mira");
    let token = invite_token(&created);

    let listed = body_json(app.get_as("/api/v1/invites", &world.dm.cookie).await).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    // The token is never listed again.
    assert!(!listed.to_string().contains(&token));

    let info = app
        .post("/api/v1/invites/inspect", None, json!({"token": token}))
        .await;
    assert_eq!(body_json(info).await["presetDisplayName"], "Mira");

    let accepted = app
        .post("/api/v1/invites/accept", None, accept_body(&token, "mira"))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let me = body_json(accepted).await;
    assert_eq!(me["role"], "player");

    // Used: gone from the list, and the link no longer works.
    let listed = body_json(app.get_as("/api/v1/invites", &world.dm.cookie).await).await;
    assert!(listed.as_array().unwrap().is_empty());
    assert_error(
        app.post("/api/v1/invites/accept", None, accept_body(&token, "mira2"))
            .await,
        StatusCode::BAD_REQUEST,
        "invite_invalid",
    )
    .await;
    assert_error(
        app.post("/api/v1/invites/inspect", None, json!({"token": token}))
            .await,
        StatusCode::BAD_REQUEST,
        "invite_invalid",
    )
    .await;
}

#[tokio::test]
async fn taken_usernames_do_not_consume_the_invite() {
    let world = World::new().await;
    let app = &world.app;
    let token = invite_token(&create_invite(app, &world.dm.cookie, None).await);
    assert_error(
        app.post("/api/v1/invites/accept", None, accept_body(&token, "player-a"))
            .await,
        StatusCode::CONFLICT,
        "username_taken",
    )
    .await;
    let ok = app
        .post("/api/v1/invites/accept", None, accept_body(&token, "fresh-name"))
        .await;
    assert_eq!(ok.status(), StatusCode::OK);
}

#[tokio::test]
async fn revoked_and_expired_invites_stop_working() {
    let world = World::new().await;
    let app = &world.app;

    let revoked = create_invite(app, &world.dm.cookie, None).await;
    let id = revoked["invite"]["id"].as_str().unwrap();
    let response = app
        .call(
            Method::DELETE,
            &format!("/api/v1/invites/{id}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_error(
        app.post(
            "/api/v1/invites/accept",
            None,
            accept_body(&invite_token(&revoked), "someone"),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "invite_invalid",
    )
    .await;
    // Revoking twice: there is no open invite with that id any more.
    assert_error(
        app.call(
            Method::DELETE,
            &format!("/api/v1/invites/{id}"),
            Some(&world.dm.cookie),
            None,
        )
        .await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;

    let expired = create_invite(app, &world.dm.cookie, None).await;
    sqlx::query("UPDATE invites SET expires_at = 0 WHERE revoked_at IS NULL AND used_at IS NULL")
        .execute(&app.db.writer)
        .await
        .unwrap();
    assert_error(
        app.post(
            "/api/v1/invites/accept",
            None,
            accept_body(&invite_token(&expired), "late"),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "invite_invalid",
    )
    .await;
}

#[tokio::test]
async fn unknown_and_malformed_tokens_look_the_same() {
    let app = TestApp::new().await;
    let malformed = body_json(
        app.post("/api/v1/invites/inspect", None, json!({"token": "nope"}))
            .await,
    )
    .await;
    let unknown = body_json(
        app.post("/api/v1/invites/inspect", None, json!({"token": "c".repeat(43)}))
            .await,
    )
    .await;
    assert_eq!(malformed, unknown);
}

#[tokio::test]
async fn preset_display_names_are_validated() {
    let world = World::new().await;
    let response = world
        .app
        .post(
            "/api/v1/invites",
            Some(&world.dm.cookie),
            json!({"presetDisplayName": "x".repeat(65)}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body_json(response).await["error"]["field"], "presetDisplayName");
}

//! M2: DM account management and self-service (SPEC §3).

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{Actor, PASSWORD, World, assert_error, body_json, token_from_url};
use serde_json::json;

async fn post_action(
    world: &World,
    actor: &Actor,
    user: &Actor,
    action: &str,
) -> axum::http::Response<axum::body::Body> {
    world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/{action}", user.id),
            Some(&actor.cookie),
            None,
        )
        .await
}

#[tokio::test]
async fn dms_list_every_account_and_players_cannot() {
    let world = World::new().await;
    let listed = body_json(world.app.get_as("/api/v1/users", &world.dm.cookie).await).await;
    let usernames: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|user| user["username"].as_str().unwrap())
        .collect();
    assert_eq!(usernames.len(), 3);
    assert!(usernames.contains(&"player-b"));
    // Credentials never appear in any view.
    assert!(!listed.to_string().contains("argon2"));

    assert_error(
        world.app.get_as("/api/v1/users", &world.a.cookie).await,
        StatusCode::FORBIDDEN,
        "forbidden",
    )
    .await;
}

#[tokio::test]
async fn a_deactivated_player_loses_access_immediately() {
    let world = World::new().await;
    let app = &world.app;
    assert_eq!(
        app.get_as("/api/v1/auth/me", &world.a.cookie).await.status(),
        StatusCode::OK
    );

    let response = post_action(&world, &world.dm, &world.a, "deactivate").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await["active"], false);

    // The very next request fails, and signing in again fails like a wrong password.
    assert_error(
        app.get_as("/api/v1/auth/me", &world.a.cookie).await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    )
    .await;
    assert_error(
        app.login("player-a", PASSWORD).await,
        StatusCode::UNAUTHORIZED,
        "invalid_credentials",
    )
    .await;

    let response = post_action(&world, &world.dm, &world.a, "reactivate").await;
    assert_eq!(body_json(response).await["active"], true);
    assert_eq!(app.login("player-a", PASSWORD).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_last_active_dm_cannot_be_removed() {
    let world = World::new().await;
    for action in ["deactivate", "demote"] {
        assert_error(
            post_action(&world, &world.dm, &world.dm, action).await,
            StatusCode::CONFLICT,
            "last_dm",
        )
        .await;
    }

    // With a co-DM, the first DM can step down; demotion ends their sessions.
    let promoted = post_action(&world, &world.dm, &world.a, "promote").await;
    assert_eq!(body_json(promoted).await["role"], "dm");
    // Promotion keeps the co-DM's session and grants DM rights right away.
    assert_eq!(
        world.app.get_as("/api/v1/users", &world.a.cookie).await.status(),
        StatusCode::OK
    );
    let demoted = post_action(&world, &world.a, &world.dm, "demote").await;
    assert_eq!(body_json(demoted).await["role"], "player");
    assert_eq!(
        world
            .app
            .get_as("/api/v1/auth/me", &world.dm.cookie)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn dms_rename_accounts() {
    let world = World::new().await;
    let app = &world.app;
    let uri = format!("/api/v1/users/{}", world.b.id);
    let renamed = app
        .call(
            Method::PATCH,
            &uri,
            Some(&world.dm.cookie),
            Some(json!({"username": "Tobin", "displayName": "Tobin the Bold"})),
        )
        .await;
    assert_eq!(renamed.status(), StatusCode::OK);
    let body = body_json(renamed).await;
    assert_eq!(body["username"], "tobin");
    assert_eq!(body["displayName"], "Tobin the Bold");

    let taken = app
        .call(
            Method::PATCH,
            &uri,
            Some(&world.dm.cookie),
            Some(json!({"username": "player-a"})),
        )
        .await;
    assert_error(taken, StatusCode::CONFLICT, "username_taken").await;

    let unknown = app
        .call(
            Method::PATCH,
            &format!("/api/v1/users/{}", uuid::Uuid::now_v7()),
            Some(&world.dm.cookie),
            Some(json!({"displayName": "X"})),
        )
        .await;
    assert_error(unknown, StatusCode::NOT_FOUND, "not_found").await;
    let malformed = app
        .call(
            Method::PATCH,
            "/api/v1/users/not-a-uuid",
            Some(&world.dm.cookie),
            Some(json!({"displayName": "X"})),
        )
        .await;
    assert_error(malformed, StatusCode::NOT_FOUND, "not_found").await;
}

#[tokio::test]
async fn reset_links_are_single_use_and_end_old_sessions() {
    let world = World::new().await;
    let app = &world.app;
    let created = post_action(&world, &world.dm, &world.b, "password-reset").await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let first_token = token_from_url(body_json(created).await["url"].as_str().unwrap());

    // A newer link replaces the older one.
    let created = post_action(&world, &world.dm, &world.b, "password-reset").await;
    let token = token_from_url(body_json(created).await["url"].as_str().unwrap());
    assert_error(
        app.post(
            "/api/v1/auth/password-reset/inspect",
            None,
            json!({"token": first_token}),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "reset_invalid",
    )
    .await;

    let info = app
        .post(
            "/api/v1/auth/password-reset/inspect",
            None,
            json!({"token": token}),
        )
        .await;
    assert_eq!(body_json(info).await["username"], "player-b");

    let new_password = "a brand new passphrase";
    let completed = app
        .post(
            "/api/v1/auth/password-reset",
            None,
            json!({"token": token, "password": new_password}),
        )
        .await;
    let fresh = Actor::from_sign_in(completed, "player-b").await;
    assert_eq!(
        app.get_as("/api/v1/auth/me", &fresh.cookie).await.status(),
        StatusCode::OK
    );
    // Old sessions ended, the old password stopped working, the link is spent.
    assert_eq!(
        app.get_as("/api/v1/auth/me", &world.b.cookie).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.login("player-b", PASSWORD).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(app.login("player-b", new_password).await.status(), StatusCode::OK);
    assert_error(
        app.post(
            "/api/v1/auth/password-reset",
            None,
            json!({"token": token, "password": "yet another password"}),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "reset_invalid",
    )
    .await;
}

#[tokio::test]
async fn links_a_dm_issued_die_when_they_lose_dm_rights() {
    let world = World::new().await;
    let app = &world.app;
    // Player A becomes a co-DM and issues a reset link for the first DM, and an invite.
    post_action(&world, &world.dm, &world.a, "promote").await;
    let reset = post_action(&world, &world.a, &world.dm, "password-reset").await;
    assert_eq!(reset.status(), StatusCode::CREATED);
    let reset_token = token_from_url(body_json(reset).await["url"].as_str().unwrap());
    let invite = app
        .post("/api/v1/invites", Some(&world.a.cookie), json!({}))
        .await;
    let invite_token = token_from_url(body_json(invite).await["url"].as_str().unwrap());

    // Once demoted, neither may be used to take over an account or bring someone in.
    post_action(&world, &world.dm, &world.a, "demote").await;
    assert_error(
        app.post(
            "/api/v1/auth/password-reset/inspect",
            None,
            json!({"token": reset_token}),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "reset_invalid",
    )
    .await;
    assert_error(
        app.post("/api/v1/invites/inspect", None, json!({"token": invite_token}))
            .await,
        StatusCode::BAD_REQUEST,
        "invite_invalid",
    )
    .await;
}

#[tokio::test]
async fn deactivation_voids_reset_links_for_good() {
    let world = World::new().await;
    let app = &world.app;
    let created = post_action(&world, &world.dm, &world.b, "password-reset").await;
    let token = token_from_url(body_json(created).await["url"].as_str().unwrap());

    post_action(&world, &world.dm, &world.b, "deactivate").await;
    // No new links for a deactivated account.
    assert_error(
        post_action(&world, &world.dm, &world.b, "password-reset").await,
        StatusCode::CONFLICT,
        "user_inactive",
    )
    .await;
    // The link issued before the deactivation stays dead after a reactivation.
    post_action(&world, &world.dm, &world.b, "reactivate").await;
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
async fn concurrent_demotions_always_leave_a_dm() {
    let world = World::new().await;
    post_action(&world, &world.dm, &world.a, "promote").await;
    // Two DMs demote each other at the same moment: exactly one of them succeeds.
    let (first, second) = tokio::join!(
        post_action(&world, &world.dm, &world.a, "demote"),
        post_action(&world, &world.a, &world.dm, "demote"),
    );
    let succeeded = [first.status(), second.status()]
        .iter()
        .filter(|status| **status == StatusCode::OK)
        .count();
    assert_eq!(succeeded, 1, "{} / {}", first.status(), second.status());
    let active_dms: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE role = 'dm' AND active = 1")
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap();
    assert_eq!(active_dms, 1);
}

#[tokio::test]
async fn changing_the_password_voids_open_reset_links() {
    let world = World::new().await;
    let app = &world.app;
    let created = post_action(&world, &world.dm, &world.a, "password-reset").await;
    let token = token_from_url(body_json(created).await["url"].as_str().unwrap());
    let changed = app
        .post(
            "/api/v1/account/password",
            Some(&world.a.cookie),
            json!({"currentPassword": PASSWORD, "newPassword": "a new passphrase"}),
        )
        .await;
    assert_eq!(changed.status(), StatusCode::NO_CONTENT);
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
async fn players_manage_their_own_name_and_password() {
    let world = World::new().await;
    let app = &world.app;
    let renamed = app
        .call(
            Method::PATCH,
            "/api/v1/account",
            Some(&world.a.cookie),
            Some(json!({"displayName": "  Mira   Vale "})),
        )
        .await;
    assert_eq!(body_json(renamed).await["displayName"], "Mira Vale");

    let other = Actor::from_sign_in(app.login("player-a", PASSWORD).await, "player-a").await;
    let wrong = app
        .post(
            "/api/v1/account/password",
            Some(&world.a.cookie),
            json!({"currentPassword": "not my password", "newPassword": "a new passphrase"}),
        )
        .await;
    assert_eq!(wrong.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body_json(wrong).await["error"]["field"], "currentPassword");

    let changed = app
        .post(
            "/api/v1/account/password",
            Some(&world.a.cookie),
            json!({"currentPassword": PASSWORD, "newPassword": "a new passphrase"}),
        )
        .await;
    assert_eq!(changed.status(), StatusCode::NO_CONTENT);
    // This session stays; the other one ends.
    assert_eq!(
        app.get_as("/api/v1/auth/me", &world.a.cookie).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        app.get_as("/api/v1/auth/me", &other.cookie).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.login("player-a", "a new passphrase").await.status(),
        StatusCode::OK
    );
}

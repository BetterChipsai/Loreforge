//! Session lifetime (SPEC §11, ADR-054): expiry, sliding expiry of both the server row and the
//! browser cookie, and "last seen".

#![allow(clippy::unwrap_used)]

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{World, assert_error, body_json, header};
use loreforge_server::clock::{DAY_MS, HOUR_MS, now_ms};

async fn expires_at(world: &World) -> i64 {
    sqlx::query_scalar("SELECT expires_at FROM sessions WHERE user_id = ?")
        .bind(world.a.id)
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap()
}

/// Pretends player A's last request was two hours ago and the session ends in a minute.
async fn age_session(world: &World) {
    let now = now_ms();
    sqlx::query("UPDATE sessions SET last_seen_at = ?, expires_at = ? WHERE user_id = ?")
        .bind(now - 2 * HOUR_MS)
        .bind(now + 60_000)
        .bind(world.a.id)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
}

#[tokio::test]
async fn expired_sessions_are_rejected() {
    let world = World::new().await;
    sqlx::query("UPDATE sessions SET expires_at = ? WHERE user_id = ?")
        .bind(now_ms() - 1)
        .bind(world.a.id)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    assert_error(
        world.app.get_as("/api/v1/auth/me", &world.a.cookie).await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    )
    .await;
}

#[tokio::test]
async fn activity_slides_the_session_and_refreshes_the_cookie() {
    let world = World::new().await;
    age_session(&world).await;

    let response = world.app.get_as("/api/v1/auth/me", &world.a.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    let refreshed = header(&response, "set-cookie").unwrap().to_owned();
    assert!(
        refreshed.starts_with(&format!("{};", world.a.cookie)),
        "{refreshed}"
    );
    assert!(
        refreshed.contains(&format!("Max-Age={}", 30 * 24 * 60 * 60)),
        "{refreshed}"
    );
    assert!(expires_at(&world).await > now_ms() + 29 * DAY_MS);

    // The next request within the hour neither writes nor re-sends the cookie.
    let response = world.app.get_as("/api/v1/auth/me", &world.a.cookie).await;
    assert!(header(&response, "set-cookie").is_none());
}

#[tokio::test]
async fn a_refreshed_cookie_survives_a_not_modified_answer() {
    let world = World::new().await;
    let first = world.app.get_as("/api/v1/auth/me", &world.a.cookie).await;
    let etag = header(&first, "etag").unwrap().to_owned();
    age_session(&world).await;

    let response = world
        .app
        .send(
            Request::get("/api/v1/auth/me")
                .header("cookie", &world.a.cookie)
                .header("if-none-match", &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    assert!(
        header(&response, "set-cookie")
            .unwrap()
            .starts_with(&world.a.cookie)
    );
}

#[tokio::test]
async fn signing_in_counts_as_being_seen() {
    let world = World::new().await;
    let users = body_json(world.app.get_as("/api/v1/users", &world.dm.cookie).await).await;
    for user in users.as_array().unwrap() {
        assert!(user["lastSeenAt"].is_string(), "{user}");
    }
}

//! AI agent tokens and the agent-access switch (ADR-144): creating, listing and revoking tokens,
//! the DM's switch, revocation when an account is deactivated or demoted, and the lookup the MCP
//! endpoint is built on.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{Actor, World, assert_error, body_json};
use loreforge_server::auth::tokens::parse_agent_token;
use loreforge_server::clock::{DAY_MS, now_ms};
use loreforge_server::repo::{api_tokens, modules};
use serde_json::{Value, json};
use uuid::Uuid;

const TOKENS: &str = "/api/v1/account/agent-tokens";
const ACCESS: &str = "/api/v1/admin/agent-access";

async fn switch(world: &World, enabled: bool) -> StatusCode {
    world
        .app
        .call(
            Method::PUT,
            ACCESS,
            Some(&world.dm.cookie),
            Some(json!({"enabled": enabled})),
        )
        .await
        .status()
}

async fn create(world: &World, who: &Actor, name: &str) -> axum::http::Response<axum::body::Body> {
    world
        .app
        .post(
            TOKENS,
            Some(&who.cookie),
            json!({"name": name, "expiresInDays": 90, "toolSet": "minimal"}),
        )
        .await
}

async fn created(world: &World, who: &Actor, name: &str) -> Value {
    let response = create(world, who, name).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    body_json(response).await
}

async fn list(world: &World, who: &Actor) -> Value {
    body_json(world.app.get_as(TOKENS, &who.cookie).await).await
}

async fn enabled_world() -> World {
    let world = World::new().await;
    assert_eq!(switch(&world, true).await, StatusCode::OK);
    world
}

async fn revoke(world: &World, who: &Actor, uri: String) -> StatusCode {
    world
        .app
        .call(Method::DELETE, &uri, Some(&who.cookie), None)
        .await
        .status()
}

#[tokio::test]
async fn agent_access_is_off_until_a_dm_switches_it_on() {
    let world = World::new().await;
    assert_eq!(list(&world, &world.a).await["enabled"], false);
    assert_error(
        create(&world, &world.a, "Claude").await,
        StatusCode::CONFLICT,
        "agent_access_disabled",
    )
    .await;
    assert_eq!(switch(&world, true).await, StatusCode::OK);
    assert_eq!(list(&world, &world.a).await["enabled"], true);
    assert_eq!(
        create(&world, &world.a, "Claude").await.status(),
        StatusCode::CREATED
    );

    // Switching off keeps the tokens but refuses new ones.
    let view = body_json(
        world
            .app
            .call(
                Method::PUT,
                ACCESS,
                Some(&world.dm.cookie),
                Some(json!({"enabled": false})),
            )
            .await,
    )
    .await;
    assert_eq!(view["enabled"], false);
    assert_eq!(view["tokens"].as_array().unwrap().len(), 1);
    assert_error(
        create(&world, &world.a, "Again").await,
        StatusCode::CONFLICT,
        "agent_access_disabled",
    )
    .await;
    assert_eq!(
        list(&world, &world.a).await["tokens"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        modules::get_state(&world.app.db.reader, "agent_access")
            .await
            .unwrap(),
        "not_installed"
    );
}

#[tokio::test]
async fn players_cannot_use_the_admin_operations() {
    let world = enabled_world().await;
    let made = created(&world, &world.a, "Mine").await;
    let id = made["token"]["id"].as_str().unwrap();
    assert_error(
        world.app.get_as(ACCESS, &world.a.cookie).await,
        StatusCode::FORBIDDEN,
        "forbidden",
    )
    .await;
    assert_error(
        world
            .app
            .call(
                Method::PUT,
                ACCESS,
                Some(&world.a.cookie),
                Some(json!({"enabled": false})),
            )
            .await,
        StatusCode::FORBIDDEN,
        "forbidden",
    )
    .await;
    assert_error(
        world
            .app
            .call(
                Method::DELETE,
                &format!("/api/v1/admin/agent-tokens/{id}"),
                Some(&world.b.cookie),
                None,
            )
            .await,
        StatusCode::FORBIDDEN,
        "forbidden",
    )
    .await;
    assert_eq!(
        list(&world, &world.a).await["tokens"].as_array().unwrap().len(),
        1
    );
}

#[tokio::test]
async fn a_token_is_created_listed_and_revoked() {
    let world = enabled_world().await;
    let made = created(&world, &world.a, "  Claude Desktop  ").await;
    let secret = made["secret"].as_str().unwrap();
    assert_eq!(secret.len(), 46);
    assert!(secret.starts_with("lf_"));
    assert_eq!(made["token"]["name"], "Claude Desktop");
    assert_eq!(made["token"]["scopes"], json!(["read"]));
    assert_eq!(made["token"]["toolSet"], "minimal");
    assert_eq!(made["token"]["expired"], false);
    assert!(made["token"]["lastUsedAt"].is_null());

    // The list never carries the secret, and the database holds only its hash.
    let listed = list(&world, &world.a).await;
    assert_eq!(listed["tokens"].as_array().unwrap().len(), 1);
    assert_eq!(listed["tokens"][0]["id"], made["token"]["id"]);
    assert!(!listed.to_string().contains(&secret[3..]));
    let hash = parse_agent_token(secret).unwrap();
    let stored: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM api_tokens")
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap();
    assert_eq!(stored, hash);
    assert_ne!(stored, secret.as_bytes());

    // Players see only their own.
    assert!(
        list(&world, &world.b).await["tokens"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let id = made["token"]["id"].as_str().unwrap();
    assert_eq!(
        revoke(&world, &world.a, format!("{TOKENS}/{id}")).await,
        StatusCode::NO_CONTENT
    );
    assert!(
        list(&world, &world.a).await["tokens"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        api_tokens::find_active(&world.app.db.reader, &hash, now_ms())
            .await
            .unwrap()
            .is_none()
    );
    assert_error(
        world
            .app
            .call(
                Method::DELETE,
                &format!("{TOKENS}/{id}"),
                Some(&world.a.cookie),
                None,
            )
            .await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
}

#[tokio::test]
async fn other_peoples_tokens_cannot_be_revoked_through_the_account_route() {
    let world = enabled_world().await;
    let made = created(&world, &world.a, "A's").await;
    let id = made["token"]["id"].as_str().unwrap().to_owned();
    for who in [&world.b, &world.dm] {
        assert_error(
            world
                .app
                .call(Method::DELETE, &format!("{TOKENS}/{id}"), Some(&who.cookie), None)
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        )
        .await;
    }
    assert_error(
        world
            .app
            .call(
                Method::DELETE,
                &format!("{TOKENS}/{}", Uuid::now_v7()),
                Some(&world.a.cookie),
                None,
            )
            .await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    assert_eq!(
        list(&world, &world.a).await["tokens"].as_array().unwrap().len(),
        1
    );
}

#[tokio::test]
async fn dms_see_and_revoke_everyones_tokens() {
    let world = enabled_world().await;
    let a = created(&world, &world.a, "A's").await;
    created(&world, &world.b, "B's").await;
    let view = body_json(world.app.get_as(ACCESS, &world.dm.cookie).await).await;
    assert_eq!(view["enabled"], true);
    let tokens = view["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 2);
    let owner = tokens.iter().find(|t| t["name"] == "A's").unwrap()["owner"].clone();
    assert_eq!(owner["id"], json!(world.a.id));
    assert_eq!(owner["username"], "player-a");
    assert!(owner["displayName"].is_string());
    assert!(!view.to_string().contains(a["secret"].as_str().unwrap()));

    let id = a["token"]["id"].as_str().unwrap();
    assert_eq!(
        revoke(&world, &world.dm, format!("/api/v1/admin/agent-tokens/{id}")).await,
        StatusCode::NO_CONTENT
    );
    assert!(
        list(&world, &world.a).await["tokens"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        revoke(&world, &world.dm, format!("/api/v1/admin/agent-tokens/{id}")).await,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn names_and_lifetimes_are_validated() {
    let world = enabled_world().await;
    for name in ["", "   ", &"x".repeat(61)] {
        let response = create(&world, &world.a, name).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "invalid_token_name");
        assert_eq!(body["error"]["field"], "name");
    }
    assert_eq!(
        create(&world, &world.a, &"x".repeat(60)).await.status(),
        StatusCode::CREATED
    );
    for days in [0, 7, 366] {
        let response = world
            .app
            .post(
                TOKENS,
                Some(&world.a.cookie),
                json!({"name": "n", "expiresInDays": days, "toolSet": "full"}),
            )
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body_json(response).await["error"]["code"], "invalid_token_expiry");
    }
    let response = world
        .app
        .post(
            TOKENS,
            Some(&world.a.cookie),
            json!({"name": "n", "expiresInDays": 30, "toolSet": "everything"}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    for days in [30, 90, 365] {
        let made = world
            .app
            .post(
                TOKENS,
                Some(&world.b.cookie),
                json!({"name": "n", "expiresInDays": days, "toolSet": "full"}),
            )
            .await;
        assert_eq!(made.status(), StatusCode::CREATED);
    }
}

#[tokio::test]
async fn an_account_holds_at_most_twenty_tokens() {
    let world = enabled_world().await;
    for n in 0..20 {
        assert_eq!(
            create(&world, &world.a, &format!("t{n}")).await.status(),
            StatusCode::CREATED
        );
    }
    assert_error(
        create(&world, &world.a, "one more").await,
        StatusCode::CONFLICT,
        "agent_token_limit",
    )
    .await;
    // The limit is per account.
    assert_eq!(
        create(&world, &world.b, "mine").await.status(),
        StatusCode::CREATED
    );
    let first = list(&world, &world.a).await["tokens"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    revoke(&world, &world.a, format!("{TOKENS}/{first}")).await;
    assert_eq!(
        create(&world, &world.a, "room again").await.status(),
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn deactivating_or_demoting_an_account_deletes_its_tokens() {
    let world = enabled_world().await;
    created(&world, &world.a, "A's").await;
    created(&world, &world.b, "B's").await;
    let co_dm = world.app.invite_player(&world.dm, "co-dm", "Co DM").await;
    world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", co_dm.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    created(&world, &co_dm, "Co-DM's").await;
    let count = || async {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM api_tokens")
            .fetch_one(&world.app.db.reader)
            .await
            .unwrap()
    };
    assert_eq!(count().await, 3);

    let response = world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/deactivate", world.a.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(count().await, 2);

    let response = world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/demote", co_dm.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(count().await, 1);
    let owner: Vec<u8> = sqlx::query_scalar("SELECT user_id FROM api_tokens")
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap();
    assert_eq!(owner, world.b.id.as_bytes());
}

#[tokio::test]
async fn find_active_reads_the_live_role_and_rejects_expired_tokens_and_inactive_users() {
    let world = enabled_world().await;
    let reader = &world.app.db.reader;
    let made = created(&world, &world.b, "B's").await;
    let hash = parse_agent_token(made["secret"].as_str().unwrap()).unwrap();

    let found = api_tokens::find_active(reader, &hash, now_ms())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.user_id, world.b.id);
    assert_eq!(found.username, "player-b");
    assert_eq!(found.role, "player");
    assert_eq!(found.scopes, r#"["read"]"#);
    assert_eq!(found.tool_set, "minimal");
    assert_eq!(found.id.to_string(), made["token"]["id"].as_str().unwrap());

    // A promotion applies at once: the role is never copied into the token.
    world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", world.b.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    let found = api_tokens::find_active(reader, &hash, now_ms())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.role, "dm");

    // Unknown secrets and plain session-style tokens never match.
    assert!(parse_agent_token(&"a".repeat(43)).is_none());
    let other = parse_agent_token(&format!("lf_{}", "a".repeat(43))).unwrap();
    assert!(
        api_tokens::find_active(reader, &other, now_ms())
            .await
            .unwrap()
            .is_none()
    );

    // Expired.
    let expires: i64 = sqlx::query_scalar("SELECT expires_at FROM api_tokens")
        .fetch_one(reader)
        .await
        .unwrap();
    assert!((expires - now_ms() - 90 * DAY_MS).abs() < 60_000);
    assert!(
        api_tokens::find_active(reader, &hash, expires - 1)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        api_tokens::find_active(reader, &hash, expires)
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("UPDATE api_tokens SET expires_at = ?")
        .bind(now_ms() - 1)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    assert!(
        api_tokens::find_active(reader, &hash, now_ms())
            .await
            .unwrap()
            .is_none()
    );
    // Expired tokens stay listed, flagged, until housekeeping removes them.
    assert_eq!(list(&world, &world.b).await["tokens"][0]["expired"], true);

    // An inactive owner.
    sqlx::query("UPDATE api_tokens SET expires_at = ?")
        .bind(now_ms() + DAY_MS)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    assert!(
        api_tokens::find_active(reader, &hash, now_ms())
            .await
            .unwrap()
            .is_some()
    );
    sqlx::query("UPDATE users SET active = 0 WHERE id = ?")
        .bind(world.b.id)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    assert!(
        api_tokens::find_active(reader, &hash, now_ms())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn last_used_is_touched_at_most_once_a_minute_and_old_tokens_are_swept() {
    let world = enabled_world().await;
    let made = created(&world, &world.a, "A's").await;
    let id: Uuid = made["token"]["id"].as_str().unwrap().parse().unwrap();
    let mut conn = world.app.db.writer.acquire().await.unwrap();
    let t0 = now_ms();
    api_tokens::touch_last_used(&mut conn, id, t0).await.unwrap();
    api_tokens::touch_last_used(&mut conn, id, t0 + 30_000)
        .await
        .unwrap();
    let row = api_tokens::find(&mut *conn, id).await.unwrap().unwrap();
    assert_eq!(row.last_used_at, Some(t0));
    api_tokens::touch_last_used(&mut conn, id, t0 + 60_000)
        .await
        .unwrap();
    let row = api_tokens::find(&mut *conn, id).await.unwrap().unwrap();
    assert_eq!(row.last_used_at, Some(t0 + 60_000));

    assert_eq!(
        api_tokens::delete_expired_before(&mut conn, now_ms())
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        api_tokens::delete_expired_before(&mut conn, now_ms() + 91 * DAY_MS)
            .await
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn tokens_and_the_switch_stay_out_of_the_export() {
    let world = enabled_world().await;
    let made = created(&world, &world.a, "Sentinel token name").await;
    let response = world.app.get_as("/api/v1/admin/export", &world.dm.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    let text = String::from_utf8(common::body_bytes(response).await).unwrap();
    let export: Value = serde_json::from_str(&text).unwrap();
    let tables = export["tables"].as_object().unwrap();
    assert!(!tables.contains_key("api_tokens"));
    assert!(!tables.contains_key("modules"));
    assert!(!text.contains("Sentinel token name"));
    assert!(!text.contains(made["secret"].as_str().unwrap()));
}

async fn token_count(world: &World) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM api_tokens")
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap()
}

#[tokio::test]
async fn credential_resets_delete_the_accounts_agent_tokens() {
    // Logout everywhere.
    let world = enabled_world().await;
    created(&world, &world.a, "A's").await;
    created(&world, &world.b, "B's").await;
    let response = world
        .app
        .call(
            Method::POST,
            "/api/v1/auth/logout-everywhere",
            Some(&world.a.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(token_count(&world).await, 1, "only B's token survives");

    // Password change.
    let changed = world
        .app
        .post(
            "/api/v1/account/password",
            Some(&world.b.cookie),
            json!({"currentPassword": common::PASSWORD, "newPassword": "a new passphrase"}),
        )
        .await;
    assert_eq!(changed.status(), StatusCode::NO_CONTENT);
    assert_eq!(token_count(&world).await, 0);

    // Reset link completion.
    let a = Actor::from_sign_in(world.app.login("player-a", common::PASSWORD).await, "player-a").await;
    created(&world, &a, "A's again").await;
    let link = world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/password-reset", world.a.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    let token = common::token_from_url(body_json(link).await["url"].as_str().unwrap());
    let done = world
        .app
        .post(
            "/api/v1/auth/password-reset",
            None,
            json!({"token": token, "password": "a fresh passphrase"}),
        )
        .await;
    assert_eq!(done.status(), StatusCode::OK);
    assert_eq!(token_count(&world).await, 0);

    // CLI password set.
    let b = Actor::from_sign_in(world.app.login("player-b", "a new passphrase").await, "player-b").await;
    created(&world, &b, "B's again").await;
    let db = loreforge_server::db::Db::open(&world.app.state.config.database_path())
        .await
        .unwrap();
    loreforge_server::commands::reset_account_password(
        &db,
        &world.app.state.config,
        &loreforge_domain::accounts::Username::parse("player-b").unwrap(),
        Some("set by the operator".into()),
    )
    .await
    .unwrap();
    db.close().await;
    assert_eq!(token_count(&world).await, 0);
}

#[tokio::test]
async fn tokens_are_read_only_unless_a_dm_asks_for_more() {
    let world = enabled_world().await;
    // Absent scopes mean read only; `read` is always included and listed.
    assert_eq!(
        created(&world, &world.dm, "default").await["token"]["scopes"],
        json!(["read"])
    );
    let scoped = |scopes: Value| {
        let world = &world;
        async move {
            world
                .app
                .post(
                    TOKENS,
                    Some(&world.dm.cookie),
                    json!({"name": "s", "expiresInDays": 30, "toolSet": "full", "scopes": scopes}),
                )
                .await
        }
    };
    let both = body_json(scoped(json!(["read", "write", "publish"])).await).await;
    assert_eq!(both["token"]["scopes"], json!(["read", "write", "publish"]));
    // `publish` includes `write`, and `read` is added.
    let publish_only = body_json(scoped(json!(["publish"])).await).await;
    assert_eq!(
        publish_only["token"]["scopes"],
        json!(["read", "write", "publish"])
    );
    let write = body_json(scoped(json!(["write", "write"])).await).await;
    assert_eq!(write["token"]["scopes"], json!(["read", "write"]));
    let stored: String = sqlx::query_scalar("SELECT scopes FROM api_tokens WHERE name = 'default'")
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap();
    assert_eq!(stored, r#"["read"]"#);

    // The listing shows them; an unknown scope is a body error, not a silent drop.
    let listed = list(&world, &world.dm).await;
    assert!(
        listed
            .to_string()
            .contains(r#""scopes":["read","write","publish"]"#)
    );
    assert_eq!(
        scoped(json!(["read", "admin"])).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn players_cannot_create_tokens_that_write_or_publish() {
    let world = enabled_world().await;
    for scopes in [
        json!(["write"]),
        json!(["publish"]),
        json!(["read", "write", "publish"]),
    ] {
        let response = world
            .app
            .post(
                TOKENS,
                Some(&world.a.cookie),
                json!({"name": "n", "expiresInDays": 30, "toolSet": "full", "scopes": scopes}),
            )
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "invalid_token_scope");
        assert_eq!(body["error"]["field"], "scopes");
    }
    // Reading is fine, with or without the field.
    for body in [
        json!({"name": "n", "expiresInDays": 30, "toolSet": "full", "scopes": ["read"]}),
        json!({"name": "n2", "expiresInDays": 30, "toolSet": "full", "scopes": []}),
    ] {
        assert_eq!(
            world.app.post(TOKENS, Some(&world.a.cookie), body).await.status(),
            StatusCode::CREATED
        );
    }
    assert_eq!(
        list(&world, &world.a).await["tokens"].as_array().unwrap().len(),
        2
    );
}

#[tokio::test]
async fn a_live_token_lookup_follows_the_owners_role_and_the_token() {
    let world = enabled_world().await;
    let made = body_json(
        world
            .app
            .post(
                TOKENS,
                Some(&world.dm.cookie),
                json!({"name": "Scribe", "expiresInDays": 30, "toolSet": "full", "scopes": ["write"]}),
            )
            .await,
    )
    .await;
    let id: Uuid = made["token"]["id"].as_str().unwrap().parse().unwrap();
    let live = api_tokens::find_live_by_id(&world.app.db.reader, id, now_ms())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((live.name.as_str(), live.role.as_str()), ("Scribe", "dm"));
    assert_eq!(live.scopes, r#"["read","write"]"#);
    // Expired, and unknown, tokens are not live.
    let later = now_ms() + 31 * DAY_MS;
    assert!(
        api_tokens::find_live_by_id(&world.app.db.reader, id, later)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        api_tokens::find_live_by_id(&world.app.db.reader, Uuid::now_v7(), now_ms())
            .await
            .unwrap()
            .is_none()
    );
    // A deactivated owner's token is not live even if its row survived.
    sqlx::query("UPDATE users SET active = 0 WHERE id = ?")
        .bind(world.dm.id)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    assert!(
        api_tokens::find_live_by_id(&world.app.db.reader, id, now_ms())
            .await
            .unwrap()
            .is_none()
    );
}

async fn scoped_actor(world: &World, id: Uuid) -> loreforge_server::agent::AgentActor {
    use loreforge_domain::accounts::Role;
    use loreforge_domain::agents::{AgentScopes, AgentToolSet};
    loreforge_server::agent::AgentActor {
        token_id: id,
        user_id: world.dm.id,
        role: Role::Dm,
        tool_set: AgentToolSet::Full,
        scopes: AgentScopes::read_only(),
        channel: loreforge_server::agent::Channel::Token,
    }
}

async fn mint_with(world: &World, scopes: Value) -> Uuid {
    let made = body_json(
        world
            .app
            .post(
                TOKENS,
                Some(&world.dm.cookie),
                json!({"name": "Scribe", "expiresInDays": 30, "toolSet": "full", "scopes": scopes}),
            )
            .await,
    )
    .await;
    made["token"]["id"].as_str().unwrap().parse().unwrap()
}

async fn gate(world: &World, id: Uuid, need: loreforge_domain::agents::AgentScope) -> bool {
    let actor = scoped_actor(world, id).await;
    loreforge_server::services::accounts::begin_agent_write(&world.app.state, &actor, need)
        .await
        .unwrap()
        .is_some()
}

async fn exec(world: &World, sql: &'static str, bind: Uuid) {
    sqlx::query(sql)
        .bind(bind)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_agent_write_gate_rechecks_everything_under_the_lock() {
    use loreforge_domain::agents::AgentScope::{Publish, Write};
    let world = enabled_world().await;
    let id = mint_with(&world, json!(["write"])).await;
    assert!(gate(&world, id, Write).await);
    // Publish asked of a write-only token, and Write of a read-only one.
    assert!(!gate(&world, id, Publish).await);
    let read_only = mint_with(&world, json!([])).await;
    assert!(!gate(&world, read_only, Write).await);
    let publisher = mint_with(&world, json!(["publish"])).await;
    assert!(gate(&world, publisher, Publish).await);

    // The Modules switch off stops a write that was already on its way.
    assert_eq!(switch(&world, false).await, StatusCode::OK);
    assert!(!gate(&world, id, Write).await);
    assert_eq!(switch(&world, true).await, StatusCode::OK);
    assert!(gate(&world, id, Write).await);

    // Expired.
    exec(&world, "UPDATE api_tokens SET expires_at = 1 WHERE id = ?", id).await;
    assert!(!gate(&world, id, Write).await);
    // Owner demoted (the row survives), then deactivated.
    exec(
        &world,
        "UPDATE users SET role = 'player' WHERE id = ?",
        world.dm.id,
    )
    .await;
    assert!(!gate(&world, publisher, Write).await);
    exec(&world, "UPDATE users SET role = 'dm' WHERE id = ?", world.dm.id).await;
    assert!(gate(&world, publisher, Write).await);
    exec(&world, "UPDATE users SET active = 0 WHERE id = ?", world.dm.id).await;
    assert!(!gate(&world, publisher, Write).await);
    exec(&world, "UPDATE users SET active = 1 WHERE id = ?", world.dm.id).await;
    // Deleted token row.
    exec(&world, "DELETE FROM api_tokens WHERE id = ?", publisher).await;
    assert!(!gate(&world, publisher, Write).await);
}

#[tokio::test]
async fn oauth_grants_are_listed_as_connected_apps_next_to_tokens() {
    use common::oauth as oa;
    let world = enabled_world().await;
    created(&world, &world.a, "My laptop").await;
    let (token, _client) = oa::connect(&world.app, &world.a, &["read"]).await;
    assert!(token["access_token"].is_string());

    let own = list(&world, &world.a).await;
    let tokens = own["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 2);
    let app = tokens.iter().find(|t| t["kind"] == "oauth").unwrap();
    assert_eq!(app["name"], "Test client");
    assert_eq!(app["redirectHost"], "client.example");
    assert_eq!(app["scopes"], json!(["read"]));
    assert_eq!(app["expired"], false);
    // The end shown is the grant's (90 days), not the access token's (one hour).
    let ends = time::OffsetDateTime::parse(
        app["expiresAt"].as_str().unwrap(),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    let days = (ends - time::OffsetDateTime::now_utc()).whole_days();
    assert!((88..=90).contains(&days), "{days}");
    let manual = tokens.iter().find(|t| t["kind"] == "token").unwrap();
    assert_eq!(manual["name"], "My laptop");
    assert!(manual.get("redirectHost").is_none());

    // The DM sees it among everyone's, with its owner, and can revoke it.
    let admin = body_json(world.app.get_as(ACCESS, &world.dm.cookie).await).await;
    let listed = admin["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["kind"] == "oauth")
        .unwrap();
    assert_eq!(listed["owner"]["username"], "player-a");
    assert_eq!(listed["redirectHost"], "client.example");
    let id = listed["id"].as_str().unwrap();
    assert_eq!(
        revoke(&world, &world.dm, format!("/api/v1/admin/agent-tokens/{id}")).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        oa::count(&world.app, "SELECT COUNT(*) FROM oauth_refresh_tokens").await,
        0
    );
    let own = list(&world, &world.a).await;
    assert_eq!(own["tokens"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn the_token_cap_and_the_expiry_purge_leave_grants_alone() {
    use common::oauth as oa;
    let world = enabled_world().await;
    let (token, _) = oa::connect(&world.app, &world.a, &["read"]).await;
    for n in 0..20 {
        let response = create(&world, &world.a, &format!("t{n}")).await;
        assert_eq!(
            response.status(),
            StatusCode::CREATED,
            "token {n}: grants are not counted"
        );
    }
    assert_error(
        create(&world, &world.a, "one too many").await,
        StatusCode::CONFLICT,
        "agent_token_limit",
    )
    .await;

    // 40 days later the grant's access token has long expired, but the refresh token is good:
    // the 30-day purge of expired tokens must not take the grant, the grant sweep must not either.
    world.app.state.clock.advance(40 * DAY_MS);
    let now = world.app.state.clock.now_ms();
    let mut conn = world.app.db.writer.acquire().await.unwrap();
    let removed = api_tokens::delete_expired_before(&mut conn, now - 30 * DAY_MS)
        .await
        .unwrap();
    assert_eq!(removed, 0, "manual tokens last 30 days or more here");
    assert_eq!(
        api_tokens::delete_expired_grants(&mut conn, now).await.unwrap(),
        0
    );
    drop(conn);
    assert_eq!(
        oa::count(
            &world.app,
            "SELECT COUNT(*) FROM api_tokens WHERE client_id IS NOT NULL"
        )
        .await,
        1
    );
    let _ = token;

    // Past its 90 days the grant is swept, and its refresh token goes with it.
    let later = now + 60 * DAY_MS;
    let mut conn = world.app.db.writer.acquire().await.unwrap();
    assert_eq!(
        api_tokens::delete_expired_grants(&mut conn, later).await.unwrap(),
        1
    );
    drop(conn);
    assert_eq!(
        oa::count(&world.app, "SELECT COUNT(*) FROM oauth_refresh_tokens").await,
        0
    );
}

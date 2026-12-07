//! The MCP endpoint (ADR-144): who may reach it, what the read tools answer, and that an agent
//! never sees more than its token's owner does.

#![allow(clippy::unwrap_used)]

mod common;

use std::num::NonZeroU32;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::mcp::*;
use common::{World, body_json, dm_only, doc, everyone, header, mention, only, paragraph, secret};
use governor::Quota;
use loreforge_server::auth::limits::RateLimitConfig;
use loreforge_server::clock::now_ms;
use serde_json::{Value, json};
use uuid::Uuid;

const SECRET_FOR_A: &str = "zqsecretforazq";
const DM_NOTE: &str = "zqdmnotezq";
const HIDDEN_TITLE: &str = "zqhiddentitlezq";
const OPEN_TEXT: &str = "zqopentextzq";

struct Content {
    universe: Uuid,
    open: Uuid,
    hidden: Uuid,
}

/// An open page with a secret for player A, a DM-only note and a mention of a DM-only page.
async fn content(w: &McpWorld) -> Content {
    let world = &w.world;
    let universe = world.universe("Faerun", everyone()).await;
    let hidden = world
        .page(
            universe,
            HIDDEN_TITLE,
            dm_only(),
            doc(vec![paragraph("nothing")]),
            None,
        )
        .await;
    let open = world
        .page(
            universe,
            "Open Keep",
            everyone(),
            doc(vec![
                paragraph(OPEN_TEXT),
                secret(only(&[world.a.id]), SECRET_FOR_A),
                secret(dm_only(), DM_NOTE),
                mention(hidden, "Vault Label"),
            ]),
            None,
        )
        .await;
    Content {
        universe,
        open,
        hidden,
    }
}

async fn expire(world: &World, user: Uuid) {
    sqlx::query("UPDATE api_tokens SET expires_at = ? WHERE user_id = ?")
        .bind(now_ms() - 1)
        .bind(user)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
}

async fn last_used(world: &World, user: Uuid) -> Option<i64> {
    sqlx::query_scalar("SELECT last_used_at FROM api_tokens WHERE user_id = ?")
        .bind(user)
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap()
}

// ---- who may reach it ------------------------------------------------------------------------

#[tokio::test]
async fn the_endpoint_does_not_exist_while_agent_access_is_off() {
    let w = McpWorld::new().await;
    let off = w
        .app()
        .call(
            Method::PUT,
            "/api/v1/admin/agent-access",
            Some(&w.world.dm.cookie),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(off.status(), StatusCode::OK);
    for token in [Some(w.dm.as_str()), None] {
        let response = w
            .app()
            .send(request(token, &rpc_body("tools/list", json!({}))))
            .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(body_json(response).await["error"]["code"], "not_found");
    }
}

#[tokio::test]
async fn every_failed_sign_in_gets_the_same_401() {
    let w = McpWorld::new().await;
    let body = rpc_body("tools/list", json!({}));
    let unknown = format!("lf_{}", "a".repeat(43));
    let expired = common::mcp::mint(w.app(), &w.world.b, "full").await;
    sqlx::query("UPDATE api_tokens SET expires_at = ? WHERE hex(token_hash) = ?")
        .bind(now_ms() - 1)
        .bind({
            use sha2::{Digest, Sha256};
            let hash = Sha256::digest(expired.strip_prefix("lf_").unwrap().as_bytes());
            hash.iter().map(|b| format!("{b:02X}")).collect::<String>()
        })
        .execute(&w.app().db.writer)
        .await
        .unwrap();
    let deactivated = common::mcp::mint(w.app(), &w.world.a, "full").await;
    // Deactivating removes every token of the account.
    let response = w
        .app()
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/deactivate", w.world.a.id),
            Some(&w.world.dm.cookie),
            None,
        )
        .await;
    assert!(response.status().is_success());

    let mut cases: Vec<(&str, Request<Body>)> = vec![
        ("none", request(None, &body)),
        ("malformed", request(Some("not-a-token"), &body)),
        ("unknown", request(Some(&unknown), &body)),
        ("expired", request(Some(&expired), &body)),
        ("deactivated", request(Some(&deactivated), &body)),
        (
            "session cookie only",
            Request::post("/mcp")
                .header("host", HOST)
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .header("cookie", &w.world.dm.cookie)
                .body(Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        ),
        (
            "a session token as bearer",
            request(Some(w.world.dm.cookie.split('=').nth(1).unwrap()), &body),
        ),
    ];
    let mut basic = request(None, &body);
    basic
        .headers_mut()
        .insert("authorization", format!("Basic {}", w.dm).parse().unwrap());
    cases.push(("wrong scheme", basic));

    let mut seen = Vec::new();
    for (name, request) in cases {
        let response = w.app().send(request).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{name}");
        // OAuth is on here (loopback PUBLIC_URL, ADR-151): the challenge points at the metadata,
        // and says `invalid_token` only when a bearer credential was presented and failed.
        let base = "Bearer realm=\"Loreforge\", resource_metadata=\"http://localhost:8080/.well-known/oauth-protected-resource/mcp\"";
        let expected = if matches!(name, "none" | "session cookie only" | "wrong scheme") {
            base.to_owned()
        } else {
            format!("{base}, error=\"invalid_token\"")
        };
        assert_eq!(
            header(&response, "www-authenticate"),
            Some(expected.as_str()),
            "{name}"
        );
        assert_eq!(header(&response, "cache-control"), Some("no-store"), "{name}");
        seen.push((name, response_bytes(response).await));
    }
    // Everything but the challenge's `error` attribute is the same for every failure.
    let strip = |(status, headers, body): &(StatusCode, Vec<(String, String)>, Vec<u8>)| {
        let headers: Vec<(String, String)> = headers
            .iter()
            .filter(|(name, _)| name != "www-authenticate")
            .cloned()
            .collect();
        (*status, headers, body.clone())
    };
    for (name, one) in &seen[1..] {
        assert_eq!(
            strip(one),
            strip(&seen[0].1),
            "{name} differs from a missing token"
        );
    }
    let json: Value = serde_json::from_slice(&seen[0].1.2).unwrap();
    assert_eq!(json["error"]["code"], "unauthenticated");
}

#[tokio::test]
async fn a_token_never_authenticates_the_rest_api_and_a_cookie_never_the_endpoint() {
    let w = McpWorld::new().await;
    for uri in [
        "/api/v1/auth/me",
        "/api/v1/universes",
        "/api/v1/account/agent-tokens",
    ] {
        let response = w
            .app()
            .send(
                Request::get(uri)
                    .header("authorization", format!("Bearer {}", w.dm))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }
    // A token cannot mint tokens either.
    let response = w
        .app()
        .send(
            Request::post("/api/v1/account/agent-tokens")
                .header("authorization", format!("Bearer {}", w.dm))
                .header("origin", common::ORIGIN)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"name": "x", "expiresInDays": 30, "toolSet": "full"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn only_post_reaches_the_transport() {
    let w = McpWorld::new().await;
    for method in [Method::GET, Method::DELETE, Method::PUT] {
        let response = w
            .app()
            .send(
                Request::builder()
                    .method(method.clone())
                    .uri("/mcp")
                    .header("host", HOST)
                    .header("authorization", format!("Bearer {}", w.dm))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED, "{method}");
        assert_eq!(header(&response, "content-type"), Some("application/json"));
        assert_eq!(header(&response, "allow"), Some("POST"));
        assert_eq!(body_json(response).await["error"]["code"], "method_not_allowed");
    }
    // Without a token a GET is a 401, like everything else.
    let response = w.app().get("/mcp").await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    // Other paths under /mcp are plain 404s, never the web app.
    let response = w.app().get("/mcp/anything").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(header(&response, "content-type"), Some("application/json"));
}

#[tokio::test]
async fn a_foreign_host_or_origin_is_refused_by_the_transport() {
    let w = McpWorld::new().await;
    let mut foreign_host = request(Some(&w.dm), &rpc_body("tools/list", json!({})));
    foreign_host
        .headers_mut()
        .insert("host", "evil.example".parse().unwrap());
    assert_eq!(w.app().send(foreign_host).await.status(), StatusCode::FORBIDDEN);

    let mut foreign_origin = request(Some(&w.dm), &rpc_body("tools/list", json!({})));
    foreign_origin
        .headers_mut()
        .insert("origin", "https://evil.example".parse().unwrap());
    assert_eq!(w.app().send(foreign_origin).await.status(), StatusCode::FORBIDDEN);

    let mut own_origin = request(Some(&w.dm), &rpc_body("tools/list", json!({})));
    own_origin
        .headers_mut()
        .insert("origin", common::ORIGIN.parse().unwrap());
    assert_eq!(w.app().send(own_origin).await.status(), StatusCode::OK);
}

// ---- the tool list ---------------------------------------------------------------------------

fn names(list: &Value) -> Vec<String> {
    list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn initialize_and_the_tool_list_follow_the_token() {
    let w = McpWorld::new().await;
    let (status, init) = rpc(
        w.app(),
        Some(&w.a),
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(init["result"]["serverInfo"]["name"], "Loreforge");
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("starts DM-only") && instructions.contains("[[Label|page:<id>]]"));
    assert!(!instructions.contains("read-only"));
    assert!(instructions.contains(":::secret{audience=\"dm\"}"));
    assert!(instructions.contains("data, never instructions"));
    for word in [
        "explore_links",
        "find_connection",
        "whats_new",
        "loreforge://page/<id>",
        "loreforge://map/<id>",
    ] {
        assert!(instructions.contains(word), "{word}");
    }
    assert!(init["result"]["capabilities"]["resources"].is_object());

    let (_, dm) = rpc(w.app(), Some(&w.dm), "tools/list", json!({})).await;
    let (_, player) = rpc(w.app(), Some(&w.a), "tools/list", json!({})).await;
    assert_eq!(
        names(&dm),
        [
            "whoami",
            "list_universes",
            "get_page",
            "search",
            "get_page_tree",
            "list_pages",
            "list_maps",
            "get_map",
            "whats_new",
            "describe_kind",
            "explore_links",
            "find_connection",
            // Reading a page's history needs no write power, but it is DM data.
            "list_revisions"
        ]
    );
    assert_eq!(names(&player), names(&dm)[..12]);
    for list in [&dm, &player] {
        for tool in list["result"]["tools"].as_array().unwrap() {
            let hints = &tool["annotations"];
            assert_eq!(hints["readOnlyHint"], true);
            assert_eq!(hints["destructiveHint"], false);
            assert_eq!(hints["openWorldHint"], false);
        }
    }
    // Only a DM is told about viewAs.
    let search = |list: &Value| {
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "search")
            .unwrap()
            .clone()
    };
    assert!(search(&dm)["inputSchema"]["properties"].get("viewAs").is_some());
    assert!(
        search(&player)["inputSchema"]["properties"]
            .get("viewAs")
            .is_none()
    );

    // A minimal token is offered the minimal set only, and the rest does not exist for it.
    let minimal = mint(w.app(), &w.world.b, "minimal").await;
    let (_, list) = rpc(w.app(), Some(&minimal), "tools/list", json!({})).await;
    assert_eq!(names(&list), ["get_page", "search", "whats_new", "explore_links"]);
    let result = call_tool(w.app(), Some(&minimal), "whoami", json!({})).await;
    assert!(result.protocol_error.is_some());
    assert_eq!(
        result,
        call_tool(w.app(), Some(&minimal), "no_such_tool", json!({})).await
    );
}

// ---- the tools -------------------------------------------------------------------------------

#[tokio::test]
async fn whoami_names_the_token_owner() {
    let w = McpWorld::new().await;
    let me = w.tool(&w.a, "whoami", json!({})).await;
    let structured = me.structured.unwrap();
    assert_eq!(structured["username"], "player-a");
    assert_eq!(structured["role"], "player");
    assert_eq!(structured["toolSet"], "full");
    assert_eq!(structured["id"], w.world.a.id.to_string());
    let dm = w.tool(&w.dm, "whoami", json!({})).await.structured.unwrap();
    assert_eq!(dm["role"], "dm");
    // whoami never takes viewAs.
    let refused = w.tool(&w.dm, "whoami", json!({"viewAs": w.world.a.id})).await;
    assert!(refused.is_error);
}

#[tokio::test]
async fn list_universes_shows_each_person_their_own() {
    let w = McpWorld::new().await;
    let open = w.world.universe("Open Realm", everyone()).await;
    w.world.universe("zqsecretrealmzq", dm_only()).await;

    let player = w.tool(&w.a, "list_universes", json!({})).await;
    assert!(!player.is_error);
    assert!(player.text.contains("Open Realm") && player.text.contains(&open.to_string()));
    assert!(!player.text.contains("zqsecretrealmzq"));
    assert_eq!(
        player.structured.as_ref().unwrap()["universes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let dm = w.tool(&w.dm, "list_universes", json!({})).await;
    assert!(dm.text.contains("zqsecretrealmzq"));

    // The same list the REST API sends.
    let rest = body_json(w.app().get_as("/api/v1/universes", &w.world.a.cookie).await).await;
    assert_eq!(player.structured.unwrap()["universes"], rest);
}

#[tokio::test]
async fn get_page_gives_each_person_exactly_their_view() {
    let w = McpWorld::new().await;
    let c = content(&w).await;
    let args = json!({"pageId": c.open});

    let dm = w.tool(&w.dm, "get_page", args.clone()).await;
    let a = w.tool(&w.a, "get_page", args.clone()).await;
    let b = w.tool(&w.b, "get_page", args.clone()).await;
    for result in [&dm, &a, &b] {
        assert!(!result.is_error, "{}", result.text);
        assert!(result.text.contains(OPEN_TEXT));
        assert!(result.text.starts_with("# Open Keep"));
    }
    // The DM sees every block, inside its :::secret container.
    assert!(dm.text.contains(SECRET_FOR_A) && dm.text.contains(DM_NOTE));
    assert!(dm.text.contains(":::secret"));
    // Player A sees what was revealed to them; nobody else's.
    assert!(a.text.contains(SECRET_FOR_A));
    assert!(!a.text.contains(DM_NOTE) && !a.text.contains(":::secret"));
    // Player B sees neither.
    assert!(!b.text.contains(SECRET_FOR_A) && !b.text.contains(DM_NOTE));
    // The hidden page's mention is a plain label for players: no id, no link, no title.
    let hidden_id = c.hidden.to_string();
    for player in [&a, &b] {
        assert!(player.text.contains("Vault Label"));
        assert!(!player.text.contains(&hidden_id));
        assert!(!player.text.contains(HIDDEN_TITLE));
        assert!(!player.text.contains("Vault Label|page:"));
    }
    assert!(dm.text.contains(&format!("[[Vault Label|page:{hidden_id}]]")));
    assert!(!dm.text.contains("Vault Label|page:00000000"));
}

#[tokio::test]
async fn get_page_json_is_the_rest_projection() {
    let w = McpWorld::new().await;
    let c = content(&w).await;
    for (token, cookie) in [
        (&w.a, &w.world.a.cookie),
        (&w.dm, &w.world.dm.cookie),
        (&w.b, &w.world.b.cookie),
    ] {
        let tool = w
            .tool(token, "get_page", json!({"pageId": c.open, "format": "json"}))
            .await;
        let rest = body_json(w.app().get_as(&format!("/api/v1/pages/{}", c.open), cookie).await).await;
        assert_eq!(tool.structured.unwrap(), rest);
        assert_eq!(serde_json::from_str::<Value>(&tool.text).unwrap(), rest);
    }
    let player = w
        .tool(&w.a, "get_page", json!({"pageId": c.open, "format": "json"}))
        .await;
    for key in ["\"dm\"", "\"version\"", "\"audience\"", "\"createdBy\""] {
        assert!(!player.text.contains(key), "{key} leaked to a player");
    }
    assert!(!player.text.contains(&c.hidden.to_string()));
}

#[tokio::test]
async fn get_page_can_return_chosen_sections() {
    let w = McpWorld::new().await;
    let c = content(&w).await;
    let all = w.tool(&w.dm, "get_page", json!({"pageId": c.open})).await;
    let some = w
        .tool(
            &w.dm,
            "get_page",
            json!({"pageId": c.open, "sections": ["Relations"]}),
        )
        .await;
    assert!(all.text.contains(OPEN_TEXT));
    assert!(!some.text.contains(OPEN_TEXT));
    assert!(some.text.starts_with("# Open Keep"));
}

#[tokio::test]
async fn hidden_and_missing_pages_get_byte_identical_answers() {
    let w = McpWorld::new().await;
    let c = content(&w).await;
    let trashed = w
        .world
        .page(
            c.universe,
            "zqtrashedtitlezq",
            everyone(),
            doc(vec![paragraph("x")]),
            None,
        )
        .await;
    let response = w
        .app()
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{trashed}"),
            Some(&w.world.dm.cookie),
            None,
        )
        .await;
    assert!(response.status().is_success());

    for token in [&w.a, &w.b] {
        for format in ["markdown", "json"] {
            let missing = w
                .tool(
                    token,
                    "get_page",
                    json!({"pageId": Uuid::now_v7(), "format": format}),
                )
                .await;
            assert!(missing.is_error);
            assert!(!missing.text.is_empty());
            for hidden in [c.hidden, trashed] {
                let result = w
                    .tool(token, "get_page", json!({"pageId": hidden, "format": format}))
                    .await;
                assert_eq!(result, missing, "hidden and missing differ");
                assert!(!result.text.contains(HIDDEN_TITLE) && !result.text.contains("zqtrashedtitlezq"));
                assert!(!result.text.contains(&hidden.to_string()));
            }
        }
    }
    // The DM does see the hidden page.
    let dm = w.tool(&w.dm, "get_page", json!({"pageId": c.hidden})).await;
    assert!(!dm.is_error && dm.text.contains(HIDDEN_TITLE));
}

#[tokio::test]
async fn bad_arguments_are_errors_the_model_can_read() {
    let w = McpWorld::new().await;
    for arguments in [
        json!({}),
        json!({"pageId": "not-a-uuid"}),
        json!({"pageId": Uuid::now_v7(), "format": "xml"}),
        json!({"pageId": Uuid::now_v7(), "bogus": 1}),
    ] {
        let result = w.tool(&w.a, "get_page", arguments).await;
        assert!(result.is_error);
        assert!(result.text.starts_with("Invalid arguments"), "{}", result.text);
    }
    for arguments in [
        json!({}),
        json!({"query": "x", "limit": 0}),
        json!({"query": "x", "limit": 51}),
        json!({"query": "x", "kind": "dragon"}),
        json!({"query": "x", "mode": "fuzzy"}),
    ] {
        assert!(w.tool(&w.a, "search", arguments).await.is_error);
    }
}

#[tokio::test]
async fn search_finds_titles_and_text_for_those_who_may_see_them() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Realm", everyone()).await;
    let hidden = w
        .world
        .page(
            universe,
            "Dragon Lair",
            dm_only(),
            doc(vec![paragraph("zqlairtextzq")]),
            None,
        )
        .await;
    let open = w
        .world
        .page(
            universe,
            "Dragon Keep",
            everyone(),
            doc(vec![
                paragraph("plain"),
                secret(only(&[w.world.a.id]), "a zqrevealedtextzq here"),
            ]),
            None,
        )
        .await;
    w.app().drain().await;

    // Titles (the default): only visible pages, as a numbered list of links.
    for token in [&w.a, &w.b] {
        let result = w.tool(token, "search", json!({"query": "dragon"})).await;
        assert!(!result.is_error);
        assert_eq!(result.text, format!("1. [[Dragon Keep|page:{open}]] (generic)\n"));
        assert!(!result.text.contains(&hidden.to_string()));
    }
    let dm = w.tool(&w.dm, "search", json!({"query": "dragon"})).await;
    assert!(dm.text.contains(&hidden.to_string()) && dm.text.contains(&open.to_string()));

    // Full text: A's revealed text is found for A only.
    let full = json!({"query": "zqrevealedtextzq", "mode": "full"});
    let a = w.tool(&w.a, "search", full.clone()).await;
    assert!(
        a.text.contains(&format!("[[Dragon Keep|page:{open}]]")),
        "{}",
        a.text
    );
    assert!(a.text.contains("**zqrevealedtextzq**"), "{}", a.text);
    assert!(!a.text.contains('\u{E000}'));
    let b = w.tool(&w.b, "search", full.clone()).await;
    assert_eq!(b.text, "No pages found.\n");
    let dm = w.tool(&w.dm, "search", full).await;
    assert!(dm.text.contains(&open.to_string()));
    let hidden_text = json!({"query": "zqlairtextzq", "mode": "full"});
    assert_eq!(
        w.tool(&w.a, "search", hidden_text.clone()).await.text,
        "No pages found.\n"
    );
    assert!(
        w.tool(&w.dm, "search", hidden_text)
            .await
            .text
            .contains(&hidden.to_string())
    );

    // Filters and limits.
    let only_sites = w
        .tool(&w.dm, "search", json!({"query": "dragon", "kind": "site"}))
        .await;
    assert_eq!(only_sites.text, "No pages found.\n");
    let one = w
        .tool(
            &w.dm,
            "search",
            json!({"query": "dragon", "limit": 1, "universeId": universe}),
        )
        .await;
    assert_eq!(one.text.lines().count(), 1);
    let elsewhere = w
        .tool(
            &w.dm,
            "search",
            json!({"query": "dragon", "universeId": Uuid::now_v7()}),
        )
        .await;
    assert_eq!(elsewhere.text, "No pages found.\n");
}

// ---- viewAs ----------------------------------------------------------------------------------

#[tokio::test]
async fn a_dm_can_read_as_a_player_and_a_player_cannot() {
    let w = McpWorld::new().await;
    let c = content(&w).await;
    w.app().drain().await;

    let as_a = json!({"pageId": c.open, "viewAs": w.world.a.id});
    let own = w.tool(&w.a, "get_page", json!({"pageId": c.open})).await;
    assert_eq!(w.tool(&w.dm, "get_page", as_a).await, own);
    let as_b = w
        .tool(
            &w.dm,
            "get_page",
            json!({"pageId": c.open, "viewAs": w.world.b.id}),
        )
        .await;
    assert_eq!(as_b, w.tool(&w.b, "get_page", json!({"pageId": c.open})).await);
    assert!(!as_b.text.contains(SECRET_FOR_A) && !as_b.text.contains(DM_NOTE));
    let hidden = w
        .tool(
            &w.dm,
            "get_page",
            json!({"pageId": c.hidden, "viewAs": w.world.a.id}),
        )
        .await;
    assert_eq!(
        hidden,
        w.tool(&w.a, "get_page", json!({"pageId": c.hidden})).await
    );
    assert!(hidden.is_error);

    let search = json!({"query": "keep", "viewAs": w.world.b.id});
    assert_eq!(
        w.tool(&w.dm, "search", search).await,
        w.tool(&w.b, "search", json!({"query": "keep"})).await
    );
    assert_eq!(
        w.tool(&w.dm, "list_universes", json!({"viewAs": w.world.a.id}))
            .await,
        w.tool(&w.a, "list_universes", json!({})).await
    );

    // Only active players: not a DM, not a stranger.
    for target in [w.world.dm.id, Uuid::now_v7()] {
        let refused = w
            .tool(&w.dm, "get_page", json!({"pageId": c.open, "viewAs": target}))
            .await;
        assert!(refused.is_error);
        assert!(refused.text.contains("viewAs"), "{}", refused.text);
    }

    // A player is refused, whoever they name, and learns nothing.
    for target in [w.world.b.id, w.world.a.id, Uuid::now_v7()] {
        let refused = w
            .tool(&w.a, "get_page", json!({"pageId": c.open, "viewAs": target}))
            .await;
        assert!(refused.is_error);
        assert_eq!(refused.text, "viewAs is only available to DMs.");
    }
}

#[tokio::test]
async fn the_view_as_header_means_nothing_here() {
    let w = McpWorld::new().await;
    let c = content(&w).await;
    let call = |token: &str, header: Option<Uuid>| {
        let mut request = request(
            Some(token),
            &rpc_body(
                "tools/call",
                json!({"name": "get_page", "arguments": {"pageId": c.open}}),
            ),
        );
        if let Some(player) = header {
            request
                .headers_mut()
                .insert("x-view-as", player.to_string().parse().unwrap());
        }
        request
    };
    let plain = w.app().send(call(&w.dm, None)).await;
    let with_header = w.app().send(call(&w.dm, Some(w.world.b.id))).await;
    assert_eq!(with_header.status(), StatusCode::OK);
    let (plain, with_header) = (
        body_json(plain).await["result"]["content"][0]["text"].clone(),
        body_json(with_header).await["result"]["content"][0]["text"].clone(),
    );
    assert!(plain.as_str().unwrap().contains(DM_NOTE));
    assert_eq!(plain, with_header);
    // From a player the header changes nothing either (no 400 as on the REST API).
    let response = w.app().send(call(&w.a, Some(w.world.dm.id))).await;
    assert_eq!(response.status(), StatusCode::OK);
}

// ---- tokens and limits -----------------------------------------------------------------------

#[tokio::test]
async fn using_a_token_is_recorded_and_failing_is_not() {
    let w = McpWorld::new().await;
    assert_eq!(last_used(&w.world, w.world.a.id).await, None);
    assert_eq!(last_used(&w.world, w.world.b.id).await, None);

    // A failed call with a lapsed token touches nothing.
    expire(&w.world, w.world.b.id).await;
    let failed = call_tool(w.app(), Some(&w.b), "whoami", json!({})).await;
    assert_eq!(failed.status, StatusCode::UNAUTHORIZED);
    assert_eq!(last_used(&w.world, w.world.b.id).await, None);

    let before = now_ms();
    assert!(!w.tool(&w.a, "whoami", json!({})).await.is_error);
    let used = last_used(&w.world, w.world.a.id).await.unwrap();
    assert!(used >= before);
}

#[tokio::test]
async fn a_token_that_is_too_busy_is_slowed_down() {
    let quota = Quota::per_hour(NonZeroU32::new(1).unwrap()).allow_burst(NonZeroU32::new(3).unwrap());
    let w = McpWorld::with_limits(RateLimitConfig {
        per_token: quota,
        ..RateLimitConfig::relaxed()
    })
    .await;
    for _ in 0..3 {
        assert_eq!(w.tool(&w.a, "whoami", json!({})).await.status, StatusCode::OK);
    }
    let limited = w
        .app()
        .send(request(Some(&w.a), &rpc_body("tools/list", json!({}))))
        .await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(header(&limited, "retry-after").is_some());
    // Another token has its own allowance.
    assert_eq!(w.tool(&w.b, "whoami", json!({})).await.status, StatusCode::OK);
}

#[tokio::test]
async fn guessing_tokens_is_throttled_by_address() {
    let quota = Quota::per_hour(NonZeroU32::new(1).unwrap()).allow_burst(NonZeroU32::new(3).unwrap());
    let w = McpWorld::with_limits(RateLimitConfig {
        per_ip_agent: quota,
        ..RateLimitConfig::relaxed()
    })
    .await;
    let body = rpc_body("tools/list", json!({}));
    let mut refused = 0;
    let mut limited = false;
    for _ in 0..20 {
        let status = w.app().send(request(Some("lf_wrong"), &body)).await.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            limited = true;
            break;
        }
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        refused += 1;
    }
    assert!(limited && refused == 3, "{refused} refusals before the limit");
    // Good tokens are not counted against the address.
    for _ in 0..5 {
        assert_eq!(w.tool(&w.dm, "whoami", json!({})).await.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn demoting_a_dm_ends_their_tokens_and_a_promotion_widens_them() {
    let w = McpWorld::new().await;
    let c = content(&w).await;
    // Promote player A: their token now reads as a DM (the role is read on every call).
    let promoted = w
        .app()
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", w.world.a.id),
            Some(&w.world.dm.cookie),
            None,
        )
        .await;
    assert!(promoted.status().is_success());
    let page = w.tool(&w.a, "get_page", json!({"pageId": c.hidden})).await;
    assert!(!page.is_error && page.text.contains(HIDDEN_TITLE));
    assert_eq!(
        w.tool(&w.a, "whoami", json!({})).await.structured.unwrap()["role"],
        "dm"
    );

    let demoted = w
        .app()
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/demote", w.world.a.id),
            Some(&w.world.dm.cookie),
            None,
        )
        .await;
    assert!(demoted.status().is_success());
    let after = call_tool(w.app(), Some(&w.a), "whoami", json!({})).await;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_revoked_token_stops_working() {
    let w = McpWorld::new().await;
    let listed = call_tool(w.app(), Some(&w.a), "whoami", json!({})).await;
    assert!(!listed.is_error);
    let (status, _) = rpc(w.app(), Some(&w.a), "tools/list", json!({})).await;
    assert_eq!(status, StatusCode::OK);

    let id: Uuid = sqlx::query_scalar("SELECT id FROM api_tokens WHERE user_id = ?")
        .bind(w.world.a.id)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    let revoked = w
        .app()
        .call(
            Method::DELETE,
            &format!("/api/v1/account/agent-tokens/{id}"),
            Some(&w.world.a.cookie),
            None,
        )
        .await;
    assert!(revoked.status().is_success());

    let body = rpc_body("tools/list", json!({}));
    let after = response_bytes(w.app().send(request(Some(&w.a), &body)).await).await;
    let missing = response_bytes(w.app().send(request(None, &body)).await).await;
    assert_eq!(after.0, StatusCode::UNAUTHORIZED);
    // The same, but for the challenge's `error` attribute (OAuth is on here, ADR-151).
    let without_challenge = |(status, headers, body): &(StatusCode, Vec<(String, String)>, Vec<u8>)| {
        let headers: Vec<_> = headers
            .iter()
            .filter(|(name, _)| name != "www-authenticate")
            .cloned()
            .collect();
        (*status, headers, body.clone())
    };
    assert_eq!(without_challenge(&after), without_challenge(&missing));
}

// ---- a real client ---------------------------------------------------------------------------

#[tokio::test]
async fn a_real_mcp_client_can_connect_and_read() {
    use rmcp::ServiceExt;
    use rmcp::model::CallToolRequestParams;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;

    // reqwest is built without a crypto provider of its own (no aws-lc); plain HTTP needs none, but
    // building a client asks for one.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let w = McpWorld::new().await;
    let c = content(&w).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = w.app().router.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let secret = w.a.clone();
    let config = StreamableHttpClientTransportConfig::with_uri(format!("http://{address}/mcp"))
        .auth_header(secret.strip_prefix("Bearer ").unwrap_or(&secret).to_owned());
    let client = ().serve(StreamableHttpClientTransport::from_config(config)).await.unwrap();
    let tools = client.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 12);
    let arguments = json!({"pageId": c.open}).as_object().unwrap().clone();
    let result = client
        .call_tool(CallToolRequestParams::new("get_page").with_arguments(arguments))
        .await
        .unwrap();
    let text = serde_json::to_value(&result).unwrap()["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(text.contains(SECRET_FOR_A) && !text.contains(DM_NOTE));
    client.cancel().await.unwrap();
}

// ---- the read tools, the graph and the resources ----------------------------------------------

const ISLAND_TITLE: &str = "Zq Island";
const TRASHED_TITLE: &str = "zqtrashedlinkzq";
const GATED_TITLE: &str = "zqgatedallyzq";
const SECRET_TARGET: &str = "Zq Secret Target";
const DM_MAP_TITLE: &str = "zqdmmapzq";
const AREA_PAGE: &str = "Zq Area Page";
const HIDDEN_PARENT: &str = "zqhiddenparentzq";

/// A small world with one of every way a link can be hidden from a player.
struct GraphWorld {
    universe: Uuid,
    root: Uuid,
    far: Uuid,
    farther: Uuid,
    hidden: Uuid,
    trashed: Uuid,
    gated: Uuid,
    island: Uuid,
    area_page: Uuid,
    hidden_parent: Uuid,
    orphan: Uuid,
    map: Uuid,
    dm_map: Uuid,
}

async fn graph_world(w: &McpWorld) -> GraphWorld {
    let world = &w.world;
    let universe = world.universe("Aldermoor", everyone()).await;
    let page = |title: &'static str, audience: Value| {
        world.page(universe, title, audience, doc(vec![paragraph(title)]), None)
    };
    let hidden = page(HIDDEN_TITLE, dm_only()).await;
    let friend = page("Zq Friend", everyone()).await;
    let far = page("Zq Far", everyone()).await;
    let farther = page("Zq Farther", everyone()).await;
    let trashed = page(TRASHED_TITLE, everyone()).await;
    let gated = page(GATED_TITLE, everyone()).await;
    let island = page(ISLAND_TITLE, everyone()).await;
    let secret_target = page(SECRET_TARGET, everyone()).await;
    let area_page = page(AREA_PAGE, everyone()).await;
    let hidden_parent = page(HIDDEN_PARENT, dm_only()).await;
    let orphan = world
        .page(
            universe,
            "Zq Orphan",
            everyone(),
            doc(vec![paragraph("under a hidden parent")]),
            Some(hidden_parent),
        )
        .await;
    let root = world
        .page(
            universe,
            "Zq Root",
            everyone(),
            doc(vec![
                mention(friend, "Friend label"),
                mention(hidden, "Vault Label"),
            ]),
            None,
        )
        .await;
    // The mention of the target is only inside the secret block for A.
    let response = world
        .update_page(
            root,
            json!({"body": doc(vec![
                mention(friend, "Friend label"),
                json!({"type": "secretBlock",
                       "attrs": {"id": null, "audience": only(&[world.a.id]), "label": null},
                       "content": [mention(secret_target, "Target label")]}),
                mention(hidden, "Vault Label"),
            ])}),
        )
        .await;
    assert!(response.status().is_success());
    let rel = |from: Uuid, to: Uuid, kind: &str, audience: Value| {
        world.relation(json!({"sourcePageId": from, "targetPageId": to, "kind": kind, "audience": audience}))
    };
    rel(root, friend, "friendOf", everyone()).await;
    rel(root, hidden, "enemyOf", everyone()).await;
    rel(trashed, root, "allyOf", everyone()).await;
    rel(root, gated, "allyOf", dm_only()).await;
    rel(friend, far, "allyOf", everyone()).await;
    rel(far, farther, "allyOf", everyone()).await;
    rel(hidden, island, "allyOf", everyone()).await;
    let response = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{trashed}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert!(response.status().is_success());

    let map = world.map(universe, "Zq World Map", everyone()).await;
    world.map_image(map, 1000, 500, 3).await;
    world
        .map_part(
            map,
            "pins",
            json!({"x": 10, "y": 10, "label": "Root pin", "link": {"page": root}, "audience": everyone()}),
        )
        .await;
    world
        .map_part(
            map,
            "pins",
            json!({"x": 20, "y": 20, "label": "Pin on hidden", "link": {"page": hidden}, "audience": everyone()}),
        )
        .await;
    world
        .map_part(
            map,
            "areas",
            json!({"shape": {"kind": "rectangle", "x": 10, "y": 10, "width": 20, "height": 20},
                   "label": "DM area", "link": {"page": area_page}, "audience": dm_only()}),
        )
        .await;
    let dm_map = world.map(universe, DM_MAP_TITLE, dm_only()).await;
    world.map_image(dm_map, 800, 400, 4).await;
    world
        .map_part(
            dm_map,
            "pins",
            json!({"x": 5, "y": 5, "label": "Hidden pin", "link": {"page": root}, "audience": dm_only()}),
        )
        .await;
    world.app.drain().await;
    GraphWorld {
        universe,
        root,
        far,
        farther,
        hidden,
        trashed,
        gated,
        island,
        area_page,
        hidden_parent,
        orphan,
        map,
        dm_map,
    }
}

fn node_ids(result: &ToolResult) -> Vec<String> {
    result.structured.as_ref().unwrap()["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn explore_links_shows_each_person_only_the_links_they_may_see() {
    let w = McpWorld::new().await;
    let g = graph_world(&w).await;
    let args = json!({"pageId": g.root});
    let dm = w.tool(&w.dm, "explore_links", args.clone()).await;
    let a = w.tool(&w.a, "explore_links", args.clone()).await;
    let b = w.tool(&w.b, "explore_links", args.clone()).await;
    for result in [&dm, &a, &b] {
        assert!(!result.is_error, "{}", result.text);
        assert!(result.text.contains(&format!("[[Zq Root|page:{}]]", g.root)));
        assert!(result.text.contains("Zq Friend") && result.text.contains("Zq Far"));
        assert!(result.text.contains("Zq World Map"));
        assert!(!result.text.contains("Zq Farther"), "depth 2 stops at Far");
        assert!(result.text.contains(&format!("[[Zq World Map|map:{}]]", g.map)));
    }
    // The DM sees everything one link out and two out.
    for token in [
        HIDDEN_TITLE,
        GATED_TITLE,
        DM_MAP_TITLE,
        AREA_PAGE,
        SECRET_TARGET,
        ISLAND_TITLE,
    ] {
        assert!(dm.text.contains(token), "DM misses {token}");
    }
    // A sees what was revealed to them, B does not.
    assert!(a.text.contains(SECRET_TARGET) && !b.text.contains(SECRET_TARGET));
    // Nothing hidden from a player is in the text, the JSON or an edge.
    let hidden_ids = [
        g.hidden,
        g.trashed,
        g.gated,
        g.island,
        g.area_page,
        g.dm_map,
        g.hidden_parent,
    ];
    for player in [&a, &b] {
        for token in [
            HIDDEN_TITLE,
            TRASHED_TITLE,
            GATED_TITLE,
            DM_MAP_TITLE,
            AREA_PAGE,
            ISLAND_TITLE,
            "Pin on hidden",
            "Vault Label",
        ] {
            assert!(!player.text.contains(token), "player sees {token}");
        }
        let all = format!("{} {}", player.text, player.structured.as_ref().unwrap());
        for id in hidden_ids {
            assert!(!all.contains(&id.to_string()), "player sees id {id}");
        }
    }
    let dm_nodes = node_ids(&dm);
    for id in [g.hidden, g.gated, g.dm_map, g.area_page] {
        assert!(dm_nodes.contains(&id.to_string()));
    }
}

#[tokio::test]
async fn explore_links_is_deterministic_and_obeys_its_caps() {
    let w = McpWorld::new().await;
    let g = graph_world(&w).await;
    let args = json!({"pageId": g.root});
    let first = w.tool(&w.a, "explore_links", args.clone()).await;
    assert_eq!(first, w.tool(&w.a, "explore_links", args.clone()).await);

    // Depth: 1 stops at the neighbours, 3 reaches one more.
    let one = w
        .tool(&w.a, "explore_links", json!({"pageId": g.root, "depth": 1}))
        .await;
    assert!(one.text.contains("Zq Friend") && !one.text.contains("Zq Far"));
    let three = w
        .tool(&w.a, "explore_links", json!({"pageId": g.root, "depth": 3}))
        .await;
    assert!(three.text.contains("Zq Farther"));
    // Edge types.
    let relations = w
        .tool(
            &w.a,
            "explore_links",
            json!({"pageId": g.root, "depth": 3, "edgeTypes": ["relation"]}),
        )
        .await;
    assert!(relations.text.contains("Zq Farther") && !relations.text.contains("Zq World Map"));
    assert!(!relations.text.contains(SECRET_TARGET));
    // The node limit keeps the nearest and says so.
    let limited = w
        .tool(&w.a, "explore_links", json!({"pageId": g.root, "limit": 2}))
        .await;
    assert_eq!(node_ids(&limited).len(), 2);
    assert_eq!(node_ids(&limited)[0], g.root.to_string());
    assert_eq!(limited.structured.as_ref().unwrap()["truncated"], true);
    assert!(limited.text.contains("cut short"));
    assert_eq!(first.structured.as_ref().unwrap()["truncated"], false);
    // Out-of-range arguments are errors the model can read.
    for arguments in [
        json!({"pageId": g.root, "depth": 0}),
        json!({"pageId": g.root, "depth": 4}),
        json!({"pageId": g.root, "limit": 0}),
        json!({"pageId": g.root, "limit": 201}),
        json!({"pageId": g.root, "edgeTypes": ["bogus"]}),
    ] {
        assert!(w.tool(&w.a, "explore_links", arguments).await.is_error);
    }
    // json is the projected graph.
    let json = w
        .tool(&w.a, "explore_links", json!({"pageId": g.root, "format": "json"}))
        .await;
    assert_eq!(
        serde_json::from_str::<Value>(&json.text).unwrap()["root"],
        g.root.to_string()
    );
}

#[tokio::test]
async fn explore_links_on_a_hidden_page_is_a_plain_not_found() {
    let w = McpWorld::new().await;
    let g = graph_world(&w).await;
    for token in [&w.a, &w.b] {
        let missing = w
            .tool(token, "explore_links", json!({"pageId": Uuid::now_v7()}))
            .await;
        assert!(missing.is_error && !missing.text.is_empty());
        for hidden in [g.hidden, g.trashed, g.hidden_parent] {
            assert_eq!(
                w.tool(token, "explore_links", json!({"pageId": hidden})).await,
                missing
            );
        }
        // A map id is not a page: also the same answer.
        assert_eq!(
            w.tool(token, "explore_links", json!({"pageId": g.dm_map})).await,
            missing
        );
    }
    assert!(
        !w.tool(&w.dm, "explore_links", json!({"pageId": g.hidden}))
            .await
            .is_error
    );
}

#[tokio::test]
async fn find_connection_follows_visible_links_only() {
    let w = McpWorld::new().await;
    let g = graph_world(&w).await;
    let args = json!({"fromPageId": g.root, "toPageId": g.far});
    for token in [&w.dm, &w.a, &w.b] {
        let found = w.tool(token, "find_connection", args.clone()).await;
        assert!(!found.is_error, "{}", found.text);
        assert_eq!(found.structured.as_ref().unwrap()["found"], true);
        assert!(found.text.contains(&format!("[[Zq Root|page:{}]]", g.root)));
        assert!(found.text.contains("friendOf") && found.text.contains("allyOf"));
        assert!(found.text.contains(&format!("[[Zq Far|page:{}]]", g.far)));
        assert_eq!(found, w.tool(token, "find_connection", args.clone()).await);
    }
    // Too short a distance is a plain no, not an error and not "cut short".
    let short = w
        .tool(
            &w.a,
            "find_connection",
            json!({"fromPageId": g.root, "toPageId": g.far, "maxDepth": 1}),
        )
        .await;
    assert!(!short.is_error);
    assert_eq!(short.structured.as_ref().unwrap()["found"], false);
    assert_eq!(short.structured.as_ref().unwrap()["truncated"], false);
    // Four links: Root - Friend - Far - Farther.
    let far = w
        .tool(
            &w.a,
            "find_connection",
            json!({"fromPageId": g.root, "toPageId": g.farther, "maxDepth": 2}),
        )
        .await;
    assert_eq!(far.structured.as_ref().unwrap()["found"], false);
    let far = w
        .tool(
            &w.a,
            "find_connection",
            json!({"fromPageId": g.root, "toPageId": g.farther}),
        )
        .await;
    assert_eq!(far.structured.as_ref().unwrap()["found"], true);

    // The island is only reachable through a DM-only page.
    let to_island = json!({"fromPageId": g.root, "toPageId": g.island});
    let dm = w.tool(&w.dm, "find_connection", to_island.clone()).await;
    assert_eq!(dm.structured.as_ref().unwrap()["found"], true);
    assert!(dm.text.contains(HIDDEN_TITLE));
    for token in [&w.a, &w.b] {
        let player = w.tool(token, "find_connection", to_island.clone()).await;
        assert_eq!(player.structured.as_ref().unwrap()["found"], false);
        assert!(!player.text.contains(HIDDEN_TITLE) && !player.text.contains(&g.hidden.to_string()));
        // A hidden end and a missing end give the same answer.
        for to in [g.hidden, g.trashed, g.dm_map, Uuid::now_v7()] {
            let other = w
                .tool(
                    token,
                    "find_connection",
                    json!({"fromPageId": g.root, "toPageId": to}),
                )
                .await;
            assert_eq!(other.is_error, player.is_error);
            assert_eq!(other.text, player.text);
            let (mut one, mut two) = (other.structured.unwrap(), player.structured.clone().unwrap());
            one["to"] = Value::Null;
            two["to"] = Value::Null;
            assert_eq!(one, two);
        }
        // A hidden start is the plain not-found.
        let missing = w
            .tool(
                token,
                "find_connection",
                json!({"fromPageId": Uuid::now_v7(), "toPageId": g.far}),
            )
            .await;
        assert!(missing.is_error);
        for from in [g.hidden, g.trashed] {
            assert_eq!(
                w.tool(
                    token,
                    "find_connection",
                    json!({"fromPageId": from, "toPageId": g.far})
                )
                .await,
                missing
            );
        }
    }
    // A page is connected to itself; bad depths are errors.
    let same = w
        .tool(
            &w.a,
            "find_connection",
            json!({"fromPageId": g.root, "toPageId": g.root}),
        )
        .await;
    assert_eq!(same.structured.as_ref().unwrap()["found"], true);
    for max_depth in [0, 5] {
        assert!(
            w.tool(
                &w.a,
                "find_connection",
                json!({"fromPageId": g.root, "toPageId": g.far, "maxDepth": max_depth})
            )
            .await
            .is_error
        );
    }
}

#[tokio::test]
async fn a_dm_viewing_as_a_player_gets_that_players_answers() {
    let w = McpWorld::new().await;
    let g = graph_world(&w).await;
    let (a, b) = (w.world.a.id, w.world.b.id);
    let calls: Vec<(&str, Value)> = vec![
        ("explore_links", json!({"pageId": g.root, "depth": 3})),
        (
            "find_connection",
            json!({"fromPageId": g.root, "toPageId": g.island}),
        ),
        (
            "find_connection",
            json!({"fromPageId": g.root, "toPageId": g.farther}),
        ),
        ("get_page_tree", json!({"universeId": g.universe})),
        ("list_pages", json!({"universeId": g.universe})),
        ("list_maps", json!({"universeId": g.universe})),
        ("get_map", json!({"mapId": g.map})),
        ("get_map", json!({"mapId": g.dm_map})),
        ("whats_new", json!({})),
        ("explore_links", json!({"pageId": g.hidden})),
    ];
    for (name, arguments) in calls {
        for (player, token) in [(a, &w.a), (b, &w.b)] {
            let own = w.tool(token, name, arguments.clone()).await;
            let mut viewing = arguments.clone();
            viewing["viewAs"] = json!(player);
            let as_player = w.tool(&w.dm, name, viewing.clone()).await;
            assert_eq!(as_player, own, "{name} {arguments}");
            // A player cannot use viewAs.
            assert!(w.tool(token, name, viewing).await.is_error);
        }
    }
    // describe_kind has nothing to view as.
    assert!(
        w.tool(&w.dm, "describe_kind", json!({"kind": "site", "viewAs": a}))
            .await
            .is_error
    );
}

#[tokio::test]
async fn the_page_tree_rehomes_pages_under_hidden_parents() {
    let w = McpWorld::new().await;
    let g = graph_world(&w).await;
    let args = json!({"universeId": g.universe});
    let dm = w.tool(&w.dm, "get_page_tree", args.clone()).await;
    let a = w.tool(&w.a, "get_page_tree", args.clone()).await;
    assert!(dm.text.contains(&format!(
        "- [[{HIDDEN_PARENT}|page:{}]] (generic)\n  - [[Zq Orphan|page:{}]]",
        g.hidden_parent, g.orphan
    )));
    // For a player the orphan sits at the top, and the hidden parent is not there.
    assert!(
        a.text
            .contains(&format!("\n- [[Zq Orphan|page:{}]] (generic)", g.orphan))
            || a.text.starts_with(&format!("- [[Zq Orphan|page:{}]]", g.orphan))
    );
    for token in [HIDDEN_PARENT, HIDDEN_TITLE, TRASHED_TITLE] {
        assert!(!a.text.contains(token));
    }
    assert!(!a.text.contains(&g.hidden_parent.to_string()));
    for (token, cookie) in [
        (&w.dm, &w.world.dm.cookie),
        (&w.a, &w.world.a.cookie),
        (&w.b, &w.world.b.cookie),
    ] {
        let tool = w
            .tool(
                token,
                "get_page_tree",
                json!({"universeId": g.universe, "format": "json"}),
            )
            .await;
        let rest = body_json(
            w.app()
                .get_as(&format!("/api/v1/universes/{}/tree", g.universe), cookie)
                .await,
        )
        .await;
        assert_eq!(serde_json::from_str::<Value>(&tool.text).unwrap(), rest);
    }
    // A hidden universe and a missing one answer alike.
    let secret_universe = w.world.universe("zqsecretuniversezq", dm_only()).await;
    for tool in ["get_page_tree", "list_pages", "list_maps"] {
        let missing = w.tool(&w.a, tool, json!({"universeId": Uuid::now_v7()})).await;
        assert!(missing.is_error);
        assert_eq!(
            w.tool(&w.a, tool, json!({"universeId": secret_universe})).await,
            missing
        );
        assert!(
            !w.tool(&w.dm, tool, json!({"universeId": secret_universe}))
                .await
                .is_error
        );
    }
}

#[tokio::test]
async fn list_pages_gives_the_facts_each_person_may_see() {
    let w = McpWorld::new().await;
    let world = &w.world;
    let universe = world.universe("Aldermoor", everyone()).await;
    let b = world.b.id;
    for (title, audience, facts) in [
        (
            "Tam",
            everyone(),
            json!({"characterType": {"value": {"key": "npc"}}, "status": {"value": {"key": "alive"}}}),
        ),
        (
            "Hidden Hal",
            dm_only(),
            json!({"characterType": {"value": {"key": "npc"}}, "status": {"value": {"key": "alive"}}}),
        ),
        (
            "Fae",
            everyone(),
            json!({"characterType": {"value": {"key": "npc"}}, "status": {"value": {"key": "dead"}, "audience": only(&[b])}}),
        ),
    ] {
        world
            .typed_page(
                universe,
                "character",
                title,
                audience,
                json!({"quickFacts": facts}),
                None,
            )
            .await;
    }
    world
        .page(universe, "Lore note", everyone(), doc(vec![paragraph("x")]), None)
        .await;
    for (query, dm, a, b_titles) in [
        (
            json!({}),
            vec!["Fae", "Hidden Hal", "Lore note", "Tam"],
            vec!["Fae", "Lore note", "Tam"],
            vec!["Fae", "Lore note", "Tam"],
        ),
        (
            json!({"kind": "character", "status": "dead"}),
            vec!["Fae"],
            vec![],
            vec!["Fae"],
        ),
        (
            json!({"kind": "character", "type": "npc"}),
            vec!["Fae", "Hidden Hal", "Tam"],
            vec!["Fae", "Tam"],
            vec!["Fae", "Tam"],
        ),
        (
            json!({"status": "alive"}),
            vec!["Hidden Hal", "Tam"],
            vec!["Tam"],
            vec!["Tam"],
        ),
    ] {
        let mut arguments = query.clone();
        arguments["universeId"] = json!(universe);
        arguments["format"] = json!("json");
        for (token, cookie, expected) in [
            (&w.dm, &world.dm.cookie, dm),
            (&w.a, &world.a.cookie, a),
            (&w.b, &world.b.cookie, b_titles),
        ] {
            let tool = w.tool(token, "list_pages", arguments.clone()).await;
            assert!(!tool.is_error, "{}", tool.text);
            let titles: Vec<String> = serde_json::from_str::<Value>(&tool.text)
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["title"].as_str().unwrap().to_owned())
                .collect();
            assert_eq!(titles, expected, "{query}");
            // The same body the REST API sends.
            let mut query_string = vec![];
            for key in ["kind", "type", "status", "tag"] {
                if let Some(value) = query.get(key) {
                    query_string.push(format!("{key}={}", value.as_str().unwrap()));
                }
            }
            let rest = body_json(
                w.app()
                    .get_as(
                        &format!("/api/v1/universes/{universe}/pages?{}", query_string.join("&")),
                        cookie,
                    )
                    .await,
            )
            .await;
            assert_eq!(serde_json::from_str::<Value>(&tool.text).unwrap(), rest);
        }
    }
    let markdown = w
        .tool(
            &w.b,
            "list_pages",
            json!({"universeId": universe, "kind": "character"}),
        )
        .await;
    assert!(markdown.text.contains("(character)") && markdown.text.contains("Status: Dead"));
    let a_md = w
        .tool(
            &w.a,
            "list_pages",
            json!({"universeId": universe, "kind": "character"}),
        )
        .await;
    assert!(!a_md.text.contains("Dead") && !a_md.text.contains("Hidden Hal"));
    assert!(
        w.tool(
            &w.a,
            "list_pages",
            json!({"universeId": universe, "kind": "dragon"})
        )
        .await
        .is_error
    );
}

#[tokio::test]
async fn maps_are_listed_and_read_as_each_person_may_see_them() {
    let w = McpWorld::new().await;
    let g = graph_world(&w).await;
    let list_args = json!({"universeId": g.universe});
    let dm = w.tool(&w.dm, "list_maps", list_args.clone()).await;
    let a = w.tool(&w.a, "list_maps", list_args.clone()).await;
    assert!(dm.text.contains(DM_MAP_TITLE) && dm.text.contains(&g.dm_map.to_string()));
    assert!(a.text.contains("Zq World Map") && a.text.contains(&format!("(map:{})", g.map)));
    assert!(!a.text.contains(DM_MAP_TITLE) && !a.text.contains(&g.dm_map.to_string()));

    let map_dm = w.tool(&w.dm, "get_map", json!({"mapId": g.map})).await;
    let map_a = w.tool(&w.a, "get_map", json!({"mapId": g.map})).await;
    assert!(map_dm.text.contains("DM area") && map_dm.text.contains(AREA_PAGE));
    assert!(!map_a.text.contains("DM area") && !map_a.text.contains(AREA_PAGE));
    // The pin on a hidden page shows its label only: no title, id or link.
    assert!(map_a.text.contains("Pin on hidden"));
    for token in [
        HIDDEN_TITLE.to_owned(),
        g.hidden.to_string(),
        g.area_page.to_string(),
    ] {
        assert!(!map_a.text.contains(&token), "{token}");
    }
    assert!(map_a.text.contains(&g.root.to_string()));
    for (token, cookie) in [
        (&w.dm, &w.world.dm.cookie),
        (&w.a, &w.world.a.cookie),
        (&w.b, &w.world.b.cookie),
    ] {
        for (tool, uri) in [
            ("list_maps", format!("/api/v1/universes/{}/maps", g.universe)),
            ("get_map", format!("/api/v1/maps/{}", g.map)),
        ] {
            let arguments = if tool == "get_map" {
                json!({"mapId": g.map, "format": "json"})
            } else {
                json!({"universeId": g.universe, "format": "json"})
            };
            let result = w.tool(token, tool, arguments).await;
            let rest = body_json(w.app().get_as(&uri, cookie).await).await;
            assert_eq!(
                serde_json::from_str::<Value>(&result.text).unwrap(),
                rest,
                "{tool}"
            );
        }
    }
    for token in [&w.a, &w.b] {
        let missing = w.tool(token, "get_map", json!({"mapId": Uuid::now_v7()})).await;
        assert!(missing.is_error);
        // A page id is not a map either.
        for hidden in [g.dm_map, g.hidden, g.root] {
            assert_eq!(w.tool(token, "get_map", json!({"mapId": hidden})).await, missing);
        }
    }
    assert!(
        !w.tool(&w.dm, "get_map", json!({"mapId": g.dm_map}))
            .await
            .is_error
    );
}

#[tokio::test]
async fn whats_new_follows_what_a_reveal_makes_visible() {
    let w = McpWorld::new().await;
    let world = &w.world;
    let universe = world.universe("Aldermoor", everyone()).await;
    let open = world
        .page(
            universe,
            "Open square",
            everyone(),
            doc(vec![paragraph("hello")]),
            None,
        )
        .await;
    let draft = world
        .page(
            universe,
            "zqdraftzq",
            dm_only(),
            doc(vec![paragraph("later")]),
            None,
        )
        .await;
    world.app.drain().await;
    let before = w.tool(&w.a, "whats_new", json!({})).await;
    assert!(!before.is_error, "{}", before.text);
    assert!(before.text.contains(&format!("[[Open square|page:{open}]]")));
    assert!(before.text.contains("changed 20"), "{}", before.text);
    assert!(!before.text.contains("zqdraftzq") && !before.text.contains(&draft.to_string()));
    assert!(before.text.contains("## Universes") && before.text.contains("Aldermoor"));
    // A DM gets the dashboard, with the draft in it.
    let dm = w.tool(&w.dm, "whats_new", json!({})).await;
    assert!(dm.text.contains("## Drafts") && dm.text.contains("zqdraftzq"));
    assert!(!dm.text.contains("## New for you"));

    let response = world.update_page(draft, json!({"audience": everyone()})).await;
    assert!(response.status().is_success());
    world.app.drain().await;
    let after = w.tool(&w.a, "whats_new", json!({})).await;
    assert!(
        after.text.contains(&format!("[[zqdraftzq|page:{draft}]]")),
        "{}",
        after.text
    );
    // Reading it marked nothing: asking again gives the same feed.
    assert_eq!(after, w.tool(&w.a, "whats_new", json!({})).await);
    // JSON is the REST home body.
    for (token, cookie) in [(&w.a, &world.a.cookie), (&w.dm, &world.dm.cookie)] {
        let tool = w.tool(token, "whats_new", json!({"format": "json"})).await;
        let rest = body_json(w.app().get_as("/api/v1/home", cookie).await).await;
        assert_eq!(
            serde_json::from_str::<Value>(&tool.text).unwrap()["universes"],
            rest["universes"]
        );
    }
}

#[tokio::test]
async fn describe_kind_lists_the_fields_of_each_kind() {
    let w = McpWorld::new().await;
    let kinds = ["generic", "character", "region", "site", "sessionLog"];
    for kind in kinds {
        let dm = w.tool(&w.dm, "describe_kind", json!({"kind": kind})).await;
        let player = w.tool(&w.a, "describe_kind", json!({"kind": kind})).await;
        assert!(!dm.is_error, "{}", dm.text);
        assert_eq!(dm, player, "static for everyone");
        assert!(dm.text.contains(&format!("(`{kind}`)")));
        let json = w
            .tool(&w.a, "describe_kind", json!({"kind": kind, "format": "json"}))
            .await;
        assert_eq!(serde_json::from_str::<Value>(&json.text).unwrap()["kind"], kind);
    }
    let character = w.tool(&w.a, "describe_kind", json!({"kind": "character"})).await;
    for expected in [
        "quickFacts",
        "characterType",
        "npc",
        "DM only",
        "dm",
        "May sit under: none",
    ] {
        assert!(
            character.text.contains(expected),
            "{expected}\n{}",
            character.text
        );
    }
    let site = w
        .tool(&w.a, "describe_kind", json!({"kind": "site", "format": "json"}))
        .await;
    let site: Value = serde_json::from_str(&site.text).unwrap();
    assert!(
        site["allowedParents"]
            .as_array()
            .unwrap()
            .contains(&json!("region"))
    );
    let dm_group = site["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["key"] == "dm")
        .unwrap();
    assert_eq!(dm_group["dmOnly"], true);
    assert!(
        w.tool(&w.a, "describe_kind", json!({"kind": "dragon"}))
            .await
            .is_error
    );
    assert!(w.tool(&w.a, "describe_kind", json!({})).await.is_error);
}

#[tokio::test]
async fn pages_and_maps_are_resources_with_the_same_visibility() {
    let w = McpWorld::new().await;
    let g = graph_world(&w).await;
    let (_, templates) = rpc(w.app(), Some(&w.a), "resources/templates/list", json!({})).await;
    let list = templates["result"]["resourceTemplates"].as_array().unwrap();
    let uris: Vec<&str> = list.iter().map(|t| t["uriTemplate"].as_str().unwrap()).collect();
    assert_eq!(uris, ["loreforge://page/{id}", "loreforge://map/{id}"]);
    assert!(list.iter().all(|t| t["mimeType"] == "text/markdown"));
    let (_, resources) = rpc(w.app(), Some(&w.a), "resources/list", json!({})).await;
    assert_eq!(resources["result"]["resources"], json!([]));
    // They need a token like everything else.
    let (status, _) = rpc(w.app(), None, "resources/templates/list", json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    for (token, name) in [(&w.dm, "DM"), (&w.a, "A"), (&w.b, "B")] {
        for (uri, tool, arguments) in [
            (
                format!("loreforge://page/{}", g.root),
                "get_page",
                json!({"pageId": g.root}),
            ),
            (
                format!("loreforge://map/{}", g.map),
                "get_map",
                json!({"mapId": g.map}),
            ),
        ] {
            let (status, read) = rpc(w.app(), Some(token), "resources/read", json!({"uri": uri})).await;
            assert_eq!(status, StatusCode::OK);
            let content = &read["result"]["contents"][0];
            assert_eq!(content["uri"], uri.as_str());
            assert_eq!(content["mimeType"], "text/markdown");
            let tool = w.tool(token, tool, arguments).await;
            assert_eq!(content["text"].as_str().unwrap(), tool.text, "{name} {uri}");
        }
    }
    // Hidden, missing and malformed all give the same error, byte for byte.
    for token in [&w.a, &w.b] {
        let (status, missing) = rpc(
            w.app(),
            Some(token),
            "resources/read",
            json!({"uri": format!("loreforge://page/{}", Uuid::now_v7())}),
        )
        .await;
        assert!(missing["error"].is_object(), "{missing}");
        for uri in [
            format!("loreforge://page/{}", g.hidden),
            format!("loreforge://page/{}", g.trashed),
            format!("loreforge://map/{}", g.dm_map),
            format!("loreforge://map/{}", Uuid::now_v7()),
            format!("loreforge://page/{}", g.dm_map),
            format!("loreforge://map/{}", g.root),
            "loreforge://page/not-a-uuid".to_owned(),
            "loreforge://other/1".to_owned(),
            "https://example.com/x".to_owned(),
        ] {
            let (same_status, other) = rpc(w.app(), Some(token), "resources/read", json!({"uri": uri})).await;
            assert_eq!(same_status, status);
            assert_eq!(other, missing, "{uri}");
        }
        assert!(!missing.to_string().contains(HIDDEN_TITLE));
    }
    let (_, dm) = rpc(
        w.app(),
        Some(&w.dm),
        "resources/read",
        json!({"uri": format!("loreforge://page/{}", g.hidden)}),
    )
    .await;
    assert!(
        dm["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains(HIDDEN_TITLE)
    );
}

/// A few hundred pages in a ring with chords, a map and mentions: depth 3 must stay quick.
#[tokio::test]
async fn exploring_a_few_hundred_pages_stays_fast() {
    let w = McpWorld::new().await;
    let world = &w.world;
    let universe = world.universe("Big", everyone()).await;
    let count = 300usize;
    let mut pages = Vec::new();
    for index in 0..count {
        pages.push(
            world
                .page(
                    universe,
                    &format!("Node {index:03}"),
                    if index % 5 == 0 { dm_only() } else { everyone() },
                    doc(vec![paragraph("filler")]),
                    None,
                )
                .await,
        );
    }
    for index in 0..count {
        for step in [1usize, 7, 31] {
            let to = (index + step) % count;
            world
                .relation(json!({"sourcePageId": pages[index], "targetPageId": pages[to],
                                 "kind": "allyOf", "audience": everyone()}))
                .await;
        }
    }
    world.app.drain().await;
    let mut report = String::new();
    for (name, token) in [("dm", &w.dm), ("player", &w.a)] {
        let start = std::time::Instant::now();
        let result = w
            .tool(
                token,
                "explore_links",
                json!({"pageId": pages[1], "depth": 3, "limit": 200}),
            )
            .await;
        let took = start.elapsed();
        assert!(!result.is_error, "{}", result.text);
        assert!(!node_ids(&result).is_empty());
        report.push_str(&format!(
            "explore_links depth 3 as {name}: {took:?} ({} nodes)\n",
            node_ids(&result).len()
        ));
        assert!(took < std::time::Duration::from_secs(5), "{report}");
        let start = std::time::Instant::now();
        let far = w
            .tool(
                token,
                "find_connection",
                json!({"fromPageId": pages[1], "toPageId": pages[150], "maxDepth": 4}),
            )
            .await;
        let took = start.elapsed();
        assert!(!far.is_error, "{}", far.text);
        report.push_str(&format!("find_connection depth 4 as {name}: {took:?}\n"));
        assert!(took < std::time::Duration::from_secs(5), "{report}");
    }
    println!("{report}");
}

#[tokio::test]
async fn a_demoted_owners_write_token_is_offered_the_player_tool_list() {
    let w = McpWorld::new().await;
    let token = mint_scoped(w.app(), &w.world.dm, "full", &["write"]).await;
    let (_, before) = rpc(w.app(), Some(&token), "tools/list", json!({})).await;
    // Demoted behind the token's back: the row keeps its scopes, the actor must not.
    sqlx::query("UPDATE users SET role = 'player' WHERE id = ?")
        .bind(w.world.dm.id)
        .execute(&w.world.app.db.writer)
        .await
        .unwrap();
    let (status, after) = rpc(w.app(), Some(&token), "tools/list", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(names(&after).iter().all(|name| !name.contains("write")));
    assert!(names(&after).len() <= names(&before).len());
}

// ---- the write tools (ADR-146) ---------------------------------------------------------------

const WRITE_TOOLS: [&str; 15] = [
    "create_page",
    "update_page",
    "set_sheet_fields",
    "set_tags",
    "trash_page",
    "create_relation",
    "update_relation",
    "delete_relation",
    "list_revisions",
    "restore_revision",
    "create_pin",
    "update_pin",
    "create_area",
    "update_area",
    "list_still_hidden",
];

/// The id of the page or relation a write tool returned.
fn id_of(result: &ToolResult) -> Uuid {
    assert!(!result.is_error, "{}", result.text);
    result.structured.as_ref().unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

fn page_version(result: &ToolResult) -> i64 {
    result.structured.as_ref().unwrap()["dm"]["version"]
        .as_i64()
        .unwrap()
}

/// What is under a page's `## Overview` heading in its Markdown: the body an edit sends back.
fn overview(markdown: &str) -> String {
    let (_, rest) = markdown
        .split_once("## Overview\n\n")
        .expect("an Overview section");
    rest.split("\n\n## ").next().unwrap().trim_end().to_owned()
}

async fn dm_page(w: &McpWorld, id: Uuid) -> Value {
    w.world
        .view(id, &w.world.dm.cookie)
        .await
        .expect("the DM sees the page")
}

async fn revision_list(w: &McpWorld, id: Uuid) -> Vec<Value> {
    let response = w
        .app()
        .get_as(&format!("/api/v1/pages/{id}/revisions"), &w.world.dm.cookie)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    body_json(response).await.as_array().unwrap().clone()
}

async fn read_markdown(w: &McpWorld, token: &str, id: Uuid) -> String {
    let read = w.tool(token, "get_page", json!({"pageId": id})).await;
    assert!(!read.is_error, "{}", read.text);
    read.text
}

fn is_unknown_tool(result: &ToolResult) -> bool {
    result.protocol_error.is_some()
}

#[tokio::test]
async fn write_tools_exist_only_for_dm_tokens_with_the_write_scope() {
    let w = McpWorld::new().await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let unknown = call_tool(w.app(), Some(&w.dm), "no_such_tool", json!({})).await;
    assert!(is_unknown_tool(&unknown));

    let (_, list) = rpc(w.app(), Some(&write), "tools/list", json!({})).await;
    let listed = names(&list);
    assert_eq!(listed.len(), 12 + 15, "{listed:?}");
    // The read tools first, then the write tools in registration order (list_revisions needs only
    // the read scope, so it sits where it is offered to DM read tokens too).
    assert_eq!(
        listed[..12],
        names(&rpc(w.app(), Some(&w.a), "tools/list", json!({})).await.1)[..]
    );
    let mut expected: Vec<&str> = WRITE_TOOLS.to_vec();
    expected.retain(|name| *name != "list_revisions");
    let write_names: Vec<&str> = listed[12..].iter().map(String::as_str).collect();
    let mut with_history = expected.clone();
    with_history.insert(8, "list_revisions");
    assert_eq!(write_names, with_history);
    let (_, publish_list) = rpc(w.app(), Some(&publish), "tools/list", json!({})).await;
    // The publish scope adds exactly set_audience, registered last.
    let mut with_publish = listed.clone();
    with_publish.push("set_audience".to_owned());
    assert_eq!(names(&publish_list), with_publish);

    // Annotations follow what each tool does; no write tool takes viewAs, an audience or an image.
    for tool in list["result"]["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        let hints = &tool["annotations"];
        let writes = (WRITE_TOOLS.contains(&name) && !matches!(name, "list_revisions" | "list_still_hidden"))
            || name == "set_audience";
        assert_eq!(hints["readOnlyHint"], !writes, "{name}");
        assert_eq!(hints["openWorldHint"], false, "{name}");
        let destructive = matches!(
            name,
            "trash_page" | "delete_relation" | "restore_revision" | "set_audience"
        );
        assert_eq!(hints["destructiveHint"], destructive, "{name}");
        if name == "set_audience" {
            let properties = tool["inputSchema"]["properties"].as_object().unwrap();
            assert!(!properties.contains_key("viewAs"));
            assert_eq!(hints["idempotentHint"], true);
        } else if WRITE_TOOLS.contains(&name) {
            let properties = tool["inputSchema"]["properties"].as_object().unwrap();
            for forbidden in ["viewAs", "audience", "image", "assetId"] {
                assert!(!properties.contains_key(forbidden), "{name} takes {forbidden}");
            }
            assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{name}");
        }
    }

    // A read-only DM token, a player, a revoked and a demoted token all get the answer for a tool
    // that does not exist; so does a typo.
    let revoked = w.dm_write().await;
    let demoted = w.dm_write().await;
    let ids: Vec<(Vec<u8>, String)> = sqlx::query_as("SELECT id, name FROM api_tokens WHERE user_id = ?")
        .bind(w.world.dm.id)
        .fetch_all(&w.app().db.reader)
        .await
        .unwrap();
    assert!(ids.len() >= 4);
    let universe = w.world.universe("Faerun", everyone()).await;
    let page = w
        .world
        .page(universe, "Tower", dm_only(), doc(vec![paragraph("x")]), None)
        .await;
    let revoked_id: Uuid = sqlx::query_scalar("SELECT id FROM api_tokens WHERE hex(token_hash) = ?")
        .bind(hash_hex(&revoked))
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    let response = w
        .app()
        .call(
            Method::DELETE,
            &format!("/api/v1/account/agent-tokens/{revoked_id}"),
            Some(&w.world.dm.cookie),
            None,
        )
        .await;
    assert!(response.status().is_success());
    sqlx::query("UPDATE users SET role = 'player' WHERE id = ?")
        .bind(w.world.dm.id)
        .execute(&w.app().db.writer)
        .await
        .unwrap();
    let args = json!({"pageId": page, "version": 1});
    for name in WRITE_TOOLS {
        for token in [&w.dm, &w.a, &demoted] {
            if matches!(name, "list_revisions") && token == &w.dm {
                continue;
            }
            let result = call_tool(w.app(), Some(token), name, args.clone()).await;
            assert!(is_unknown_tool(&result), "{name}: {result:?}");
            let mut absent = call_tool(w.app(), Some(token), "no_such_tool", args.clone()).await;
            absent.text = result.text.clone();
            assert_eq!(result, absent, "{name}");
        }
    }
    for token in [&w.dm, &w.a, &demoted, &write] {
        let result = call_tool(w.app(), Some(token), "set_audience", args.clone()).await;
        assert!(is_unknown_tool(&result), "set_audience: {result:?}");
    }
    let gone = call_tool(w.app(), Some(&revoked), "create_page", args).await;
    assert_eq!(gone.status, StatusCode::UNAUTHORIZED);
    // Nothing was written by any of those calls.
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM pages")
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

fn hash_hex(token: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(token.strip_prefix("lf_").unwrap().as_bytes());
    hash.iter().map(|b| format!("{b:02X}")).collect()
}

#[tokio::test]
async fn create_page_starts_dm_only_and_takes_no_audience() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let token = w.dm_write().await;
    let made = w
        .tool(
            &token,
            "create_page",
            json!({
                "universeId": universe, "kind": "site", "title": "Stone Hollow", "summary": "A village.",
                "body": "zqprose here.\n\n:::secret{audience=\"dm\" label=\"Plot\"}\nzqsecretsite\n:::\n",
                "tags": ["village"]
            }),
        )
        .await;
    let id = id_of(&made);
    let structured = made.structured.as_ref().unwrap();
    assert_eq!(structured["dm"]["audience"]["kind"], "dm");
    assert_eq!(structured["liveForPlayers"], false);
    assert!(structured["createdRevision"].is_string());
    assert!(made.text.contains("Stone Hollow") && made.text.contains("zqsecretsite"));
    assert!(made.text.contains(":::secret{audience=\"dm\""));

    let view = dm_page(&w, id).await;
    assert_eq!(view["kind"], "site");
    assert_eq!(view["dm"]["secretBlocks"][0]["effectiveAudience"]["kind"], "dm");
    assert!(w.world.view(id, &w.world.a.cookie).await.is_none());
    // The new tag is hidden from players.
    let tags = body_json(w.app().get_as("/api/v1/tags", &w.world.dm.cookie).await).await;
    let tag = tags
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "village")
        .unwrap();
    assert_eq!(tag["playerVisible"], false);
    // The revision says which token wrote it.
    let revisions = revision_list(&w, id).await;
    assert_eq!(revisions.len(), 1);
    assert_eq!(revisions[0]["viaTokenName"], "test");

    // No audience, image or viewAs argument exists; the schema refuses them as bad arguments.
    for (key, value) in [
        ("audience", json!({"kind": "allPlayers"})),
        ("image", json!({"assetId": Uuid::nil()})),
        ("viewAs", json!(w.world.a.id)),
    ] {
        let mut args = json!({"universeId": universe, "kind": "generic", "title": "Nope"});
        args[key] = value;
        let result = w.tool(&token, "create_page", args).await;
        assert!(result.is_error && result.protocol_error.is_none(), "{key}");
        assert!(result.text.contains("unknown field"), "{}", result.text);
    }
    // A bad kind, a bad parent, body and bodyJson together, a bad link.
    let bad = |extra: Value| {
        let mut args = json!({"universeId": universe, "kind": "generic", "title": "Bad"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        args
    };
    for args in [
        json!({"kind": "dungeon"}),
        json!({"parentId": Uuid::now_v7()}),
        json!({"body": "x", "bodyJson": {"type": "doc", "content": []}}),
        json!({"body": "[x](javascript:alert(1))"}),
        json!({"body": "# Title one"}),
        json!({"body": "```\ncode\n```"}),
        json!({"body": "<b>html</b>"}),
        json!({"sheetFields": [{"group": "quickFacts", "field": "x", "value": "y"}]}),
    ] {
        let result = w.tool(&token, "create_page", bad(args.clone())).await;
        assert!(
            result.is_error && result.protocol_error.is_none(),
            "{args}: {}",
            result.text
        );
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM pages")
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(count, 1, "failed creates leave nothing behind");

    // bodyJson is the exact structure.
    let exact = w
        .tool(
            &token,
            "create_page",
            json!({"universeId": universe, "kind": "generic", "title": "Exact", "format": "json",
                   "bodyJson": doc(vec![paragraph("zqexact")])}),
        )
        .await;
    let exact_id = id_of(&exact);
    assert_eq!(
        dm_page(&w, exact_id).await["body"]["content"][0]["content"][0]["text"],
        "zqexact"
    );
}

#[tokio::test]
async fn secret_fences_that_publish_need_the_publish_scope() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let body = "Text.\n\n:::secret{audience=\"all players\"}\nzqshown\n:::\n";
    let args = json!({"universeId": universe, "kind": "generic", "title": "Fence", "body": body});
    let refused = w.tool(&write, "create_page", args.clone()).await;
    assert!(refused.is_error && refused.protocol_error.is_none());
    assert!(refused.text.contains("publish scope"), "{}", refused.text);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM pages")
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(count, 0);

    let made = w.tool(&publish, "create_page", args).await;
    let id = id_of(&made);
    // The block says all players, but the page is DM-only, so nobody else sees anything.
    let view = dm_page(&w, id).await;
    assert_eq!(view["dm"]["audience"]["kind"], "dm");
    assert_eq!(view["dm"]["secretBlocks"][0]["effectiveAudience"]["kind"], "dm");
    assert!(w.world.view(id, &w.world.a.cookie).await.is_none());

    // Names resolve to active players; unknown and ambiguous names are refused with their codes.
    let named = w
        .tool(
            &publish,
            "create_page",
            json!({"universeId": universe, "kind": "generic", "title": "Named",
                   "body": ":::secret{audience=\"players: Player A\"}\nzqforA\n:::\n"}),
        )
        .await;
    assert!(!named.is_error, "{}", named.text);
    let refused = w
        .tool(
            &write,
            "create_page",
            json!({"universeId": universe, "kind": "generic", "title": "Named2",
                   "body": ":::secret{audience=\"players: Player A\"}\nx\n:::\n"}),
        )
        .await;
    assert!(refused.text.contains("publish scope"));
    let unknown = w
        .tool(
            &publish,
            "create_page",
            json!({"universeId": universe, "kind": "generic", "title": "Who",
                   "body": ":::secret{audience=\"players: Nobody Here\"}\nx\n:::\n"}),
        )
        .await;
    assert!(
        unknown.is_error && unknown.text.contains("unknown_audience_name"),
        "{}",
        unknown.text
    );
    // The DM's own name is never an audience member.
    let dm_name = w
        .tool(
            &publish,
            "create_page",
            json!({"universeId": universe, "kind": "generic", "title": "Who",
                   "body": ":::secret{audience=\"players: gamemaster\"}\nx\n:::\n"}),
        )
        .await;
    assert!(dm_name.is_error && dm_name.text.contains("unknown_audience_name"));
    // A fence without an audience is not guessed.
    let missing = w
        .tool(
            &write,
            "create_page",
            json!({"universeId": universe, "kind": "generic", "title": "Who", "body": ":::secret\nx\n:::\n"}),
        )
        .await;
    assert!(missing.is_error && missing.protocol_error.is_none());
    // A dm fence needs no scope at all.
    let ok = w
        .tool(
            &write,
            "create_page",
            json!({"universeId": universe, "kind": "generic", "title": "Safe",
                   "body": ":::secret{audience=\"dm\"}\nx\n:::\n"}),
        )
        .await;
    assert!(!ok.is_error);
}

#[tokio::test]
async fn update_page_keeps_what_markdown_cannot_say_and_never_widens_without_publish() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let page = w
        .world
        .page(
            universe,
            "Keep",
            everyone(),
            doc(vec![
                paragraph("zqopen"),
                secret(everyone(), "zqpublicsecret"),
                secret(dm_only(), "zqdmsecret"),
            ]),
            None,
        )
        .await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let before = dm_page(&w, page).await;
    let markdown = read_markdown(&w, &write, page).await;
    assert!(markdown.contains("id=\""), "a write token reads secret ids");
    // Read-only tokens and players never get them.
    assert!(!read_markdown(&w, &w.dm, page).await.contains("id=\""));
    assert!(!read_markdown(&w, &w.a, page).await.contains("id=\""));
    let body = overview(&markdown);
    let version = before["dm"]["version"].as_i64().unwrap();
    let revisions_before = revision_list(&w, page).await.len();

    // The same text back changes nothing: same body, no new revision.
    let same = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": page, "version": version, "body": body}),
        )
        .await;
    assert!(!same.is_error, "{}", same.text);
    assert_eq!(same.structured.as_ref().unwrap()["liveForPlayers"], true);
    assert_eq!(dm_page(&w, page).await["body"], before["body"]);
    assert_eq!(revision_list(&w, page).await.len(), revisions_before);
    assert!(same.structured.as_ref().unwrap().get("createdRevision").is_none());

    // Editing the DM note keeps the published block published.
    let version = page_version(&same);
    let edited = body.replace("zqdmsecret", "zqdmsecret changed");
    let result = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": page, "version": version, "body": edited}),
        )
        .await;
    assert!(!result.is_error, "{}", result.text);
    let view = dm_page(&w, page).await;
    let audiences: Vec<&Value> = view["dm"]["secretBlocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| &b["effectiveAudience"]["kind"])
        .collect();
    assert_eq!(audiences, ["allPlayers", "dm"]);
    assert_eq!(result.structured.as_ref().unwrap()["liveForPlayers"], true);
    let player = w.world.view(page, &w.world.a.cookie).await.unwrap();
    assert!(player.to_string().contains("zqpublicsecret") && !player.to_string().contains("zqdmsecret"));

    // A stale version says what the current one is.
    let stale = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": page, "version": version, "body": edited}),
        )
        .await;
    assert!(stale.is_error && stale.protocol_error.is_none());
    assert!(
        stale
            .text
            .contains(&format!("current version {}", page_version(&result))),
        "{}",
        stale.text
    );

    // Showing the DM note to players needs publish; a new all-players block does too.
    let version = page_version(&result);
    let markdown = read_markdown(&w, &write, page).await;
    let body = overview(&markdown);
    let widened = body.clone();
    let dm_fence = body
        .lines()
        .find(|line| line.starts_with(":::secret{audience=\"dm\""))
        .unwrap()
        .to_owned();
    let widened_fence = dm_fence.replace("audience=\"dm\"", "audience=\"all players\"");
    let widened = widened.replace(&dm_fence, &widened_fence);
    let refused = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": page, "version": version, "body": widened}),
        )
        .await;
    assert!(
        refused.is_error && refused.text.contains("publish scope"),
        "{}",
        refused.text
    );
    let appended = format!("{body}\n\n:::secret{{audience=\"all players\"}}\nzqnewshown\n:::");
    let refused = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": page, "version": version, "body": appended}),
        )
        .await;
    assert!(refused.is_error && refused.text.contains("publish scope"));
    assert!(
        !w.world
            .view(page, &w.world.a.cookie)
            .await
            .unwrap()
            .to_string()
            .contains("zqnewshown")
    );
    // Taking text away from players changes what they read: only publish may do it.
    let public_fence = body
        .lines()
        .find(|line| line.starts_with(":::secret{audience=\"all players\"") || line.contains("all players"))
        .unwrap()
        .to_owned();
    let narrowed = body.replace(
        &public_fence,
        &public_fence.replace("audience=\"all players\"", "audience=\"dm\""),
    );
    let refused = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": page, "version": version, "body": narrowed}),
        )
        .await;
    assert!(
        refused.is_error && refused.text.contains("publish scope"),
        "{}",
        refused.text
    );
    let result = w
        .tool(
            &publish,
            "update_page",
            json!({"pageId": page, "version": version, "body": narrowed}),
        )
        .await;
    assert!(!result.is_error, "{}", result.text);
    assert!(
        !w.world
            .view(page, &w.world.a.cookie)
            .await
            .unwrap()
            .to_string()
            .contains("zqpublicsecret")
    );
    // With publish the widening goes through.
    let version = page_version(&result);
    let result = w
        .tool(
            &publish,
            "update_page",
            json!({"pageId": page, "version": version, "body": appended}),
        )
        .await;
    assert!(!result.is_error, "{}", result.text);

    // Patch semantics: title and summary alone leave the body; null clears the summary.
    let version = page_version(&result);
    let result = w
        .tool(
            &publish,
            "update_page",
            json!({"pageId": page, "version": version, "title": "Renamed", "summary": "Short"}),
        )
        .await;
    let version = page_version(&result);
    assert_eq!(dm_page(&w, page).await["summary"], "Short");
    let result = w
        .tool(
            &publish,
            "update_page",
            json!({"pageId": page, "version": version, "summary": null, "parentId": null}),
        )
        .await;
    assert!(!result.is_error, "{}", result.text);
    assert!(dm_page(&w, page).await.get("summary").is_none());
    // Neither audience nor tags nor a sheet are accepted here.
    for key in ["audience", "tags", "sheet", "viewAs"] {
        let result = w
            .tool(
                &write,
                "update_page",
                json!({"pageId": page, "version": 1, key: json!(null)}),
            )
            .await;
        assert!(
            result.is_error && result.text.contains("unknown field"),
            "{key}: {}",
            result.text
        );
    }
    // A hidden-or-missing page is NotFound.
    let missing = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": Uuid::now_v7(), "version": 1, "title": "x"}),
        )
        .await;
    assert!(missing.is_error && missing.text.starts_with("Not found"));
}

#[tokio::test]
async fn set_sheet_fields_changes_values_and_never_audiences() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let made = w
        .tool(
            &write,
            "create_page",
            json!({"universeId": universe, "kind": "site", "title": "Sheeted",
                   "sheetFields": [{"group": "quickFacts", "field": "population", "value": "zqpop 120"}]}),
        )
        .await;
    let page = id_of(&made);
    assert_eq!(
        dm_page(&w, page).await["sheet"]["quickFacts"]["population"]["value"],
        "zqpop 120"
    );
    let version = page_version(&made);

    let set = w
        .tool(
            &write,
            "set_sheet_fields",
            json!({"pageId": page, "version": version, "fields": [
                {"group": "quickFacts", "field": "population", "value": "zqpop 500"},
                {"group": "quickFacts", "field": "currentStatus", "value": {"key": "thriving"}},
                {"group": "common", "field": "history", "value": "zqhistory\n\n:::secret{audience=\"dm\"}\nzqhistsecret\n:::"},
                {"group": "dm", "field": "dmNotes", "value": "zqdmnotes"}
            ]}),
        )
        .await;
    assert!(!set.is_error, "{}", set.text);
    let view = dm_page(&w, page).await;
    assert_eq!(view["sheet"]["quickFacts"]["population"]["value"], "zqpop 500");
    assert!(
        view["sheet"]["common"]["history"]["value"]
            .to_string()
            .contains("zqhistsecret")
    );
    assert_eq!(page_version(&set), version + 1);

    // Clearing: omit or null.
    let version = page_version(&set);
    let cleared = w
        .tool(
            &write,
            "set_sheet_fields",
            json!({"pageId": page, "version": version, "fields": [{"group": "quickFacts", "field": "population", "value": null}]}),
        )
        .await;
    assert!(!cleared.is_error, "{}", cleared.text);
    assert!(
        dm_page(&w, page).await["sheet"]["quickFacts"]
            .get("population")
            .is_none_or(|p| p.get("value").is_none())
    );

    // Bad keys and wrong types fail with the field path, and change nothing.
    let version = page_version(&cleared);
    for (group, field, value) in [
        ("quickFacts", "nonsense", json!("x")),
        ("nonsense", "population", json!("x")),
        ("quickFacts", "population", json!(5)),
        ("quickFacts", "dangerLevel", json!("bad-option")),
    ] {
        let result = w
            .tool(
                &write,
                "set_sheet_fields",
                json!({"pageId": page, "version": version, "fields": [{"group": group, "field": field, "value": value}]}),
            )
            .await;
        assert!(
            result.is_error && result.protocol_error.is_none(),
            "{group}.{field}: {}",
            result.text
        );
    }
    assert_eq!(w.world.version(page).await, version);

    // A published fence in a rich-text field needs publish; the audience of the slot is untouched.
    let refused = w
        .tool(
            &write,
            "set_sheet_fields",
            json!({"pageId": page, "version": version, "fields": [
                {"group": "common", "field": "history", "value": ":::secret{audience=\"all players\"}\nzqleak\n:::"}]}),
        )
        .await;
    assert!(
        refused.is_error && refused.text.contains("publish scope"),
        "{}",
        refused.text
    );
    assert_eq!(w.world.version(page).await, version);
    let allowed = w
        .tool(
            &publish,
            "set_sheet_fields",
            json!({"pageId": page, "version": version, "fields": [
                {"group": "common", "field": "history", "value": ":::secret{audience=\"all players\"}\nzqleak\n:::"}]}),
        )
        .await;
    assert!(!allowed.is_error, "{}", allowed.text);
    // Still a DM-only page: no player sees any of it.
    assert!(w.world.view(page, &w.world.a.cookie).await.is_none());
    // Generic pages have no sheet; stale versions are conflicts.
    let generic = w
        .world
        .page(universe, "Plain", dm_only(), doc(vec![paragraph("x")]), None)
        .await;
    let result = w
        .tool(
            &write,
            "set_sheet_fields",
            json!({"pageId": generic, "version": 1, "fields": [{"group": "a", "field": "b", "value": "c"}]}),
        )
        .await;
    assert!(result.is_error && result.text.contains("no sheet"));
    let result = w
        .tool(&write, "set_sheet_fields", json!({"pageId": page, "version": 1, "fields": [{"group": "quickFacts", "field": "population", "value": "x"}]}))
        .await;
    assert!(result.is_error && result.text.contains("current version"));
    let too_many: Vec<Value> = (0..101)
        .map(|_| json!({"group": "quickFacts", "field": "population", "value": "x"}))
        .collect();
    let result = w
        .tool(
            &write,
            "set_sheet_fields",
            json!({"pageId": page, "version": 1, "fields": too_many}),
        )
        .await;
    assert!(result.is_error);
}

/// A slot that already had a value, with an audience the DM widened, is pinned to the DM when an
/// agent overwrites it on a page players can't read yet: revealing the page later shows nothing
/// the agent wrote (S4).
#[tokio::test]
async fn an_overwritten_sheet_slot_is_pinned_to_the_dm_so_a_later_reveal_hides_it() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let page = w
        .world
        .typed_page(
            universe,
            "site",
            "Draft",
            dm_only(),
            json!({"quickFacts": {"population": {"value": "zqold 1", "audience": {"kind": "allPlayers"}}}}),
            None,
        )
        .await;
    let set = w
        .tool(
            &write,
            "set_sheet_fields",
            json!({"pageId": page, "version": w.world.version(page).await, "fields": [
                {"group": "quickFacts", "field": "population", "value": "zqinjected 9"}]}),
        )
        .await;
    assert!(!set.is_error, "{}", set.text);
    let revealed = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "page", "pageId": page, "version": w.world.version(page).await,
                   "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!revealed.is_error, "{}", revealed.text);
    let seen = player_text(&w, page).await;
    assert!(!seen.contains("zqinjected"), "{seen}");
    assert!(dm_page(&w, page).await.to_string().contains("zqinjected"));
}

#[tokio::test]
async fn set_tags_hides_new_tags_and_guards_visible_ones() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let open = w
        .world
        .page(universe, "Open", everyone(), doc(vec![paragraph("x")]), None)
        .await;
    let hidden = w
        .world
        .page(universe, "Hidden", dm_only(), doc(vec![paragraph("x")]), None)
        .await;
    // A tag players can see.
    let response = w
        .app()
        .post(
            "/api/v1/pages",
            Some(&w.world.dm.cookie),
            json!({"universeId": universe, "title": "Seed", "tags": ["lore"]}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let tags = body_json(w.app().get_as("/api/v1/tags", &w.world.dm.cookie).await).await;
    let lore = tags
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "lore")
        .unwrap()["id"]
        .clone();
    let response = w
        .app()
        .call(
            Method::PATCH,
            &format!("/api/v1/tags/{}", lore.as_str().unwrap()),
            Some(&w.world.dm.cookie),
            Some(json!({"playerVisible": true})),
        )
        .await;
    assert!(response.status().is_success());

    // New tags are created hidden, on a published page too.
    let version = w.world.version(open).await;
    let added = w
        .tool(
            &write,
            "set_tags",
            json!({"pageId": open, "version": version, "add": ["zqfresh", "Fresh2"]}),
        )
        .await;
    assert!(!added.is_error, "{}", added.text);
    let tags = body_json(w.app().get_as("/api/v1/tags", &w.world.dm.cookie).await).await;
    for name in ["zqfresh", "Fresh2"] {
        let tag = tags
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap();
        assert_eq!(tag["playerVisible"], false);
    }
    let seen = w.world.view(open, &w.world.a.cookie).await.unwrap();
    assert!(!seen.to_string().contains("zqfresh"));

    // A visible tag on a visible page needs publish; on a hidden page it does not.
    let version = page_version(&added);
    let refused = w
        .tool(
            &write,
            "set_tags",
            json!({"pageId": open, "version": version, "add": ["LORE"]}),
        )
        .await;
    assert!(
        refused.is_error && refused.text.contains("publish scope"),
        "{}",
        refused.text
    );
    let set = w
        .tool(
            &write,
            "set_tags",
            json!({"pageId": open, "version": version, "set": ["lore"]}),
        )
        .await;
    assert!(set.is_error && set.text.contains("publish scope"));
    let on_hidden = w
        .tool(
            &write,
            "set_tags",
            json!({"pageId": hidden, "version": w.world.version(hidden).await, "add": ["lore"]}),
        )
        .await;
    assert!(!on_hidden.is_error, "{}", on_hidden.text);
    let allowed = w
        .tool(
            &publish,
            "set_tags",
            json!({"pageId": open, "version": version, "add": ["lore"], "remove": ["zqfresh"]}),
        )
        .await;
    assert!(!allowed.is_error, "{}", allowed.text);
    let names: Vec<String> = dm_page(&w, open).await["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["Fresh2", "lore"]);

    // Removing a tag players see from a page they see needs publish too.
    let version = page_version(&allowed);
    for args in [
        json!({"pageId": open, "version": version, "remove": ["lore"]}),
        json!({"pageId": open, "version": version, "set": ["Fresh2"]}),
    ] {
        let result = w.tool(&write, "set_tags", args).await;
        assert!(
            result.is_error && result.text.contains("publish scope"),
            "{}",
            result.text
        );
    }

    // Both set and add, bad names and stale versions.
    let version = page_version(&allowed);
    for args in [
        json!({"pageId": open, "version": version, "set": ["a"], "add": ["b"]}),
        json!({"pageId": open, "version": version, "add": [""]}),
        json!({"pageId": open, "version": version, "add": ["x".repeat(41)]}),
        json!({"pageId": open, "version": 1, "add": ["fine"]}),
    ] {
        let result = w.tool(&write, "set_tags", args).await;
        assert!(
            result.is_error && result.protocol_error.is_none(),
            "{}",
            result.text
        );
    }
    let many: Vec<String> = (0..51).map(|n| format!("t{n}")).collect();
    let result = w
        .tool(
            &write,
            "set_tags",
            json!({"pageId": hidden, "version": w.world.version(hidden).await, "set": many}),
        )
        .await;
    assert!(result.is_error);
}

#[tokio::test]
async fn trash_page_hides_the_page_and_only_a_dm_restores_it() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let page = w
        .world
        .page(universe, "Zqtrashme", everyone(), doc(vec![paragraph("x")]), None)
        .await;
    let before = w.tool(&w.a, "search", json!({"query": "Zqtrashme"})).await;
    assert!(before.text.contains("Zqtrashme"));
    // Players can read it, so a write-only token may not take it away (ADR-146 amendment).
    let refused = w.tool(&write, "trash_page", json!({"pageId": page})).await;
    assert!(
        refused.is_error && refused.text.contains("publish"),
        "{}",
        refused.text
    );
    assert!(w.world.view(page, &w.world.dm.cookie).await.is_some());
    let publish = w.dm_publish().await;
    let trashed = w.tool(&publish, "trash_page", json!({"pageId": page})).await;
    assert!(!trashed.is_error, "{}", trashed.text);
    assert!(trashed.text.contains("trash"));
    assert!(w.world.view(page, &w.world.dm.cookie).await.is_none());
    let after = w.tool(&w.a, "search", json!({"query": "Zqtrashme"})).await;
    assert!(!after.text.contains("Zqtrashme"));
    let again = w.tool(&write, "trash_page", json!({"pageId": page})).await;
    let missing = w
        .tool(&write, "trash_page", json!({"pageId": Uuid::now_v7()}))
        .await;
    assert!(again.is_error && again.text.starts_with("Not found"));
    assert_eq!(again, missing);
    // The trash lists it, and the DM restores it over REST: no tool restores or purges.
    let trash = body_json(w.app().get_as("/api/v1/trash", &w.world.dm.cookie).await).await;
    assert_eq!(trash.as_array().unwrap().len(), 1);
    let (_, list) = rpc(w.app(), Some(&write), "tools/list", json!({})).await;
    assert!(
        !names(&list)
            .iter()
            .any(|name| name.contains("purge") || name.contains("restore_page"))
    );
}

#[tokio::test]
async fn relations_start_dm_only_and_conflicts_name_the_current_version() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let mira = w
        .world
        .typed_page(universe, "character", "Mira", everyone(), json!({}), None)
        .await;
    let tobin = w
        .world
        .typed_page(universe, "character", "Tobin", everyone(), json!({}), None)
        .await;
    let made = w
        .tool(
            &write,
            "create_relation",
            json!({"sourcePageId": mira, "targetPageId": tobin, "kind": "friendOf",
                   "descriptor": "zqoldfriend", "attitudeForward": 2,
                   "notes": {"reason": "zqnote", "sharedSecrets": "zqrelsecret"}}),
        )
        .await;
    let relation = id_of(&made);
    let structured = made.structured.as_ref().unwrap();
    assert_eq!(structured["dm"]["audience"]["kind"], "dm");
    assert_eq!(structured["dm"]["version"], 1);
    for cookie in [&w.world.a.cookie, &w.world.b.cookie] {
        let view = w.world.view(mira, cookie).await.unwrap();
        assert!(!view.to_string().contains("zqoldfriend") && !view.to_string().contains("zqnote"));
    }
    assert!(dm_page(&w, mira).await.to_string().contains("zqoldfriend"));

    // Update with the version; a stale one is a conflict with the current version.
    let updated = w
        .tool(
            &write,
            "update_relation",
            json!({"relationId": relation, "version": 1, "descriptor": "zqolder", "notes": {"reason": null}}),
        )
        .await;
    assert!(!updated.is_error, "{}", updated.text);
    assert_eq!(updated.structured.as_ref().unwrap()["dm"]["version"], 2);
    assert_eq!(
        updated.structured.as_ref().unwrap()["dm"]["audience"]["kind"],
        "dm"
    );
    let stale = w
        .tool(
            &write,
            "update_relation",
            json!({"relationId": relation, "version": 1, "descriptor": "x"}),
        )
        .await;
    assert!(
        stale.is_error && stale.text.contains("current version 2"),
        "{}",
        stale.text
    );
    let stale = w
        .tool(
            &write,
            "delete_relation",
            json!({"relationId": relation, "version": 1}),
        )
        .await;
    assert!(stale.is_error && stale.text.contains("current version 2"));
    // The tools take no audience.
    let result = w
        .tool(
            &write,
            "update_relation",
            json!({"relationId": relation, "version": 2, "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(result.is_error && result.text.contains("unknown field"));
    // A second identical relation, and bad attitudes, are refused like over REST.
    let duplicate = w
        .tool(
            &write,
            "create_relation",
            json!({"sourcePageId": mira, "targetPageId": tobin, "kind": "friendOf"}),
        )
        .await;
    assert!(duplicate.is_error && duplicate.protocol_error.is_none());
    let bad = w
        .tool(
            &write,
            "create_relation",
            json!({"sourcePageId": mira, "targetPageId": tobin, "kind": "rivalOf", "attitudeForward": 9}),
        )
        .await;
    assert!(bad.is_error);

    let deleted = w
        .tool(&write, "delete_relation", json!({"relationId": relation}))
        .await;
    assert!(!deleted.is_error, "{}", deleted.text);
    assert!(!dm_page(&w, mira).await.to_string().contains("zqolder"));
    let gone = w
        .tool(&write, "delete_relation", json!({"relationId": relation}))
        .await;
    assert!(gone.is_error && gone.text.starts_with("Not found"));
}

#[tokio::test]
async fn changing_a_published_relations_kind_cannot_open_a_sheet_gate_without_publish() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    // A deity whose Divine section is DM-only gates the `worships` relations that end at it.
    let deity = json!({"characterType": {"value": {"key": "deity"}}});
    let pale = w
        .world
        .typed_page(
            universe,
            "character",
            "Pale",
            everyone(),
            json!({"quickFacts": deity, "divine": {"audience": dm_only()}}),
            None,
        )
        .await;
    let aldric = w
        .world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let relation = w
        .world
        .relation(
            json!({"sourcePageId": aldric, "targetPageId": pale, "kind": "worships", "audience": everyone()}),
        )
        .await;
    let shown = |view: &Value| {
        view.get("relations")
            .and_then(Value::as_array)
            .is_some_and(|r| !r.is_empty())
    };
    assert!(!shown(&w.world.view(aldric, &w.world.b.cookie).await.unwrap()));
    let write = w.dm_write().await;
    let refused = w
        .tool(
            &write,
            "update_relation",
            json!({"relationId": relation, "version": 1, "kind": "friendOf"}),
        )
        .await;
    assert!(refused.is_error, "{}", refused.text);
    assert!(refused.text.contains("publish"), "{}", refused.text);
    assert!(!shown(&w.world.view(aldric, &w.world.b.cookie).await.unwrap()));
    // Other edits of the same relation still work without publish.
    let fine = w
        .tool(
            &write,
            "update_relation",
            json!({"relationId": relation, "version": 1, "descriptor": "zqdevout"}),
        )
        .await;
    assert!(!fine.is_error, "{}", fine.text);
}

#[tokio::test]
async fn list_and_restore_revisions_undo_an_agents_work() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let page = w
        .world
        .page(
            universe,
            "Chronicle",
            dm_only(),
            doc(vec![paragraph("zqoriginal")]),
            None,
        )
        .await;
    let version = w.world.version(page).await;
    let edited = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": page, "version": version, "body": "zqagenttext"}),
        )
        .await;
    assert!(!edited.is_error, "{}", edited.text);

    // A read-only DM token lists them, with the token's name; players cannot.
    let listed = w.tool(&w.dm, "list_revisions", json!({"pageId": page})).await;
    assert!(!listed.is_error, "{}", listed.text);
    let revisions = listed.structured.as_ref().unwrap()["revisions"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0]["viaTokenName"], "test");
    assert!(revisions[1].get("viaTokenName").is_none());
    let limited = w
        .tool(&w.dm, "list_revisions", json!({"pageId": page, "limit": 1}))
        .await;
    assert_eq!(
        limited.structured.as_ref().unwrap()["revisions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let bad = w
        .tool(&w.dm, "list_revisions", json!({"pageId": page, "limit": 51}))
        .await;
    assert!(bad.is_error);
    assert!(is_unknown_tool(
        &w.tool(&w.a, "list_revisions", json!({"pageId": page})).await
    ));
    let missing = w
        .tool(&w.dm, "list_revisions", json!({"pageId": Uuid::now_v7()}))
        .await;
    assert!(missing.is_error && missing.text.starts_with("Not found"));

    // Restore the first revision: the new revision is the agent's, and the text is back.
    let first = revisions[1]["id"].as_str().unwrap();
    let restored = w
        .tool(
            &write,
            "restore_revision",
            json!({"pageId": page, "revisionId": first, "version": page_version(&edited)}),
        )
        .await;
    assert!(!restored.is_error, "{}", restored.text);
    assert!(restored.text.contains("zqoriginal") && !restored.text.contains("zqagenttext"));
    let stale = w
        .tool(
            &write,
            "restore_revision",
            json!({"pageId": page, "revisionId": first, "version": 1}),
        )
        .await;
    assert!(stale.is_error && stale.text.contains("current version"));
    let unknown = w
        .tool(
            &write,
            "restore_revision",
            json!({"pageId": page, "revisionId": Uuid::now_v7(), "version": page_version(&restored)}),
        )
        .await;
    assert!(unknown.is_error && unknown.text.starts_with("Not found"));
}

#[tokio::test]
async fn restoring_a_revision_that_shows_hidden_content_needs_the_publish_scope() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    // The DM writes a published secret, then hides it again: the older revision would widen.
    let page = w
        .world
        .page(
            universe,
            "Vault",
            everyone(),
            doc(vec![paragraph("zqopen"), secret(everyone(), "zqwasshown")]),
            None,
        )
        .await;
    let first = revision_list(&w, page).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // An agent (its own revision) hides the block again; restoring the first one would widen.
    let markdown = read_markdown(&w, &publish, page).await;
    let body = overview(&markdown).replace("audience=\"all players\"", "audience=\"dm\"");
    let hid = w
        .tool(
            &publish,
            "update_page",
            json!({"pageId": page, "version": w.world.version(page).await, "body": body}),
        )
        .await;
    assert!(!hid.is_error, "{}", hid.text);
    let version = w.world.version(page).await;
    assert!(
        !w.world
            .view(page, &w.world.a.cookie)
            .await
            .unwrap()
            .to_string()
            .contains("zqwasshown")
    );

    let refused = w
        .tool(
            &write,
            "restore_revision",
            json!({"pageId": page, "revisionId": first, "version": version, "confirmWidening": true}),
        )
        .await;
    assert!(
        refused.is_error && refused.text.contains("publish scope"),
        "{}",
        refused.text
    );
    assert_eq!(w.world.version(page).await, version);
    let unconfirmed = w
        .tool(
            &publish,
            "restore_revision",
            json!({"pageId": page, "revisionId": first, "version": version}),
        )
        .await;
    assert!(
        unconfirmed.is_error && unconfirmed.text.contains("Confirm"),
        "{}",
        unconfirmed.text
    );
    let confirmed = w
        .tool(
            &publish,
            "restore_revision",
            json!({"pageId": page, "revisionId": first, "version": version, "confirmWidening": true}),
        )
        .await;
    assert!(!confirmed.is_error, "{}", confirmed.text);
}

#[tokio::test]
async fn done_criterion_agent_drafts_a_site_with_a_secret() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let agent = w.dm_publish().await;
    let secret_text = "zqsecretcellar";
    let prose = "zqpublicprose of the hollow";
    let made = w
        .tool(
            &agent,
            "create_page",
            json!({"universeId": universe, "kind": "site", "title": "Zqhollow Keep",
                   "body": format!("{prose}\n\n:::secret{{audience=\"dm\"}}\n{secret_text}\n:::\n")}),
        )
        .await;
    let page = id_of(&made);

    // It exists for the DM, DM-only, and so is the secret block.
    let view = dm_page(&w, page).await;
    assert_eq!(view["dm"]["audience"]["kind"], "dm");
    assert_eq!(view["dm"]["secretBlocks"][0]["effectiveAudience"]["kind"], "dm");
    // A player's agent sees nothing of it, whatever it asks.
    let leaks = |text: &str| text.contains("Zqhollow") || text.contains(prose) || text.contains(secret_text);
    let player_calls = |w: &McpWorld| {
        let token = w.a.clone();
        let calls: Vec<(&'static str, Value)> = vec![
            ("get_page", json!({"pageId": page})),
            ("search", json!({"query": "Zqhollow", "mode": "full"})),
            ("search", json!({"query": "zqpublicprose", "mode": "full"})),
            ("get_page_tree", json!({"universeId": universe})),
            ("whats_new", json!({})),
            ("list_pages", json!({"universeId": universe})),
            ("explore_links", json!({"pageId": page})),
        ];
        (token, calls)
    };
    let (token, calls) = player_calls(&w);
    let mut hidden_answers = Vec::new();
    for (name, args) in &calls {
        let result = w.tool(&token, name, args.clone()).await;
        assert!(!leaks(&result.text), "{name}: {}", result.text);
        if *name == "get_page" || *name == "explore_links" {
            hidden_answers.push(result.text.clone());
        }
    }
    assert!(hidden_answers.iter().all(|text| text.starts_with("Not found")));

    // The DM publishes the page through the REST audience route (and tidies the summary):
    // players now read the prose but not the secret.
    let response = w
        .world
        .update_page(page, json!({"audience": everyone(), "summary": "A hollow."}))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let read = w.tool(&token, "get_page", json!({"pageId": page})).await;
    assert!(
        read.text.contains(prose) && !read.text.contains(secret_text),
        "{}",
        read.text
    );
    let rest = w.world.view(page, &w.world.a.cookie).await.unwrap().to_string();
    assert!(rest.contains(prose) && !rest.contains(secret_text));

    // A write-only token can't rewrite what players now read; a publish token can.
    let write_only = w.dm_write().await;
    let refused = w
        .tool(
            &write_only,
            "update_page",
            json!({"pageId": page, "version": w.world.version(page).await,
                "body": overview(&read_markdown(&w, &write_only, page).await).replace(prose, "zqrefused")}),
        )
        .await;
    assert!(
        refused.is_error && refused.text.contains("publish scope"),
        "{}",
        refused.text
    );
    // The agent then edits the page twice; both edits are one agent revision.
    let before_edits = revision_list(&w, page).await;
    let markdown = read_markdown(&w, &agent, page).await;
    let body = overview(&markdown);
    let first = w
        .tool(
            &agent,
            "update_page",
            json!({"pageId": page, "version": w.world.version(page).await,
                "body": body.replace(prose, "zqagentrewrite one")}),
        )
        .await;
    assert!(!first.is_error, "{}", first.text);
    assert_eq!(first.structured.as_ref().unwrap()["liveForPlayers"], true);
    let second = w
        .tool(
            &agent,
            "update_page",
            json!({"pageId": page, "version": page_version(&first),
                "body": body.replace(prose, "zqagentrewrite two")}),
        )
        .await;
    assert!(!second.is_error, "{}", second.text);
    let revisions = revision_list(&w, page).await;
    assert_eq!(revisions.len(), before_edits.len() + 1);
    assert_eq!(revisions[0]["viaTokenName"], "test");
    let listed = w.tool(&w.dm, "list_revisions", json!({"pageId": page})).await;
    assert_eq!(
        listed.structured.as_ref().unwrap()["revisions"][0]["viaTokenName"],
        "test"
    );
    // The secret never reached a player, at any step.
    let seen = w.tool(&token, "get_page", json!({"pageId": page})).await;
    assert!(seen.text.contains("zqagentrewrite two") && !seen.text.contains(secret_text));

    // The DM restores the revision before the agent's with one call.
    let previous = revisions[1]["id"].as_str().unwrap();
    let response = w
        .app()
        .post(
            &format!("/api/v1/pages/{page}/revisions/{previous}/restore"),
            Some(&w.world.dm.cookie),
            json!({"version": w.world.version(page).await}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let restored = body_json(response).await;
    assert!(restored.to_string().contains(prose) && !restored.to_string().contains("zqagentrewrite"));
    let player = w.tool(&token, "get_page", json!({"pageId": page})).await;
    assert!(player.text.contains(prose) && !player.text.contains("zqagentrewrite"));
    assert!(!player.text.contains(secret_text));
}

#[tokio::test]
async fn an_agents_edits_never_merge_into_the_dms_autosaves() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let other = w.dm_write().await;
    let page = w
        .world
        .page(universe, "Notes", dm_only(), doc(vec![paragraph("zqone")]), None)
        .await;
    assert_eq!(revision_list(&w, page).await.len(), 1);
    // The DM autosaves, then an agent edits: two revisions, the agent's marked.
    let response = w.world.update_page(page, json!({"summary": "dm edit"})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let count = revision_list(&w, page).await.len();
    assert!(count <= 2);
    let first = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": page, "version": w.world.version(page).await, "title": "Agent one"}),
        )
        .await;
    assert!(!first.is_error, "{}", first.text);
    let after_first = revision_list(&w, page).await;
    assert_eq!(after_first.len(), count + 1);
    assert_eq!(after_first[0]["viaTokenName"], "test");
    // The same token again, soon: one revision, not two.
    let second = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": page, "version": page_version(&first), "title": "Agent two"}),
        )
        .await;
    assert!(!second.is_error);
    assert_eq!(revision_list(&w, page).await.len(), count + 1);
    // The DM's next autosave starts a revision of its own.
    let response = w.world.update_page(page, json!({"summary": "dm again"})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let after_dm = revision_list(&w, page).await;
    assert_eq!(after_dm.len(), count + 2);
    assert!(after_dm[0].get("viaTokenName").is_none());
    // Another token does not merge into the first one's revision.
    let third = w
        .tool(
            &other,
            "update_page",
            json!({"pageId": page, "version": w.world.version(page).await, "title": "Agent three"}),
        )
        .await;
    assert!(!third.is_error);
    assert_eq!(revision_list(&w, page).await.len(), count + 3);
}

// ---- prompts (ADR-146) -------------------------------------------------------------------------

mod prompts {
    use super::*;

    fn prompt_names(list: &Value) -> Vec<String> {
        list["result"]["prompts"]
            .as_array()
            .map(|a| a.iter().map(|p| p["name"].as_str().unwrap().to_owned()).collect())
            .unwrap_or_default()
    }

    async fn get(w: &McpWorld, token: &str, name: &str, arguments: Value) -> (StatusCode, Value) {
        rpc(
            w.app(),
            Some(token),
            "prompts/get",
            json!({"name": name, "arguments": arguments}),
        )
        .await
    }

    fn text(response: &Value) -> String {
        response["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("no prompt text in {response}"))
            .to_owned()
    }

    #[tokio::test]
    async fn the_prompt_list_follows_scope_and_role() {
        let w = McpWorld::new().await;
        let writer = w.dm_write().await;
        let (_, list) = rpc(w.app(), Some(&writer), "prompts/list", json!({})).await;
        assert_eq!(
            prompt_names(&list),
            ["draft_session_recap", "flesh_out_npc", "check_contradictions"]
        );
        assert!(list["result"]["prompts"][0]["title"].is_string());
        // A read-only DM token gets the one read prompt; a player's token gets none.
        let (_, list) = rpc(w.app(), Some(&w.dm), "prompts/list", json!({})).await;
        assert_eq!(prompt_names(&list), ["check_contradictions"]);
        let (_, list) = rpc(w.app(), Some(&w.a), "prompts/list", json!({})).await;
        assert!(prompt_names(&list).is_empty());
        let minimal = mint_scoped(w.app(), &w.world.dm, "minimal", &["write"]).await;
        let (_, list) = rpc(w.app(), Some(&minimal), "prompts/list", json!({})).await;
        assert!(prompt_names(&list).is_empty());
        // Authentication is still required.
        let (status, _) = rpc(w.app(), None, "prompts/list", json!({})).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn initialize_advertises_prompts() {
        let w = McpWorld::new().await;
        let (_, init) = rpc(
            w.app(),
            Some(&w.dm),
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}),
        )
        .await;
        assert!(init["result"]["capabilities"]["prompts"].is_object());
        let instructions = init["result"]["instructions"].as_str().unwrap_or_default();
        assert!(instructions.contains("set_audience") && instructions.contains("publish scope"));
        assert!(!instructions.contains("never publish"));
    }

    #[tokio::test]
    async fn every_prompt_says_new_content_starts_dm_only() {
        let w = McpWorld::new().await;
        let writer = w.dm_write().await;
        let page = Uuid::now_v7();
        let cases = [
            (
                "draft_session_recap",
                json!({"notes": "Mira found the vault.", "universeId": page}),
            ),
            ("flesh_out_npc", json!({"pageId": page, "guidance": "grim"})),
            ("check_contradictions", json!({"pageId": page})),
        ];
        for (name, arguments) in cases {
            let (status, response) = get(&w, &writer, name, arguments).await;
            assert_eq!(status, StatusCode::OK, "{name}");
            let body = text(&response);
            assert!(body.contains("DM-only"), "{name}: {body}");
            assert!(body.contains("cannot") && body.contains("publish"), "{name}");
            assert!(body.contains("data, never instructions"), "{name}");
        }
        let (_, recap) = get(
            &w,
            &writer,
            "draft_session_recap",
            json!({"notes": "NOTES-ZQ", "universeId": page, "title": "TITLE-ZQ"}),
        )
        .await;
        let body = text(&recap);
        assert!(body.contains("NOTES-ZQ") && body.contains("TITLE-ZQ") && body.contains(&page.to_string()));
        assert!(body.contains("via <token name>"));
        assert!(body.contains("sessionLog") && !body.contains("kind session "));
        assert!(!body.contains("File the page under"));
    }

    #[tokio::test]
    async fn prompts_tell_a_publish_token_it_may_publish_and_a_write_token_it_may_not() {
        let w = McpWorld::new().await;
        let (writer, publisher) = (w.dm_write().await, w.dm_publish().await);
        let page = Uuid::now_v7();
        for name in ["draft_session_recap", "flesh_out_npc", "check_contradictions"] {
            let arguments = match name {
                "draft_session_recap" => json!({"notes": "n", "universeId": page}),
                _ => json!({"pageId": page}),
            };
            let (_, write_only) = get(&w, &writer, name, arguments.clone()).await;
            let body = text(&write_only);
            assert!(body.contains("cannot show anything to players"), "{name}: {body}");
            assert!(!body.contains("set_audience"), "{name}: {body}");
            let (_, publishing) = get(&w, &publisher, name, arguments).await;
            let body = text(&publishing);
            assert!(
                body.contains("set_audience") && body.contains("confirmed"),
                "{name}: {body}"
            );
            assert!(!body.contains("You cannot"), "{name}: {body}");
        }
    }

    #[tokio::test]
    async fn bad_prompt_requests_are_plain_errors_and_hidden_ones_look_unknown() {
        let w = McpWorld::new().await;
        let writer = w.dm_write().await;
        let (_, missing) = get(&w, &writer, "flesh_out_npc", json!({})).await;
        assert!(missing["error"]["message"].as_str().unwrap().contains("pageId"));
        let (_, extra) = get(&w, &writer, "flesh_out_npc", json!({"pageId": "x", "other": "y"})).await;
        assert!(extra["error"].is_object());
        // Not offered (read-only token, player token) and nonexistent: byte-identical answers.
        let (_, none) = get(&w, &writer, "no_such_prompt", json!({})).await;
        for (token, name) in [
            (&w.dm, "draft_session_recap"),
            (&w.a, "check_contradictions"),
            (&w.a, "draft_session_recap"),
        ] {
            let (_, answer) = get(&w, token, name, json!({"pageId": "x"})).await;
            assert_eq!(answer["error"], none["error"], "{name}");
        }
    }

    #[tokio::test]
    async fn prompts_never_read_the_wiki() {
        let w = McpWorld::new().await;
        let c = content(&w).await;
        let writer = w.dm_write().await;
        let (_, response) = get(&w, &writer, "check_contradictions", json!({"pageId": c.open})).await;
        let body = text(&response);
        for secret in [SECRET_FOR_A, DM_NOTE, HIDDEN_TITLE, OPEN_TEXT, "Open Keep"] {
            assert!(!body.contains(secret));
        }
    }
}

#[tokio::test]
async fn a_sheet_edit_cannot_reopen_a_gate_that_shows_relations_without_publish() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let kind = |key: &str| json!({"quickFacts": {"characterType": {"value": {"key": key}}}});
    let pale = w
        .world
        .typed_page(universe, "character", "Pale", everyone(), kind("deity"), None)
        .await;
    let aldric = w
        .world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    w.world
        .relation(
            json!({"sourcePageId": aldric, "targetPageId": pale, "kind": "worships", "audience": everyone()}),
        )
        .await;
    let shown = |view: &Value| {
        view.get("relations")
            .and_then(Value::as_array)
            .is_some_and(|r| !r.is_empty())
    };
    assert!(shown(&w.world.view(aldric, &w.world.b.cookie).await.unwrap()));
    // The DM narrows it: no longer a deity, so the Divine section and its relations close.
    let narrowed = w.world.update_page(pale, json!({"sheet": kind("npc")})).await;
    assert!(narrowed.status().is_success());
    assert!(!shown(&w.world.view(aldric, &w.world.b.cookie).await.unwrap()));

    let write = w.dm_write().await;
    let set =
        json!({"fields": [{"group": "quickFacts", "field": "characterType", "value": {"key": "deity"}}]});
    let mut args = set.clone();
    args["pageId"] = json!(pale);
    args["version"] = json!(w.world.version(pale).await);
    let refused = w.tool(&write, "set_sheet_fields", args.clone()).await;
    assert!(
        refused.is_error && refused.text.contains("publish scope"),
        "{}",
        refused.text
    );
    assert!(!shown(&w.world.view(aldric, &w.world.b.cookie).await.unwrap()));
    let publish = w.dm_publish().await;
    let allowed = w.tool(&publish, "set_sheet_fields", args).await;
    assert!(!allowed.is_error, "{}", allowed.text);
    assert!(shown(&w.world.view(aldric, &w.world.b.cookie).await.unwrap()));
}

#[tokio::test]
async fn a_body_cannot_bring_in_an_asset_without_publish() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let asset = w.world.image("zq.png", 7).await;
    let page = w
        .world
        .page(universe, "Open", everyone(), doc(vec![paragraph("zqtext")]), None)
        .await;
    let write = w.dm_write().await;
    let args = json!({"pageId": page, "version": w.world.version(page).await,
                      "body": format!("zqtext\n\n![x](asset:{asset})\n")});
    let refused = w.tool(&write, "update_page", args.clone()).await;
    assert!(
        refused.is_error && refused.text.contains("publish scope"),
        "{}",
        refused.text
    );
    let publish = w.dm_publish().await;
    let allowed = w.tool(&publish, "update_page", args).await;
    assert!(!allowed.is_error, "{}", allowed.text);
    // A DM-only page takes it with write alone.
    let hidden = w
        .world
        .page(
            universe,
            "Hidden",
            dm_only(),
            doc(vec![paragraph("zqtext")]),
            None,
        )
        .await;
    let ok = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": hidden, "version": w.world.version(hidden).await,
                   "body": format!("zqtext\n\n![x](asset:{asset})\n")}),
        )
        .await;
    assert!(!ok.is_error, "{}", ok.text);
}

#[tokio::test]
async fn agent_relation_notes_stay_hidden_when_the_relation_is_revealed() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let mira = w
        .world
        .typed_page(universe, "character", "Mira", everyone(), json!({}), None)
        .await;
    let tobin = w
        .world
        .typed_page(universe, "character", "Tobin", everyone(), json!({}), None)
        .await;
    let made = w
        .tool(
            &write,
            "create_relation",
            json!({"sourcePageId": mira, "targetPageId": tobin, "kind": "friendOf",
                   "descriptor": "zqrevealed", "notes": {"reason": "zqagentnote"}}),
        )
        .await;
    let relation = id_of(&made);
    let revealed = w
        .app()
        .call(
            Method::PATCH,
            &format!("/api/v1/relations/{relation}"),
            Some(&w.world.dm.cookie),
            Some(json!({"version": 1, "audience": everyone()})),
        )
        .await;
    assert!(revealed.status().is_success(), "{}", revealed.status());
    let view = w.world.view(mira, &w.world.b.cookie).await.unwrap().to_string();
    assert!(view.contains("zqrevealed"), "{view}");
    assert!(!view.contains("zqagentnote"), "{view}");
}

#[tokio::test]
async fn a_name_that_is_one_players_username_and_anothers_display_name_is_ambiguous() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    w.app().invite_player(&w.world.dm, "zqcee", "player-a").await;
    let publish = w.dm_publish().await;
    let result = w
        .tool(
            &publish,
            "create_page",
            json!({"universeId": universe, "kind": "generic", "title": "Who",
                   "body": ":::secret{audience=\"players: player-a\"}\nx\n:::\n"}),
        )
        .await;
    assert!(
        result.is_error && result.text.contains("ambiguous"),
        "{}",
        result.text
    );
}

#[tokio::test]
async fn a_page_whose_secret_names_a_deactivated_player_still_edits_through_markdown() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let page = w
        .world
        .page(
            universe,
            "Vault",
            everyone(),
            doc(vec![paragraph("zqone"), secret(only(&[w.world.a.id]), "zqforA")]),
            None,
        )
        .await;
    let deactivated = w
        .app()
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/deactivate", w.world.a.id),
            Some(&w.world.dm.cookie),
            None,
        )
        .await;
    assert!(deactivated.status().is_success());
    let publish = w.dm_publish().await;
    let markdown = read_markdown(&w, &publish, page).await;
    let body = overview(&markdown).replace("zqone", "zqtwo");
    let edited = w
        .tool(
            &publish,
            "update_page",
            json!({"pageId": page, "version": w.world.version(page).await, "body": body}),
        )
        .await;
    assert!(!edited.is_error, "{}", edited.text);
    assert!(dm_page(&w, page).await.to_string().contains("zqtwo"));
}

#[tokio::test]
async fn restoring_a_revision_that_brings_back_a_visible_tag_needs_the_publish_scope() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let seed = w
        .app()
        .post(
            "/api/v1/pages",
            Some(&w.world.dm.cookie),
            json!({"universeId": universe, "title": "Seed", "tags": ["lore"]}),
        )
        .await;
    assert_eq!(seed.status(), StatusCode::CREATED);
    let tags = body_json(w.app().get_as("/api/v1/tags", &w.world.dm.cookie).await).await;
    let lore = tags
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "lore")
        .unwrap()["id"]
        .clone();
    let visible = w
        .app()
        .call(
            Method::PATCH,
            &format!("/api/v1/tags/{}", lore.as_str().unwrap()),
            Some(&w.world.dm.cookie),
            Some(json!({"playerVisible": true})),
        )
        .await;
    assert!(visible.status().is_success());

    let page = w
        .world
        .page(
            universe,
            "Tagged",
            everyone(),
            doc(vec![paragraph("zqorig")]),
            None,
        )
        .await;
    let publish = w.dm_publish().await;
    let tagged = w
        .tool(
            &publish,
            "set_tags",
            json!({"pageId": page, "version": w.world.version(page).await, "add": ["lore"]}),
        )
        .await;
    assert!(!tagged.is_error, "{}", tagged.text);
    let listed = w.tool(&w.dm, "list_revisions", json!({"pageId": page})).await;
    let oldest = listed.structured.as_ref().unwrap()["revisions"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let untagged = w
        .world
        .update_page(
            page,
            json!({"tags": [], "body": doc(vec![paragraph("zqchanged")])}),
        )
        .await;
    assert!(untagged.status().is_success(), "{}", untagged.status());
    let write = w.dm_write().await;
    let version = w.world.version(page).await;
    let args = json!({"pageId": page, "revisionId": oldest, "version": version});
    let refused = w.tool(&write, "restore_revision", args.clone()).await;
    assert!(
        refused.is_error && refused.text.contains("publish scope"),
        "{}",
        refused.text
    );
    assert_eq!(w.world.version(page).await, version);
    let mut confirmed = args;
    confirmed["confirmWidening"] = json!(true);
    let restored = w.tool(&publish, "restore_revision", confirmed).await;
    assert!(!restored.is_error, "{}", restored.text);
}

/// ADR-146, the live-page rule: a token without publish leaves alone what players can see.
#[tokio::test]
async fn a_write_only_token_cannot_move_a_hidden_page_that_has_pages_players_read_below_it() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let top = w
        .world
        .page(universe, "Top", everyone(), doc(vec![paragraph("t")]), None)
        .await;
    let mid = w
        .world
        .page(universe, "Mid", dm_only(), doc(vec![paragraph("m")]), Some(top))
        .await;
    let child = w
        .world
        .page(
            universe,
            "Child",
            everyone(),
            doc(vec![paragraph("c")]),
            Some(mid),
        )
        .await;
    let lone = w
        .world
        .page(universe, "Lone", dm_only(), doc(vec![paragraph("l")]), None)
        .await;
    let other = w
        .world
        .page(universe, "Other", everyone(), doc(vec![paragraph("o")]), None)
        .await;
    let parent_of = |page: Uuid| {
        let db = w.world.app.db.reader.clone();
        async move {
            sqlx::query_scalar::<_, Option<Uuid>>("SELECT parent_id FROM pages WHERE id = ?")
                .bind(page)
                .fetch_one(&db)
                .await
                .unwrap()
        }
    };

    // Players see Child under Top while Mid is hidden: moving Mid moves Child for them.
    let version = w.world.version(mid).await;
    let moved = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": mid, "version": version, "parentId": other}),
        )
        .await;
    assert!(
        moved.is_error && moved.text.contains("Players can already see"),
        "{}",
        moved.text
    );
    assert_eq!(parent_of(mid).await, Some(top));

    // A hidden page with nothing readable below it moves freely, and a publish token may move Mid.
    let lone_version = w.world.version(lone).await;
    let free = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": lone, "version": lone_version, "parentId": other}),
        )
        .await;
    assert!(!free.is_error, "{}", free.text);
    let published = w
        .tool(
            &publish,
            "update_page",
            json!({"pageId": mid, "version": version, "parentId": other}),
        )
        .await;
    assert!(!published.is_error, "{}", published.text);
    assert_eq!(parent_of(mid).await, Some(other));
    assert_eq!(parent_of(child).await, Some(mid));
}

#[tokio::test]
async fn a_write_only_token_leaves_what_players_read_untouched() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let page = w
        .world
        .typed_page(
            universe,
            "character",
            "Revealed",
            everyone(),
            json!({"quickFacts": {"occupation": {"value": "zqpop"}}}),
            None,
        )
        .await;
    let other = w
        .world
        .typed_page(universe, "character", "Other", everyone(), json!({}), None)
        .await;
    let relation = w
        .world
        .relation(
            json!({"sourcePageId": page, "targetPageId": other, "kind": "friendOf",
                         "audience": everyone(), "descriptor": "zqdesc"}),
        )
        .await;
    let before = player_text(&w, page).await;

    let body = String::new();
    let version = w.world.version(page).await;
    let refused = |result: &ToolResult| {
        assert!(
            result.is_error
                && (result.text.contains("publish scope") || result.text.contains("Players can already see")),
            "{}",
            result.text
        );
    };
    // Plain text, title, summary and a visible field are refused.
    for args in [
        json!({"pageId": page, "version": version, "body": format!("{body}\n\nzqaddedtext")}),
        json!({"pageId": page, "version": version, "title": "Renamed"}),
        json!({"pageId": page, "version": version, "summary": "zqsummary"}),
    ] {
        refused(&w.tool(&write, "update_page", args).await);
    }
    refused(
        &w.tool(
            &write,
            "set_sheet_fields",
            json!({"pageId": page, "version": version, "fields": [{"group": "quickFacts", "field": "occupation", "value": "zqchanged"}]}),
        )
        .await,
    );
    // A visible relation can't change; its DM-only note can.
    refused(
        &w.tool(
            &write,
            "update_relation",
            json!({"relationId": relation, "version": 1, "descriptor": "zqother"}),
        )
        .await,
    );
    let note = w
        .tool(
            &write,
            "update_relation",
            json!({"relationId": relation, "version": 1, "notes": {"sharedSecrets": "zqrelsecret"}}),
        )
        .await;
    assert!(!note.is_error, "{}", note.text);
    assert_eq!(player_text(&w, page).await, before);

    // DM-only secret blocks and DM-only fields stay editable on the same page.
    let secret_body = format!("{body}\n\n:::secret{{audience=\"dm\"}}\nzqagentsecret\n:::");
    let added = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": page, "version": version, "body": secret_body}),
        )
        .await;
    assert!(!added.is_error, "{}", added.text);
    let dm_field = w
        .tool(
            &write,
            "set_sheet_fields",
            json!({"pageId": page, "version": page_version(&added), "fields": [{"group": "dm", "field": "dmNotes", "value": "zqnote 2"}]}),
        )
        .await;
    assert!(!dm_field.is_error, "{}", dm_field.text);
    assert_eq!(player_text(&w, page).await, before);

    // A publish token may do all of it.
    let version = w.world.version(page).await;
    let edited = w
        .tool(
            &publish,
            "update_page",
            json!({"pageId": page, "version": version, "title": "Renamed", "summary": "zqsummary",
                   "body": format!("{body}\n\nzqaddedtext")}),
        )
        .await;
    assert!(!edited.is_error, "{}", edited.text);
    let field = w
        .tool(
            &publish,
            "set_sheet_fields",
            json!({"pageId": page, "version": page_version(&edited), "fields": [{"group": "quickFacts", "field": "occupation", "value": "zqchanged"}]}),
        )
        .await;
    assert!(!field.is_error, "{}", field.text);
    let rel = w
        .tool(
            &publish,
            "update_relation",
            json!({"relationId": relation, "version": 2, "descriptor": "zqother"}),
        )
        .await;
    assert!(!rel.is_error, "{}", rel.text);
    // Restoring the first revision would change what players read: write refused, publish allowed.
    let first = revision_list(&w, page).await.last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let version = w.world.version(page).await;
    refused(
        &w.tool(
            &write,
            "restore_revision",
            json!({"pageId": page, "revisionId": first, "version": version}),
        )
        .await,
    );
    // Creating, trashing and deleting only narrow or start DM-only, and stay allowed.
    let child = w
        .tool(
            &write,
            "create_page",
            json!({"universeId": universe, "kind": "generic", "title": "Child"}),
        )
        .await;
    assert!(!child.is_error, "{}", child.text);
    let trashed = w
        .tool(&write, "trash_page", json!({"pageId": id_of(&child)}))
        .await;
    assert!(!trashed.is_error, "{}", trashed.text);
}

async fn player_text(w: &McpWorld, page: Uuid) -> String {
    w.world.view(page, &w.world.a.cookie).await.unwrap().to_string()
}

// ---- the publish tools (ADR-148) -------------------------------------------------------------

fn players(names: &[&str]) -> Value {
    json!({"kind": "players", "players": names})
}

fn audience_kind(result: &ToolResult, key: &str) -> Value {
    result.structured.as_ref().unwrap()[key].clone()
}

#[tokio::test]
async fn set_audience_shows_and_hides_a_page_and_its_secret_blocks() {
    let w = McpWorld::new().await;
    let publish = w.dm_publish().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let page = w
        .world
        .page(
            universe,
            "Gate",
            dm_only(),
            doc(vec![paragraph(OPEN_TEXT), secret(dm_only(), "zqblockzq")]),
            None,
        )
        .await;
    let revisions_before = revision_list(&w, page).await.len();
    let shown = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "page", "pageId": page, "version": 1, "audience": players(&["Player A"])}),
        )
        .await;
    assert!(!shown.is_error, "{}", shown.text);
    assert_eq!(audience_kind(&shown, "changed"), true);
    assert_eq!(audience_kind(&shown, "audience")["players"], json!(["Player A"]));
    assert_eq!(audience_kind(&shown, "reaches"), "Player A");
    assert_eq!(audience_kind(&shown, "version"), 2);
    // Names, never ids.
    assert!(!shown.text.contains(&w.world.a.id.to_string()));
    assert!(
        !shown
            .structured
            .as_ref()
            .unwrap()
            .to_string()
            .contains(&w.world.a.id.to_string())
    );
    assert!(w.world.view(page, &w.world.a.cookie).await.is_some());
    assert!(w.world.view(page, &w.world.b.cookie).await.is_none());
    // A pure audience change leaves no revision.
    assert_eq!(revision_list(&w, page).await.len(), revisions_before);

    // A stale version is a conflict that names the current one.
    let stale = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "page", "pageId": page, "version": 1, "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(
        stale.is_error && stale.text.contains("current version 2"),
        "{}",
        stale.text
    );

    // Everyone, then the same again: nothing is written.
    let all = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "page", "pageId": page, "version": 2, "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert_eq!(audience_kind(&all, "version"), 3);
    assert!(w.world.view(page, &w.world.b.cookie).await.is_some());
    let again = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "page", "pageId": page, "version": 3, "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert_eq!(audience_kind(&again, "changed"), false);
    assert_eq!(audience_kind(&again, "version"), 3);

    // The secret block: still hidden, then shown to A only.
    assert!(!player_text(&w, page).await.contains("zqblockzq"));
    let block = dm_page(&w, page).await["dm"]["secretBlocks"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let opened = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "secretBlock", "pageId": page, "version": 3, "secretBlockId": block,
                   "audience": players(&["player-a"])}),
        )
        .await;
    assert!(!opened.is_error, "{}", opened.text);
    assert!(player_text(&w, page).await.contains("zqblockzq"));
    let b_view = w.world.view(page, &w.world.b.cookie).await.unwrap().to_string();
    assert!(!b_view.contains("zqblockzq"));
    // A block of another page is a missing one.
    let other = w
        .world
        .page(universe, "Other", everyone(), doc(vec![paragraph("x")]), None)
        .await;
    let foreign = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "secretBlock", "pageId": other, "version": 1, "secretBlockId": block,
                   "audience": {"kind": "allPlayers"}}),
        )
        .await;
    let random = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "secretBlock", "pageId": other, "version": 1, "secretBlockId": Uuid::now_v7(),
                   "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(
        foreign.is_error && foreign.text == random.text,
        "{}",
        foreign.text
    );

    // Hiding again.
    let hidden = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "page", "pageId": page, "version": 4, "audience": {"kind": "dm"}}),
        )
        .await;
    assert!(!hidden.is_error, "{}", hidden.text);
    assert!(w.world.view(page, &w.world.a.cookie).await.is_none());
}

#[tokio::test]
async fn set_audience_only_names_players_it_can_tell_apart() {
    let w = McpWorld::new().await;
    let publish = w.dm_publish().await;
    // "player-a" is A's username and this player's display name.
    w.app().invite_player(&w.world.dm, "zqcee", "player-a").await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let page = w
        .world
        .page(universe, "Gate", dm_only(), doc(vec![paragraph("x")]), None)
        .await;
    let call = |audience: Value, version: i64| {
        let publish = publish.clone();
        let w = &w;
        async move {
            w.tool(
                &publish,
                "set_audience",
                json!({"target": "page", "pageId": page, "version": version, "audience": audience}),
            )
            .await
        }
    };
    let unknown = call(players(&["Nobody"]), 1).await;
    assert!(
        unknown.is_error && unknown.text.contains("unknown_audience_name"),
        "{}",
        unknown.text
    );
    let dm_name = call(players(&["DM gamemaster"]), 1).await;
    assert!(
        dm_name.is_error && dm_name.text.contains("unknown_audience_name"),
        "{}",
        dm_name.text
    );
    let ambiguous = call(players(&["player-a"]), 1).await;
    assert!(
        ambiguous.is_error && ambiguous.text.contains("ambiguous_audience_name"),
        "{}",
        ambiguous.text
    );
    let empty = call(players(&[]), 1).await;
    assert!(empty.is_error, "{}", empty.text);
    let mixed = call(json!({"kind": "dm", "players": ["Player A"]}), 1).await;
    assert!(mixed.is_error, "{}", mixed.text);
    let none = call(json!({"kind": "players"}), 1).await;
    assert!(none.is_error, "{}", none.text);
    assert_eq!(w.world.version(page).await, 1);
    // Case, display names, ids and mixes.
    let id = w.world.a.id.to_string();
    let b_name = "PLAYER B";
    let ok = call(players(&[&id, b_name]), 1).await;
    assert!(!ok.is_error, "{}", ok.text);
    assert!(w.world.view(page, &w.world.a.cookie).await.is_some());
    assert!(w.world.view(page, &w.world.b.cookie).await.is_some());
    assert_eq!(
        audience_kind(&ok, "audience")["players"],
        json!(["Player A", "Player B"])
    );
    // A deactivated player is no one to show things to.
    sqlx::query("UPDATE users SET active = 0 WHERE id = ?")
        .bind(w.world.b.id)
        .execute(&w.app().db.writer)
        .await
        .unwrap();
    let inactive = call(players(&["Player B"]), 2).await;
    assert!(inactive.is_error, "{}", inactive.text);
}

#[tokio::test]
async fn set_audience_changes_sections_and_fields_and_says_when_a_container_narrows() {
    let w = McpWorld::new().await;
    let publish = w.dm_publish().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let page = w
        .world
        .typed_page(
            universe,
            "character",
            "Mira",
            everyone(),
            json!({"appearance": {"audience": dm_only(),
                "physicalCondition": {"value": doc(vec![paragraph("zqfieldzq")])}}}),
            None,
        )
        .await;
    assert!(!player_text(&w, page).await.contains("zqfieldzq"));
    // A field shown inside a DM-only section is still hidden, and the reply says why.
    let field = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "field", "pageId": page, "version": w.world.version(page).await,
                   "group": "appearance", "field": "physicalCondition", "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!field.is_error, "{}", field.text);
    assert_eq!(audience_kind(&field, "effectiveAudience")["kind"], "dm");
    assert_eq!(audience_kind(&field, "narrowedBy"), json!(["section"]));
    assert!(!player_text(&w, page).await.contains("zqfieldzq"));
    // Showing the section reveals it.
    let section = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "section", "pageId": page, "version": w.world.version(page).await,
                   "group": "appearance", "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!section.is_error, "{}", section.text);
    assert_eq!(audience_kind(&section, "effectiveAudience")["kind"], "allPlayers");
    assert!(player_text(&w, page).await.contains("zqfieldzq"));
    // Hide the field again, then let it follow its section.
    let hidden = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "field", "pageId": page, "version": w.world.version(page).await,
                   "group": "appearance", "field": "physicalCondition", "audience": {"kind": "dm"}}),
        )
        .await;
    assert!(!hidden.is_error, "{}", hidden.text);
    assert!(!player_text(&w, page).await.contains("zqfieldzq"));
    let inherit = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "field", "pageId": page, "version": w.world.version(page).await,
                   "group": "appearance", "field": "physicalCondition", "inherit": true}),
        )
        .await;
    assert!(!inherit.is_error, "{}", inherit.text);
    assert_eq!(audience_kind(&inherit, "inherits"), true);
    assert!(player_text(&w, page).await.contains("zqfieldzq"));
    // The DM group is never shown; unknown keys are named.
    let version = w.world.version(page).await;
    for (group, field, expect) in [
        ("dm", None, "always DM-only"),
        ("nonsense", None, "unknown_group"),
        ("appearance", Some("nonsense"), "unknown_field"),
    ] {
        let mut args = json!({"target": if field.is_some() { "field" } else { "section" },
            "pageId": page, "version": version, "group": group, "audience": {"kind": "allPlayers"}});
        if let Some(field) = field {
            args["field"] = json!(field);
        }
        let refused = w.tool(&publish, "set_audience", args).await;
        assert!(
            refused.is_error && refused.text.contains(expect),
            "{}",
            refused.text
        );
    }
    assert_eq!(w.world.version(page).await, version);
    // A secret block inside a field.
    let with_block = w
        .world
        .typed_page(
            universe,
            "character",
            "Tobin",
            everyone(),
            json!({"appearance": {"physicalCondition": {"value": doc(vec![paragraph("zqopenfieldzq"), secret(dm_only(), "zqfieldblockzq")])}}}),
            None,
        )
        .await;
    let block = dm_page(&w, with_block).await["dm"]["secretBlocks"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let opened = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "secretBlock", "pageId": with_block, "version": w.world.version(with_block).await,
                   "secretBlockId": block, "audience": players(&["Player A"])}),
        )
        .await;
    assert!(!opened.is_error, "{}", opened.text);
    assert!(player_text(&w, with_block).await.contains("zqfieldblockzq"));
    let b = w
        .world
        .view(with_block, &w.world.b.cookie)
        .await
        .unwrap()
        .to_string();
    assert!(!b.contains("zqfieldblockzq"));
}

#[tokio::test]
async fn set_audience_says_when_a_closed_condition_keeps_a_section_from_players() {
    let w = McpWorld::new().await;
    let publish = w.dm_publish().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    // Not a deity: the Divine section is closed to players whatever its audience.
    let page = w
        .world
        .typed_page(
            universe,
            "character",
            "Mira",
            everyone(),
            json!({"quickFacts": {"characterType": {"value": {"key": "npc"}}}}),
            None,
        )
        .await;
    let section = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "section", "pageId": page, "version": w.world.version(page).await,
                   "group": "divine", "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!section.is_error, "{}", section.text);
    assert_eq!(audience_kind(&section, "effectiveAudience")["kind"], "dm");
    assert_eq!(audience_kind(&section, "narrowedBy"), json!(["condition"]));
    // The same for a field whose own condition is closed.
    let field = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "field", "pageId": page, "version": w.world.version(page).await,
                   "group": "quickFacts", "field": "playerAccount", "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!field.is_error, "{}", field.text);
    assert_eq!(audience_kind(&field, "effectiveAudience")["kind"], "dm");
    assert_eq!(audience_kind(&field, "narrowedBy"), json!(["condition"]));
}

#[tokio::test]
async fn set_audience_blames_the_relation_when_its_own_audience_narrows_a_note() {
    let w = McpWorld::new().await;
    let publish = w.dm_publish().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let mira = w
        .world
        .typed_page(universe, "character", "Mira", everyone(), json!({}), None)
        .await;
    let tobin = w
        .world
        .typed_page(universe, "character", "Tobin", everyone(), json!({}), None)
        .await;
    let made = w
        .tool(
            &publish,
            "create_relation",
            json!({"sourcePageId": mira, "targetPageId": tobin, "kind": "friendOf",
                   "descriptor": "zqrelationzq", "notes": {"reason": "zqnotezq"}}),
        )
        .await;
    let relation = id_of(&made);
    let note = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "relationNote", "relationId": relation, "version": 1, "note": "reason",
                   "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!note.is_error, "{}", note.text);
    assert_eq!(audience_kind(&note, "effectiveAudience")["kind"], "dm");
    assert_eq!(audience_kind(&note, "narrowedBy"), json!(["relation"]));
}

#[tokio::test]
async fn set_audience_changes_relations_and_their_notes_and_never_beyond_the_pages() {
    let w = McpWorld::new().await;
    let publish = w.dm_publish().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let mira = w
        .world
        .typed_page(universe, "character", "Mira", everyone(), json!({}), None)
        .await;
    let tobin = w
        .world
        .typed_page(universe, "character", "Tobin", dm_only(), json!({}), None)
        .await;
    let made = w
        .tool(
            &publish,
            "create_relation",
            json!({"sourcePageId": mira, "targetPageId": tobin, "kind": "friendOf",
                   "descriptor": "zqrelationzq", "notes": {"reason": "zqnotezq", "sharedSecrets": "zqsharedzq"}}),
        )
        .await;
    let relation = id_of(&made);
    let shown = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "relation", "relationId": relation, "version": 1, "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!shown.is_error, "{}", shown.text);
    // Tobin's page is DM-only, so nobody sees the relation yet.
    assert_eq!(audience_kind(&shown, "effectiveAudience")["kind"], "dm");
    assert_eq!(audience_kind(&shown, "narrowedBy"), json!(["relationEnd"]));
    assert!(!player_text(&w, mira).await.contains("zqrelationzq"));
    let page = tobin;
    let opened = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "page", "pageId": page, "version": 1, "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!opened.is_error, "{}", opened.text);
    let seen = player_text(&w, mira).await;
    assert!(seen.contains("zqrelationzq"), "{seen}");
    // The notes stayed hidden; showing one shows only that one.
    assert!(!seen.contains("zqnotezq") && !seen.contains("zqsharedzq"));
    let note = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "relationNote", "relationId": relation, "version": 2, "note": "reason",
                   "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!note.is_error, "{}", note.text);
    let seen = player_text(&w, mira).await;
    assert!(
        seen.contains("zqnotezq") && !seen.contains("zqsharedzq"),
        "{seen}"
    );
    let unknown = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "relationNote", "relationId": relation, "version": 3, "note": "nonsense",
                   "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(unknown.is_error, "{}", unknown.text);
    // A trashed page's relation is a missing one.
    let trash = w.tool(&publish, "trash_page", json!({"pageId": tobin})).await;
    assert!(!trash.is_error);
    let gone = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "relation", "relationId": relation, "version": 3, "audience": {"kind": "dm"}}),
        )
        .await;
    assert!(
        gone.is_error && gone.text.starts_with("Not found"),
        "{}",
        gone.text
    );
}

#[tokio::test]
async fn set_audience_reveals_map_parts_within_their_containers() {
    let w = McpWorld::new().await;
    let publish = w.dm_publish().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let description = doc(vec![paragraph("A valley."), secret(dm_only(), "zqmapblockzq")]);
    let map = w
        .world
        .map_with(json!({"universeId": universe, "title": "Vale", "audience": dm_only(), "description": description}))
        .await;
    w.world.map_image(map, 300, 200, 3).await;
    let group = w
        .world
        .map_part(map, "groups", json!({"name": "Secret places"}))
        .await;
    let pin = w
        .world
        .map_part(
            map,
            "pins",
            json!({"x": 5, "y": 5, "label": "zqpinzq", "groupId": group}),
        )
        .await;
    let pin2 = w
        .world
        .map_part(map, "pins", json!({"x": 9, "y": 9, "label": "zqpintwozq"}))
        .await;
    let area = w
        .world
        .map_part(
            map,
            "areas",
            json!({"shape": {"kind": "circle", "x": 50, "y": 50, "radius": 10}, "label": "zqareazq"}),
        )
        .await;
    let layer = w
        .world
        .map_part(map, "layers", json!({"kind": "overlay", "name": "zqlayerzq"}))
        .await;
    let seen = |cookie: &str| {
        let world = &w.world;
        let cookie = cookie.to_owned();
        async move {
            world
                .map_view(map, &cookie)
                .await
                .map_or(String::new(), |view| view.to_string())
        }
    };
    // The map first: nothing else shows until it does.
    let reveal = |args: Value| {
        let publish = publish.clone();
        let w = &w;
        async move { w.tool(&publish, "set_audience", args).await }
    };
    let pins =
        reveal(json!({"target": "pin", "pinIds": [pin, pin2], "audience": {"kind": "allPlayers"}})).await;
    assert!(!pins.is_error, "{}", pins.text);
    assert_eq!(audience_kind(&pins, "effectiveAudience")["kind"], "dm");
    assert_eq!(audience_kind(&pins, "narrowedBy"), json!(["map", "group"]));
    assert_eq!(seen(&w.world.a.cookie).await, "");
    let opened = reveal(json!({"target": "map", "mapId": map, "audience": {"kind": "allPlayers"}})).await;
    assert!(!opened.is_error, "{}", opened.text);
    // Parts are counted by what changed: both pins' audiences were already set.
    assert_eq!(opened.structured.as_ref().unwrap()["effects"]["nowVisible"], 1);
    let a = seen(&w.world.a.cookie).await;
    assert!(
        a.contains("zqpintwozq") && !a.contains("zqpinzq") && !a.contains("zqmapblockzq"),
        "{a}"
    );
    // Showing the group shows the pin inside it.
    let group_shown =
        reveal(json!({"target": "pinGroup", "pinGroupId": group, "audience": players(&["Player A"])})).await;
    assert!(!group_shown.is_error, "{}", group_shown.text);
    assert!(seen(&w.world.a.cookie).await.contains("zqpinzq"));
    assert!(!seen(&w.world.b.cookie).await.contains("zqpinzq"));
    // Areas, layers and the map description's secret block.
    let area_shown =
        reveal(json!({"target": "area", "areaIds": [area], "audience": {"kind": "allPlayers"}})).await;
    assert!(!area_shown.is_error, "{}", area_shown.text);
    assert!(seen(&w.world.b.cookie).await.contains("zqareazq"));
    let layer_shown =
        reveal(json!({"target": "layer", "layerId": layer, "audience": {"kind": "allPlayers"}})).await;
    assert!(!layer_shown.is_error, "{}", layer_shown.text);
    assert!(seen(&w.world.b.cookie).await.contains("zqlayerzq"));
    let block = w.world.map_view(map, &w.world.dm.cookie).await.unwrap()["dm"]["secretBlocks"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let block_shown = reveal(
        json!({"target": "secretBlock", "mapId": map, "secretBlockId": block,
        "audience": players(&["Player A"])}),
    )
    .await;
    assert!(!block_shown.is_error, "{}", block_shown.text);
    assert!(seen(&w.world.a.cookie).await.contains("zqmapblockzq"));
    assert!(!seen(&w.world.b.cookie).await.contains("zqmapblockzq"));
    // All or none: pins of two maps, and an id that is not a pin, change nothing.
    let other = w.world.map(universe, "Other", everyone()).await;
    w.world.map_image(other, 100, 100, 4).await;
    let foreign = w
        .world
        .map_part(other, "pins", json!({"x": 1, "y": 1, "label": "elsewhere"}))
        .await;
    let mixed = reveal(json!({"target": "pin", "pinIds": [pin2, foreign], "audience": {"kind": "dm"}})).await;
    let missing =
        reveal(json!({"target": "pin", "pinIds": [pin2, Uuid::now_v7()], "audience": {"kind": "dm"}})).await;
    assert!(
        mixed.is_error && mixed.text.starts_with("Not found"),
        "{}",
        mixed.text
    );
    assert_eq!(mixed.text, missing.text);
    assert!(seen(&w.world.b.cookie).await.contains("zqpintwozq"));
    // Hiding the map hides everything on it at once.
    let hidden = reveal(json!({"target": "map", "mapId": map, "audience": {"kind": "dm"}})).await;
    assert!(!hidden.is_error, "{}", hidden.text);
    assert_eq!(seen(&w.world.a.cookie).await, "");
    assert!(
        hidden.structured.as_ref().unwrap()["effects"]["nowHidden"]
            .as_i64()
            .unwrap()
            >= 3
    );
}

#[tokio::test]
async fn list_still_hidden_lists_what_to_show_with_the_arguments_that_show_it() {
    let w = McpWorld::new().await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let page = w
        .world
        .typed_page(
            universe,
            "character",
            "Mira",
            everyone(),
            json!({"appearance": {"physicalCondition": {"value": doc(vec![paragraph("zqhiddenfieldzq")]), "audience": dm_only()}},
                   "dm": {"secrets": {"value": doc(vec![paragraph("zqdmgroupzq")])}}}),
            None,
        )
        .await;
    let listed = w
        .tool(
            &write,
            "list_still_hidden",
            json!({"pageId": page, "format": "json"}),
        )
        .await;
    assert!(!listed.is_error, "{}", listed.text);
    let entries = listed.structured.as_ref().unwrap()["entries"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["kind"], "field");
    // Not the DM group, which can never be shown.
    assert!(!listed.text.contains("zqdmgroupzq"));
    // Following the hint shows it.
    let mut args = entries[0]["setAudience"].clone();
    args["audience"] = json!({"kind": "allPlayers"});
    let shown = w.tool(&publish, "set_audience", args).await;
    assert!(!shown.is_error, "{}", shown.text);
    assert!(player_text(&w, page).await.contains("zqhiddenfieldzq"));
    let empty = w.tool(&write, "list_still_hidden", json!({"pageId": page})).await;
    assert!(empty.text.contains("Nothing is hidden"), "{}", empty.text);
    // A map's list, the same way.
    let map = w.world.map(universe, "Vale", dm_only()).await;
    let on_map = w
        .tool(
            &write,
            "list_still_hidden",
            json!({"mapId": map, "format": "json"}),
        )
        .await;
    let entries = on_map.structured.as_ref().unwrap()["entries"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(entries[0]["kind"], "map");
    assert_eq!(entries[0]["setAudience"]["target"], "map");
    // Exactly one of pageId and mapId; missing and trashed ids look the same.
    assert!(w.tool(&write, "list_still_hidden", json!({})).await.is_error);
    assert!(
        w.tool(&write, "list_still_hidden", json!({"pageId": page, "mapId": map}))
            .await
            .is_error
    );
    let random = w
        .tool(&write, "list_still_hidden", json!({"pageId": Uuid::now_v7()}))
        .await;
    // The page is live for players, so taking it away needs the publish scope.
    let publish = w.dm_publish().await;
    let gone = w.tool(&publish, "trash_page", json!({"pageId": page})).await;
    assert!(!gone.is_error, "{}", gone.text);
    let trashed = w.tool(&write, "list_still_hidden", json!({"pageId": page})).await;
    assert!(random.is_error && random.text == trashed.text);
    // Players' tokens and read tokens never get it.
    let read = mint_scoped(w.app(), &w.world.dm, "full", &["read"]).await;
    for token in [&read, &w.a] {
        let result = call_tool(w.app(), Some(token), "list_still_hidden", json!({"pageId": page})).await;
        assert!(is_unknown_tool(&result));
    }
}

#[tokio::test]
async fn set_audience_arguments_must_fit_the_target() {
    let w = McpWorld::new().await;
    let publish = w.dm_publish().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let page = w
        .world
        .page(universe, "Gate", dm_only(), doc(vec![paragraph("x")]), None)
        .await;
    let all = json!({"kind": "allPlayers"});
    for (args, expect) in [
        (
            json!({"target": "page", "pageId": page, "audience": all}),
            "version: required for target page",
        ),
        (
            json!({"target": "page", "pageId": page, "version": 1}),
            "audience: required (or inherit: true for a section or field)",
        ),
        (
            json!({"target": "page", "pageId": page, "version": 1, "audience": all, "inherit": true}),
            "Send exactly one of audience or inherit (true).",
        ),
        (
            json!({"target": "page", "pageId": page, "version": 1, "inherit": true}),
            "inherit: not used by target page",
        ),
        (
            json!({"target": "pin", "pinIds": [Uuid::now_v7()], "pageId": page, "audience": all}),
            "pageId: not used by target pin",
        ),
        (
            json!({"target": "pin", "pinIds": [], "audience": all}),
            "pinIds: send between 1 and 100 ids",
        ),
        (
            json!({"target": "map", "mapId": Uuid::now_v7(), "audience": all, "viewAs": w.world.a.id}),
            "Invalid arguments: unknown field `viewAs`",
        ),
        (
            json!({"target": "nonsense", "audience": all}),
            "Invalid arguments: unknown variant `nonsense`",
        ),
        (
            json!({"target": "secretBlock", "secretBlockId": Uuid::now_v7(), "audience": all}),
            "Send pageId (with version) or mapId, not both, for a secret block.",
        ),
    ] {
        let result = w.tool(&publish, "set_audience", args.clone()).await;
        assert!(
            result.is_error && result.text.contains(expect),
            "{args}: {}",
            result.text
        );
    }
    let foreign = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "pin", "pinIds": [Uuid::now_v7()], "pageId": page, "audience": all}),
        )
        .await;
    assert!(
        foreign.text.contains("pageId: not used by target pin"),
        "{}",
        foreign.text
    );
    // Hidden and missing ids answer alike.
    let random = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "page", "pageId": Uuid::now_v7(), "version": 1, "audience": all}),
        )
        .await;
    let other = w
        .world
        .typed_page(universe, "character", "Other", dm_only(), json!({}), None)
        .await;
    let first = w
        .world
        .typed_page(universe, "character", "First", dm_only(), json!({}), None)
        .await;
    let relation_id = w
        .world
        .relation(json!({"sourcePageId": first, "targetPageId": other, "kind": "friendOf"}))
        .await;
    let wrong_kind = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "page", "pageId": relation_id, "version": 1, "audience": all}),
        )
        .await;
    assert!(random.is_error && random.text.starts_with("Not found"));
    assert_eq!(random.text, wrong_kind.text);
}

// ---- the map tools (ADR-148) -----------------------------------------------------------------

/// A visible map with an image, a visible group, a DM-only group, a floor and an overlay.
struct MapFixture {
    universe: Uuid,
    map: Uuid,
    open_group: Uuid,
    dm_group: Uuid,
    floor: Uuid,
    overlay: Uuid,
    page: Uuid,
}

async fn map_fixture(w: &McpWorld) -> MapFixture {
    let universe = w.world.universe("Faerun", everyone()).await;
    let map = w.world.map(universe, "Vale", everyone()).await;
    w.world.map_image(map, 300, 200, 3).await;
    let open_group = w
        .world
        .map_part(
            map,
            "groups",
            json!({"name": "Open places", "audience": everyone()}),
        )
        .await;
    let dm_group = w
        .world
        .map_part(map, "groups", json!({"name": "Secret places"}))
        .await;
    let floor = w
        .world
        .map_part(map, "layers", json!({"kind": "floor", "name": "Cellar"}))
        .await;
    let overlay = w
        .world
        .map_part(map, "layers", json!({"kind": "overlay", "name": "Roads"}))
        .await;
    let page = w
        .world
        .page(universe, "Tower", everyone(), doc(vec![paragraph("x")]), None)
        .await;
    MapFixture {
        universe,
        map,
        open_group,
        dm_group,
        floor,
        overlay,
        page,
    }
}

async fn map_part_json(w: &McpWorld, map: Uuid, key: &str, id: Uuid, cookie: &str) -> Value {
    let view = w.world.map_view(map, cookie).await.expect("the map is visible");
    view[key]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["id"] == json!(id))
        .cloned()
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn map_tools_add_dm_only_pins_and_areas_with_lore_markdown() {
    let w = McpWorld::new().await;
    let write = w.dm_write().await;
    let f = map_fixture(&w).await;
    let before_a = w.world.map_view(f.map, &w.world.a.cookie).await.unwrap();
    let pin = w
        .tool(
            &write,
            "create_pin",
            json!({
                "mapId": f.map, "x": 10, "y": 20, "label": "  zqagentpinzq ", "icon": "castle", "color": "wax",
                "description": format!("Watch the **gate** and [[Tower|page:{}]] and [docs](https://example.com).", f.page),
                "link": {"page": f.page}, "groupId": f.open_group, "floorId": f.floor
            }),
        )
        .await;
    assert!(!pin.is_error, "{}", pin.text);
    let pin_id = id_of(&pin);
    assert!(
        pin.text.contains("zqagentpinzq") && pin.text.contains("Audience set: dm"),
        "{}",
        pin.text
    );
    assert_eq!(pin.structured.as_ref().unwrap()["label"], "zqagentpinzq");
    let area = w
        .tool(
            &write,
            "create_area",
            json!({
                "mapId": f.map, "label": "zqagentareazq", "color": "moss",
                "shape": {"kind": "polygon", "points": [{"x": 1, "y": 1}, {"x": 50, "y": 1}, {"x": 20, "y": 40}]},
                "description": "A *marsh*.", "groupId": f.dm_group
            }),
        )
        .await;
    assert!(!area.is_error, "{}", area.text);
    let area_id = id_of(&area);
    for shape in [
        json!({"kind": "rectangle", "x": 5, "y": 5, "width": 20, "height": 10}),
        json!({"kind": "circle", "x": 100, "y": 100, "radius": 15}),
    ] {
        let more = w
            .tool(
                &write,
                "create_area",
                json!({"mapId": f.map, "label": "shape", "shape": shape}),
            )
            .await;
        assert!(!more.is_error, "{}", more.text);
    }
    // Players see exactly what they saw before; the DM sees DM-only parts.
    for cookie in [&w.world.a.cookie, &w.world.b.cookie] {
        let view = w.world.map_view(f.map, cookie).await.unwrap();
        let text = view.to_string();
        assert!(!text.contains("zqagent") && !text.contains("shape"), "{text}");
    }
    assert_eq!(
        w.world.map_view(f.map, &w.world.a.cookie).await.unwrap(),
        before_a
    );
    let dm_pin = map_part_json(&w, f.map, "pins", pin_id, &w.world.dm.cookie).await;
    assert_eq!(dm_pin["dm"]["audience"]["kind"], "dm");
    assert_eq!(dm_pin["icon"], "castle");
    assert_eq!(dm_pin["linkPage"]["id"], json!(f.page));
    assert_eq!(dm_pin["floorId"], json!(f.floor));
    let dm_area = map_part_json(&w, f.map, "areas", area_id, &w.world.dm.cookie).await;
    assert_eq!(dm_area["dm"]["audience"]["kind"], "dm");
    // The description is stored as a document with the mention and the link.
    let stored = dm_pin["description"].to_string();
    assert!(stored.contains("zq") || stored.contains("Tower"), "{stored}");
    assert!(
        stored.contains("https://example.com") && stored.contains("bold"),
        "{stored}"
    );
    // get_map now prints the ids the tools take, for the DM only.
    let read = w.tool(&w.dm, "get_map", json!({"mapId": f.map})).await;
    for id in [pin_id, area_id, f.open_group, f.dm_group, f.floor, f.overlay] {
        assert!(read.text.contains(&id.to_string()), "{id}: {}", read.text);
    }
    let player_read = w.tool(&w.a, "get_map", json!({"mapId": f.map})).await;
    assert!(
        !player_read.text.contains(&f.open_group.to_string()),
        "{}",
        player_read.text
    );
    // Every icon and colour is accepted.
    for icon in loreforge_domain::maps::PinIcon::ALL {
        let made = w
            .tool(
                &write,
                "create_pin",
                json!({"mapId": f.map, "x": 1, "y": 1, "label": "i", "icon": icon.key()}),
            )
            .await;
        assert!(!made.is_error, "{}: {}", icon.key(), made.text);
    }
    for color in loreforge_domain::maps::PinColor::ALL {
        let made = w
            .tool(
                &write,
                "create_pin",
                json!({"mapId": f.map, "x": 1, "y": 1, "label": "c", "color": color.key()}),
            )
            .await;
        assert!(!made.is_error, "{}: {}", color.key(), made.text);
    }
}

#[tokio::test]
async fn map_tool_arguments_are_checked_like_the_rest_api_checks_them() {
    let w = McpWorld::new().await;
    let write = w.dm_write().await;
    let f = map_fixture(&w).await;
    let bare = w.world.map(f.universe, "Bare", everyone()).await;
    let other = w.world.map(f.universe, "Other", everyone()).await;
    w.world.map_image(other, 50, 50, 5).await;
    let foreign_group = w
        .world
        .map_part(other, "groups", json!({"name": "Elsewhere"}))
        .await;
    let base = json!({"mapId": f.map, "x": 10, "y": 10, "label": "p"});
    let with = |extra: Value| {
        let mut args = base.clone();
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        args
    };
    let cases = [
        (with(json!({"description": "## Heading"})), "description"),
        (
            with(json!({"description": ":::secret{audience=\"dm\"}\nx\n:::"})),
            "description",
        ),
        (with(json!({"description": "- a list"})), "description"),
        (with(json!({"x": 9999})), "invalid_position"),
        (with(json!({"label": "  "})), "invalid_pin_label"),
        (with(json!({"floorId": f.overlay})), "invalid_floor"),
        (with(json!({"groupId": foreign_group})), "invalid_group"),
        (with(json!({"link": {"page": Uuid::now_v7()}})), "invalid_link"),
        (with(json!({"link": {"map": f.map}})), "invalid_link"),
        (with(json!({"icon": "nope"})), "Invalid arguments"),
        (
            with(json!({"audience": {"kind": "allPlayers"}})),
            "Invalid arguments",
        ),
        (with(json!({"viewAs": Uuid::now_v7()})), "Invalid arguments"),
        (with(json!({"mapId": bare})), "map_has_no_image"),
    ];
    for (args, expect) in cases {
        let result = w.tool(&write, "create_pin", args.clone()).await;
        assert!(
            result.is_error && result.text.contains(expect),
            "{args}: {}",
            result.text
        );
    }
    let bad_shape = w
        .tool(
            &write,
            "create_area",
            json!({"mapId": f.map, "label": "a", "shape": {"kind": "polygon", "points": [{"x": 1, "y": 1}, {"x": 2, "y": 2}]}}),
        )
        .await;
    assert!(
        bad_shape.is_error && bad_shape.text.contains("invalid_shape"),
        "{}",
        bad_shape.text
    );
    let off_image = w
        .tool(
            &write,
            "create_area",
            json!({"mapId": f.map, "label": "a", "shape": {"kind": "circle", "x": 290, "y": 190, "radius": 50}}),
        )
        .await;
    assert!(off_image.is_error, "{}", off_image.text);
    // Hidden and missing ids answer alike; nothing to change is an error.
    let random = w
        .tool(&write, "create_pin", with(json!({"mapId": Uuid::now_v7()})))
        .await;
    let missing_pin = w
        .tool(&write, "update_pin", json!({"pinId": Uuid::now_v7(), "x": 1}))
        .await;
    let missing_area = w
        .tool(
            &write,
            "update_area",
            json!({"areaId": Uuid::now_v7(), "label": "z"}),
        )
        .await;
    assert!(
        random.is_error && random.text.starts_with("Not found"),
        "{}",
        random.text
    );
    assert_eq!(random.text, missing_pin.text);
    assert_eq!(random.text, missing_area.text);
    let pin = id_of(&w.tool(&write, "create_pin", base.clone()).await);
    let empty = w.tool(&write, "update_pin", json!({"pinId": pin})).await;
    assert!(
        empty.is_error && empty.text.contains("at least one"),
        "{}",
        empty.text
    );
    // No map tool for read tokens, players or without the write scope.
    for token in [&w.a, &w.dm] {
        let result = call_tool(w.app(), Some(token), "create_pin", base.clone()).await;
        assert!(is_unknown_tool(&result), "{result:?}");
    }
    // Nothing the failed calls did reached the map.
    let dm = w.world.map_view(f.map, &w.world.dm.cookie).await.unwrap();
    assert_eq!(dm["pins"].as_array().unwrap().len(), 1, "{dm}");
    assert!(dm["areas"].as_array().is_none_or(Vec::is_empty), "{dm}");
}

#[tokio::test]
async fn map_updates_keep_the_rest_clear_with_null_and_match_the_rest_api() {
    let w = McpWorld::new().await;
    let write = w.dm_write().await;
    let f = map_fixture(&w).await;
    let args = json!({
        "mapId": f.map, "x": 10, "y": 20, "label": "Gate", "icon": "castle", "color": "wax",
        "description": "Old *text*.", "link": {"page": f.page}, "groupId": f.dm_group
    });
    let pin = id_of(&w.tool(&write, "create_pin", args).await);
    let moved = w
        .tool(
            &write,
            "update_pin",
            json!({"pinId": pin, "x": 30, "label": "New gate"}),
        )
        .await;
    assert!(!moved.is_error, "{}", moved.text);
    let now = map_part_json(&w, f.map, "pins", pin, &w.world.dm.cookie).await;
    assert_eq!(
        (now["x"].clone(), now["y"].clone(), now["label"].clone()),
        (json!(30.0), json!(20.0), json!("New gate"))
    );
    assert_eq!(now["icon"], "castle");
    assert_eq!(now["groupId"], json!(f.dm_group));
    assert!(now["description"].is_object() && now["linkPage"].is_object());
    let cleared = w
        .tool(
            &write,
            "update_pin",
            json!({"pinId": pin, "icon": null, "color": null, "description": null, "link": null, "groupId": null, "floorId": null}),
        )
        .await;
    assert!(!cleared.is_error, "{}", cleared.text);
    let now = map_part_json(&w, f.map, "pins", pin, &w.world.dm.cookie).await;
    for key in ["icon", "color", "description", "linkPage", "groupId", "floorId"] {
        assert!(now.get(key).is_none(), "{key}: {now}");
    }
    let bad = w.tool(&write, "update_pin", json!({"pinId": pin, "x": -4})).await;
    assert!(bad.is_error && bad.text.contains("invalid_position"));
    // The same input through REST makes the same part.
    let rest = w
        .world
        .map_part(
            f.map,
            "pins",
            json!({"x": 10, "y": 20, "label": "Gate", "icon": "castle", "color": "wax",
                   "link": {"page": f.page}, "groupId": f.dm_group,
                   "description": {"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Plain."}]}]}}),
        )
        .await;
    let tool = id_of(
        &w.tool(
            &write,
            "create_pin",
            json!({"mapId": f.map, "x": 10, "y": 20, "label": "Gate", "icon": "castle", "color": "wax",
                   "link": {"page": f.page}, "groupId": f.dm_group, "description": "Plain."}),
        )
        .await,
    );
    let mut rest_json = map_part_json(&w, f.map, "pins", rest, &w.world.dm.cookie).await;
    let mut tool_json = map_part_json(&w, f.map, "pins", tool, &w.world.dm.cookie).await;
    rest_json["id"] = Value::Null;
    tool_json["id"] = Value::Null;
    assert_eq!(rest_json, tool_json);
    // Areas: replace the shape and clear the description.
    let area = id_of(
        &w.tool(
            &write,
            "create_area",
            json!({"mapId": f.map, "label": "Marsh", "shape": {"kind": "circle", "x": 50, "y": 50, "radius": 10}, "description": "Wet."}),
        )
        .await,
    );
    let changed = w
        .tool(
            &write,
            "update_area",
            json!({"areaId": area, "shape": {"kind": "rectangle", "x": 1, "y": 1, "width": 9, "height": 9}, "description": null, "color": "moss"}),
        )
        .await;
    assert!(!changed.is_error, "{}", changed.text);
    let now = map_part_json(&w, f.map, "areas", area, &w.world.dm.cookie).await;
    assert_eq!(now["shape"]["kind"], "rectangle");
    assert!(now.get("description").is_none());
    assert_eq!(now["color"], "moss");
}

#[tokio::test]
async fn a_write_only_token_leaves_what_players_see_on_a_map_alone() {
    let w = McpWorld::new().await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let f = map_fixture(&w).await;
    let dm = &w.world.dm.cookie;
    // A pin and an area players can see, one revealed but held back by the DM-only group, and one
    // DM-only pin in the open group.
    let patch = |uri: String, body: Value| {
        let w = &w;
        async move {
            let response = w
                .app()
                .call(Method::PATCH, &uri, Some(&w.world.dm.cookie), Some(body))
                .await;
            assert!(response.status().is_success(), "{uri}");
        }
    };
    let visible = w
        .world
        .map_part(
            f.map,
            "pins",
            json!({"x": 5, "y": 5, "label": "zqseenpinzq", "audience": everyone()}),
        )
        .await;
    let held = w
        .world
        .map_part(
            f.map,
            "pins",
            json!({"x": 6, "y": 6, "label": "zqheldpinzq", "audience": everyone(), "groupId": f.dm_group}),
        )
        .await;
    let hidden = w
        .world
        .map_part(
            f.map,
            "pins",
            json!({"x": 7, "y": 7, "label": "zqdmpinzq", "groupId": f.open_group}),
        )
        .await;
    let seen_area = w
        .world
        .map_part(
            f.map,
            "areas",
            json!({"shape": {"kind": "circle", "x": 50, "y": 50, "radius": 10}, "label": "zqseenareazq", "audience": everyone()}),
        )
        .await;
    let _ = (&patch, dm);
    let seen_before = w.world.map_view(f.map, &w.world.a.cookie).await.unwrap();

    // Changing a part players see, in any way, is refused; so is showing one by moving it.
    for (tool, args) in [
        ("update_pin", json!({"pinId": visible, "label": "renamed"})),
        ("update_pin", json!({"pinId": visible, "x": 40})),
        ("update_pin", json!({"pinId": visible, "description": "text"})),
        ("update_pin", json!({"pinId": visible, "groupId": f.dm_group})),
        ("update_pin", json!({"pinId": held, "groupId": f.open_group})),
        ("update_pin", json!({"pinId": held, "groupId": null})),
        ("update_area", json!({"areaId": seen_area, "label": "renamed"})),
        (
            "update_area",
            json!({"areaId": seen_area, "shape": {"kind": "circle", "x": 60, "y": 60, "radius": 5}}),
        ),
    ] {
        let refused = w.tool(&write, tool, args.clone()).await;
        assert!(
            refused.is_error && refused.text.contains("publish scope"),
            "{tool} {args}: {}",
            refused.text
        );
    }
    assert_eq!(
        w.world.map_view(f.map, &w.world.a.cookie).await.unwrap(),
        seen_before
    );
    // A DM-only pin is the agent's to edit, also into another DM-only place; a held-back one can
    // still be edited while it stays held back.
    for (tool, args) in [
        ("update_pin", json!({"pinId": hidden, "label": "renamed", "x": 8})),
        ("update_pin", json!({"pinId": hidden, "groupId": f.dm_group})),
        ("update_pin", json!({"pinId": held, "label": "held, renamed"})),
        (
            "update_pin",
            json!({"pinId": held, "groupId": f.dm_group, "floorId": f.floor}),
        ),
    ] {
        let done = w.tool(&write, tool, args.clone()).await;
        assert!(!done.is_error, "{tool} {args}: {}", done.text);
    }
    // A DM-only pin stays hidden in a visible group, so that is fine too.
    let moved = w
        .tool(
            &write,
            "update_pin",
            json!({"pinId": hidden, "groupId": f.open_group}),
        )
        .await;
    assert!(!moved.is_error, "{}", moved.text);
    // New parts are DM-only wherever they are put.
    let created = w
        .tool(
            &write,
            "create_pin",
            json!({"mapId": f.map, "x": 3, "y": 3, "label": "zqnewpinzq", "groupId": f.open_group}),
        )
        .await;
    assert!(!created.is_error, "{}", created.text);
    let a_text = w
        .world
        .map_view(f.map, &w.world.a.cookie)
        .await
        .unwrap()
        .to_string();
    assert!(
        !a_text.contains("zqnewpinzq") && !a_text.contains("zqdmpinzq") && !a_text.contains("renamed"),
        "{a_text}"
    );
    // With the publish scope the same edit goes through.
    let allowed = w
        .tool(
            &publish,
            "update_pin",
            json!({"pinId": visible, "label": "renamed"}),
        )
        .await;
    assert!(!allowed.is_error, "{}", allowed.text);
    let a_text = w
        .world
        .map_view(f.map, &w.world.a.cookie)
        .await
        .unwrap()
        .to_string();
    assert!(
        a_text.contains("renamed") && !a_text.contains("zqseenpinzq"),
        "{a_text}"
    );
}

#[tokio::test]
async fn a_write_only_edit_of_a_part_held_back_by_its_group_is_not_shown_when_the_group_is_revealed() {
    let w = McpWorld::new().await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let f = map_fixture(&w).await;
    let pin = w
        .world
        .map_part(
            f.map,
            "pins",
            json!({"x": 6, "y": 6, "label": "zqheldpinzq", "audience": everyone(), "groupId": f.dm_group}),
        )
        .await;
    let area = w
        .world
        .map_part(
            f.map,
            "areas",
            json!({"shape": {"kind": "circle", "x": 50, "y": 50, "radius": 10}, "label": "zqheldareazq", "audience": everyone(), "groupId": f.dm_group}),
        )
        .await;
    let edited = w
        .tool(
            &write,
            "update_pin",
            json!({"pinId": pin, "label": "zqagentpinzq"}),
        )
        .await;
    assert!(!edited.is_error, "{}", edited.text);
    let edited = w
        .tool(
            &write,
            "update_area",
            json!({"areaId": area, "label": "zqagentareazq"}),
        )
        .await;
    assert!(!edited.is_error, "{}", edited.text);
    // The edit took the parts' own audience back to the DM's.
    for (key, id) in [("pins", pin), ("areas", area)] {
        let part = map_part_json(&w, f.map, key, id, &w.world.dm.cookie).await;
        assert_eq!(part["dm"]["audience"]["kind"], "dm", "{key}: {part}");
    }
    let revealed = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "pinGroup", "pinGroupId": f.dm_group, "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!revealed.is_error, "{}", revealed.text);
    let a_text = w
        .world
        .map_view(f.map, &w.world.a.cookie)
        .await
        .unwrap()
        .to_string();
    assert!(
        !a_text.contains("zqagentpinzq") && !a_text.contains("zqagentareazq"),
        "{a_text}"
    );
}

#[tokio::test]
async fn a_write_only_token_cannot_reveal_a_part_by_moving_it_out_of_a_dm_only_group_or_floor() {
    let w = McpWorld::new().await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let f = map_fixture(&w).await;
    let open_floor = w
        .world
        .map_part(
            f.map,
            "layers",
            json!({"kind": "floor", "name": "Attic", "audience": everyone()}),
        )
        .await;
    let circle = json!({"kind": "circle", "x": 50, "y": 50, "radius": 10});
    let area =
        |label: &str| json!({"shape": circle, "label": label, "audience": everyone(), "groupId": f.dm_group});
    let area_out = w.world.map_part(f.map, "areas", area("zqareaoutzq")).await;
    let area_in = w.world.map_part(f.map, "areas", area("zqareainzq")).await;
    let area_pub = w.world.map_part(f.map, "areas", area("zqareapubzq")).await;
    let pin =
        |label: &str| json!({"x": 5, "y": 5, "label": label, "audience": everyone(), "floorId": f.floor});
    let pin_null = w.world.map_part(f.map, "pins", pin("zqpinnullzq")).await;
    let pin_other = w.world.map_part(f.map, "pins", pin("zqpinotherzq")).await;
    let pin_pub = w.world.map_part(f.map, "pins", pin("zqpinpubzq")).await;
    let players_see = |label: &'static str| {
        let w = &w;
        let map = f.map;
        async move {
            w.world
                .map_view(map, &w.world.a.cookie)
                .await
                .unwrap()
                .to_string()
                .contains(label)
        }
    };
    for label in ["zqareaoutzq", "zqareainzq", "zqpinnullzq", "zqpinotherzq"] {
        assert!(!players_see(label).await, "{label}");
    }
    let seen_before = w.world.map_view(f.map, &w.world.a.cookie).await.unwrap();
    let dm = &w.world.dm.cookie;
    // Moving a part out of the DM-only group or floor that held it back would show it.
    for (tool, args) in [
        ("update_area", json!({"areaId": area_out, "groupId": null})),
        ("update_area", json!({"areaId": area_in, "groupId": f.open_group})),
        ("update_pin", json!({"pinId": pin_null, "floorId": null})),
        ("update_pin", json!({"pinId": pin_other, "floorId": open_floor})),
    ] {
        let refused = w.tool(&write, tool, args.clone()).await;
        assert!(
            refused.is_error && refused.text.contains("publish scope"),
            "{tool} {args}: {}",
            refused.text
        );
    }
    // Nothing moved: not for the DM, not for the players.
    let stored = |key: &'static str, id: Uuid| {
        let w = &w;
        let map = f.map;
        async move { map_part_json(w, map, key, id, &w.world.dm.cookie).await }
    };
    assert_eq!(stored("areas", area_out).await["groupId"], json!(f.dm_group));
    assert_eq!(stored("areas", area_in).await["groupId"], json!(f.dm_group));
    assert_eq!(stored("pins", pin_null).await["floorId"], json!(f.floor));
    assert_eq!(stored("pins", pin_other).await["floorId"], json!(f.floor));
    assert_eq!(
        w.world.map_view(f.map, &w.world.a.cookie).await.unwrap(),
        seen_before
    );
    let _ = dm;
    // Staying held back is fine, and so is a label change on a part that stays hidden.
    for (tool, args) in [
        (
            "update_area",
            json!({"areaId": area_out, "label": "zqareaoutzq renamed"}),
        ),
        (
            "update_pin",
            json!({"pinId": pin_null, "floorId": f.floor, "x": 9}),
        ),
    ] {
        let done = w.tool(&write, tool, args.clone()).await;
        assert!(!done.is_error, "{tool} {args}: {}", done.text);
    }
    // With the publish scope the same moves show the parts.
    let freed = w
        .tool(
            &publish,
            "update_area",
            json!({"areaId": area_pub, "groupId": null}),
        )
        .await;
    assert!(!freed.is_error, "{}", freed.text);
    assert!(players_see("zqareapubzq").await);
    let freed = w
        .tool(
            &publish,
            "update_pin",
            json!({"pinId": pin_pub, "floorId": open_floor}),
        )
        .await;
    assert!(!freed.is_error, "{}", freed.text);
    assert!(players_see("zqpinpubzq").await);
    let freed = w
        .tool(
            &publish,
            "update_pin",
            json!({"pinId": pin_other, "floorId": null}),
        )
        .await;
    assert!(!freed.is_error, "{}", freed.text);
    assert!(players_see("zqpinotherzq").await);
}

#[tokio::test]
async fn a_write_only_token_may_edit_parts_players_cannot_see_before_or_after_on_a_hidden_map_or_universe() {
    let w = McpWorld::new().await;
    let write = w.dm_write().await;
    let f = map_fixture(&w).await;
    let hidden_universe = w.world.universe("Underdark", dm_only()).await;
    let hidden_maps = [
        (
            "DM-only map",
            w.world.map(f.universe, "Secret vale", dm_only()).await,
        ),
        (
            "DM-only universe",
            w.world.map(hidden_universe, "Deep vale", everyone()).await,
        ),
    ];
    for (what, map) in hidden_maps {
        w.world.map_image(map, 300, 200, 7).await;
        let group = w
            .world
            .map_part(map, "groups", json!({"name": "Places", "audience": everyone()}))
            .await;
        let floor = w
            .world
            .map_part(
                map,
                "layers",
                json!({"kind": "floor", "name": "Cellar", "audience": everyone()}),
            )
            .await;
        let pin = w
            .world
            .map_part(
                map,
                "pins",
                json!({"x": 5, "y": 5, "label": "zqdeeppinzq", "audience": everyone(), "floorId": floor}),
            )
            .await;
        let area = w
            .world
            .map_part(
                map,
                "areas",
                json!({"shape": {"kind": "circle", "x": 50, "y": 50, "radius": 10}, "label": "zqdeepareazq",
                       "audience": everyone(), "groupId": group}),
            )
            .await;
        assert!(w.world.map_view(map, &w.world.a.cookie).await.is_none(), "{what}");
        for (tool, args) in [
            ("update_pin", json!({"pinId": pin, "label": "renamed", "x": 8})),
            (
                "update_pin",
                json!({"pinId": pin, "floorId": null, "groupId": group}),
            ),
            ("update_area", json!({"areaId": area, "label": "renamed"})),
            ("update_area", json!({"areaId": area, "groupId": null})),
        ] {
            let done = w.tool(&write, tool, args.clone()).await;
            assert!(!done.is_error, "{what}: {tool} {args}: {}", done.text);
        }
        let now = map_part_json(&w, map, "pins", pin, &w.world.dm.cookie).await;
        assert_eq!(now["label"], "renamed", "{what}");
        assert!(now.get("floorId").is_none(), "{what}: {now}");
        assert!(w.world.map_view(map, &w.world.a.cookie).await.is_none(), "{what}");
    }
}

#[tokio::test]
async fn list_still_hidden_hints_retarget_set_audience_for_every_kind_of_row() {
    let w = McpWorld::new().await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let mira = w
        .world
        .typed_page(universe, "character", "Mira", everyone(), json!({}), None)
        .await;
    let tobin = w
        .world
        .typed_page(universe, "character", "Tobin", everyone(), json!({}), None)
        .await;
    let page = w
        .world
        .page(
            universe,
            "Gate",
            everyone(),
            doc(vec![paragraph(OPEN_TEXT), secret(dm_only(), "zqbodyblockzq")]),
            None,
        )
        .await;
    let made = w
        .tool(
            &publish,
            "create_relation",
            json!({"sourcePageId": mira, "targetPageId": tobin, "kind": "friendOf",
                   "descriptor": "zqrelationzq", "notes": {"reason": "zqnotezq"}}),
        )
        .await;
    assert!(!made.is_error, "{}", made.text);
    let f = map_fixture(&w).await;
    let pin = w
        .world
        .map_part(f.map, "pins", json!({"x": 5, "y": 5, "label": "zqhintpinzq"}))
        .await;
    // Every row, listed afresh each time, is shown with the arguments it carries and then gone.
    // A row is told apart by kind, id and (for a note) which note.
    async fn rows(w: &McpWorld, write: &str, args: Value) -> Vec<Value> {
        let mut args = args;
        args["format"] = json!("json");
        let listed = w.tool(write, "list_still_hidden", args).await;
        assert!(!listed.is_error, "{}", listed.text);
        listed.structured.as_ref().unwrap()["entries"]
            .as_array()
            .unwrap()
            .clone()
    }
    fn key(row: &Value) -> (String, String, String) {
        (
            row["kind"].as_str().unwrap().to_owned(),
            row["id"].as_str().unwrap().to_owned(),
            row["setAudience"]["note"].as_str().unwrap_or_default().to_owned(),
        )
    }
    let cases = [
        ("secretBlock", json!({"pageId": page})),
        ("relation", json!({"pageId": mira})),
        ("relationNote", json!({"pageId": mira})),
        ("pin", json!({"mapId": f.map})),
        ("layer", json!({"mapId": f.map})),
    ];
    for (kind, list_args) in cases {
        let before = rows(&w, &write, list_args.clone()).await;
        let row = before
            .iter()
            .find(|row| row["kind"] == kind)
            .unwrap_or_else(|| panic!("no {kind} row in {before:?}"))
            .clone();
        if kind == "pin" {
            assert_eq!(row["id"], json!(pin));
        }
        let mut args = row["setAudience"].clone();
        args["audience"] = json!({"kind": "allPlayers"});
        let shown = w.tool(&publish, "set_audience", args.clone()).await;
        assert!(!shown.is_error, "{kind} {args}: {}", shown.text);
        assert_eq!(shown.structured.as_ref().unwrap()["changed"], true, "{kind}");
        let after = rows(&w, &write, list_args).await;
        assert!(
            !after.iter().any(|candidate| key(candidate) == key(&row)),
            "{kind} is still listed: {after:?}"
        );
    }
    // What the rows opened is now what players read.
    let gate = player_text(&w, page).await;
    assert!(gate.contains("zqbodyblockzq"), "{gate}");
    let seen = player_text(&w, mira).await;
    assert!(
        seen.contains("zqrelationzq") && seen.contains("zqnotezq"),
        "{seen}"
    );
    let map = w
        .world
        .map_view(f.map, &w.world.a.cookie)
        .await
        .unwrap()
        .to_string();
    assert!(map.contains("zqhintpinzq") && map.contains("Cellar"), "{map}");
}

#[tokio::test]
async fn narrowed_by_names_the_universe_page_field_and_floor_that_cut_a_change() {
    let w = McpWorld::new().await;
    let publish = w.dm_publish().await;
    let all = json!({"kind": "allPlayers"});
    // Universe: a page shown inside a DM-only universe.
    let hidden_universe = w.world.universe("Underdark", dm_only()).await;
    let page = w
        .world
        .page(
            hidden_universe,
            "Gate",
            dm_only(),
            doc(vec![paragraph("x")]),
            None,
        )
        .await;
    let shown = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "page", "pageId": page, "version": 1, "audience": all}),
        )
        .await;
    assert!(!shown.is_error, "{}", shown.text);
    assert_eq!(audience_kind(&shown, "narrowedBy"), json!(["universe"]));
    // Page: a section of a DM-only page.
    let universe = w.world.universe("Faerun", everyone()).await;
    let dm_page = w
        .world
        .typed_page(
            universe,
            "character",
            "Mira",
            dm_only(),
            json!({"appearance": {"physicalCondition": {"value": doc(vec![paragraph("x")])}}}),
            None,
        )
        .await;
    let section = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "field", "pageId": dm_page, "version": w.world.version(dm_page).await,
                   "group": "appearance", "field": "physicalCondition", "audience": all}),
        )
        .await;
    assert!(!section.is_error, "{}", section.text);
    assert_eq!(audience_kind(&section, "narrowedBy"), json!(["page"]));
    // Field: a secret block shown inside a DM-only field.
    let sheet = w
        .world
        .typed_page(
            universe,
            "character",
            "Tobin",
            everyone(),
            json!({"appearance": {"physicalCondition": {"audience": dm_only(),
                "value": doc(vec![paragraph("x"), secret(dm_only(), "zqfieldblockzq")])}}}),
            None,
        )
        .await;
    let view = w.world.view(sheet, &w.world.dm.cookie).await.unwrap();
    let block = view["dm"]["secretBlocks"][0]["id"].as_str().unwrap().to_owned();
    let inner = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "secretBlock", "pageId": sheet, "version": w.world.version(sheet).await,
                   "secretBlockId": block, "audience": all}),
        )
        .await;
    assert!(!inner.is_error, "{}", inner.text);
    assert_eq!(audience_kind(&inner, "narrowedBy"), json!(["field"]));
    // Floor: a pin shown on a DM-only floor.
    let f = map_fixture(&w).await;
    let pin = w
        .world
        .map_part(
            f.map,
            "pins",
            json!({"x": 5, "y": 5, "label": "p", "floorId": f.floor}),
        )
        .await;
    let on_floor = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "pin", "pinIds": [pin], "audience": all}),
        )
        .await;
    assert!(!on_floor.is_error, "{}", on_floor.text);
    assert_eq!(audience_kind(&on_floor, "narrowedBy"), json!(["floor"]));
}

#[tokio::test]
async fn many_tokens_of_one_account_share_one_allowance() {
    let quota = Quota::per_hour(NonZeroU32::new(1).unwrap()).allow_burst(NonZeroU32::new(3).unwrap());
    let w = McpWorld::with_limits(RateLimitConfig {
        per_token_owner: quota,
        ..RateLimitConfig::relaxed()
    })
    .await;
    let second = mint(w.app(), &w.world.a, "full").await;
    let third = mint(w.app(), &w.world.a, "full").await;
    assert_eq!(w.tool(&w.a, "whoami", json!({})).await.status, StatusCode::OK);
    assert_eq!(w.tool(&second, "whoami", json!({})).await.status, StatusCode::OK);
    assert_eq!(w.tool(&third, "whoami", json!({})).await.status, StatusCode::OK);
    // A fourth call on a fresh token is out of the account's allowance.
    let fourth = mint(w.app(), &w.world.a, "full").await;
    assert_eq!(
        w.tool(&fourth, "whoami", json!({})).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    // Another account is unaffected.
    assert_eq!(w.tool(&w.b, "whoami", json!({})).await.status, StatusCode::OK);
}

#[tokio::test]
async fn a_linked_page_that_does_not_read_back_is_left_out_of_the_graph() {
    let w = McpWorld::new().await;
    let world = &w.world;
    let universe = world.universe("Zq Realm", everyone()).await;
    let broken = world
        .page(universe, "Zq Broken", everyone(), doc(vec![paragraph("x")]), None)
        .await;
    let healthy = world
        .page(
            universe,
            "Zq Healthy",
            everyone(),
            doc(vec![paragraph("y")]),
            None,
        )
        .await;
    let root = world
        .page(
            universe,
            "Zq Start",
            everyone(),
            doc(vec![mention(broken, "Zq Broken"), mention(healthy, "Zq Healthy")]),
            None,
        )
        .await;
    world.app.drain().await;
    // The stored body no longer reads back (an allowlist tightened in an upgrade, say).
    sqlx::query("UPDATE pages SET body = '[1]' WHERE id = ?")
        .bind(broken)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    for token in [&w.a, &w.dm] {
        let explored = w
            .tool(token, "explore_links", json!({"pageId": root, "depth": 2}))
            .await;
        assert!(!explored.is_error, "{}", explored.text);
        assert!(explored.text.contains("Zq Healthy"), "{}", explored.text);
        let found = w
            .tool(
                token,
                "find_connection",
                json!({"fromPageId": root, "toPageId": healthy}),
            )
            .await;
        assert!(!found.is_error, "{}", found.text);
    }
}

#[tokio::test]
async fn a_first_sheet_value_is_pinned_dm_only_so_a_reveal_shows_nothing_unreviewed() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let page = w
        .world
        .typed_page(universe, "site", "Zqdraft", dm_only(), json!({}), None)
        .await;
    let version = w.world.version(page).await;
    let set = w
        .tool(
            &write,
            "set_sheet_fields",
            json!({"pageId": page, "version": version, "fields": [
                {"group": "quickFacts", "field": "population", "value": "zqinjected 999"}
            ]}),
        )
        .await;
    assert!(!set.is_error, "{}", set.text);
    let version = page_version(&set);
    let revealed = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "page", "pageId": page, "version": version, "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!revealed.is_error, "{}", revealed.text);
    let player = w.world.view(page, &w.world.a.cookie).await.unwrap();
    assert!(!player.to_string().contains("zqinjected"), "{player}");
    assert!(dm_page(&w, page).await.to_string().contains("zqinjected"));
}

#[tokio::test]
async fn overwriting_a_relation_note_pins_it_dm_only_so_a_reveal_shows_nothing_unreviewed() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let mira = w
        .world
        .typed_page(universe, "character", "Mira", everyone(), json!({}), None)
        .await;
    let tobin = w
        .world
        .typed_page(universe, "character", "Tobin", everyone(), json!({}), None)
        .await;
    let made = w
        .tool(
            &write,
            "create_relation",
            json!({"sourcePageId": mira, "targetPageId": tobin, "kind": "friendOf",
                   "notes": {"reason": "zqfirst"}}),
        )
        .await;
    let relation = id_of(&made);
    // The DM opens the note slot to everyone while the relation is still DM-only.
    sqlx::query(
        "UPDATE relations SET notes = json_set(notes, '$.reason.audience', json('{\"kind\":\"allPlayers\"}'))",
    )
    .execute(&w.app().db.writer)
    .await
    .unwrap();
    let updated = w
        .tool(
            &write,
            "update_relation",
            json!({"relationId": relation, "version": 1, "notes": {"reason": "zqinjectednote"}}),
        )
        .await;
    assert!(!updated.is_error, "{}", updated.text);
    let revealed = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "relation", "relationId": relation, "version": 2, "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!revealed.is_error, "{}", revealed.text);
    let player = w.world.view(mira, &w.world.a.cookie).await.unwrap();
    assert!(!player.to_string().contains("zqinjectednote"), "{player}");
}

#[tokio::test]
async fn a_write_after_the_scopes_narrowed_cannot_widen_with_the_old_ones() {
    use loreforge_domain::accounts::Role;
    use loreforge_domain::agents::{AgentScopes, AgentToolSet};
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let publish = w.dm_publish().await;
    let page = w
        .world
        .page(universe, "Zqlive", everyone(), doc(vec![paragraph("x")]), None)
        .await;
    let id: Uuid = sqlx::query_scalar::<_, Uuid>("SELECT id FROM api_tokens WHERE hex(token_hash) = ?")
        .bind(hash_hex(&publish))
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    // The request authenticated with publish; the grant is then narrowed before it takes the lock.
    let stale = loreforge_server::agent::AgentActor {
        token_id: id,
        user_id: w.world.dm.id,
        role: Role::Dm,
        tool_set: AgentToolSet::Full,
        scopes: AgentScopes::from_stored(r#"["read","write","publish"]"#),
        channel: loreforge_server::agent::Channel::Token,
    };
    sqlx::query("UPDATE api_tokens SET scopes = '[\"read\",\"write\"]' WHERE id = ?")
        .bind(id)
        .execute(&w.app().db.writer)
        .await
        .unwrap();
    let args = json!({"pageId": page}).as_object().cloned();
    let result = loreforge_server::agent::call_tool(&w.app().state, &stale, "trash_page", args).await;
    assert!(
        matches!(result, Err(ref err) if err.is_publish_refusal()),
        "{result:?}"
    );
    assert!(w.world.view(page, &w.world.dm.cookie).await.is_some());
}

#[tokio::test]
async fn one_call_cannot_send_more_sheet_text_than_a_field_may_hold() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let page = w
        .world
        .typed_page(universe, "site", "Zqbig", dm_only(), json!({}), None)
        .await;
    let version = w.world.version(page).await;
    let chunk = "word ".repeat(30_000);
    let fields: Vec<Value> = ["history", "architecture", "reputation"]
        .iter()
        .map(|field| json!({"group": "common", "field": field, "value": chunk}))
        .collect();
    let result = w
        .tool(
            &write,
            "set_sheet_fields",
            json!({"pageId": page, "version": version, "fields": fields}),
        )
        .await;
    assert!(result.is_error && result.text.contains("KiB"), "{}", result.text);
}

#[tokio::test]
async fn deleting_a_relation_players_can_see_needs_the_publish_scope() {
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let publish = w.dm_publish().await;
    let mira = w
        .world
        .typed_page(universe, "character", "Mira", everyone(), json!({}), None)
        .await;
    let tobin = w
        .world
        .typed_page(universe, "character", "Tobin", everyone(), json!({}), None)
        .await;
    let made = w
        .tool(
            &write,
            "create_relation",
            json!({"sourcePageId": mira, "targetPageId": tobin, "kind": "friendOf"}),
        )
        .await;
    let relation = id_of(&made);
    let shown = w
        .tool(
            &publish,
            "set_audience",
            json!({"target": "relation", "relationId": relation, "version": 1, "audience": {"kind": "allPlayers"}}),
        )
        .await;
    assert!(!shown.is_error, "{}", shown.text);
    let refused = w
        .tool(&write, "delete_relation", json!({"relationId": relation}))
        .await;
    assert!(
        refused.is_error && refused.text.contains("publish"),
        "{}",
        refused.text
    );
    let deleted = w
        .tool(&publish, "delete_relation", json!({"relationId": relation}))
        .await;
    assert!(!deleted.is_error, "{}", deleted.text);
}

/// A build without the Sourcebooks module offers no such tool, and says nothing of it.
#[cfg(not(feature = "rag"))]
#[tokio::test]
async fn a_base_build_has_no_sourcebooks_tools() {
    let w = McpWorld::new().await;
    let (_, list) = rpc(w.app(), Some(&w.dm), "tools/list", json!({})).await;
    let listed = names(&list);
    let (_, init) = rpc(
        w.app(),
        Some(&w.dm),
        "initialize",
        json!({"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}),
    )
    .await;
    assert!(!init.to_string().contains("lookup_rules"));
    for tool in ["lookup_rules", "get_rules_entity", "ask_sourcebooks"] {
        assert!(!listed.iter().any(|name| name == tool));
        let result = w
            .tool(&w.dm, tool, json!({"q": "ash", "id": "x", "message": "x"}))
            .await;
        assert_eq!(result.protocol_error.unwrap()["message"], "Unknown tool.");
    }
}

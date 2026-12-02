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
        assert_eq!(
            header(&response, "www-authenticate"),
            Some("Bearer realm=\"Loreforge\""),
            "{name}"
        );
        assert_eq!(header(&response, "cache-control"), Some("no-store"), "{name}");
        seen.push((name, response_bytes(response).await));
    }
    for (name, one) in &seen[1..] {
        assert_eq!(*one, seen[0].1, "{name} differs from a missing token");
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
    assert!(instructions.contains("read-only") && instructions.contains("[[Label|page:<id>]]"));

    let (_, dm) = rpc(w.app(), Some(&w.dm), "tools/list", json!({})).await;
    let (_, player) = rpc(w.app(), Some(&w.a), "tools/list", json!({})).await;
    assert_eq!(names(&dm), ["whoami", "list_universes", "get_page", "search"]);
    assert_eq!(names(&player), names(&dm));
    for tool in dm["result"]["tools"].as_array().unwrap() {
        let hints = &tool["annotations"];
        assert_eq!(hints["readOnlyHint"], true);
        assert_eq!(hints["destructiveHint"], false);
        assert_eq!(hints["openWorldHint"], false);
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
    assert_eq!(names(&list), ["get_page", "search"]);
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
    // Setting the world up (sign-ins and invites) spends some of the same allowance.
    let quota = Quota::per_hour(NonZeroU32::new(1).unwrap()).allow_burst(NonZeroU32::new(12).unwrap());
    let w = McpWorld::with_limits(RateLimitConfig {
        per_ip: quota,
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
    assert!(limited && refused > 0, "{refused} refusals before the limit");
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
    assert_eq!(after, missing);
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
    assert_eq!(tools.len(), 4);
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

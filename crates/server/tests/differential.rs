//! Differential suites (SPEC §4, §11), on the leak-canary fixture:
//! - probes: a hidden object and a missing one answer byte-identically;
//! - view-as parity: a DM viewing as player A gets exactly A's responses;
//! - invisible mutations: changes a player can't see leave every one of their responses
//!   byte-identical;
//! - key denylist: player responses never carry DM-only fields.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::Method;
use common::canary::{Fixture, Who, transcript};
use common::{dm_only, doc, everyone, mention, only, paragraph};
use serde_json::{Value, json};

#[tokio::test]
async fn hidden_and_missing_objects_answer_identically() {
    let fixture = Fixture::new().await;
    let ids = &fixture.ids;
    let hidden_from_a = vec![
        ids.universe_dm,
        ids.page_dm,
        ids.page_trashed,
        ids.page_in_dm_universe,
        // Images: on a DM-only page, in a DM-only block, used nowhere, on a trashed page.
        ids.asset_page_dm,
        ids.asset_secret_dm,
        ids.asset_unused,
        ids.asset_trashed,
    ];
    let mut hidden_from_b = hidden_from_a.clone();
    hidden_from_b.extend([
        ids.universe_a,
        ids.page_a,
        ids.page_in_a_universe,
        ids.asset_page_a,
        ids.asset_secret_a,
        ids.asset_universe_a,
    ]);
    // Maps and map images: hidden by universe, map or layer.
    let mut hidden_from_a = hidden_from_a;
    for (id, entitled) in &ids.map_probes {
        if !entitled.contains(&Who::PlayerA) {
            hidden_from_a.push(*id);
        }
        if !entitled.contains(&Who::PlayerB) {
            hidden_from_b.push(*id);
        }
    }
    let unknown = ids.unknown.to_string();
    for (cookie, hidden_ids) in [
        (fixture.world.a.cookie.clone(), hidden_from_a),
        (fixture.world.b.cookie.clone(), hidden_from_b),
    ] {
        for (_, uri) in fixture.get_requests() {
            if !uri.contains(&unknown) {
                continue;
            }
            let missing = transcript(fixture.request(&uri, Some(&cookie), None, None).await).await;
            for hidden in &hidden_ids {
                let probe = uri.replace(&unknown, &hidden.to_string());
                let answer = transcript(fixture.request(&probe, Some(&cookie), None, None).await).await;
                assert_eq!(answer, missing, "{probe} differs from {uri}");
            }
        }
    }
}

#[tokio::test]
async fn viewing_as_a_player_matches_that_player_exactly() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    for (operation, uri) in fixture.get_requests() {
        // The session's own account is the one thing that stays the DM's.
        if operation == "getMe" {
            continue;
        }
        for player in [&world.a, &world.b] {
            let as_player = transcript(fixture.request(&uri, Some(&player.cookie), None, None).await).await;
            let viewing_as = transcript(
                fixture
                    .request(&uri, Some(&world.dm.cookie), Some(player.id), None)
                    .await,
            )
            .await;
            assert_eq!(viewing_as, as_player, "{uri} as {}", player.username);
        }
    }
}

#[tokio::test]
async fn changes_a_player_cannot_see_leave_their_responses_untouched() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    let ids = &fixture.ids;
    let before = fixture.transcripts(Some(&world.b.cookie), None).await;

    // Rewrite what only A and DMs see on the open page; B's secret and the rest stay the same.
    let open = world
        .app
        .get_as(&format!("/api/v1/pages/{}", ids.page_open), &world.dm.cookie)
        .await;
    let open = common::body_json(open).await;
    let mut blocks: Vec<Value> = open["body"]["content"].as_array().unwrap().clone();
    for block in &mut blocks {
        if block["type"] == "secretBlock" && block["attrs"]["audience"] != only(&[world.b.id]) {
            block["content"] = json!([paragraph("zqrewrittenzq")]);
            block["attrs"]["label"] = json!("changed");
        }
    }
    // A new block for A that mentions a page B can see: no preview or backlink may appear for B.
    blocks.push(json!({
        "type": "secretBlock",
        "attrs": {"id": null, "audience": only(&[world.a.id]), "label": null},
        "content": [paragraph("a new secret for a"), mention(ids.page_child, "the toll house")],
    }));
    let changed = world
        .update_page(ids.page_open, json!({"body": doc(blocks)}))
        .await;
    assert_eq!(changed.status(), 200);
    world
        .update_page(
            ids.page_open,
            json!({"tags": ["Lore", "zqdmtagzq", "zqsharedtagzq", "another dm tag"]}),
        )
        .await;

    // Hidden pages change, move, narrow or go to the trash; new hidden pages mention visible ones.
    world
        .update_page(
            ids.page_dm,
            json!({"title": "Renamed", "body": doc(vec![paragraph("new body")])}),
        )
        .await;
    world
        .update_page(ids.page_dm, json!({"audience": only(&[world.a.id])}))
        .await;
    world
        .page(
            ids.universe_open,
            "Hidden newcomer",
            dm_only(),
            doc(vec![mention(ids.page_open, "the square")]),
            None,
        )
        .await;
    world
        .page(
            ids.universe_open,
            "For A",
            only(&[world.a.id]),
            doc(vec![]),
            Some(ids.page_child),
        )
        .await;
    world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{}", ids.page_a),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/universes/{}", ids.universe_dm),
            Some(&world.dm.cookie),
            Some(json!({"name": "Renamed realm", "summary": "changed"})),
        )
        .await;
    world
        .page(ids.universe_dm, "Deep secret", everyone(), doc(vec![]), None)
        .await;
    world
        .app
        .post("/api/v1/invites", Some(&world.dm.cookie), json!({}))
        .await;

    // Every sheet value B may not see changes: text, option keys, numbers, dates, accounts, and
    // the character type deciding Divine (planned in canary_sheets.rs).
    for (page, changed) in &fixture.sheet_changes {
        let response = world.update_page(*page, json!({"sheet": changed})).await;
        assert_eq!(response.status(), 200, "{}", common::body_json(response).await);
    }
    // Relations B can't see appear, change and lose notes; notes hidden from B change.
    world
        .relation(
            json!({"sourcePageId": ids.page_child, "targetPageId": ids.page_open, "kind": "enemyOf",
                         "descriptor": "a new grudge", "attitudeForward": -3}),
        )
        .await;
    world
        .relation(
            json!({"sourcePageId": ids.page_child, "targetPageId": ids.page_dm, "kind": "allyOf",
                         "audience": everyone(), "descriptor": "to a hidden page"}),
        )
        .await;
    let relations = relations_by_id(world, ids.page_open).await;
    let [dm_only_relation, a_only, hidden_end, _, notes, ..] = ids.relations[..] else {
        panic!("the fixture's relations changed")
    };
    for (id, change) in [
        (
            dm_only_relation,
            json!({"descriptor": "changed", "attitudeBackward": 3}),
        ),
        (
            a_only,
            json!({"descriptor": "changed", "attitudeForward": 1, "until": null}),
        ),
        (hidden_end, json!({"descriptor": "changed"})),
        (
            notes,
            json!({"notes": {
                "nicknames": {"value": "zqnotenicknameszq"},
                "reason": {"value": "changed", "audience": only(&[world.a.id])},
                "commonalities": {"value": "zqnotecommonalitieszq", "audience": only(&[world.b.id])},
                "acquaintances": {"value": "changed", "audience": dm_only()},
                "legalStatus": {"value": "zqnotelegalstatuszq"},
                "sharedSecrets": {"value": "changed"},
            }}),
        ),
    ] {
        let mut change = change;
        change["version"] = relations[&id]["dm"]["version"].clone();
        let response = world
            .app
            .call(
                Method::PATCH,
                &format!("/api/v1/relations/{id}"),
                Some(&world.dm.cookie),
                Some(change),
            )
            .await;
        assert_eq!(response.status(), 200, "{}", common::body_json(response).await);
    }
    // The gated relations (visible to A through their sections) change too.
    for (gated, gate) in &ids.gated_relations {
        let version = relations_by_id(world, *gate).await[gated]["dm"]["version"].clone();
        let response = world
            .app
            .call(
                Method::PATCH,
                &format!("/api/v1/relations/{gated}"),
                Some(&world.dm.cookie),
                Some(json!({"version": version, "descriptor": "changed", "attitudeForward": 2})),
            )
            .await;
        assert_eq!(response.status(), 200, "{}", common::body_json(response).await);
    }

    // Map parts B can't see change, appear, and get new images (canary_maps.rs).
    for (path, change) in &fixture.map_changes {
        let response = world
            .app
            .call(Method::PATCH, path, Some(&world.dm.cookie), Some(change.clone()))
            .await;
        assert_eq!(
            response.status(),
            200,
            "{path}: {}",
            common::body_json(response).await
        );
    }
    for (path, addition) in &fixture.map_additions {
        let response = world
            .app
            .post(path, Some(&world.dm.cookie), addition.clone())
            .await;
        assert_eq!(
            response.status(),
            201,
            "{path}: {}",
            common::body_json(response).await
        );
    }
    for (seed, path) in (500..).zip(&fixture.map_uploads) {
        world
            .map_image_at(path, &common::test_map_png(120, 80, seed))
            .await;
    }

    let after = fixture.transcripts(Some(&world.b.cookie), None).await;
    assert_eq!(before.len(), after.len());
    for (uri, text) in &before {
        assert_eq!(after.get(uri), Some(text), "{uri} changed for player B");
    }
}

/// The M7 "done when" (SPEC §12): the DM reveals a secret block to player A. The page enters A's
/// "New for you" and its text becomes findable by A, while every response B gets stays
/// byte-identical: B's feed, B's search, B's view of the page and its `updatedAt` included.
#[tokio::test]
async fn revealing_a_block_to_a_reaches_a_and_changes_nothing_for_b() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    let page = fixture.ids.page_open;
    let clock = &world.app.state.clock;
    clock.set(loreforge_server::clock::now_ms() + 60 * 60 * 1000);
    let read = world
        .app
        .call(Method::POST, "/api/v1/home/read", Some(&world.a.cookie), None)
        .await;
    assert_eq!(read.status(), 204);
    let new_for_a = |home: &Value| -> Vec<String> {
        home["feed"]["newForYou"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["page"]["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let search_a = || async {
        common::body_json(
            world
                .app
                .get_as("/api/v1/search?mode=full&q=zqsecretfordmzq", &world.a.cookie)
                .await,
        )
        .await
    };
    let home_a =
        || async { common::body_json(world.app.get_as("/api/v1/home", &world.a.cookie).await).await };
    assert!(new_for_a(&home_a().await).is_empty());
    assert_eq!(search_a().await, json!([]));
    let before = fixture.transcripts(Some(&world.b.cookie), None).await;

    // The DM reveals the DM-only block to A: an ordinary save (ADR-066).
    clock.advance(60_000);
    let open = common::body_json(
        world
            .app
            .get_as(&format!("/api/v1/pages/{page}"), &world.dm.cookie)
            .await,
    )
    .await;
    let mut blocks: Vec<Value> = open["body"]["content"].as_array().unwrap().clone();
    let revealed = blocks
        .iter_mut()
        .find(|block| block["type"] == "secretBlock" && block.to_string().contains("zqsecretfordmzq"))
        .unwrap();
    revealed["attrs"]["audience"] = only(&[world.a.id]);
    let response = world.update_page(page, json!({"body": doc(blocks)})).await;
    assert_eq!(response.status(), 200);
    world.app.drain().await;

    // A: the page is new, and the revealed text is found with a snippet.
    let home = home_a().await;
    assert_eq!(new_for_a(&home), [page.to_string()]);
    let changed = &home["feed"]["newForYou"][0]["updatedAt"];
    let view = common::body_json(
        world
            .app
            .get_as(&format!("/api/v1/pages/{page}"), &world.a.cookie)
            .await,
    )
    .await;
    assert_eq!(&view["updatedAt"], changed);
    let hits = search_a().await;
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["id"], page.to_string());
    assert!(
        hits[0]["snippet"]
            .as_str()
            .unwrap()
            .contains("\u{E000}zqsecretfordmzq\u{E001}"),
        "{hits}"
    );

    // B: nothing changed, byte for byte.
    let after = fixture.transcripts(Some(&world.b.cookie), None).await;
    assert_eq!(before.len(), after.len());
    for (uri, text) in &before {
        assert_eq!(after.get(uri), Some(text), "{uri} changed for player B");
    }
}

/// The relations on a page as the DM sees them, by id.
async fn relations_by_id(
    world: &common::World,
    page: uuid::Uuid,
) -> std::collections::HashMap<uuid::Uuid, Value> {
    let view = common::body_json(
        world
            .app
            .get_as(&format!("/api/v1/pages/{page}"), &world.dm.cookie)
            .await,
    )
    .await;
    view["relations"]
        .as_array()
        .map(|relations| {
            relations
                .iter()
                .map(|relation| {
                    (
                        relation["id"].as_str().unwrap().parse().unwrap(),
                        relation.clone(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn keys(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                out.push(key.clone());
                keys(inner, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| keys(item, out)),
        _ => {}
    }
}

#[tokio::test]
async fn player_responses_never_carry_dm_fields() {
    let fixture = Fixture::new().await;
    // `updatedAt` is allowed: what players get is their own `visible_changed_at` (SPEC §7), never
    // the raw time of the last edit; the invisible-mutation test above proves it doesn't move.
    const DENIED: &[&str] = &[
        "dm",
        "dashboard",
        "version",
        "audience",
        "effectiveAudience",
        "universeAudience",
        "createdAt",
        "createdBy",
        "updatedBy",
        "playerVisible",
        "secretBlocks",
        "stillHidden",
    ];
    for who in [&fixture.world.a, &fixture.world.b] {
        for (uri, text) in fixture.transcripts(Some(&who.cookie), None).await {
            // Health is registered non-content; its `version` is the application version.
            if uri == "/api/v1/health" {
                continue;
            }
            let Some(start) = text.find(['{', '[']) else {
                continue;
            };
            let Ok(json) = serde_json::from_str::<Value>(&text[start..]) else {
                continue;
            };
            let mut found = Vec::new();
            keys(&json, &mut found);
            let denied: Vec<&String> = found
                .iter()
                .filter(|key| DENIED.iter().any(|denied| denied.eq_ignore_ascii_case(key)))
                .collect();
            assert!(denied.is_empty(), "{uri} sends {denied:?} to a player");
            assert!(
                !text.contains("secretblock"),
                "{uri} sends a secret-block wrapper to a player"
            );
        }
    }
}

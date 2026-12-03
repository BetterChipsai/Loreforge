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
use common::{World, dm_only, doc, everyone, mention, only, paragraph};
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
        // The session's own account (and its own agent tokens) are the one thing that stays the DM's.
        if operation == "getMe" || operation == "listAgentTokens" {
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

/// Every kind of change B may not see: hidden blocks, pages, relations, sheet values and map parts
/// are rewritten, added, narrowed or trashed.
async fn change_what_b_cannot_see(fixture: &Fixture) {
    let world = &fixture.world;
    let ids = &fixture.ids;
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
}

#[tokio::test]
async fn changes_a_player_cannot_see_leave_their_responses_untouched() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    // The job runs only when drained below, so B's second transcript includes every refresh the
    // changes queued, whatever the scheduler does.
    world.app.state.derive.pause();
    let before = fixture.transcripts(Some(&world.b.cookie), None).await;

    change_what_b_cannot_see(&fixture).await;
    assert!(world.app.drain().await > 0, "the changes queued refreshes");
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

/// Unix milliseconds of an `updatedAt`.
fn at_ms(value: &Value) -> i64 {
    let text = value.as_str().unwrap_or_else(|| panic!("no time in {value}"));
    let at = time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).unwrap();
    i64::try_from(at.unix_timestamp_nanos() / 1_000_000).unwrap()
}

/// A map field shows a map only to those who may see the map, so the map's audience, its deletion
/// and its universe's audience change the pages naming it for some viewers (ADR-122). Each such
/// change reaches those viewers' `updatedAt` and feed at the time it happens, so a later edit they
/// can't see finds nothing stale and leaves every response of theirs byte-identical.
#[tokio::test]
async fn map_changes_reach_map_fields_at_once_and_hidden_edits_move_nothing_after() {
    let world = World::new().await;
    let clock = &world.app.state.clock;
    clock.set(1_800_000_000_000);
    let open = world.universe("Open", everyone()).await;
    let far = world.universe("Far", everyone()).await;
    let secret_map = world.map(open, "Secret map", dm_only()).await;
    let open_map = world.map(open, "Open map", everyone()).await;
    let far_map = world.map(far, "Far map", everyone()).await;
    let region = |title: &'static str, maps: Vec<uuid::Uuid>| {
        let world = &world;
        async move {
            world
                .typed_page(
                    open,
                    "region",
                    title,
                    everyone(),
                    json!({"quickFacts": {"mainMap": {"value": maps}}}),
                    None,
                )
                .await
        }
    };
    let near = region("Near", vec![secret_map]).await;
    let distant = region("Distant", vec![far_map]).await;
    // A list holding the hidden map among others: B's list follows the map the same way.
    let listed = region("Listed", vec![open_map, secret_map]).await;
    world.app.drain().await;

    let b = &world.b.cookie;
    let page_for_b = |page: uuid::Uuid| {
        let world = &world;
        async move { common::body_json(world.app.get_as(&format!("/api/v1/pages/{page}"), b).await).await }
    };
    let responses_for_b = || async {
        let mut all = Vec::new();
        for uri in [
            format!("/api/v1/pages/{near}"),
            format!("/api/v1/pages/{distant}"),
            format!("/api/v1/pages/{listed}"),
            "/api/v1/home".to_owned(),
            "/api/v1/search?mode=full&q=near".to_owned(),
        ] {
            all.push(transcript(world.app.get_as(&uri, b).await).await);
        }
        all
    };
    // A later edit only the DM can see: a new DM-only tag. The save recomputes the page for
    // everyone, so anything stale for B would move B's `updatedAt` now.
    let hidden_edit = |page: uuid::Uuid, tag: &'static str| {
        let world = &world;
        async move {
            clock.advance(60_000);
            let response = world.update_page(page, json!({"tags": [tag]})).await;
            assert_eq!(response.status(), 200);
            world.app.drain().await;
        }
    };
    let feed_time = |home: &Value, page: uuid::Uuid| -> Option<i64> {
        home["feed"]["newForYou"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["page"]["id"] == page.to_string())
            .map(|item| at_ms(&item["updatedAt"]))
    };
    let home_for_b = || async { common::body_json(world.app.get_as("/api/v1/home", b).await).await };
    let map_audience = |map: uuid::Uuid, audience: Value| {
        let world = &world;
        async move {
            let response = world
                .app
                .call(
                    Method::PATCH,
                    &format!("/api/v1/maps/{map}"),
                    Some(&world.dm.cookie),
                    Some(json!({"audience": audience})),
                )
                .await;
            assert_eq!(response.status(), 200);
        }
    };
    assert!(page_for_b(near).await["sheet"].get("quickFacts").is_none());
    let listed_for_b = || async { page_for_b(listed).await["sheet"]["quickFacts"]["mainMap"].clone() };
    assert_eq!(listed_for_b().await, json!({"value": [open_map]}));

    // The map is revealed: B sees the field at once, stamped with the reveal.
    clock.advance(60_000);
    let revealed = clock.now_ms();
    map_audience(secret_map, everyone()).await;
    let view = page_for_b(near).await;
    assert_eq!(
        view["sheet"]["quickFacts"]["mainMap"]["value"],
        json!([secret_map])
    );
    assert_eq!(at_ms(&view["updatedAt"]), revealed);
    assert_eq!(feed_time(&home_for_b().await, near), Some(revealed));
    assert_eq!(listed_for_b().await, json!({"value": [open_map, secret_map]}));
    assert_eq!(at_ms(&page_for_b(listed).await["updatedAt"]), revealed);
    assert_eq!(feed_time(&home_for_b().await, listed), Some(revealed));
    world.app.drain().await;
    let before = responses_for_b().await;
    hidden_edit(near, "zqrevealedzq").await;
    assert_eq!(responses_for_b().await, before, "after the reveal");

    // The map is hidden again: the field goes, stamped with that change.
    clock.advance(60_000);
    let hidden = clock.now_ms();
    map_audience(secret_map, dm_only()).await;
    let view = page_for_b(near).await;
    assert!(view["sheet"].get("quickFacts").is_none(), "{view}");
    assert_eq!(at_ms(&view["updatedAt"]), hidden);
    assert_eq!(listed_for_b().await, json!({"value": [open_map]}));
    assert_eq!(at_ms(&page_for_b(listed).await["updatedAt"]), hidden);
    let before = responses_for_b().await;
    hidden_edit(near, "zqhiddenzq").await;
    assert_eq!(responses_for_b().await, before, "after hiding the map");
    // Moving the hidden map to the front of the list is an edit B can't see either.
    clock.advance(60_000);
    let response = world
        .update_page(
            listed,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": [secret_map, open_map]}}}}),
        )
        .await;
    assert_eq!(response.status(), 200);
    world.app.drain().await;
    assert_eq!(responses_for_b().await, before, "after moving the hidden map");

    // Shown, then deleted: the field goes with the map.
    map_audience(secret_map, everyone()).await;
    clock.advance(60_000);
    let deleted = clock.now_ms();
    let response = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/maps/{secret_map}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), 204);
    let view = page_for_b(near).await;
    assert!(view["sheet"].get("quickFacts").is_none(), "{view}");
    assert_eq!(at_ms(&view["updatedAt"]), deleted);
    assert_eq!(listed_for_b().await, json!({"value": [open_map]}));
    assert_eq!(at_ms(&page_for_b(listed).await["updatedAt"]), deleted);
    let before = responses_for_b().await;
    hidden_edit(near, "zqdeletedzq").await;
    assert_eq!(responses_for_b().await, before, "after deleting the map");

    // The other universe, holding the map a page here names, is hidden from B: the job takes the
    // field away, stamped with the universe change, not with the time it ran.
    let view = page_for_b(distant).await;
    assert_eq!(view["sheet"]["quickFacts"]["mainMap"]["value"], json!([far_map]));
    world.app.state.derive.pause();
    clock.advance(60_000);
    let narrowed = clock.now_ms();
    let response = world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/universes/{far}"),
            Some(&world.dm.cookie),
            Some(json!({"audience": only(&[world.a.id])})),
        )
        .await;
    assert_eq!(response.status(), 200);
    clock.advance(60_000);
    world.app.drain().await;
    let view = page_for_b(distant).await;
    assert!(view["sheet"].get("quickFacts").is_none(), "{view}");
    assert_eq!(at_ms(&view["updatedAt"]), narrowed);
    let before = responses_for_b().await;
    hidden_edit(distant, "zqfarzq").await;
    assert_eq!(
        responses_for_b().await,
        before,
        "after narrowing the map's universe"
    );
}

/// A viewer's stored projection hash and the time of their last visible change.
async fn page_state(world: &World, key: &str, page: uuid::Uuid) -> (Vec<u8>, i64) {
    sqlx::query_as(
        "SELECT s.projection_hash, s.visible_changed_at FROM viewer_page_state s
         JOIN pages p ON p.seq = s.page_seq WHERE s.viewer_key = ? AND p.id = ?",
    )
    .bind(key)
    .bind(page)
    .fetch_one(&world.app.db.reader)
    .await
    .unwrap()
}

/// A page whose main map was saved as one map id, before the field took a list, keeps every
/// viewer's projection hash: the page hash covers a list of one map as its bare id (ADR-137). So
/// neither reading the old row, nor `reindex`, nor a later edit a player can't see puts it in
/// that player's "New for you" or moves their `updatedAt`.
#[tokio::test]
async fn one_main_map_saved_before_lists_moves_no_ones_updated_at() {
    use sha2::{Digest, Sha256};
    let world = World::new().await;
    let clock = world.app.state.clock.clone();
    let created = 1_800_000_000_000;
    clock.set(created);
    let open = world.universe("Open", everyone()).await;
    let map = world.map(open, "Vale map", everyone()).await;
    let region = world
        .typed_page(
            open,
            "region",
            "Vale",
            everyone(),
            json!({"quickFacts": {"mainMap": {"value": [map], "audience": everyone()}}}),
            None,
        )
        .await;
    world.app.drain().await;
    let b_key = world.b.id.hyphenated().to_string();
    // The content each viewer had while the field held one id: B never gets the audience.
    let v1_content = |audience: &str| {
        format!(
            r#"{{"kind":"region","title":"Vale","sheet":{{"kind":"region","quickFacts":{{"mainMap":{{"value":"{map}"{audience}}}}}}}}}"#
        )
    };
    let v1_for_b = Sha256::digest(v1_content("").as_bytes()).to_vec();
    let v1_for_dm = Sha256::digest(v1_content(r#","audience":{"kind":"allPlayers"}"#).as_bytes()).to_vec();
    let v2_for_b = Sha256::digest(v1_content("").replace(&format!(r#""{map}""#), &format!(r#"["{map}"]"#)));
    assert_ne!(v1_for_b, v2_for_b.to_vec());
    assert_eq!(
        page_state(&world, &b_key, region).await,
        (v1_for_b.clone(), created)
    );
    assert_eq!(
        page_state(&world, "dm", region).await,
        (v1_for_dm.clone(), created)
    );

    // The database as the release before lists left it: the sheet in format 1, and the hashes
    // and change times derived from it then.
    let since = created - 86_400_000;
    let v1_sheet =
        json!({"v": 1, "data": {"quickFacts": {"mainMap": {"value": map, "audience": everyone()}}}});
    sqlx::query("UPDATE pages SET sheet = ? WHERE id = ?")
        .bind(v1_sheet.to_string())
        .bind(region)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    for (key, hash) in [(b_key.as_str(), &v1_for_b), ("dm", &v1_for_dm)] {
        sqlx::query(
            "UPDATE viewer_page_state SET projection_hash = ?, visible_changed_at = ?
             WHERE viewer_key = ? AND page_seq = (SELECT seq FROM pages WHERE id = ?)",
        )
        .bind(hash)
        .bind(since)
        .bind(key)
        .bind(region)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    }
    let b = &world.b.cookie;
    let responses_for_b = || async {
        let mut all = Vec::new();
        for uri in [format!("/api/v1/pages/{region}"), "/api/v1/home".to_owned()] {
            all.push(transcript(world.app.get_as(&uri, b).await).await);
        }
        all
    };
    let view = world.view(region, b).await.unwrap();
    assert_eq!(view["sheet"]["quickFacts"]["mainMap"], json!({"value": [map]}));
    assert_eq!(at_ms(&view["updatedAt"]), since);
    let before = responses_for_b().await;

    // Rebuilding every viewer's state finds nothing changed, for B or the DM.
    clock.advance(60_000);
    loreforge_server::services::derive::reindex(&world.app.db, || clock.now_ms())
        .await
        .unwrap();
    assert_eq!(
        page_state(&world, &b_key, region).await,
        (v1_for_b.clone(), since)
    );
    assert_eq!(page_state(&world, "dm", region).await, (v1_for_dm.clone(), since));
    assert_eq!(responses_for_b().await, before, "after reindex");

    // An edit only the DM can see writes the sheet in format 2 and still changes nothing for B.
    clock.advance(60_000);
    let response = world.update_page(region, json!({"tags": ["zqdmonlyzq"]})).await;
    assert_eq!(response.status(), 200);
    world.app.drain().await;
    let format: i64 = sqlx::query_scalar("SELECT json_extract(sheet, '$.v') FROM pages WHERE id = ?")
        .bind(region)
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap();
    assert_eq!(format, 2);
    assert_eq!(page_state(&world, &b_key, region).await, (v1_for_b, since));
    assert_eq!(responses_for_b().await, before, "after a hidden edit");
    let home = common::body_json(world.app.get_as("/api/v1/home", b).await).await;
    assert!(
        home["feed"]["newForYou"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| at_ms(&item["updatedAt"]) == since),
        "{home}"
    );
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
            // A person's own agent tokens are account data, not world content: they carry the
            // token's own creation time (ADR-144).
            if uri == "/api/v1/account/agent-tokens" {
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

// ---- the MCP tools (ADR-144) -------------------------------------------------------------------

/// The `content` texts and structured content of every tool or resource answer in `answers`.
fn mcp_payloads(
    answers: &std::collections::BTreeMap<String, (axum::http::StatusCode, Value)>,
) -> Vec<(String, Vec<Value>)> {
    let mut all = Vec::new();
    for (label, (_, body)) in answers {
        if !label.starts_with("tools/call") && !label.starts_with("resources/read") {
            continue;
        }
        let mut values = Vec::new();
        if let Some(result) = body.get("result") {
            if let Some(structured) = result.get("structuredContent") {
                values.push(structured.clone());
            }
            for item in result["content"]
                .as_array()
                .into_iter()
                .chain(result["contents"].as_array())
                .flatten()
            {
                if let Some(text) = item["text"].as_str() {
                    values
                        .push(serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned())));
                }
            }
        }
        all.push((label.clone(), values));
    }
    all
}

#[tokio::test]
async fn mcp_answers_never_carry_dm_fields() {
    let fixture = Fixture::new().await;
    let requests = fixture.mcp_requests();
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
    // Markers of DM-only material in Markdown and JSON alike.
    const MARKERS: &[&str] = &[":::secret", "dm info", "secretblock", "secret block"];
    let mut checked = 0;
    for token in [&fixture.agent_tokens.a, &fixture.agent_tokens.b] {
        let answers = fixture.mcp_answers(token, &requests).await;
        for (label, values) in mcp_payloads(&answers) {
            for value in values {
                checked += 1;
                let mut found = Vec::new();
                keys(&value, &mut found);
                let denied: Vec<&String> = found
                    .iter()
                    .filter(|key| DENIED.iter().any(|denied| denied.eq_ignore_ascii_case(key)))
                    .collect();
                assert!(denied.is_empty(), "{label} sends {denied:?} to a player");
                let text = match &value {
                    Value::String(text) => text.to_lowercase(),
                    other => other.to_string().to_lowercase(),
                };
                for marker in MARKERS {
                    assert!(!text.contains(marker), "{label} sends {marker:?} to a player");
                }
            }
        }
    }
    assert!(checked > 1000, "only {checked} payloads were checked");
}

/// The time of an edit only DMs may see never reaches a player's agent, in any form or tool.
#[tokio::test]
async fn mcp_answers_never_carry_the_raw_time_of_a_hidden_edit() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    let ids = &fixture.ids;
    let requests = fixture.mcp_requests();
    let clock = &world.app.state.clock;

    // An edit nobody but DMs can see, at a time nothing else happens at.
    clock.set(2_000_000_000_000);
    let response = world
        .update_page(
            ids.page_dm,
            json!({"body": doc(vec![paragraph("edited in the dark")])}),
        )
        .await;
    assert_eq!(response.status(), 200);
    // An edit only A and DMs can see: B must not see its time either.
    clock.set(2_100_000_000_000);
    let open = common::body_json(
        world
            .app
            .get_as(&format!("/api/v1/pages/{}", ids.page_open), &world.dm.cookie)
            .await,
    )
    .await;
    let mut blocks: Vec<Value> = open["body"]["content"].as_array().unwrap().clone();
    for block in &mut blocks {
        if block["type"] == "secretBlock" && block["attrs"]["audience"] == only(&[world.a.id]) {
            block["content"] = json!([paragraph("rewritten for a")]);
        }
    }
    let response = world
        .update_page(ids.page_open, json!({"body": doc(blocks)}))
        .await;
    assert_eq!(response.status(), 200);
    world.app.drain().await;

    let dm_times = ["2033-05-18t03:33", "2000000000"];
    let a_times = ["2036-07-18t13:20", "2100000000"];
    // Tokens expire by the server clock (ADR-151), so the fixture's tokens, minted years
    // before these edits, no longer work: mint fresh ones at the edits' time.
    let dm_token = common::mcp::mint(&world.app, &world.dm, "full").await;
    let a_token = common::mcp::mint(&world.app, &world.a, "full").await;
    let b_token = common::mcp::mint(&world.app, &world.b, "full").await;
    // Positive control: a DM's agent does see the raw time of the DM-only page.
    let dm = fixture
        .mcp_transcripts(
            Some(&dm_token),
            &requests
                .iter()
                .filter(|call| {
                    call.label.contains(&ids.page_dm.to_string()) && call.label.contains("get_page")
                })
                .cloned()
                .collect::<Vec<_>>(),
        )
        .await;
    let joined: String = dm.values().cloned().collect();
    assert!(
        joined.contains(dm_times[0]),
        "the DM's agent can't see the edit time"
    );
    for (token, hidden, visible) in [
        (&a_token, dm_times.to_vec(), "rewritten for a"),
        (&b_token, [dm_times, a_times].concat(), "market square"),
    ] {
        let transcripts = fixture.mcp_transcripts(Some(token), &requests).await;
        // Positive control: the player's agent is signed in and reads what they may see.
        assert!(
            transcripts.values().any(|text| text.contains(visible)),
            "a player's agent can't read {visible:?}"
        );
        for (label, text) in transcripts {
            for time in &hidden {
                assert!(
                    !text.contains(time),
                    "{label} shows the time {time} of a hidden edit"
                );
            }
        }
    }
}

#[tokio::test]
async fn narrowing_leaves_every_mcp_tool_at_once() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    let ids = &fixture.ids;
    let requests = fixture.mcp_requests();
    let b = &fixture.agent_tokens.b;
    let everything = |token: &str| {
        let requests = &requests;
        let fixture = &fixture;
        let token = token.to_owned();
        async move {
            fixture
                .mcp_transcripts(Some(&token), requests)
                .await
                .into_values()
                .collect::<String>()
        }
    };
    // Narrowing never waits for the derive job (ADR-019): it stays paused throughout.
    world.app.state.derive.pause();
    let before = everything(b).await;
    for present in ["zqsecretforbzq", "market square", "the square is busy"] {
        assert!(
            before.contains(present),
            "B's agent can't see {present} to begin with"
        );
    }

    // The block goes back to the DM: gone from page, search and feed at once.
    let open = common::body_json(
        world
            .app
            .get_as(&format!("/api/v1/pages/{}", ids.page_open), &world.dm.cookie)
            .await,
    )
    .await;
    let mut blocks = open["body"]["content"].as_array().unwrap().clone();
    for block in &mut blocks {
        if block.to_string().contains("zqsecretforbzq") {
            block["attrs"]["audience"] = json!({"kind": "dm"});
        }
    }
    let response = world
        .update_page(ids.page_open, json!({"body": doc(blocks)}))
        .await;
    assert_eq!(response.status(), 200);
    let after_block = everything(b).await;
    assert!(
        !after_block.contains("zqsecretforbzq"),
        "B's agent still finds the block"
    );
    assert!(
        after_block.contains("market square"),
        "only the block was narrowed"
    );
    // A's secrets are untouched.
    assert!(
        everything(&fixture.agent_tokens.a)
            .await
            .contains("zqsecretforazq")
    );

    // The whole page goes to A alone: no tool shows it to B any more.
    let response = world
        .update_page(ids.page_open, json!({"audience": only(&[world.a.id])}))
        .await;
    assert_eq!(response.status(), 200);
    let transcripts = fixture.mcp_transcripts(Some(b), &requests).await;
    let after_page = transcripts.values().cloned().collect::<String>();
    for gone in [
        "market square",
        "the square is busy",
        "zqsecretforbzq",
        "zqsharedtagzq",
    ] {
        assert!(!after_page.contains(gone), "B's agent still finds {gone}");
    }
    let found = fixture.leaks(Who::PlayerB, &transcripts);
    assert!(found.is_empty(), "leaks: {found:#?}");

    // A universe narrowed to A alone takes its pages and maps with it.
    let response = world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/universes/{}", ids.universe_open),
            Some(&world.dm.cookie),
            Some(json!({"audience": only(&[world.a.id])})),
        )
        .await;
    assert_eq!(response.status(), 200);
    let transcripts = fixture.mcp_transcripts(Some(b), &requests).await;
    let after_universe = transcripts.values().cloned().collect::<String>();
    for gone in ["toll house", "aldermoor"] {
        assert!(!after_universe.contains(gone), "B's agent still finds {gone}");
    }
    // Every sentinel B could see in the narrowed universe is gone, whichever tool shows it: ids of
    // its pages and maps included. B keeps only what is not world content.
    let still: Vec<String> = fixture
        .secrets
        .iter()
        .filter(|secret| secret.entitled.contains(&Who::PlayerB))
        .filter(|secret| {
            transcripts
                .values()
                .any(|text| text.contains(secret.value.as_str()))
        })
        .map(|secret| secret.value.clone())
        .collect();
    assert_eq!(
        still,
        ["zqplayerbnamezq"],
        "B's agent still shows world content of the narrowed universe"
    );
    let opened = [ids.page_open, ids.page_child].map(|id| id.to_string());
    for id in opened {
        assert!(!after_universe.contains(&id), "B's agent still finds {id}");
    }
}

#[tokio::test]
async fn a_dm_reading_as_a_player_gets_that_players_answers_from_every_tool() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    let requests = fixture.mcp_requests();
    // Which tools take viewAs is what the DM is told, not a list kept here.
    let (_, list) = common::mcp::rpc(
        &world.app,
        Some(&fixture.agent_tokens.dm),
        "tools/list",
        json!({}),
    )
    .await;
    let takes_view_as: std::collections::BTreeSet<String> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|tool| tool["inputSchema"]["properties"].get("viewAs").is_some())
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(takes_view_as.len() >= 10, "{takes_view_as:?}");
    let swept: Vec<_> = requests
        .iter()
        .filter(|call| {
            call.tool
                .as_ref()
                .is_some_and(|tool| takes_view_as.contains(tool))
        })
        .cloned()
        .collect();
    assert!(swept.len() > 1000);
    for (player, token) in [
        (world.a.id, &fixture.agent_tokens.a),
        (world.b.id, &fixture.agent_tokens.b),
    ] {
        let own = fixture.mcp_answers(token, &swept).await;
        let viewing: Vec<_> = swept.iter().map(|call| call.viewing_as(player)).collect();
        let as_dm = fixture.mcp_answers(&fixture.agent_tokens.dm, &viewing).await;
        for (call, view) in swept.iter().zip(&viewing) {
            assert_eq!(
                as_dm[&view.label], own[&call.label],
                "{} differs between the DM viewing as {player} and their own token",
                call.label
            );
        }
    }
}

#[tokio::test]
async fn changes_a_player_cannot_see_leave_their_agents_answers_untouched() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    let requests = fixture.mcp_requests();
    world.app.state.derive.pause();
    let before = fixture
        .mcp_transcripts(Some(&fixture.agent_tokens.b), &requests)
        .await;
    change_what_b_cannot_see(&fixture).await;
    assert!(world.app.drain().await > 0, "the changes queued refreshes");
    let after = fixture
        .mcp_transcripts(Some(&fixture.agent_tokens.b), &requests)
        .await;
    assert_eq!(before.len(), after.len());
    for (label, text) in &before {
        assert_eq!(
            after.get(label),
            Some(text),
            "{label} changed for player B's agent"
        );
    }
}

/// What an agent writes lands in DM-only places, so none of a player's responses (REST or their
/// agent's) changes by a single byte, once the derive queue has run.
#[tokio::test]
async fn an_agents_writes_leave_a_players_responses_untouched() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    let requests = fixture.mcp_requests();
    let (who, token) = (Who::PlayerB, &fixture.agent_tokens.b);
    let cookie = &fixture.actor(who).unwrap().cookie;
    // The maps the map tools work on exist (the open one is visible) before anything is measured.
    let maps = fixture.mcp_write_maps().await;
    world.app.state.derive.pause();
    let rest_before = fixture.transcripts(Some(cookie), None).await;
    let mcp_before = fixture.mcp_transcripts(Some(token), &requests).await;
    let (calls, _) = fixture
        .mcp_write_sweep_on(&fixture.agent_tokens.dm_write, &maps)
        .await;
    assert!(calls.iter().any(|call| !call.is_error()));
    world.app.drain().await;
    let rest_after = fixture.transcripts(Some(cookie), None).await;
    let mcp_after = fixture.mcp_transcripts(Some(token), &requests).await;
    for (label, text) in &rest_before {
        // A token's own list changes whenever it is used.
        if label.contains("agent-tokens") {
            continue;
        }
        assert_eq!(
            rest_after.get(label),
            Some(text),
            "{who:?}: {label} changed over REST"
        );
    }
    for (label, text) in &mcp_before {
        assert_eq!(
            mcp_after.get(label),
            Some(text),
            "{who:?}: {label} changed for their agent"
        );
    }
}

/// A write tool answers with the page exactly as REST shows it to the same viewer, plus the facts
/// about the write.
#[tokio::test]
async fn a_write_tools_page_is_the_pages_rest_projection() {
    use common::mcp::McpWorld;
    let w = McpWorld::new().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let write = w.dm_write().await;
    let made = w
        .tool(
            &write,
            "create_page",
            json!({"universeId": universe, "kind": "site", "title": "Mirror", "body": "Plain text.",
                   "tags": ["mirror"]}),
        )
        .await;
    assert!(!made.is_error, "{}", made.text);
    let strip = |mut value: Value| {
        for key in ["createdRevision", "liveForPlayers", "unresolvedMentions"] {
            value.as_object_mut().unwrap().remove(key);
        }
        value
    };
    let id = made.structured.as_ref().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rest = |id: String| {
        let w = &w;
        async move {
            let response = w
                .app()
                .get_as(&format!("/api/v1/pages/{id}"), &w.world.dm.cookie)
                .await;
            common::body_json(response).await
        }
    };
    assert_eq!(strip(made.structured.unwrap()), rest(id.clone()).await);
    let version = w.world.version(id.parse().unwrap()).await;
    let edited = w
        .tool(
            &write,
            "update_page",
            json!({"pageId": id, "version": version, "title": "Mirror two", "summary": "Seen.", "format": "json"}),
        )
        .await;
    assert!(!edited.is_error, "{}", edited.text);
    assert_eq!(strip(edited.structured.unwrap()), rest(id).await);
}

/// Hiding something with `set_audience` reaches every viewer at once, with no derive job (ADR-019);
/// showing it reaches REST and the agent alike once the job has run, and both agree.
#[tokio::test]
async fn set_audience_narrows_at_once_and_widens_after_the_job_with_rest_and_mcp_agreeing() {
    use common::mcp::McpWorld;
    let w = McpWorld::new().await;
    let publish = w.dm_publish().await;
    let universe = w.world.universe("Faerun", everyone()).await;
    let page = w
        .world
        .page(
            universe,
            "Zq Gate",
            dm_only(),
            doc(vec![paragraph("zqgatebodyzq")]),
            None,
        )
        .await;
    let map = w.world.map(universe, "Vale", everyone()).await;
    w.world.map_image(map, 300, 200, 9).await;
    let pin = w
        .world
        .map_part(map, "pins", json!({"x": 3, "y": 3, "label": "zqgatepinzq"}))
        .await;
    w.app().state.derive.pause();
    let reveal = |audience: Value| {
        let publish = publish.clone();
        let w = &w;
        async move {
            let version = w.world.version(page).await;
            let first = w
                .tool(
                    &publish,
                    "set_audience",
                    json!({"target": "page", "pageId": page, "version": version, "audience": audience.clone()}),
                )
                .await;
            assert!(!first.is_error, "{}", first.text);
            let second = w
                .tool(
                    &publish,
                    "set_audience",
                    json!({"target": "pin", "pinIds": [pin], "audience": audience}),
                )
                .await;
            assert!(!second.is_error, "{}", second.text);
        }
    };
    let seen = |cookie: &'static str| {
        let w = &w;
        async move {
            let cookie = match cookie {
                "a" => &w.world.a.cookie,
                _ => &w.world.b.cookie,
            };
            let rest_page = w.world.view(page, cookie).await.map(|view| view.to_string());
            let rest_map = w.world.map_view(map, cookie).await.unwrap().to_string();
            (rest_page, rest_map)
        }
    };
    let players = json!({"kind": "players", "players": ["Player A"]});
    reveal(players).await;
    w.app().drain().await;
    let (page_a, map_a) = seen("a").await;
    assert!(page_a.is_some_and(|text| text.contains("zqgatebodyzq")));
    assert!(map_a.contains("zqgatepinzq"));
    let (page_b, map_b) = seen("b").await;
    assert!(page_b.is_none() && !map_b.contains("zqgatepinzq"));
    // The agent reads what REST reads.
    let mcp_page = w
        .tool(&w.a, "get_page", json!({"pageId": page, "format": "json"}))
        .await;
    assert_eq!(
        mcp_page.structured.unwrap(),
        w.world.view(page, &w.world.a.cookie).await.unwrap()
    );
    let mcp_map = w
        .tool(&w.a, "get_map", json!({"mapId": map, "format": "json"}))
        .await;
    assert_eq!(
        mcp_map.structured.unwrap(),
        w.world.map_view(map, &w.world.a.cookie).await.unwrap()
    );
    // Narrowing needs no job: with the deriver paused, A loses it everywhere at once.
    reveal(dm_only()).await;
    let (page_a, map_a) = seen("a").await;
    assert!(page_a.is_none() && !map_a.contains("zqgatepinzq"));
    let gone = w.tool(&w.a, "get_page", json!({"pageId": page})).await;
    assert!(gone.is_error && gone.text.starts_with("Not found"));
    let found = w
        .tool(&w.a, "search", json!({"query": "zqgatebodyzq", "mode": "full"}))
        .await;
    assert!(
        !found.text.contains("zqgatebodyzq") && !found.text.contains(&page.to_string()),
        "{}",
        found.text
    );
    let feed = w.tool(&w.a, "whats_new", json!({})).await;
    assert!(!feed.text.contains(&page.to_string()), "{}", feed.text);
    let mcp_map = w.tool(&w.a, "get_map", json!({"mapId": map})).await;
    assert!(!mcp_map.text.contains("zqgatepinzq"), "{}", mcp_map.text);
    w.app().drain().await;
    let (page_a, _) = seen("a").await;
    assert!(page_a.is_none());
}

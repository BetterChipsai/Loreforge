//! M3: universes, pages, secret blocks, mentions, the tree, revisions, the trash, tags and search
//! (SPEC §3, §4, §5.1, §5.2, §7).

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{
    World, assert_error, body_bytes, body_json, dm_only, doc, everyone, mention, only, paragraph, secret,
};
use loreforge_server::clock::{DAY_MS, now_ms};
use loreforge_server::services::content::purge_expired_trash;
use serde_json::{Value, json};
use uuid::Uuid;

async fn get(world: &World, uri: &str, cookie: &str) -> (StatusCode, Value) {
    let response = world.app.get_as(uri, cookie).await;
    let status = response.status();
    let bytes = body_bytes(response).await;
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn page(world: &World, id: Uuid, cookie: &str) -> (StatusCode, Value) {
    get(world, &format!("/api/v1/pages/{id}"), cookie).await
}

#[tokio::test]
async fn universes_start_dm_only_and_narrow_their_pages() {
    let world = World::new().await;
    let app = &world.app;
    let response = app
        .post(
            "/api/v1/universes",
            Some(&world.dm.cookie),
            json!({"name": "  Aldermoor "}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let created = body_json(response).await;
    assert_eq!(created["name"], "Aldermoor");
    assert_eq!(created["dm"]["audience"], json!({"kind": "dm"}));
    let universe: Uuid = created["id"].as_str().unwrap().parse().unwrap();

    // A published page inside a DM-only universe is still hidden (INV-3).
    let open = world
        .page(universe, "Market square", everyone(), doc(vec![]), None)
        .await;
    assert_eq!(page(&world, open, &world.a.cookie).await.0, StatusCode::NOT_FOUND);
    let (_, listed) = get(&world, "/api/v1/universes", &world.a.cookie).await;
    assert_eq!(listed, json!([]));

    let publish = app
        .call(
            Method::PATCH,
            &format!("/api/v1/universes/{universe}"),
            Some(&world.dm.cookie),
            Some(json!({"audience": everyone(), "homePageId": open})),
        )
        .await;
    assert_eq!(publish.status(), StatusCode::OK);
    let (status, view) = get(&world, &format!("/api/v1/universes/{universe}"), &world.a.cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["homePage"]["title"], "Market square");
    assert!(view.get("dm").is_none());
    assert_eq!(page(&world, open, &world.a.cookie).await.0, StatusCode::OK);

    // Universes with pages can't be deleted; empty ones can.
    assert_error(
        app.call(
            Method::DELETE,
            &format!("/api/v1/universes/{universe}"),
            Some(&world.dm.cookie),
            None,
        )
        .await,
        StatusCode::CONFLICT,
        "universe_not_empty",
    )
    .await;
    let empty = world.universe("Empty", dm_only()).await;
    let deleted = app
        .call(
            Method::DELETE,
            &format!("/api/v1/universes/{empty}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn pages_default_to_dm_only_and_publishing_is_explicit() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let id = world
        .page(
            universe,
            "The Pale King",
            dm_only(),
            doc(vec![paragraph("A tyrant.")]),
            None,
        )
        .await;
    let created = app_page_as_dm(&world, id).await;
    assert_eq!(created["dm"]["audience"], json!({"kind": "dm"}));

    // Omitting the audience also means DM-only (INV-6).
    let response = world
        .app
        .post(
            "/api/v1/pages",
            Some(&world.dm.cookie),
            json!({"universeId": universe, "title": "Draft"}),
        )
        .await;
    assert_eq!(body_json(response).await["dm"]["audience"], json!({"kind": "dm"}));

    // Hidden and missing pages look the same (INV-4).
    let hidden = world
        .app
        .get_as(&format!("/api/v1/pages/{id}"), &world.a.cookie)
        .await;
    let missing = world
        .app
        .get_as(&format!("/api/v1/pages/{}", Uuid::now_v7()), &world.a.cookie)
        .await;
    assert_eq!(hidden.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_bytes(hidden).await, body_bytes(missing).await);

    let published = world.update_page(id, json!({"audience": everyone()})).await;
    assert_eq!(published.status(), StatusCode::OK);
    let (status, view) = page(&world, id, &world.a.cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["title"], "The Pale King");
    for key in ["dm", "version"] {
        assert!(view.get(key).is_none(), "{key} sent to a player");
    }
}

async fn app_page_as_dm(world: &World, id: Uuid) -> Value {
    page(world, id, &world.dm.cookie).await.1
}

#[tokio::test]
async fn secret_blocks_reach_only_their_audience() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let body = doc(vec![
        paragraph("The inn is warm."),
        secret(only(&[world.a.id]), "zqsecretfora"),
        secret(dm_only(), "zqsecretfordm"),
    ]);
    let id = world
        .page(universe, "The Gilded Goose", everyone(), body, None)
        .await;

    let for_a = page(&world, id, &world.a.cookie).await.1.to_string();
    let for_b = page(&world, id, &world.b.cookie).await.1.to_string();
    assert!(for_a.contains("zqsecretfora"));
    assert!(!for_a.contains("zqsecretfordm"));
    assert!(!for_b.contains("zqsecretfora"));
    assert!(
        !for_b.contains("secretBlock"),
        "players get plain content, never the wrapper"
    );

    let for_dm = app_page_as_dm(&world, id).await;
    let hidden = for_dm["dm"]["stillHidden"].as_array().unwrap();
    assert_eq!(hidden.len(), 2);
    assert!(
        for_dm["dm"]["secretBlocks"][0]["effectiveAudience"]["players"][0]
            .as_str()
            .is_some()
    );
}

#[tokio::test]
async fn mentions_of_hidden_pages_render_as_text() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let hidden = world
        .page(universe, "zqhiddentitle", dm_only(), doc(vec![]), None)
        .await;
    let open = world
        .page(universe, "Old Bridge", everyone(), doc(vec![]), None)
        .await;
    let body = doc(vec![mention(hidden, "a stranger"), mention(open, "the bridge")]);
    let id = world.page(universe, "Rumors", everyone(), body, None).await;

    let (_, for_b) = page(&world, id, &world.b.cookie).await;
    let text = for_b.to_string();
    assert!(text.contains("a stranger"));
    assert!(!text.contains(&hidden.to_string()), "no id for a hidden target");
    assert!(!text.contains("zqhiddentitle"));
    assert_eq!(
        for_b["mentions"].as_array().unwrap().len(),
        1,
        "a preview only for the visible target"
    );
    assert_eq!(for_b["mentions"][0]["title"], "Old Bridge");

    // Backlinks: the bridge is referenced by Rumors; the hidden page only for the DM.
    let (_, bridge) = page(&world, open, &world.b.cookie).await;
    assert_eq!(bridge["backlinks"][0]["title"], "Rumors");
    let (_, hidden_for_dm) = page(&world, hidden, &world.dm.cookie).await;
    assert_eq!(hidden_for_dm["backlinks"][0]["title"], "Rumors");
}

#[tokio::test]
async fn backlinks_from_a_secret_block_follow_its_audience() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let target = world.page(universe, "Tower", everyone(), doc(vec![]), None).await;
    let body = doc(vec![json!({
        "type": "secretBlock",
        "attrs": {"id": null, "audience": only(&[world.a.id]), "label": null},
        "content": [mention(target, "the tower")]
    })]);
    world.page(universe, "Spy report", everyone(), body, None).await;
    let (_, for_a) = page(&world, target, &world.a.cookie).await;
    let (_, for_b) = page(&world, target, &world.b.cookie).await;
    assert_eq!(for_a["backlinks"][0]["title"], "Spy report");
    assert!(
        for_b.get("backlinks").is_none(),
        "B can't see the mention, so no backlink (INV-8)"
    );
}

#[tokio::test]
async fn the_tree_skips_hidden_ancestors() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let root = world.page(universe, "Lore", everyone(), doc(vec![]), None).await;
    let hidden = world
        .page(universe, "zqhiddenmiddle", dm_only(), doc(vec![]), Some(root))
        .await;
    let leaf = world
        .page(universe, "Songs", everyone(), doc(vec![]), Some(hidden))
        .await;

    let (_, tree) = get(
        &world,
        &format!("/api/v1/universes/{universe}/tree"),
        &world.a.cookie,
    )
    .await;
    let tree_text = tree.to_string();
    assert!(!tree_text.contains("zqhiddenmiddle"));
    let songs = tree
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["title"] == "Songs")
        .unwrap();
    assert_eq!(songs["parentId"], json!(root));

    let (_, leaf_view) = page(&world, leaf, &world.a.cookie).await;
    assert_eq!(
        leaf_view["ancestors"],
        json!([{"id": root, "title": "Lore", "slug": "lore", "kind": "generic"}])
    );
    let (_, root_view) = page(&world, root, &world.a.cookie).await;
    assert_eq!(root_view["children"][0]["title"], "Songs");

    // A page can't move under its own descendant, or into another universe.
    assert_error(
        world.update_page(root, json!({"parentId": leaf})).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_parent",
    )
    .await;
    let elsewhere = world.universe("Elsewhere", everyone()).await;
    let foreign = world
        .page(elsewhere, "Foreign", everyone(), doc(vec![]), None)
        .await;
    assert_error(
        world.update_page(leaf, json!({"parentId": foreign})).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_parent",
    )
    .await;
}

/// A page whose stored row no longer reads back (a kind this version doesn't know, say) keeps its
/// place in the tree as a page nobody sees: players who couldn't see it get the tree and the pages
/// around it byte for byte as before, and nothing fails (INV-4). The DM's tree goes without it.
#[tokio::test]
async fn an_unreadable_hidden_page_keeps_its_place_in_the_tree() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let root = world.page(universe, "Lore", everyone(), doc(vec![]), None).await;
    let hidden = world
        .page(universe, "Hidden", dm_only(), doc(vec![]), Some(root))
        .await;
    let leaf = world
        .page(universe, "Songs", everyone(), doc(vec![]), Some(hidden))
        .await;
    let tree_uri = format!("/api/v1/universes/{universe}/tree");
    let uris = [
        tree_uri.clone(),
        format!("/api/v1/pages/{root}"),
        format!("/api/v1/pages/{leaf}"),
    ];
    let raw = |uri: String, cookie: String| {
        let world = &world;
        async move {
            let response = world.app.get_as(&uri, &cookie).await;
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
            body_bytes(response).await
        }
    };
    let mut before = Vec::new();
    for player in [&world.a, &world.b] {
        for uri in &uris {
            before.push(raw(uri.clone(), player.cookie.clone()).await);
        }
    }

    let mut conn = world.app.db.writer.acquire().await.unwrap();
    sqlx::query("UPDATE pages SET kind = 'retired' WHERE id = ?")
        .bind(hidden)
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);

    let mut index = 0;
    for player in [&world.a, &world.b] {
        for uri in &uris {
            assert!(
                raw(uri.clone(), player.cookie.clone()).await == before[index],
                "{} sees {uri} change",
                player.username
            );
            index += 1;
        }
    }
    let (status, tree) = get(&world, &tree_uri, &world.dm.cookie).await;
    assert_eq!(status, StatusCode::OK);
    let nodes: Vec<(Value, Value)> = tree
        .as_array()
        .unwrap()
        .iter()
        .map(|node| (node["title"].clone(), node["parentId"].clone()))
        .collect();
    assert_eq!(
        nodes,
        [(json!("Lore"), Value::Null), (json!("Songs"), json!(root))]
    );
    let (status, leaf_view) = page(&world, leaf, &world.dm.cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(leaf_view["ancestors"][0]["id"], json!(root));
}

#[tokio::test]
async fn stale_versions_conflict() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let id = world.page(universe, "Tower", everyone(), doc(vec![]), None).await;
    let version = world.version(id).await;
    let first = world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/pages/{id}"),
            Some(&world.dm.cookie),
            Some(json!({"version": version, "title": "Tower of Dawn"})),
        )
        .await;
    assert_eq!(first.status(), StatusCode::OK);
    let body = body_json(first).await;
    assert_eq!(body["slug"], "tower-of-dawn");
    assert_eq!(body["dm"]["version"], version + 1);
    let stale = world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/pages/{id}"),
            Some(&world.dm.cookie),
            Some(json!({"version": version, "title": "Tower of Dusk"})),
        )
        .await;
    assert_error(stale, StatusCode::CONFLICT, "version_conflict").await;
}

#[tokio::test]
async fn content_is_validated() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let id = world.page(universe, "Tower", everyone(), doc(vec![]), None).await;
    let cases = [
        (json!({"title": " "}), "invalid_title", "title"),
        (json!({"summary": "x".repeat(301)}), "invalid_summary", "summary"),
        (
            json!({"body": doc(vec![json!({"type": "codeBlock"})])}),
            "rich_text_invalid",
            "body",
        ),
        (
            json!({"body": doc(vec![json!({"type": "paragraph", "content": [
                {"type": "text", "text": "x", "marks": [{"type": "link", "attrs": {"href": "javascript:alert(1)"}}]}
            ]})])}),
            "rich_text_unsafe_link",
            "body",
        ),
        (
            json!({"audience": only(&[world.dm.id])}),
            "unknown_player",
            "audience",
        ),
        (json!({"tags": ["x".repeat(41)]}), "invalid_tag", "tags"),
    ];
    for (change, code, field) in cases {
        let response = world.update_page(id, change).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{code}");
        let error = body_json(response).await;
        assert_eq!(error["error"]["code"], code);
        assert_eq!(error["error"]["field"], field);
    }
}

#[tokio::test]
async fn saves_coalesce_into_revisions_that_can_be_restored() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let id = world
        .page(
            universe,
            "Tower",
            everyone(),
            doc(vec![paragraph("the secret plan")]),
            None,
        )
        .await;
    // Autosaves by the same DM within 10 minutes update one revision.
    world.update_page(id, json!({"summary": "first"})).await;
    world.update_page(id, json!({"summary": "second"})).await;
    let (_, revisions) = get(&world, &format!("/api/v1/pages/{id}/revisions"), &world.dm.cookie).await;
    assert_eq!(revisions.as_array().unwrap().len(), 1);
    let original: Uuid = revisions[0]["id"].as_str().unwrap().parse().unwrap();

    // Make the plan secret; the old revision (where it was plain) is now a widening restore.
    sqlx::query("UPDATE page_revisions SET snapshot = json_set(snapshot, '$.body', json(?)) WHERE id = ?")
        .bind(doc(vec![paragraph("the secret plan")]).to_string())
        .bind(original)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    sqlx::query("UPDATE page_revisions SET created_at = created_at - 3600000")
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    world
        .update_page(
            id,
            json!({"body": doc(vec![secret(dm_only(), "the secret plan")])}),
        )
        .await;
    let (_, revisions) = get(&world, &format!("/api/v1/pages/{id}/revisions"), &world.dm.cookie).await;
    assert_eq!(
        revisions.as_array().unwrap().len(),
        2,
        "an old revision starts a new one"
    );

    let (_, detail) = get(
        &world,
        &format!("/api/v1/pages/{id}/revisions/{original}"),
        &world.dm.cookie,
    )
    .await;
    assert_eq!(detail["widensAudience"], true);
    assert!(
        detail["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line["kind"] == "added")
    );

    let restore_uri = format!("/api/v1/pages/{id}/revisions/{original}/restore");
    let version = world.version(id).await;
    assert_error(
        world
            .app
            .post(&restore_uri, Some(&world.dm.cookie), json!({"version": version}))
            .await,
        StatusCode::CONFLICT,
        "restore_widens",
    )
    .await;
    let restored = world
        .app
        .post(
            &restore_uri,
            Some(&world.dm.cookie),
            json!({"version": version, "confirmWidening": true}),
        )
        .await;
    assert_eq!(restored.status(), StatusCode::OK);
    let (_, for_a) = page(&world, id, &world.a.cookie).await;
    assert!(for_a.to_string().contains("the secret plan"));

    // Players never see revisions.
    assert_error(
        world
            .app
            .get_as(&format!("/api/v1/pages/{id}/revisions"), &world.a.cookie)
            .await,
        StatusCode::FORBIDDEN,
        "forbidden",
    )
    .await;
}

#[tokio::test]
async fn trashed_pages_disappear_for_everyone_until_restored() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let target = world
        .page(universe, "Old Bridge", everyone(), doc(vec![]), None)
        .await;
    let child = world
        .page(universe, "Toll house", everyone(), doc(vec![]), Some(target))
        .await;
    let referrer = world
        .page(
            universe,
            "Rumors",
            everyone(),
            doc(vec![mention(target, "the bridge")]),
            None,
        )
        .await;

    let trashed = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{target}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(trashed.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        page(&world, target, &world.dm.cookie).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, rumors) = page(&world, referrer, &world.a.cookie).await;
    assert!(rumors.get("mentions").is_none());
    assert!(!rumors.to_string().contains(&target.to_string()));
    let (_, rumors_dm) = page(&world, referrer, &world.dm.cookie).await;
    assert_eq!(rumors_dm["dm"]["mentions"][0]["status"], "deleted");
    let (_, trash) = get(&world, "/api/v1/trash", &world.dm.cookie).await;
    assert_eq!(trash[0]["title"], "Old Bridge");

    let restored = world
        .app
        .post(
            &format!("/api/v1/trash/{target}/restore"),
            Some(&world.dm.cookie),
            json!({}),
        )
        .await;
    assert_eq!(restored.status(), StatusCode::OK);
    let (_, rumors) = page(&world, referrer, &world.a.cookie).await;
    assert_eq!(rumors["mentions"][0]["title"], "Old Bridge");

    // Purging (here by the 30-day job) moves children up and drops the page for good.
    world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{target}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    let purged = purge_expired_trash(&world.app.db, now_ms() + 31 * DAY_MS)
        .await
        .unwrap();
    assert_eq!(purged, 1);
    let (_, trash) = get(&world, "/api/v1/trash", &world.dm.cookie).await;
    assert_eq!(trash, json!([]));
    let (_, child_view) = page(&world, child, &world.dm.cookie).await;
    assert!(child_view.get("ancestors").is_none());
    let (_, rumors_dm) = page(&world, referrer, &world.dm.cookie).await;
    assert_eq!(rumors_dm["dm"]["mentions"][0]["status"], "missing");
}

#[tokio::test]
async fn tags_are_dm_only_until_marked_player_visible() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let id = world.page(universe, "Tower", everyone(), doc(vec![]), None).await;
    world
        .update_page(id, json!({"tags": ["Lore", "zqdmtag", "lore"]}))
        .await;
    let (_, for_a) = page(&world, id, &world.a.cookie).await;
    assert!(for_a.get("tags").is_none());
    let (_, tags) = get(&world, "/api/v1/tags", &world.dm.cookie).await;
    assert_eq!(
        tags.as_array().unwrap().len(),
        2,
        "names match case-insensitively"
    );
    let lore = tags
        .as_array()
        .unwrap()
        .iter()
        .find(|tag| tag["name"] == "Lore")
        .unwrap();
    let updated = world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/tags/{}", lore["id"].as_str().unwrap()),
            Some(&world.dm.cookie),
            Some(json!({"playerVisible": true})),
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let (_, for_a) = page(&world, id, &world.a.cookie).await;
    assert_eq!(for_a["tags"], json!([{"name": "Lore"}]));
}

#[tokio::test]
async fn search_finds_only_visible_titles() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    world
        .page(universe, "Über den Nebel", everyone(), doc(vec![]), None)
        .await;
    world
        .page(universe, "Uberwald", dm_only(), doc(vec![]), None)
        .await;
    let (_, hits) = get(&world, "/api/v1/search?q=uber", &world.a.cookie).await;
    let titles: Vec<&str> = hits
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Über den Nebel"]);
    let (_, hits) = get(
        &world,
        "/api/v1/search?q=uber&kind=generic&limit=5",
        &world.dm.cookie,
    )
    .await;
    assert_eq!(hits.as_array().unwrap().len(), 2);
    let (status, _) = get(&world, "/api/v1/search?q=x&limit=nope", &world.a.cookie).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn purging_from_the_trash_moves_children_up_and_clears_the_home_page() {
    let world = World::new().await;
    let app = &world.app;
    let universe = world.universe("Aldermoor", everyone()).await;
    let parent = world.page(universe, "Lore", everyone(), doc(vec![]), None).await;
    let middle = world
        .page(universe, "Songs", everyone(), doc(vec![]), Some(parent))
        .await;
    let child = world
        .page(universe, "Ballads", everyone(), doc(vec![]), Some(middle))
        .await;
    app.call(
        Method::PATCH,
        &format!("/api/v1/universes/{universe}"),
        Some(&world.dm.cookie),
        Some(json!({"homePageId": middle})),
    )
    .await;
    app.call(
        Method::DELETE,
        &format!("/api/v1/pages/{middle}"),
        Some(&world.dm.cookie),
        None,
    )
    .await;

    // A trashed home page can't be chosen again, and neither can another universe's page.
    assert_error(
        app.call(
            Method::PATCH,
            &format!("/api/v1/universes/{universe}"),
            Some(&world.dm.cookie),
            Some(json!({"homePageId": middle})),
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_home_page",
    )
    .await;
    let elsewhere = world.universe("Elsewhere", everyone()).await;
    let foreign = world
        .page(elsewhere, "Foreign", everyone(), doc(vec![]), None)
        .await;
    assert_error(
        app.call(
            Method::PATCH,
            &format!("/api/v1/universes/{universe}"),
            Some(&world.dm.cookie),
            Some(json!({"homePageId": foreign})),
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_home_page",
    )
    .await;

    let purged = app
        .call(
            Method::DELETE,
            &format!("/api/v1/trash/{middle}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(purged.status(), StatusCode::NO_CONTENT);
    let (_, ballads) = page(&world, child, &world.dm.cookie).await;
    assert_eq!(ballads["dm"]["parentId"], json!(parent), "children move up");
    let (_, home) = get(&world, &format!("/api/v1/universes/{universe}"), &world.dm.cookie).await;
    assert!(home["dm"].get("homePageId").is_none(), "the home page is cleared");
    // Purging something that isn't in the trash is a 404.
    assert_error(
        app.call(
            Method::DELETE,
            &format!("/api/v1/trash/{parent}"),
            Some(&world.dm.cookie),
            None,
        )
        .await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
}

#[tokio::test]
async fn tag_names_stay_unique() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let id = world.page(universe, "Tower", everyone(), doc(vec![]), None).await;
    world.update_page(id, json!({"tags": ["Lore", "Rumor"]})).await;
    let (_, tags) = get(&world, "/api/v1/tags", &world.dm.cookie).await;
    let rumor = tags
        .as_array()
        .unwrap()
        .iter()
        .find(|tag| tag["name"] == "Rumor")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_error(
        world
            .app
            .call(
                Method::PATCH,
                &format!("/api/v1/tags/{rumor}"),
                Some(&world.dm.cookie),
                Some(json!({"name": "LORE"})),
            )
            .await,
        StatusCode::CONFLICT,
        "tag_exists",
    )
    .await;
    let renamed = world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/tags/{rumor}"),
            Some(&world.dm.cookie),
            Some(json!({"name": "Rumours"})),
        )
        .await;
    assert_eq!(body_json(renamed).await["name"], "Rumours");
}

#[tokio::test]
async fn secret_blocks_may_only_name_players() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let id = world.page(universe, "Tower", everyone(), doc(vec![]), None).await;
    for audience in [only(&[world.dm.id]), only(&[Uuid::now_v7()])] {
        let response = world
            .update_page(id, json!({"body": doc(vec![secret(audience, "x")])}))
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let error = body_json(response).await;
        assert_eq!(error["error"]["code"], "unknown_player");
        assert_eq!(error["error"]["field"], "body");
    }
    let ok = world
        .update_page(id, json!({"body": doc(vec![secret(only(&[world.a.id]), "x")])}))
        .await;
    assert_eq!(ok.status(), StatusCode::OK);
}

#[tokio::test]
async fn universes_can_be_renamed_after_a_listed_player_is_promoted() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", only(&[world.a.id])).await;
    world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", world.a.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    let renamed = world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/universes/{universe}"),
            Some(&world.dm.cookie),
            Some(json!({"name": "Aldermoor Reborn"})),
        )
        .await;
    assert_eq!(renamed.status(), StatusCode::OK);
}

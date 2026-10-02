//! Sheets over HTTP (SPEC §6): validation, per-viewer projection, DM defaults, containment, list
//! filters and revisions, as the DM and as two players.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{World, assert_error, body_json, doc, everyone, only, paragraph, secret};
use serde_json::{Value, json};
use uuid::Uuid;

fn rich(text: &str) -> Value {
    doc(vec![paragraph(text)])
}

#[tokio::test]
async fn open_threads_stay_dm_only_through_every_save() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let sheet =
        json!({"story": {"recap": {"value": rich("We won")}, "openThreads": {"value": rich("the lich")}}});
    let session = world
        .typed_page(
            universe,
            "sessionLog",
            "Session 1",
            everyone(),
            sheet.clone(),
            None,
        )
        .await;
    // The editor re-sends its draft (without an audience on open threads) with every save.
    for _ in 0..2 {
        let response = world.update_page(session, json!({"sheet": sheet})).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let for_a = world.view(session, &world.a.cookie).await.unwrap();
    assert_eq!(for_a["sheet"]["story"]["recap"]["value"], rich("We won"));
    assert!(for_a["sheet"]["story"].get("openThreads").is_none());
    assert!(!for_a.to_string().contains("the lich"));
    let for_dm = world.view(session, &world.dm.cookie).await.unwrap();
    assert_eq!(
        for_dm["sheet"]["story"]["openThreads"]["audience"],
        json!({"kind": "dm"})
    );

    // Sharing takes an explicit audience.
    let shared = json!({"story": {"openThreads": {"value": rich("the lich"), "audience": everyone()}}});
    assert_eq!(
        world
            .update_page(session, json!({"sheet": shared}))
            .await
            .status(),
        StatusCode::OK
    );
    let for_a = world.view(session, &world.a.cookie).await.unwrap();
    assert_eq!(for_a["sheet"]["story"]["openThreads"]["value"], rich("the lich"));
}

#[tokio::test]
async fn sections_fields_and_secret_blocks_narrow_for_each_player() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let sheet = json!({
        "session": {"number": {"value": 4}, "playedOn": {"value": "2026-09-01", "audience": only(&[world.a.id])}},
        "story": {
            "audience": only(&[world.a.id, world.b.id]),
            "recap": {"value": doc(vec![paragraph("open recap"), secret(only(&[world.b.id]), "only for b")])},
            "loot": {"value": rich("a golden cup"), "audience": only(&[world.a.id])},
        },
        "dm": {"prep": {"value": rich("the ambush")}},
    });
    let session = world
        .typed_page(universe, "sessionLog", "Session 4", everyone(), sheet, None)
        .await;
    let for_a = world.view(session, &world.a.cookie).await.unwrap().to_string();
    let for_b = world.view(session, &world.b.cookie).await.unwrap().to_string();
    for (view, sees, hidden) in [
        (
            &for_a,
            ["2026-09-01", "a golden cup", "open recap"],
            ["only for b", "the ambush"],
        ),
        (
            &for_b,
            ["only for b", "open recap", "\"number\""],
            ["2026-09-01", "a golden cup"],
        ),
    ] {
        for text in sees {
            assert!(view.contains(text), "{text} missing from {view}");
        }
        for text in hidden {
            assert!(!view.contains(text), "{text} leaked into {view}");
        }
        assert!(!view.contains("audience"), "players never receive audiences");
        assert!(!view.contains("the ambush"), "the DM group is DM-only");
    }
}

#[tokio::test]
async fn sheet_input_is_validated_field_by_field() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let character = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let check = |sheet: Value, code: &'static str, field: &'static str| {
        let world = &world;
        async move {
            let response = world.update_page(character, json!({"sheet": sheet})).await;
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let error = body_json(response).await;
            assert_eq!(error["error"]["code"], code, "{error}");
            assert_eq!(error["error"]["field"], field, "{error}");
        }
    };
    check(
        json!({"quickFacts": {"characterType": {"value": {"key": "dragon"}}}}),
        "unknown_option",
        "sheet.quickFacts.characterType",
    )
    .await;
    check(
        json!({"divine": {"divineDomains": {"value": {"type": "doc", "content": [{"type": "script"}]}}}}),
        "rich_text_invalid",
        "sheet.divine.divineDomains",
    )
    .await;
    check(
        json!({"quickFacts": {"favouriteColour": {"value": "red"}}}),
        "invalid_sheet",
        "sheet",
    )
    .await;
    check(json!({"kind": "site"}), "invalid_sheet", "sheet").await;
    check(
        json!({"quickFacts": {"audience": only(&[world.dm.id])}}),
        "unknown_player",
        "sheet",
    )
    .await;
    // Values that don't fit their field name it too (ADR-075), as a bad value of the field's type
    // where it has one: a month of 300, a number beyond 64 bits, a sort key JavaScript can't read.
    let date = |value: Value| json!({"quickFacts": {"dateOfBirth": {"value": value}}});
    for value in [
        json!({"sortKey": 0, "display": "Spring", "parts": {"year": 1492, "month": 300}}),
        json!({"sortKey": 0, "display": "Spring", "parts": {"year": 1492, "month": 1e20}}),
        json!({"sortKey": 1e20, "display": "Spring"}),
        json!({"sortKey": i64::MAX, "display": "Spring"}),
    ] {
        check(date(value), "invalid_date", "sheet.quickFacts.dateOfBirth").await;
    }
    check(
        json!({"quickFacts": {"playerAccount": {"value": "not an id"}}}),
        "invalid_sheet",
        "sheet.quickFacts.playerAccount",
    )
    .await;
    let session = world
        .typed_page(universe, "sessionLog", "Session 1", everyone(), json!({}), None)
        .await;
    let response = world
        .update_page(
            session,
            json!({"sheet": {"session": {"number": {"value": 1e20}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let error = body_json(response).await;
    assert_eq!(error["error"]["code"], "invalid_number", "{error}");
    assert_eq!(error["error"]["field"], "sheet.session.number", "{error}");
    // Generic articles have no sheet.
    let article = world.page(universe, "Lore", everyone(), doc(vec![]), None).await;
    let response = world.update_page(article, json!({"sheet": {}})).await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_sheet").await;
}

#[tokio::test]
async fn account_fields_show_names_only_where_visible_and_keep_saving_after_deactivation() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let sheet = json!({"session": {"attendees": {"value": [world.a.id, world.b.id], "audience": only(&[world.b.id])}}});
    let session = world
        .typed_page(
            universe,
            "sessionLog",
            "Session 2",
            everyone(),
            sheet.clone(),
            None,
        )
        .await;
    let for_a = world.view(session, &world.a.cookie).await.unwrap();
    let for_b = world.view(session, &world.b.cookie).await.unwrap();
    assert!(for_a.get("accounts").is_none());
    assert!(!for_a.to_string().contains("Player B"));
    let names: Vec<&str> = for_b["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["displayName"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"Player A") && names.contains(&"Player B"));

    // A deactivated attendee doesn't block saving the rest of the sheet.
    let deactivated = world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/deactivate", world.a.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert!(deactivated.status().is_success());
    let mut changed = sheet.clone();
    changed["story"] = json!({"recap": {"value": rich("still here")}});
    assert_eq!(
        world
            .update_page(session, json!({"sheet": changed}))
            .await
            .status(),
        StatusCode::OK
    );
    // A new id that isn't a player is refused.
    let mut foreign = sheet;
    foreign["session"]["attendees"]["value"] = json!([world.dm.id]);
    assert_error(
        world.update_page(session, json!({"sheet": foreign})).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown_player",
    )
    .await;
}

#[tokio::test]
async fn containment_follows_the_kinds() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let region = world
        .typed_page(universe, "region", "The North", everyone(), json!({}), None)
        .await;
    let site = world
        .typed_page(universe, "site", "Frostgate", everyone(), json!({}), Some(region))
        .await;
    world
        .typed_page(universe, "site", "The Inn", everyone(), json!({}), Some(site))
        .await;
    for (kind, parent) in [
        ("region", site),
        ("character", region),
        ("sessionLog", region),
        ("site", Uuid::now_v7()),
    ] {
        let response = world
            .app
            .post(
                "/api/v1/pages",
                Some(&world.dm.cookie),
                json!({"universeId": universe, "kind": kind, "title": "X", "parentId": parent}),
            )
            .await;
        assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_parent").await;
    }
}

#[tokio::test]
async fn divine_follows_the_character_type_everywhere() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let shrine = world
        .page(universe, "The Shrine", everyone(), doc(vec![]), None)
        .await;
    let divine = json!({"divineDomains": {"value": doc(vec![common::mention(shrine, "the shrine")])}});
    let npc = world
        .typed_page(
            universe,
            "character",
            "Brother Aldric",
            everyone(),
            json!({"quickFacts": {"characterType": {"value": {"key": "npc"}}}, "divine": divine.clone()}),
            None,
        )
        .await;
    let for_a = world.view(npc, &world.a.cookie).await.unwrap();
    assert!(for_a["sheet"].get("divine").is_none());
    let shrine_for_a = world.view(shrine, &world.a.cookie).await.unwrap();
    assert!(
        shrine_for_a.get("backlinks").is_none(),
        "no backlink from a closed Divine section"
    );

    let deity = json!({
        "quickFacts": {"characterType": {"value": {"key": "deity"}, "audience": only(&[world.a.id])}},
        "divine": divine,
    });
    assert_eq!(
        world.update_page(npc, json!({"sheet": deity})).await.status(),
        StatusCode::OK
    );
    let for_a = world.view(npc, &world.a.cookie).await.unwrap();
    let for_b = world.view(npc, &world.b.cookie).await.unwrap();
    assert!(for_a["sheet"]["divine"].is_object());
    assert!(
        for_b["sheet"].get("divine").is_none(),
        "B can't see the type, so B can't see Divine"
    );
    assert_eq!(
        world.view(shrine, &world.a.cookie).await.unwrap()["backlinks"][0]["id"],
        json!(npc)
    );
    assert!(
        world
            .view(shrine, &world.b.cookie)
            .await
            .unwrap()
            .get("backlinks")
            .is_none()
    );
}

#[tokio::test]
async fn lists_filter_on_what_each_viewer_may_see() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let dead = json!({"quickFacts": {
        "characterType": {"value": {"key": "npc"}},
        "status": {"value": {"key": "dead"}, "audience": only(&[world.a.id])},
    }});
    let ghost = world
        .typed_page(universe, "character", "Old Mara", everyone(), dead, None)
        .await;
    world
        .typed_page(
            universe,
            "character",
            "Young Tam",
            everyone(),
            json!({"quickFacts": {"status": {"value": {"key": "alive"}}}}),
            None,
        )
        .await;
    world.update_page(ghost, json!({"tags": ["Ghosts"]})).await;
    let list = |cookie: String, query: &'static str| {
        let world = &world;
        async move {
            let response = world
                .app
                .get_as(&format!("/api/v1/universes/{universe}/pages{query}"), &cookie)
                .await;
            assert_eq!(response.status(), StatusCode::OK);
            body_json(response).await
        }
    };
    let titles = |list: &Value| -> Vec<String> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|item| item["title"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        titles(&list(world.a.cookie.clone(), "?kind=character&status=dead").await),
        ["Old Mara"]
    );
    assert!(titles(&list(world.b.cookie.clone(), "?kind=character&status=dead").await).is_empty());
    let for_b = list(world.b.cookie.clone(), "?kind=character").await;
    assert_eq!(titles(&for_b), ["Old Mara", "Young Tam"]);
    assert!(
        !for_b.to_string().contains("dead"),
        "B never sees the hidden status"
    );
    // A DM-only tag answers exactly like a tag that doesn't exist.
    assert_eq!(
        list(world.b.cookie.clone(), "?tag=ghosts").await,
        list(world.b.cookie.clone(), "?tag=nothing").await
    );
    assert_eq!(
        titles(&list(world.dm.cookie.clone(), "?tag=ghosts").await),
        ["Old Mara"]
    );
    // A hidden universe is a 404, like a missing one.
    let hidden = world.universe("Secret", common::dm_only()).await;
    let response = world
        .app
        .get_as(&format!("/api/v1/universes/{hidden}/pages"), &world.a.cookie)
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sessions_list_by_the_number_each_viewer_may_see() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    for (title, number, audience) in [
        ("Third", 3, None),
        ("First", 1, None),
        ("Second", 2, Some(only(&[world.a.id]))),
    ] {
        let mut slot = json!({"value": number});
        if let Some(audience) = audience {
            slot["audience"] = audience;
        }
        world
            .typed_page(
                universe,
                "sessionLog",
                title,
                everyone(),
                json!({"session": {"number": slot}}),
                None,
            )
            .await;
    }
    let order = |cookie: String| {
        let world = &world;
        async move {
            let list = body_json(
                world
                    .app
                    .get_as(
                        &format!("/api/v1/universes/{universe}/pages?kind=sessionLog"),
                        &cookie,
                    )
                    .await,
            )
            .await;
            list.as_array()
                .unwrap()
                .iter()
                .map(|item| item["title"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(order(world.a.cookie.clone()).await, ["First", "Second", "Third"]);
    // B can't see the second session's number, so it sorts after the numbered ones.
    assert_eq!(order(world.b.cookie.clone()).await, ["First", "Third", "Second"]);
}

#[tokio::test]
async fn restoring_a_revision_that_reveals_a_hidden_value_asks_first() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let open = json!({"quickFacts": {"status": {"value": {"key": "dead"}}}});
    let character = world
        .typed_page(universe, "character", "Aldric", everyone(), open, None)
        .await;
    // An hour later (so the next save starts a new revision instead of updating this one).
    sqlx::query("UPDATE page_revisions SET created_at = created_at - 3600000")
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    let hidden = json!({"quickFacts": {"status": {"value": {"key": "dead"}, "audience": common::dm_only()}}});
    assert_eq!(
        world
            .update_page(character, json!({"sheet": hidden}))
            .await
            .status(),
        StatusCode::OK
    );
    let revisions = body_json(
        world
            .app
            .get_as(&format!("/api/v1/pages/{character}/revisions"), &world.dm.cookie)
            .await,
    )
    .await;
    let first = revisions.as_array().unwrap().last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let version = world.version(character).await;
    let restore = |confirm: bool| {
        let world = &world;
        let first = first.clone();
        async move {
            world
                .app
                .call(
                    Method::POST,
                    &format!("/api/v1/pages/{character}/revisions/{first}/restore"),
                    Some(&world.dm.cookie),
                    Some(json!({"version": version, "confirmWidening": confirm})),
                )
                .await
        }
    };
    assert_error(restore(false).await, StatusCode::CONFLICT, "restore_widens").await;
    assert_eq!(restore(true).await.status(), StatusCode::OK);
    let for_a = world.view(character, &world.a.cookie).await.unwrap();
    assert_eq!(
        for_a["sheet"]["quickFacts"]["status"]["value"],
        json!({"key": "dead"})
    );
}

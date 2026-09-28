//! Relations over HTTP (SPEC §5.3): rules, per-viewer visibility from both ends, gates, notes,
//! trash and derived lists, as the DM and as two players.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{World, assert_error, body_json, dm_only, doc, everyone, only};
use serde_json::{Value, json};
use uuid::Uuid;

fn relation_ids(view: &Value) -> Vec<Uuid> {
    view.get("relations")
        .and_then(Value::as_array)
        .map(|relations| {
            relations
                .iter()
                .map(|r| r["id"].as_str().unwrap().parse().unwrap())
                .collect()
        })
        .unwrap_or_default()
}

async fn patch_relation(
    world: &World,
    id: Uuid,
    mut change: Value,
) -> axum::http::Response<axum::body::Body> {
    let view = body_json(
        world
            .app
            .get_as(
                &format!("/api/v1/pages/{}", change["_page"].as_str().unwrap()),
                &world.dm.cookie,
            )
            .await,
    )
    .await;
    let version = view["relations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|relation| relation["id"] == json!(id))
        .unwrap()["dm"]["version"]
        .clone();
    change.as_object_mut().unwrap().remove("_page");
    change["version"] = version;
    world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/relations/{id}"),
            Some(&world.dm.cookie),
            Some(change),
        )
        .await
}

#[tokio::test]
async fn relations_start_dm_only_and_read_from_both_ends() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let inn = world
        .typed_page(universe, "site", "The Inn", everyone(), json!({}), None)
        .await;
    let born = world
        .relation(
            json!({"sourcePageId": aldric, "targetPageId": inn, "kind": "bornIn",
                         "descriptor": "in the cellar", "attitudeForward": 2, "attitudeBackward": -1}),
        )
        .await;
    for player in [&world.a, &world.b] {
        assert!(
            relation_ids(&world.view(aldric, &player.cookie).await.unwrap()).is_empty(),
            "DM-only by default"
        );
    }
    let from_aldric = world.view(aldric, &world.dm.cookie).await.unwrap();
    let from_inn = world.view(inn, &world.dm.cookie).await.unwrap();
    assert_eq!(from_aldric["relations"][0]["direction"], "outgoing");
    assert_eq!(
        from_aldric["relations"][0]["attitude"],
        json!({"towardOther": 2, "fromOther": -1})
    );
    assert_eq!(from_inn["relations"][0]["direction"], "incoming");
    assert_eq!(
        from_inn["relations"][0]["attitude"],
        json!({"towardOther": -1, "fromOther": 2})
    );
    assert_eq!(from_inn["relations"][0]["other"]["id"], json!(aldric));

    let version_before = world.version(aldric).await;
    let response = patch_relation(
        &world,
        born,
        json!({"_page": aldric, "audience": only(&[world.a.id])}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        world.version(aldric).await,
        version_before,
        "relation writes never touch the pages"
    );
    let for_a = world.view(inn, &world.a.cookie).await.unwrap();
    assert_eq!(relation_ids(&for_a), [born]);
    assert_eq!(for_a["relations"][0]["descriptor"], "in the cellar");
    assert!(for_a["relations"][0].get("dm").is_none());
    assert!(relation_ids(&world.view(inn, &world.b.cookie).await.unwrap()).is_empty());
}

#[tokio::test]
async fn the_catalogue_rules_are_enforced() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let mara = world
        .typed_page(universe, "character", "Mara", everyone(), json!({}), None)
        .await;
    let inn = world
        .typed_page(universe, "site", "The Inn", everyone(), json!({}), None)
        .await;
    let mill = world
        .typed_page(universe, "site", "The Mill", everyone(), json!({}), None)
        .await;
    let create = |request: Value| {
        let world = &world;
        async move {
            world
                .app
                .post("/api/v1/relations", Some(&world.dm.cookie), request)
                .await
        }
    };
    world
        .relation(json!({"sourcePageId": aldric, "targetPageId": inn, "kind": "bornIn"}))
        .await;
    let cases = [
        (
            json!({"sourcePageId": aldric, "targetPageId": mill, "kind": "bornIn"}),
            "relation_cardinality",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": aldric, "kind": "friendOf"}),
            "relation_to_self",
        ),
        (
            json!({"sourcePageId": inn, "targetPageId": mill, "kind": "bornIn"}),
            "relation_source_kind",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": mara, "kind": "residesIn"}),
            "relation_target_kind",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": mara, "kind": "worships"}),
            "relation_target_rule",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": mara, "kind": "custom"}),
            "invalid_relation_label",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": mara, "kind": "friendOf", "customLabel": "x", "customInverse": "y"}),
            "invalid_relation_label",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": mara, "kind": "rivalOf", "attitudeForward": 4}),
            "invalid_attitude",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": Uuid::now_v7(), "kind": "friendOf"}),
            "invalid_relation_page",
        ),
    ];
    for (request, code) in cases {
        assert_error(create(request).await, StatusCode::UNPROCESSABLE_ENTITY, code).await;
    }
    // Symmetric kinds exist once, whichever way they were created.
    world
        .relation(json!({"sourcePageId": aldric, "targetPageId": mara, "kind": "siblingOf"}))
        .await;
    assert_error(
        create(json!({"sourcePageId": mara, "targetPageId": aldric, "kind": "siblingOf"})).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "relation_exists",
    )
    .await;
    // Worshipping a deity works; custom relations carry their own labels both ways.
    let pale = world
        .typed_page(
            universe,
            "character",
            "The Pale Lady",
            everyone(),
            json!({"quickFacts": {"characterType": {"value": {"key": "deity"}}}}),
            None,
        )
        .await;
    world
        .relation(json!({"sourcePageId": aldric, "targetPageId": pale, "kind": "worships"}))
        .await;
    world
        .relation(json!({"sourcePageId": aldric, "targetPageId": mara, "kind": "custom",
                         "customLabel": "sworn shield of", "customInverse": "protected by", "audience": everyone()}))
        .await;
    let for_mara = world.view(mara, &world.a.cookie).await.unwrap();
    assert_eq!(for_mara["relations"][0]["label"], "protected by");
    assert!(!for_mara.to_string().contains("sworn shield of"));
}

#[tokio::test]
async fn a_region_site_character_chain_reads_right_for_everyone() {
    // SPEC §12 M4 done-when: Region → Site → Character (born there, living there), mixed audiences.
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let north = world
        .typed_page(universe, "region", "The North", everyone(), json!({}), None)
        .await;
    let frostgate = world
        .typed_page(
            universe,
            "site",
            "Frostgate",
            only(&[world.a.id]),
            json!({}),
            Some(north),
        )
        .await;
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let mara = world
        .typed_page(universe, "character", "Mara", everyone(), json!({}), None)
        .await;
    let born = world
        .relation(json!({"sourcePageId": aldric, "targetPageId": frostgate, "kind": "bornIn", "audience": everyone()}))
        .await;
    let lives = world
        .relation(json!({"sourcePageId": aldric, "targetPageId": frostgate, "kind": "residesIn", "audience": everyone()}))
        .await;
    let mara_lives = world
        .relation(json!({"sourcePageId": mara, "targetPageId": north, "kind": "residesIn", "audience": only(&[world.b.id])}))
        .await;

    // The DM sees everything, from every side.
    let aldric_dm = world.view(aldric, &world.dm.cookie).await.unwrap();
    let mut ids = relation_ids(&aldric_dm);
    ids.sort();
    let mut expected = vec![born, lives];
    expected.sort();
    assert_eq!(ids, expected);
    let frostgate_dm = world.view(frostgate, &world.dm.cookie).await.unwrap();
    assert!(
        frostgate_dm["relations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["direction"] == "incoming")
    );
    let north_dm = world.view(north, &world.dm.cookie).await.unwrap();
    let residents: Vec<(String, String)> = north_dm["derived"]["residents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["character"]["title"].as_str().unwrap().to_owned(),
                r["place"]["title"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        residents,
        [
            ("Aldric".to_owned(), "Frostgate".to_owned()),
            ("Mara".to_owned(), "The North".to_owned())
        ]
    );
    assert_eq!(
        north_dm["derived"]["residents"][0]["kinds"],
        json!(["bornIn", "residesIn"])
    );

    // A sees Frostgate, so the chain is whole for A (Mara's home is B's only).
    let aldric_a = world.view(aldric, &world.a.cookie).await.unwrap();
    assert_eq!(relation_ids(&aldric_a).len(), 2);
    let north_a = world.view(north, &world.a.cookie).await.unwrap();
    assert_eq!(north_a["derived"]["residents"].as_array().unwrap().len(), 1);
    assert_eq!(
        north_a["derived"]["residents"][0]["character"]["id"],
        json!(aldric)
    );
    assert_eq!(north_a["children"][0]["id"], json!(frostgate));

    // B can't see Frostgate: its relations don't exist for B, and it adds nobody to the North.
    let aldric_b = world.view(aldric, &world.b.cookie).await.unwrap();
    assert!(relation_ids(&aldric_b).is_empty());
    assert!(!aldric_b.to_string().contains("Frostgate"));
    let north_b = world.view(north, &world.b.cookie).await.unwrap();
    assert_eq!(north_b["derived"]["residents"].as_array().unwrap().len(), 1);
    assert_eq!(north_b["derived"]["residents"][0]["character"]["id"], json!(mara));
    assert!(!north_b.to_string().contains("Frostgate"));
    assert!(world.view(frostgate, &world.b.cookie).await.is_none());
    assert_eq!(
        relation_ids(&world.view(mara, &world.b.cookie).await.unwrap()),
        [mara_lives]
    );
    assert!(relation_ids(&world.view(mara, &world.a.cookie).await.unwrap()).is_empty());
}

#[tokio::test]
async fn a_section_showing_a_relation_gates_it_on_both_pages() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    // The session's "session" section (which shows "PCs present") is for A only.
    let session = world
        .typed_page(
            universe,
            "sessionLog",
            "Session 5",
            everyone(),
            json!({"session": {"audience": only(&[world.a.id]), "number": {"value": 5}}}),
            None,
        )
        .await;
    let present = world
        .relation(json!({"sourcePageId": session, "targetPageId": aldric, "kind": "featuresCharacter", "audience": everyone()}))
        .await;
    let aldric_a = world.view(aldric, &world.a.cookie).await.unwrap();
    assert_eq!(relation_ids(&aldric_a), [present]);
    assert_eq!(aldric_a["derived"]["sessions"][0]["page"]["id"], json!(session));
    assert_eq!(aldric_a["derived"]["sessions"][0]["number"], 5);
    let aldric_b = world.view(aldric, &world.b.cookie).await.unwrap();
    assert!(
        relation_ids(&aldric_b).is_empty(),
        "the gate narrows the relation for B"
    );
    assert!(aldric_b.get("derived").is_none());
    // The DM sees the narrowing on the relation, and in "Still hidden".
    let aldric_dm = world.view(aldric, &world.dm.cookie).await.unwrap();
    assert_eq!(
        aldric_dm["relations"][0]["dm"]["effectiveAudience"],
        only(&[world.a.id])
    );
    assert!(
        aldric_dm["dm"]["stillHidden"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["kind"] == "relation")
    );
    // Opening the section opens the relation.
    let open = json!({"session": {"number": {"value": 5}}});
    assert_eq!(
        world.update_page(session, json!({"sheet": open})).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        relation_ids(&world.view(aldric, &world.b.cookie).await.unwrap()),
        [present]
    );
}

#[tokio::test]
async fn shared_secrets_stay_dm_only_until_shared() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let mara = world
        .typed_page(universe, "character", "Mara", everyone(), json!({}), None)
        .await;
    let bond = world
        .relation(
            json!({"sourcePageId": aldric, "targetPageId": mara, "kind": "friendOf", "audience": everyone(),
                         "notes": {"reason": {"value": "saved each other"}}}),
        )
        .await;
    // Added later, without an audience.
    let notes =
        json!({"reason": {"value": "saved each other"}, "sharedSecrets": {"value": "the stolen crown"}});
    let response = patch_relation(&world, bond, json!({"_page": aldric, "notes": notes})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let for_a = world.view(mara, &world.a.cookie).await.unwrap().to_string();
    assert!(for_a.contains("saved each other"));
    assert!(!for_a.contains("the stolen crown"));
    let for_dm = world.view(mara, &world.dm.cookie).await.unwrap();
    assert_eq!(
        for_dm["relations"][0]["notes"]["sharedSecrets"]["audience"],
        dm_only()
    );
    // A stale version is refused.
    let stale = world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/relations/{bond}"),
            Some(&world.dm.cookie),
            Some(json!({"version": 1, "descriptor": "old friends"})),
        )
        .await;
    assert_error(stale, StatusCode::CONFLICT, "version_conflict").await;
}

#[tokio::test]
async fn trashing_an_end_hides_its_relations_and_a_restore_reports_conflicts() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let inn = world
        .typed_page(universe, "site", "The Inn", everyone(), json!({}), None)
        .await;
    let mill = world
        .typed_page(universe, "site", "The Mill", everyone(), json!({}), None)
        .await;
    let first = world
        .relation(
            json!({"sourcePageId": aldric, "targetPageId": inn, "kind": "bornIn", "audience": everyone()}),
        )
        .await;
    let trash = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{inn}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(trash.status(), StatusCode::NO_CONTENT);
    assert!(
        relation_ids(&world.view(aldric, &world.dm.cookie).await.unwrap()).is_empty(),
        "hidden from DMs too"
    );
    // With the inn in the trash, a second birthplace is allowed…
    let second = world
        .relation(
            json!({"sourcePageId": aldric, "targetPageId": mill, "kind": "bornIn", "audience": everyone()}),
        )
        .await;
    // …and restoring the inn brings back the first, reported as a conflict, not resolved.
    let restore = world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/trash/{inn}/restore"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(restore.status(), StatusCode::OK);
    let aldric_dm = world.view(aldric, &world.dm.cookie).await.unwrap();
    assert_eq!(relation_ids(&aldric_dm).len(), 2);
    let mut conflicts: Vec<Uuid> =
        serde_json::from_value(aldric_dm["dm"]["relationConflicts"].clone()).unwrap();
    conflicts.sort();
    let mut expected = vec![first, second];
    expected.sort();
    assert_eq!(conflicts, expected);
    assert!(
        world
            .view(aldric, &world.a.cookie)
            .await
            .unwrap()
            .get("dm")
            .is_none()
    );
    // Deleting one clears it.
    let deleted = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/relations/{second}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        world.view(aldric, &world.dm.cookie).await.unwrap()["dm"]["relationConflicts"],
        json!([])
    );
    let again = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/relations/{second}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(again.status(), StatusCode::NOT_FOUND);
    let _ = doc(vec![]);
}

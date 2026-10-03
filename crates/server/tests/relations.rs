//! Relations over HTTP (SPEC §5.3): rules, per-viewer visibility from both ends, gates, notes,
//! trash and derived lists, as the DM and as two players.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{World, assert_error, body_json, dm_only, doc, everyone, mention, only, paragraph};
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
    // Pages in the trash can't take new relations, at either end.
    let ghost = world
        .typed_page(universe, "character", "Ghost", everyone(), json!({}), None)
        .await;
    let ruin = world
        .typed_page(universe, "site", "The Ruin", everyone(), json!({}), None)
        .await;
    for page in [ghost, ruin] {
        let trashed = world
            .app
            .call(
                Method::DELETE,
                &format!("/api/v1/pages/{page}"),
                Some(&world.dm.cookie),
                None,
            )
            .await;
        assert_eq!(trashed.status(), StatusCode::NO_CONTENT);
    }
    world
        .relation(json!({"sourcePageId": aldric, "targetPageId": inn, "kind": "bornIn"}))
        .await;
    let pair = |kind: &str| json!({"sourcePageId": aldric, "targetPageId": mara, "kind": kind});
    let with = |kind: &str, extra: Value| {
        let mut request = pair(kind);
        request
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        request
    };
    let cases = [
        (
            json!({"sourcePageId": aldric, "targetPageId": mill, "kind": "bornIn"}),
            "relation_cardinality",
            "kind",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": aldric, "kind": "friendOf"}),
            "relation_to_self",
            "targetPageId",
        ),
        (
            json!({"sourcePageId": inn, "targetPageId": mill, "kind": "bornIn"}),
            "relation_source_kind",
            "sourcePageId",
        ),
        (pair("residesIn"), "relation_target_kind", "targetPageId"),
        (pair("worships"), "relation_target_rule", "targetPageId"),
        // Custom relations need both labels (each one line of up to 60 characters); other kinds
        // take none.
        (pair("custom"), "invalid_relation_label", "customLabel"),
        (
            with("custom", json!({"customLabel": "sworn shield of"})),
            "invalid_relation_label",
            "customInverse",
        ),
        (
            with(
                "custom",
                json!({"customLabel": "x".repeat(61), "customInverse": "y"}),
            ),
            "invalid_relation_label",
            "customLabel",
        ),
        (
            with("custom", json!({"customLabel": "x", "customInverse": "a\u{7}b"})),
            "invalid_relation_label",
            "customInverse",
        ),
        (
            with("friendOf", json!({"customLabel": "x", "customInverse": "y"})),
            "invalid_relation_label",
            "customLabel",
        ),
        (
            with("friendOf", json!({"descriptor": "x".repeat(101)})),
            "invalid_descriptor",
            "descriptor",
        ),
        (
            with("rivalOf", json!({"attitudeForward": 4})),
            "invalid_attitude",
            "attitudeForward",
        ),
        (
            with("rivalOf", json!({"attitudeBackward": -4})),
            "invalid_attitude",
            "attitudeBackward",
        ),
        (
            with("friendOf", json!({"since": {"sortKey": 0, "display": ""}})),
            "invalid_date",
            "since",
        ),
        (
            with(
                "friendOf",
                json!({"until": {"sortKey": i64::MAX, "display": "the end of days"}}),
            ),
            "invalid_date",
            "until",
        ),
        (
            with(
                "friendOf",
                json!({"notes": {"reason": {"value": "x".repeat(4001)}}}),
            ),
            "invalid_note",
            "notes",
        ),
        (
            with(
                "friendOf",
                json!({"notes": {"reason": {"value": "x", "audience": only(&[world.dm.id])}}}),
            ),
            "unknown_player",
            "notes",
        ),
        (
            with("friendOf", json!({"audience": only(&[world.dm.id])})),
            "unknown_player",
            "audience",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": Uuid::now_v7(), "kind": "friendOf"}),
            "invalid_relation_page",
            "targetPageId",
        ),
        (
            json!({"sourcePageId": Uuid::now_v7(), "targetPageId": inn, "kind": "bornIn"}),
            "invalid_relation_page",
            "sourcePageId",
        ),
        (
            json!({"sourcePageId": ghost, "targetPageId": mill, "kind": "bornIn"}),
            "invalid_relation_page",
            "sourcePageId",
        ),
        (
            json!({"sourcePageId": mara, "targetPageId": ruin, "kind": "residesIn"}),
            "invalid_relation_page",
            "targetPageId",
        ),
    ];
    for (request, code, field) in cases {
        assert_error_at(
            create(request.clone()).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            code,
            field,
        )
        .await;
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
    // Directed kinds exist once per direction (a second identical row is refused, not a 500).
    world.relation(pair("parentOf")).await;
    assert_error_at(
        create(pair("parentOf")).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "relation_exists",
        "targetPageId",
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
    let sworn = world
        .relation(json!({"sourcePageId": aldric, "targetPageId": mara, "kind": "custom",
                         "customLabel": "sworn shield of", "customInverse": "protected by", "audience": everyone()}))
        .await;
    let for_mara = world.view(mara, &world.a.cookie).await.unwrap();
    assert_eq!(for_mara["relations"][0]["label"], "protected by");
    assert!(!for_mara.to_string().contains("sworn shield of"));
    // Custom relations may repeat between the same pages: their labels tell them apart.
    let debt = world
        .relation(with(
            "custom",
            json!({"customLabel": "owes a debt to", "customInverse": "is owed by"}),
        ))
        .await;
    assert_ne!(debt, sworn);

    // Changes are checked by the same rules, and name the field.
    let friends = world.relation(pair("friendOf")).await;
    for (id, change, code, field) in [
        (
            sworn,
            json!({"customLabel": null}),
            "invalid_relation_label",
            "customLabel",
        ),
        (
            sworn,
            json!({"customInverse": "  "}),
            "invalid_relation_label",
            "customInverse",
        ),
        (
            friends,
            json!({"customLabel": "x"}),
            "invalid_relation_label",
            "customLabel",
        ),
        (
            friends,
            json!({"attitudeBackward": 9}),
            "invalid_attitude",
            "attitudeBackward",
        ),
        (
            friends,
            json!({"until": {"sortKey": 0, "display": "a\u{7}b"}}),
            "invalid_date",
            "until",
        ),
        (
            friends,
            json!({"notes": {"reason": {"value": "x", "audience": only(&[world.dm.id])}}}),
            "unknown_player",
            "notes",
        ),
        (
            friends,
            json!({"audience": only(&[world.dm.id])}),
            "unknown_player",
            "audience",
        ),
    ] {
        let mut change = change;
        change["_page"] = json!(aldric);
        assert_error_at(
            patch_relation(&world, id, change).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            code,
            field,
        )
        .await;
    }
    let unknown = world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/relations/{}", Uuid::now_v7()),
            Some(&world.dm.cookie),
            Some(json!({"version": 1, "descriptor": "old friends"})),
        )
        .await;
    assert_error(unknown, StatusCode::NOT_FOUND, "not_found").await;
}

#[tokio::test]
async fn a_relation_changes_kind_and_direction_in_place() {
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
    let feud = world
        .relation(
            json!({"sourcePageId": aldric, "targetPageId": mara, "kind": "enemyOf",
                         "attitudeForward": -3, "attitudeBackward": 1}),
        )
        .await;

    // Another kind, read from the other end: each page keeps what it feels about the other.
    let response = patch_relation(
        &world,
        feud,
        json!({"_page": aldric, "kind": "parentOf", "sourcePageId": mara}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let from_mara = world.view(mara, &world.dm.cookie).await.unwrap();
    let relation = &from_mara["relations"][0];
    assert_eq!(relation["id"], json!(feud));
    assert_eq!(relation["kind"], "parentOf");
    assert_eq!(relation["direction"], "outgoing");
    assert_eq!(relation["attitude"], json!({"towardOther": 1, "fromOther": -3}));
    let from_aldric = world.view(aldric, &world.dm.cookie).await.unwrap();
    assert_eq!(from_aldric["relations"][0]["direction"], "incoming");

    // A changed relation is checked like a new one, and errors name the field that changed.
    let friends = world
        .relation(json!({"sourcePageId": aldric, "targetPageId": mara, "kind": "friendOf"}))
        .await;
    let duplicate = patch_relation(&world, feud, json!({"_page": aldric, "kind": "friendOf"})).await;
    assert_error_at(
        duplicate,
        StatusCode::UNPROCESSABLE_ENTITY,
        "relation_exists",
        "kind",
    )
    .await;
    let wrong_page = patch_relation(&world, feud, json!({"_page": aldric, "kind": "bornIn"})).await;
    assert_error_at(
        wrong_page,
        StatusCode::UNPROCESSABLE_ENTITY,
        "relation_target_kind",
        "kind",
    )
    .await;
    let not_an_end = patch_relation(&world, feud, json!({"_page": aldric, "sourcePageId": inn})).await;
    assert_error_at(
        not_an_end,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_relation_page",
        "sourcePageId",
    )
    .await;
    // A symmetric relation turned around is still itself, not a copy of itself.
    let turned = patch_relation(&world, friends, json!({"_page": aldric, "sourcePageId": mara})).await;
    assert_eq!(turned.status(), StatusCode::OK);

    // Limits count the other relations at each end.
    world
        .relation(json!({"sourcePageId": aldric, "targetPageId": inn, "kind": "bornIn"}))
        .await;
    let stay = world
        .relation(json!({"sourcePageId": aldric, "targetPageId": mill, "kind": "residesIn"}))
        .await;
    let second_birthplace = patch_relation(&world, stay, json!({"_page": aldric, "kind": "bornIn"})).await;
    assert_error_at(
        second_birthplace,
        StatusCode::UNPROCESSABLE_ENTITY,
        "relation_cardinality",
        "kind",
    )
    .await;

    // Custom labels go with the custom kind, and come with it.
    let unlabelled = patch_relation(&world, stay, json!({"_page": aldric, "kind": "custom"})).await;
    assert_error_at(
        unlabelled,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_relation_label",
        "customLabel",
    )
    .await;
    let labelled = patch_relation(
        &world,
        stay,
        json!({"_page": aldric, "kind": "custom", "customLabel": "haunts", "customInverse": "is haunted by"}),
    )
    .await;
    assert_eq!(labelled.status(), StatusCode::OK);
    let back = patch_relation(&world, stay, json!({"_page": aldric, "kind": "worksAt"})).await;
    assert_eq!(back.status(), StatusCode::OK);
    let body = body_json(back).await;
    assert_eq!(body["kind"], "worksAt");
    assert!(body["dm"].get("customLabel").is_none_or(Value::is_null), "{body}");
}

/// Asserts the status, error code and request field of an error response.
async fn assert_error_at(
    response: axum::http::Response<axum::body::Body>,
    status: StatusCode,
    code: &str,
    field: &str,
) {
    assert_eq!(response.status(), status);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], code, "{body}");
    assert_eq!(body["error"]["field"], field, "{body}");
}

/// Moves every revision an hour into the past, so the next save starts a new revision instead of
/// updating the last one.
async fn backdate_revisions(world: &World) {
    sqlx::query("UPDATE page_revisions SET created_at = created_at - 3600000")
        .execute(&world.app.db.writer)
        .await
        .unwrap();
}

/// A page's revisions, newest first.
async fn revisions(world: &World, page: Uuid) -> Vec<String> {
    body_json(
        world
            .app
            .get_as(&format!("/api/v1/pages/{page}/revisions"), &world.dm.cookie)
            .await,
    )
    .await
    .as_array()
    .unwrap()
    .iter()
    .map(|revision| revision["id"].as_str().unwrap().to_owned())
    .collect()
}

async fn widens_audience(world: &World, page: Uuid, revision: &str) -> bool {
    let detail = world
        .app
        .get_as(
            &format!("/api/v1/pages/{page}/revisions/{revision}"),
            &world.dm.cookie,
        )
        .await;
    assert_eq!(detail.status(), StatusCode::OK);
    body_json(detail).await["widensAudience"].as_bool().unwrap()
}

async fn restore(
    world: &World,
    page: Uuid,
    revision: &str,
    confirm: bool,
) -> axum::http::Response<axum::body::Body> {
    let version = world.version(page).await;
    world
        .app
        .post(
            &format!("/api/v1/pages/{page}/revisions/{revision}/restore"),
            Some(&world.dm.cookie),
            json!({"version": version, "confirmWidening": confirm}),
        )
        .await
}

#[tokio::test]
async fn restoring_a_revision_that_reopens_a_relation_gate_asks_first() {
    // Divine lists a deity's worshippers, so it gates their `worships` relations (ADR-023). The
    // gate holds no content of its own: only the relation check can see it reopen.
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let deity = json!({"characterType": {"value": {"key": "deity"}}});
    let pale = world
        .typed_page(
            universe,
            "character",
            "The Pale Lady",
            everyone(),
            json!({"quickFacts": deity}),
            None,
        )
        .await;
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let worships = world
        .relation(
            json!({"sourcePageId": aldric, "targetPageId": pale, "kind": "worships", "audience": everyone()}),
        )
        .await;
    backdate_revisions(&world).await;
    let narrowed = json!({"quickFacts": deity, "divine": {"audience": dm_only()}});
    assert_eq!(
        world.update_page(pale, json!({"sheet": narrowed})).await.status(),
        StatusCode::OK
    );
    assert!(relation_ids(&world.view(aldric, &world.b.cookie).await.unwrap()).is_empty());

    let [narrowed_revision, open_revision] = &revisions(&world, pale).await[..] else {
        panic!("two revisions")
    };
    assert!(widens_audience(&world, pale, open_revision).await);
    assert_error(
        restore(&world, pale, open_revision, false).await,
        StatusCode::CONFLICT,
        "restore_widens",
    )
    .await;
    assert!(
        relation_ids(&world.view(aldric, &world.b.cookie).await.unwrap()).is_empty(),
        "nothing was restored"
    );
    assert_eq!(
        restore(&world, pale, open_revision, true).await.status(),
        StatusCode::OK
    );
    for player in [&world.a, &world.b] {
        assert_eq!(
            relation_ids(&world.view(aldric, &player.cookie).await.unwrap()),
            [worships]
        );
    }
    // Restoring the narrowing revision again only hides: no confirmation needed.
    assert!(!widens_audience(&world, pale, narrowed_revision).await);
    assert_eq!(
        restore(&world, pale, narrowed_revision, false).await.status(),
        StatusCode::OK
    );
    assert!(relation_ids(&world.view(aldric, &world.b.cookie).await.unwrap()).is_empty());
}

#[tokio::test]
async fn restoring_a_deity_over_an_npc_asks_first() {
    // Divine is only open for deities: making the deity an NPC closes it and hides the worshippers'
    // relations; restoring "deity" opens it again.
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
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
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let worships = world
        .relation(
            json!({"sourcePageId": aldric, "targetPageId": pale, "kind": "worships", "audience": everyone()}),
        )
        .await;
    backdate_revisions(&world).await;
    let npc = json!({"quickFacts": {"characterType": {"value": {"key": "npc"}}}});
    assert_eq!(
        world.update_page(pale, json!({"sheet": npc})).await.status(),
        StatusCode::OK
    );
    assert!(relation_ids(&world.view(pale, &world.a.cookie).await.unwrap()).is_empty());
    let [_, deity_revision] = &revisions(&world, pale).await[..] else {
        panic!("two revisions")
    };
    assert!(widens_audience(&world, pale, deity_revision).await);
    assert_error(
        restore(&world, pale, deity_revision, false).await,
        StatusCode::CONFLICT,
        "restore_widens",
    )
    .await;
    assert_eq!(
        restore(&world, pale, deity_revision, true).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        relation_ids(&world.view(pale, &world.a.cookie).await.unwrap()),
        [worships]
    );
}

#[tokio::test]
async fn a_relation_with_a_trashed_end_is_gone_until_the_page_comes_back() {
    // Hidden from everyone, DMs included (SPEC §5.1): it answers like a missing relation.
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let inn = world
        .typed_page(universe, "site", "The Inn", everyone(), json!({}), None)
        .await;
    let lives = world
        .relation(
            json!({"sourcePageId": aldric, "targetPageId": inn, "kind": "residesIn", "audience": everyone()}),
        )
        .await;
    let call = |method: Method, page: Option<Value>| {
        let world = &world;
        async move {
            let uri = format!("/api/v1/relations/{lives}");
            world.app.call(method, &uri, Some(&world.dm.cookie), page).await
        }
    };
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
    assert_error(
        call(
            Method::PATCH,
            Some(json!({"version": 1, "descriptor": "upstairs"})),
        )
        .await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    assert_error(
        call(Method::DELETE, None).await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    // Back from the trash, it is whole again, and can change.
    let back = world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/trash/{inn}/restore"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(back.status(), StatusCode::OK);
    let changed = call(
        Method::PATCH,
        Some(json!({"version": 1, "descriptor": "upstairs"})),
    )
    .await;
    assert_eq!(changed.status(), StatusCode::OK);
    assert_eq!(
        world.view(inn, &world.a.cookie).await.unwrap()["relations"][0]["descriptor"],
        "upstairs"
    );
}

#[tokio::test]
async fn derived_sessions_follow_each_viewer() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    // Session 7 features Aldric for everyone, but only A may see its number.
    let seven = world
        .typed_page(
            universe,
            "sessionLog",
            "The siege",
            everyone(),
            json!({"session": {"number": {"value": 7, "audience": only(&[world.a.id])}}}),
            None,
        )
        .await;
    world
        .relation(json!({"sourcePageId": seven, "targetPageId": aldric, "kind": "featuresCharacter", "audience": everyone()}))
        .await;
    // Another session mentions Aldric only inside a block for A.
    let recap = doc(vec![
        paragraph("We met at the gate."),
        json!({"type": "secretBlock", "attrs": {"id": null, "audience": only(&[world.a.id]), "label": null},
               "content": [mention(aldric, "the stranger")]}),
    ]);
    let whispers = world
        .typed_page(
            universe,
            "sessionLog",
            "Whispers",
            everyone(),
            json!({"story": {"recap": {"value": recap}}}),
            None,
        )
        .await;
    let sessions = |view: &Value| -> Vec<(Uuid, Option<i64>)> {
        view["derived"]["sessions"]
            .as_array()
            .map(|sessions| {
                sessions
                    .iter()
                    .map(|session| {
                        (
                            session["page"]["id"].as_str().unwrap().parse().unwrap(),
                            session.get("number").map(|number| number.as_i64().unwrap()),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    for cookie in [&world.dm.cookie, &world.a.cookie] {
        let view = world.view(aldric, cookie).await.unwrap();
        assert_eq!(sessions(&view), [(seven, Some(7)), (whispers, None)]);
    }
    let for_b = world.view(aldric, &world.b.cookie).await.unwrap();
    assert_eq!(
        sessions(&for_b),
        [(seven, None)],
        "B sees the session, not its number, and not the one that mentions Aldric for A only"
    );
    assert!(
        for_b["derived"]["sessions"][0].get("number").is_none(),
        "a hidden number is absent, not null"
    );
    assert!(!for_b.to_string().contains(&whispers.to_string()));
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
    // Two levels down: a site in Frostgate. Its residents live in the North too (SPEC §6.2: "or
    // anywhere below"), also for B, whose tree hangs it straight under the North.
    let inn = world
        .typed_page(
            universe,
            "site",
            "The Inn",
            everyone(),
            json!({}),
            Some(frostgate),
        )
        .await;
    let brannoc = world
        .typed_page(universe, "character", "Brannoc", everyone(), json!({}), None)
        .await;
    world
        .relation(json!({"sourcePageId": brannoc, "targetPageId": inn, "kind": "residesIn", "audience": everyone()}))
        .await;
    let residents = |view: &Value| -> Vec<(String, String)> {
        view["derived"]["residents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["character"]["title"].as_str().unwrap().to_owned(),
                    r["place"]["title"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    let pair = |character: &str, place: &str| (character.to_owned(), place.to_owned());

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
    assert_eq!(
        residents(&north_dm),
        [
            pair("Aldric", "Frostgate"),
            pair("Brannoc", "The Inn"),
            pair("Mara", "The North")
        ]
    );
    assert_eq!(
        north_dm["derived"]["residents"][0]["kinds"],
        json!(["bornIn", "residesIn"])
    );
    // Frostgate lists the inn's residents too (one level down from there).
    assert_eq!(
        residents(&world.view(frostgate, &world.dm.cookie).await.unwrap()),
        [pair("Aldric", "Frostgate"), pair("Brannoc", "The Inn")]
    );

    // A sees Frostgate, so the chain is whole for A (Mara's home is B's only).
    let aldric_a = world.view(aldric, &world.a.cookie).await.unwrap();
    assert_eq!(relation_ids(&aldric_a).len(), 2);
    let north_a = world.view(north, &world.a.cookie).await.unwrap();
    assert_eq!(
        residents(&north_a),
        [pair("Aldric", "Frostgate"), pair("Brannoc", "The Inn")]
    );
    assert_eq!(
        north_a["derived"]["residents"][0]["character"]["id"],
        json!(aldric)
    );
    assert_eq!(north_a["children"][0]["id"], json!(frostgate));

    // B can't see Frostgate: its relations don't exist for B, and it adds nobody to the North.
    // The inn below it still counts: for B it sits right under the North.
    let aldric_b = world.view(aldric, &world.b.cookie).await.unwrap();
    assert!(relation_ids(&aldric_b).is_empty());
    assert!(!aldric_b.to_string().contains("Frostgate"));
    let north_b = world.view(north, &world.b.cookie).await.unwrap();
    assert_eq!(
        residents(&north_b),
        [pair("Brannoc", "The Inn"), pair("Mara", "The North")]
    );
    assert_eq!(north_b["children"][0]["id"], json!(inn));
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

/// What no longer reads back about something a player can't see (a hidden session's sheet, a
/// hidden relation's notes, after an allowlist tightened in an upgrade, say) never turns a page
/// the player can see into an error: such a row counts as absent for everyone, DMs included
/// (INV-4, ADR-117), so the player's view stays byte for byte what it was, also once derived again.
#[tokio::test]
async fn unreadable_hidden_neighbours_leave_a_visible_page_as_it_was() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let mara = world
        .typed_page(universe, "character", "Mara", everyone(), json!({}), None)
        .await;
    let north = world
        .typed_page(universe, "region", "The North", everyone(), json!({}), None)
        .await;
    let frostgate = world
        .typed_page(universe, "site", "Frostgate", everyone(), json!({}), Some(north))
        .await;
    // A DM-only session featuring Aldric, and a DM-only home of Mara's below the North.
    let council = world
        .typed_page(
            universe,
            "sessionLog",
            "The secret council",
            dm_only(),
            json!({"session": {"number": {"value": 3}}}),
            None,
        )
        .await;
    world
        .relation(
            json!({"sourcePageId": council, "targetPageId": aldric, "kind": "featuresCharacter",
                         "audience": everyone()}),
        )
        .await;
    let home = world
        .relation(
            json!({"sourcePageId": mara, "targetPageId": frostgate, "kind": "residesIn",
                         "notes": {"reason": {"value": "hiding from the crown"}}, "audience": dm_only()}),
        )
        .await;
    // And what players may see.
    let rivalry = world
        .relation(
            json!({"sourcePageId": mara, "targetPageId": aldric, "kind": "rivalOf",
                         "descriptor": "zqoldrivalszq", "audience": everyone()}),
        )
        .await;
    world.app.drain().await;

    let pages = [aldric, mara, north, frostgate];
    let raw = |page: Uuid, cookie: &str| {
        let world = &world;
        let uri = format!("/api/v1/pages/{page}");
        let cookie = cookie.to_owned();
        async move {
            let response = world.app.get_as(&uri, &cookie).await;
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
            common::body_bytes(response).await
        }
    };
    let players = [&world.a, &world.b];
    let mut before = Vec::new();
    for player in players {
        for page in pages {
            before.push(raw(page, &player.cookie).await);
        }
    }
    let before = &before;
    let raw = &raw;
    let unchanged = || async move {
        let mut index = 0;
        for player in players {
            for page in pages {
                assert!(
                    raw(page, &player.cookie).await == before[index],
                    "{} sees page {page} change",
                    player.username
                );
                index += 1;
            }
        }
    };

    // The session's sheet and the home's notes no longer read back.
    let mut conn = world.app.db.writer.acquire().await.unwrap();
    sqlx::query(r#"UPDATE pages SET sheet = '{"v":999,"data":{}}' WHERE id = ?"#)
        .bind(council)
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query(r#"UPDATE relations SET notes = '"no longer notes"' WHERE id = ?"#)
        .bind(home)
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);
    unchanged().await;

    // The DM gets the pages without what can't be read: the session unnumbered, no home.
    let aldric_dm = world.view(aldric, &world.dm.cookie).await.unwrap();
    assert_eq!(aldric_dm["derived"]["sessions"][0]["page"]["id"], json!(council));
    assert!(aldric_dm["derived"]["sessions"][0].get("number").is_none());
    assert_eq!(
        relation_ids(&world.view(mara, &world.dm.cookie).await.unwrap()),
        [rivalry]
    );
    let north_dm = world.view(north, &world.dm.cookie).await.unwrap();
    assert!(north_dm.get("derived").is_none(), "{north_dm}");

    // Derived again, the pages are what they were for players: still found, the same updatedAt.
    let mut conn = world.app.db.writer.acquire().await.unwrap();
    sqlx::query("INSERT INTO derive_queue (page_seq, queued_at) SELECT seq, 0 FROM pages WHERE true")
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);
    world.app.drain().await;
    unchanged().await;
    let found = body_json(
        world
            .app
            .get_as("/api/v1/search?mode=full&q=zqoldrivalszq", &world.b.cookie)
            .await,
    )
    .await;
    let mut found: Vec<Uuid> = found
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["id"].as_str().unwrap().parse().unwrap())
        .collect();
    found.sort();
    let mut expected = vec![aldric, mara];
    expected.sort();
    assert_eq!(found, expected);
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

//! The region sheet over HTTP (SPEC §6.2): a filled sheet as the DM, players A and B, the DM
//! viewing as A and B, and anonymous callers; the relation-backed fields (ruler, capital,
//! preceded by, succeeded by, borders) from both ends and through their section gates; the
//! capital's cardinality; and the region list filters.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{
    Actor, World, assert_error, body_bytes, body_json, dm_only, doc, everyone, only, paragraph, secret,
};
use serde_json::{Value, json};
use uuid::Uuid;

fn rich(text: &str) -> Value {
    doc(vec![paragraph(text)])
}

fn date(display: &str) -> Value {
    json!({"sortKey": 0, "display": display, "parts": {"year": -300}})
}

/// A region sheet with every kind of slot: open, A's, B's, DM-only, audience-only, a secret block
/// for B, and the DM group. Each value is a unique token.
fn filled_sheet(a: Uuid, b: Uuid) -> Value {
    json!({
        "quickFacts": {
            "regionType": {"value": {"key": "kingdomNation"}},
            "otherNames": {"value": ["zqothername"]},
            "pronunciation": {"value": "zqpronounce", "audience": only(&[a])},
            "population": {"value": "zqpopulation"},
            "demonym": {"value": "zqdemonym", "audience": only(&[b])},
            "peoplesCultures": {"value": ["zqpeoples"]},
            "languages": {"value": ["zqlanguages"]},
            "religions": {"value": ["zqreligionlist"], "audience": dm_only()},
            "currency": {"value": "zqcurrency"},
            "area": {"value": "zqarea"},
            "climate": {"value": "zqclimate"},
            "terrain": {"value": "zqterrain"},
            "dangerLevel": {"value": {"key": "deadly"}, "audience": only(&[b])},
            "founded": {"value": date("zqfounded")},
            "dissolved": {"value": date("zqdissolved"), "audience": only(&[a])},
        },
        "land": {
            "audience": only(&[a]),
            "geography": {"value": rich("zqgeography")},
            "faunaFlora": {"value": rich("zqfauna")},
        },
        "people": {
            "demographics": {"value": rich("zqdemographics")},
            "religion": {"value": rich("zqfaithprompt"), "audience": only(&[b])},
            "cultureTraditions": {"audience": only(&[a])},
        },
        "power": {"audience": dm_only(), "lawOrder": {"value": rich("zqlaw")}},
        "economyTravel": {"audience": only(&[a])},
        "lore": {"history": {"value": doc(vec![paragraph("zqhistory"), secret(only(&[b]), "zqlegendforb")])}},
        "atTheTable": {
            "audience": only(&[a, b]),
            "rumorsHooks": {"value": rich("zqrumors")},
            "currentEvents": {"value": rich("zqevents"), "audience": only(&[a])},
        },
        "dm": {
            "truthBehindRumors": {"value": rich("zqtruth")},
            "secrets": {"value": rich("zqsecrets")},
            "dmNotes": {"value": rich("zqdmnotes")},
        },
    })
}

const FOR_A: &[&str] = &[
    "zqothername",
    "zqpronounce",
    "zqpopulation",
    "zqpeoples",
    "zqlanguages",
    "zqcurrency",
    "zqarea",
    "zqclimate",
    "zqterrain",
    "zqfounded",
    "zqdissolved",
    "zqgeography",
    "zqfauna",
    "zqdemographics",
    "zqhistory",
    "zqrumors",
    "zqevents",
    "kingdomNation",
];

const FOR_B: &[&str] = &[
    "zqothername",
    "zqpopulation",
    "zqdemonym",
    "zqpeoples",
    "zqlanguages",
    "zqcurrency",
    "zqarea",
    "zqclimate",
    "zqterrain",
    "deadly",
    "zqfounded",
    "zqdemographics",
    "zqfaithprompt",
    "zqhistory",
    "zqlegendforb",
    "zqrumors",
    "kingdomNation",
];

const FOR_NOBODY: &[&str] = &["zqreligionlist", "zqlaw", "zqtruth", "zqsecrets", "zqdmnotes"];

/// What A may see of [`filled_sheet`], written as a sheet of its own without any audience.
fn seen_by_a() -> Value {
    json!({
        "quickFacts": {
            "regionType": {"value": {"key": "kingdomNation"}},
            "otherNames": {"value": ["zqothername"]},
            "pronunciation": {"value": "zqpronounce"},
            "population": {"value": "zqpopulation"},
            "peoplesCultures": {"value": ["zqpeoples"]},
            "languages": {"value": ["zqlanguages"]},
            "currency": {"value": "zqcurrency"},
            "area": {"value": "zqarea"},
            "climate": {"value": "zqclimate"},
            "terrain": {"value": "zqterrain"},
            "founded": {"value": date("zqfounded")},
            "dissolved": {"value": date("zqdissolved")},
        },
        "land": {"geography": {"value": rich("zqgeography")}, "faunaFlora": {"value": rich("zqfauna")}},
        "people": {"demographics": {"value": rich("zqdemographics")}},
        "lore": {"history": {"value": rich("zqhistory")}},
        "atTheTable": {"rumorsHooks": {"value": rich("zqrumors")}, "currentEvents": {"value": rich("zqevents")}},
    })
}

/// What B may see of [`filled_sheet`]: B's secret block reads as plain content (ADR-018).
fn seen_by_b() -> Value {
    json!({
        "quickFacts": {
            "regionType": {"value": {"key": "kingdomNation"}},
            "otherNames": {"value": ["zqothername"]},
            "population": {"value": "zqpopulation"},
            "demonym": {"value": "zqdemonym"},
            "peoplesCultures": {"value": ["zqpeoples"]},
            "languages": {"value": ["zqlanguages"]},
            "currency": {"value": "zqcurrency"},
            "area": {"value": "zqarea"},
            "climate": {"value": "zqclimate"},
            "terrain": {"value": "zqterrain"},
            "dangerLevel": {"value": {"key": "deadly"}},
            "founded": {"value": date("zqfounded")},
        },
        "people": {
            "demographics": {"value": rich("zqdemographics")},
            "religion": {"value": rich("zqfaithprompt")},
        },
        "lore": {"history": {"value": doc(vec![paragraph("zqhistory"), paragraph("zqlegendforb")])}},
        "atTheTable": {"rumorsHooks": {"value": rich("zqrumors")}},
    })
}

async fn raw_view(
    world: &World,
    uri: &str,
    actor: Option<&Actor>,
    view_as: Option<&Actor>,
) -> (StatusCode, Vec<u8>) {
    let cookie = actor.map(|actor| actor.cookie.as_str());
    let response = match view_as {
        Some(player) => {
            world
                .app
                .call_viewing_as(Method::GET, uri, cookie, &player.id.to_string(), None)
                .await
        }
        None => world.app.call(Method::GET, uri, cookie, None).await,
    };
    (response.status(), body_bytes(response).await)
}

#[tokio::test]
async fn every_viewer_gets_exactly_their_share_of_a_filled_region() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let sheet = filled_sheet(world.a.id, world.b.id);
    let north = world
        .typed_page(universe, "region", "The North", everyone(), json!({}), None)
        .await;
    // The DM fills the sheet in the editor and saves it (twice: autosave re-sends the draft).
    for _ in 0..2 {
        let response = world.update_page(north, json!({"sheet": sheet})).await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    // The DM gets the stored sheet: every value, every audience, the DM group.
    let for_dm = world.view(north, &world.dm.cookie).await.unwrap();
    let dm_text = for_dm.to_string();
    for token in FOR_A.iter().chain(FOR_B).chain(FOR_NOBODY) {
        assert!(dm_text.contains(token), "{token} missing for the DM");
    }
    let stored = &for_dm["sheet"];
    assert_eq!(stored["kind"], "region");
    assert_eq!(
        stored["quickFacts"]["pronunciation"]["audience"],
        only(&[world.a.id])
    );
    assert_eq!(stored["land"]["audience"], only(&[world.a.id]));
    assert_eq!(stored["power"]["audience"], dm_only());
    assert_eq!(stored["economyTravel"], json!({"audience": only(&[world.a.id])}));
    assert_eq!(
        stored["people"]["cultureTraditions"],
        json!({"audience": only(&[world.a.id])})
    );
    assert_eq!(stored["dm"]["dmNotes"]["value"], rich("zqdmnotes"));
    assert_eq!(stored["quickFacts"]["founded"]["value"]["sortKey"], -3_000_000);

    // Each player gets their own share, without audiences or the DM group.
    let uri = format!("/api/v1/pages/{north}");
    for (player, sees) in [(&world.a, FOR_A), (&world.b, FOR_B)] {
        let view = world.view(north, &player.cookie).await.unwrap();
        let text = view.to_string();
        for token in sees {
            assert!(text.contains(token), "{token} missing for {}", player.username);
        }
        let others = FOR_A.iter().chain(FOR_B).filter(|token| !sees.contains(token));
        for token in others.chain(FOR_NOBODY) {
            assert!(!text.contains(token), "{token} leaked to {}", player.username);
        }
        assert!(!text.contains("audience"), "players never receive audiences");
        assert!(view["sheet"].get("dm").is_none(), "the DM group is DM-only");
        assert!(
            view["sheet"].get("power").is_none(),
            "a DM-only section is absent"
        );
        assert!(
            view["sheet"].get("economyTravel").is_none(),
            "an empty section is absent too"
        );
        assert!(view["sheet"]["people"].get("cultureTraditions").is_none());

        // Viewing as the player gives the DM exactly the player's response, byte for byte.
        let own = raw_view(&world, &uri, Some(player), None).await;
        let viewing_as = raw_view(&world, &uri, Some(&world.dm), Some(player)).await;
        assert_eq!(own.0, StatusCode::OK);
        assert_eq!(viewing_as, own, "viewing as {}", player.username);
    }
    assert!(
        world.view(north, &world.b.cookie).await.unwrap()["sheet"]
            .get("land")
            .is_none()
    );

    // Hidden and empty serialize identically: each player's view equals the view of a sheet
    // that holds only what they may see.
    for (player, twin_sheet) in [(&world.a, seen_by_a()), (&world.b, seen_by_b())] {
        let twin = world
            .typed_page(universe, "region", "Twin", everyone(), twin_sheet, None)
            .await;
        assert_eq!(
            world.view(north, &player.cookie).await.unwrap()["sheet"],
            world.view(twin, &player.cookie).await.unwrap()["sheet"],
            "{}",
            player.username
        );
    }

    // Anonymous callers get nothing.
    let (status, body) = raw_view(&world, &uri, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"]["code"], "unauthenticated");
}

#[tokio::test]
async fn region_fields_are_validated_by_name() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let north = world
        .typed_page(universe, "region", "The North", everyone(), json!({}), None)
        .await;
    for (sheet, code, field) in [
        (
            json!({"quickFacts": {"dangerLevel": {"value": {"other": "apocalyptic"}}}}),
            "unknown_option",
            "sheet.quickFacts.dangerLevel",
        ),
        (
            json!({"quickFacts": {"regionType": {"value": {"key": "moon"}}}}),
            "unknown_option",
            "sheet.quickFacts.regionType",
        ),
        (
            json!({"quickFacts": {"demonym": {"value": "x".repeat(101)}}}),
            "invalid_text",
            "sheet.quickFacts.demonym",
        ),
        (
            json!({"lore": {"mythsLegends": {"value": {"type": "doc", "content": [{"type": "script"}]}}}}),
            "rich_text_invalid",
            "sheet.lore.mythsLegends",
        ),
        (
            json!({"quickFacts": {"capital": {"value": "Frostgate"}}}),
            "invalid_sheet",
            "sheet",
        ),
    ] {
        let response = world.update_page(north, json!({"sheet": sheet})).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let error = body_json(response).await;
        assert_eq!(error["error"]["code"], code, "{error}");
        assert_eq!(error["error"]["field"], field, "{error}");
    }
    // A custom region type is accepted.
    let custom = json!({"quickFacts": {"regionType": {"value": {"other": "Floating isles"}}}});
    assert_eq!(
        world.update_page(north, json!({"sheet": custom})).await.status(),
        StatusCode::OK
    );
}

fn relation_ids(view: &Value) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = view
        .get("relations")
        .and_then(Value::as_array)
        .map(|relations| {
            relations
                .iter()
                .map(|relation| relation["id"].as_str().unwrap().parse().unwrap())
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort();
    ids
}

/// The relations behind each relation-backed field of a region, with the page at the other end.
struct Backed {
    north: Uuid,
    /// (field, relation, other end)
    fields: Vec<(&'static str, Uuid, Uuid)>,
}

impl Backed {
    fn ids(&self, except: &[&str]) -> Vec<Uuid> {
        sorted(
            self.fields
                .iter()
                .filter(|(field, _, _)| !except.contains(field))
                .map(|(_, id, _)| *id)
                .collect(),
        )
    }
}

async fn assert_relations(world: &World, backed: &Backed, player: &Actor, hidden: &[&str]) {
    let north = world.view(backed.north, &player.cookie).await.unwrap();
    assert_eq!(
        relation_ids(&north),
        backed.ids(hidden),
        "{} on the region",
        player.username
    );
    for (field, id, other) in &backed.fields {
        let view = world.view(*other, &player.cookie).await.unwrap();
        let expected = if hidden.contains(field) { vec![] } else { vec![*id] };
        assert_eq!(
            relation_ids(&view),
            expected,
            "{} on the other end of {field}",
            player.username
        );
    }
}

#[tokio::test]
async fn relation_backed_fields_read_from_both_ends_and_follow_the_quick_facts() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let region = |title: &'static str| {
        let world = &world;
        async move {
            world
                .typed_page(
                    universe,
                    "region",
                    title,
                    everyone(),
                    json!({"quickFacts": {"regionType": {"value": {"key": "kingdomNation"}}}}),
                    None,
                )
                .await
        }
    };
    let north = region("The North").await;
    let old = region("The Old Kingdom").await;
    let new_realm = region("The New Realm").await;
    let east = region("The East March").await;
    let aldric = world
        .typed_page(universe, "character", "King Aldric", everyone(), json!({}), None)
        .await;
    let council = world
        .page(universe, "The Council of Ash", everyone(), doc(vec![]), None)
        .await;
    let frostgate = world
        .typed_page(universe, "site", "Frostgate", everyone(), json!({}), Some(north))
        .await;
    let mill = world
        .typed_page(universe, "site", "Mill Town", everyone(), json!({}), Some(north))
        .await;

    let relate = |source: Uuid, target: Uuid, kind: &'static str| {
        let world = &world;
        async move {
            world
                .relation(json!({"sourcePageId": source, "targetPageId": target, "kind": kind, "audience": everyone()}))
                .await
        }
    };
    let backed = Backed {
        north,
        fields: vec![
            ("ruler", relate(aldric, north, "rules").await, aldric),
            ("governingBody", relate(council, north, "rules").await, council),
            ("capital", relate(frostgate, north, "capitalOf").await, frostgate),
            ("precededBy", relate(north, old, "precededBy").await, old),
            (
                "succeededBy",
                relate(new_realm, north, "precededBy").await,
                new_realm,
            ),
            // Symmetric: created from the other end, it still reads on both.
            ("borders", relate(east, north, "borders").await, east),
        ],
    };

    // Everyone entitled sees every relation from both ends.
    for actor in [&world.dm, &world.a, &world.b] {
        assert_relations(&world, &backed, actor, &[]).await;
    }
    // Each reads from the region's end as its field expects.
    let for_a = world.view(north, &world.a.cookie).await.unwrap();
    let direction = |id: Uuid| {
        for_a["relations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|relation| relation["id"] == json!(id))
            .unwrap()["direction"]
            .clone()
    };
    for (field, id, _) in &backed.fields {
        let expected = match *field {
            "precededBy" => "outgoing",
            "borders" => continue,
            _ => "incoming",
        };
        assert_eq!(direction(*id), expected, "{field}");
    }

    // One capital per region; the ends follow the catalogue.
    let create = |source: Uuid, target: Uuid, kind: &'static str| {
        let world = &world;
        async move {
            world
                .app
                .post(
                    "/api/v1/relations",
                    Some(&world.dm.cookie),
                    json!({"sourcePageId": source, "targetPageId": target, "kind": kind}),
                )
                .await
        }
    };
    for (source, target, kind, code) in [
        (mill, north, "capitalOf", "relation_cardinality"),
        (east, north, "capitalOf", "relation_source_kind"),
        (north, frostgate, "precededBy", "relation_target_rule"),
        (north, frostgate, "borders", "relation_target_kind"),
        (north, east, "borders", "relation_exists"),
    ] {
        assert_error(
            create(source, target, kind).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            code,
        )
        .await;
    }
    // A capital in the trash doesn't count (ADR-024).
    let trashed = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{frostgate}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(trashed.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        create(mill, north, "capitalOf").await.status(),
        StatusCode::CREATED
    );
    let restored = world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/trash/{frostgate}/restore"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(restored.status(), StatusCode::OK);
    let conflicts = world.view(north, &world.dm.cookie).await.unwrap()["dm"]["relationConflicts"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(
        conflicts, 2,
        "the restore reports two capitals instead of dropping one"
    );
    let second_capital = relation_ids(&world.view(mill, &world.dm.cookie).await.unwrap());
    let removed = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/relations/{}", second_capital[0]),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);

    // Hiding the region's quick facts from B hides every relation they show, on both pages.
    let quick_facts = |audience: Option<Value>| {
        let mut section = json!({"regionType": {"value": {"key": "kingdomNation"}}});
        if let Some(audience) = audience {
            section["audience"] = audience;
        }
        json!({"sheet": {"quickFacts": section}})
    };
    let response = world
        .update_page(north, quick_facts(Some(only(&[world.a.id]))))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let all: Vec<&str> = backed.fields.iter().map(|(field, _, _)| *field).collect();
    assert_relations(&world, &backed, &world.b, &all).await;
    assert_relations(&world, &backed, &world.a, &[]).await;
    assert_relations(&world, &backed, &world.dm, &[]).await;
    let for_dm = world.view(north, &world.dm.cookie).await.unwrap();
    for relation in for_dm["relations"].as_array().unwrap() {
        assert_eq!(relation["dm"]["effectiveAudience"], only(&[world.a.id]));
    }

    // The other region's quick facts gate its end too. Hiding the old kingdom's from B hides
    // "preceded by" (its "succeeded by"), the new realm's hides "succeeded by" (its "preceded
    // by"), and the east march's hides "borders"; one at a time, and nothing else.
    assert_eq!(
        world.update_page(north, quick_facts(None)).await.status(),
        StatusCode::OK
    );
    let mut hidden = Vec::new();
    for (other, field) in [(old, "precededBy"), (new_realm, "succeededBy"), (east, "borders")] {
        let response = world
            .update_page(other, quick_facts(Some(only(&[world.a.id]))))
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        hidden.push(field);
        // The ruler, the governing body and the capital stay B's: no field on their own sheets
        // shows those relations, so only the region's quick facts gate them.
        assert_relations(&world, &backed, &world.b, &hidden).await;
        assert_relations(&world, &backed, &world.a, &[]).await;
    }
    // Viewing as B shows the DM exactly that.
    let uri = format!("/api/v1/pages/{north}");
    assert_eq!(
        raw_view(&world, &uri, Some(&world.dm), Some(&world.b)).await,
        raw_view(&world, &uri, Some(&world.b), None).await
    );
}

#[tokio::test]
async fn region_lists_filter_on_what_each_viewer_may_see() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let (a, b) = (world.a.id, world.b.id);
    let regions = [
        (
            "The North",
            everyone(),
            json!({"quickFacts": {
                "regionType": {"value": {"key": "kingdomNation"}, "audience": only(&[a])},
                "dangerLevel": {"value": {"key": "deadly"}, "audience": only(&[b])},
            }}),
        ),
        (
            "Mirewood",
            everyone(),
            json!({"quickFacts": {"regionType": {"value": {"key": "swampMarsh"}}, "dangerLevel": {"value": {"key": "low"}}}}),
        ),
        (
            "The Sky Isles",
            everyone(),
            json!({"quickFacts": {"regionType": {"value": {"other": "Floating isles"}}}}),
        ),
        (
            "The Hidden Vale",
            dm_only(),
            json!({"quickFacts": {"regionType": {"value": {"key": "kingdomNation"}}}}),
        ),
        (
            "The Quiet Kingdom",
            everyone(),
            json!({"quickFacts": {"audience": only(&[b]), "regionType": {"value": {"key": "kingdomNation"}}}}),
        ),
    ];
    for (title, audience, sheet) in regions {
        world
            .typed_page(universe, "region", title, audience, sheet, None)
            .await;
    }
    world
        .typed_page(
            universe,
            "character",
            "Aldric",
            everyone(),
            json!({"quickFacts": {"characterType": {"value": {"key": "npc"}}}}),
            None,
        )
        .await;
    let list = |actor: &Actor, query: &str| {
        let world = &world;
        let cookie = actor.cookie.clone();
        let uri = format!("/api/v1/universes/{universe}/pages{query}");
        async move {
            let response = world.app.get_as(&uri, &cookie).await;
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

    let kingdoms = "?kind=region&type=kingdomNation";
    assert_eq!(
        titles(&list(&world.dm, kingdoms).await),
        ["The Hidden Vale", "The North", "The Quiet Kingdom"]
    );
    assert_eq!(titles(&list(&world.a, kingdoms).await), ["The North"]);
    assert_eq!(titles(&list(&world.b, kingdoms).await), ["The Quiet Kingdom"]);
    // A custom type matches its own value, case-insensitively.
    for actor in [&world.dm, &world.a, &world.b] {
        assert_eq!(
            titles(&list(actor, "?kind=region&type=floating%20ISLES").await),
            ["The Sky Isles"]
        );
        // Regions have no status to filter by.
        assert!(titles(&list(actor, "?kind=region&status=deadly").await).is_empty());
    }

    // Every region the viewer may see is listed, with only the facts they may see.
    let all_for_a = list(&world.a, "?kind=region").await;
    let all_for_b = list(&world.b, "?kind=region").await;
    let expected = ["Mirewood", "The North", "The Quiet Kingdom", "The Sky Isles"];
    assert_eq!(titles(&all_for_a), expected);
    assert_eq!(titles(&all_for_b), expected);
    let facts = |list: &Value, title: &str| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|item| item["title"] == title)
            .unwrap()
            .get("facts")
            .cloned()
            .unwrap_or(json!([]))
    };
    assert_eq!(
        facts(&all_for_a, "The North"),
        json!([{"key": "quickFacts.regionType", "value": {"choice": {"key": "kingdomNation"}}}])
    );
    assert_eq!(
        facts(&all_for_b, "The North"),
        json!([{"key": "quickFacts.dangerLevel", "value": {"choice": {"key": "deadly"}}}])
    );
    assert_eq!(facts(&all_for_a, "The Quiet Kingdom"), json!([]));
    assert_eq!(
        facts(&all_for_b, "Mirewood"),
        json!([
            {"key": "quickFacts.regionType", "value": {"choice": {"key": "swampMarsh"}}},
            {"key": "quickFacts.dangerLevel", "value": {"choice": {"key": "low"}}},
        ])
    );
    assert!(!all_for_a.to_string().contains("deadly"));
    assert!(!all_for_b.to_string().contains("Hidden Vale"));

    // Viewing the list as a player is that player's list, byte for byte.
    for player in [&world.a, &world.b] {
        let uri = format!("/api/v1/universes/{universe}/pages?kind=region&type=kingdomNation");
        assert_eq!(
            raw_view(&world, &uri, Some(&world.dm), Some(player)).await,
            raw_view(&world, &uri, Some(player), None).await
        );
    }
}

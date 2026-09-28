//! The character sheet over HTTP (SPEC §6.1), as the DM, players A and B, the DM viewing as A and
//! an anonymous caller: sections and fields narrowed per player, the DM group, the player-account
//! and Divine conditions, every relation-backed field on both of its pages, cardinality and list
//! filters.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{World, assert_error, body_bytes, body_json, dm_only, doc, everyone, only, paragraph};
use loreforge_domain::kinds::CharacterSheet;
use loreforge_domain::relations::Side;
use loreforge_domain::sheets::SheetSpec;
use serde_json::{Value, json};
use uuid::Uuid;

fn rich(text: &str) -> Value {
    doc(vec![paragraph(text)])
}

/// A secret block with a fixed id, so the DM's copy equals what was sent (the server assigns ids
/// only to blocks that have none, ADR-069).
fn secret_block(audience: Value, text: &str) -> Value {
    json!({"type": "secretBlock", "attrs": {"id": Uuid::from_u128(0x5ec2e7), "audience": audience, "label": null},
           "content": [paragraph(text)]})
}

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

/// The page as the DM sees it while viewing as `player` (`X-View-As`), status and raw bytes.
async fn view_as(world: &World, page: Uuid, player: Uuid) -> (StatusCode, Vec<u8>) {
    let response = world
        .app
        .call_viewing_as(
            Method::GET,
            &format!("/api/v1/pages/{page}"),
            Some(&world.dm.cookie),
            &player.to_string(),
            None,
        )
        .await;
    (response.status(), body_bytes(response).await)
}

async fn own_view(world: &World, page: Uuid, cookie: &str) -> (StatusCode, Vec<u8>) {
    let response = world.app.get_as(&format!("/api/v1/pages/{page}"), cookie).await;
    (response.status(), body_bytes(response).await)
}

/// A filled sheet with one slot per way of being hidden: a section for A only, a field for B only,
/// a secret block for B, a closed Divine section and the DM group.
fn filled_sheet(world: &World) -> Value {
    json!({
        "quickFacts": {
            "characterType": {"value": {"key": "playerCharacter"}},
            "playerAccount": {"value": world.a.id},
            "status": {"value": {"key": "alive"}},
            "speciesText": {"value": "Half-elf"},
            "age": {"value": "zqageforbzq", "audience": only(&[world.b.id])},
            // The sort key follows the parts (ADR-026): year * 10000.
            "dateOfBirth": {"value": {"sortKey": 14_500_000, "display": "Spring of 1450 DR", "parts": {"year": 1450}}},
            "alignment": {"value": {"key": "chaoticGood"}},
            "titles": {"value": ["Keeper of the Portal"]},
            "languages": {"value": ["Common", "Elvish"]},
        },
        "naming": {
            "audience": only(&[world.a.id]),
            "givenName": {"value": "zqgivennameforazq"},
            "epithet": {"value": "the Wanderer"},
            "pronunciation": {"value": "DUR-nan"},
        },
        "personality": {
            "traits": {"value": [{"key": "brave"}, {"other": "zqhumstobirdszq"}]},
            "motivation": {"value": doc(vec![paragraph("keep the inn standing"), secret_block(only(&[world.b.id]), "zqmotiveforbzq")])},
        },
        "divine": {"tenets": {"value": rich("zqclosedtenetszq")}},
        "dm": {
            "roleplaying": {"value": rich("zqroleplayzq")},
            "secrets": {"value": rich("zqsecretshookzq")},
            "dmNotes": {"value": rich("zqdmnoteszq")},
        },
    })
}

const DM_TOKENS: [&str; 4] = [
    "zqclosedtenetszq",
    "zqroleplayzq",
    "zqsecretshookzq",
    "zqdmnoteszq",
];

#[tokio::test]
async fn a_filled_sheet_reads_right_for_every_viewer() {
    let world = World::new().await;
    let universe = world.universe("Faerûn", everyone()).await;
    let sheet = filled_sheet(&world);
    let durnan = world
        .typed_page(universe, "character", "Durnan", everyone(), json!({}), None)
        .await;
    // The DM saves the whole sheet, as the editor does.
    let saved = world.update_page(durnan, json!({"sheet": sheet})).await;
    assert_eq!(saved.status(), StatusCode::OK, "{}", body_json(saved).await);

    // The DM receives the stored sheet, audiences and the DM group included.
    let for_dm = world.view(durnan, &world.dm.cookie).await.unwrap();
    for (group, fields) in sheet.as_object().unwrap() {
        for (key, slot) in fields.as_object().unwrap() {
            assert_eq!(&for_dm["sheet"][group][key], slot, "{group}.{key}");
        }
    }
    let dm_text = for_dm.to_string();
    for token in DM_TOKENS
        .iter()
        .chain(&["zqageforbzq", "zqgivennameforazq", "zqmotiveforbzq"])
    {
        assert!(dm_text.contains(token), "the DM misses {token}");
    }

    let for_a = world.view(durnan, &world.a.cookie).await.unwrap();
    let for_b = world.view(durnan, &world.b.cookie).await.unwrap();
    for (view, sees, hidden) in [
        (
            &for_a,
            &["zqgivennameforazq", "the Wanderer", "zqhumstobirdszq", "Half-elf"][..],
            &["zqageforbzq", "zqmotiveforbzq"][..],
        ),
        (
            &for_b,
            &["zqageforbzq", "zqmotiveforbzq", "zqhumstobirdszq", "Half-elf"][..],
            &["zqgivennameforazq", "the Wanderer", "DUR-nan"][..],
        ),
    ] {
        let text = view.to_string();
        for token in sees {
            assert!(text.contains(token), "{token} missing from {text}");
        }
        for token in hidden.iter().chain(&DM_TOKENS) {
            assert!(!text.contains(token), "{token} leaked into {text}");
        }
        assert!(!text.contains("audience"), "players never receive audiences");
        assert!(view["sheet"].get("dm").is_none(), "the DM group is DM-only");
        assert!(view["sheet"].get("divine").is_none(), "not a deity: no Divine");
        assert_eq!(
            view["sheet"]["quickFacts"]["alignment"]["value"],
            json!({"key": "chaoticGood"})
        );
        // A player character: both see who plays it, and that account's name.
        assert_eq!(
            view["sheet"]["quickFacts"]["playerAccount"]["value"],
            json!(world.a.id)
        );
        assert_eq!(view["accounts"][0]["displayName"], "Player A");
    }
    // A hidden section or field is absent, exactly like an empty one.
    assert!(for_b["sheet"].get("naming").is_none());
    assert!(for_a["sheet"]["quickFacts"].get("age").is_none());
    assert_eq!(for_a["sheet"]["naming"]["pronunciation"]["value"], "DUR-nan");

    // Viewing as A gives the DM exactly A's bytes; anonymous callers get nothing.
    for player in [&world.a, &world.b] {
        assert_eq!(
            view_as(&world, durnan, player.id).await,
            own_view(&world, durnan, &player.cookie).await,
            "viewing as {}",
            player.username
        );
    }
    assert_error(
        world.app.get(&format!("/api/v1/pages/{durnan}")).await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    )
    .await;
}

#[tokio::test]
async fn hidden_slots_serialize_like_empty_ones() {
    let world = World::new().await;
    let universe = world.universe("Faerûn", everyone()).await;
    let sheet = filled_sheet(&world);
    let durnan = world
        .typed_page(universe, "character", "Durnan", everyone(), sheet.clone(), None)
        .await;
    // Twins holding only what each player may see.
    let mut for_a = sheet.clone();
    for_a["quickFacts"].as_object_mut().unwrap().remove("age");
    for_a["personality"]["motivation"]["value"] = rich("keep the inn standing");
    let mut for_b = sheet.clone();
    for_b.as_object_mut().unwrap().remove("naming");
    for (twin, player) in [(for_a, &world.a), (for_b, &world.b)] {
        let mut twin = twin;
        twin.as_object_mut().unwrap().remove("divine");
        twin.as_object_mut().unwrap().remove("dm");
        let twin = world
            .typed_page(universe, "character", "Durnan", everyone(), twin, None)
            .await;
        let original = world.view(durnan, &player.cookie).await.unwrap();
        let twin = world.view(twin, &player.cookie).await.unwrap();
        assert_eq!(
            original["sheet"].to_string(),
            twin["sheet"].to_string(),
            "{}",
            player.username
        );
        assert_eq!(original["accounts"], twin["accounts"]);
    }
}

#[tokio::test]
async fn the_player_account_follows_the_character_type() {
    let world = World::new().await;
    let universe = world.universe("Faerûn", everyone()).await;
    let npc = json!({"quickFacts": {
        "characterType": {"value": {"key": "npc"}},
        "playerAccount": {"value": world.b.id},
    }});
    let tobin = world
        .typed_page(universe, "character", "Tobin", everyone(), npc, None)
        .await;
    for player in [&world.a, &world.b] {
        let view = world.view(tobin, &player.cookie).await.unwrap();
        assert!(view["sheet"]["quickFacts"].get("playerAccount").is_none());
        assert!(view.get("accounts").is_none(), "no name from a closed field");
    }
    let for_dm = world.view(tobin, &world.dm.cookie).await.unwrap();
    assert_eq!(
        for_dm["sheet"]["quickFacts"]["playerAccount"]["value"],
        json!(world.b.id)
    );
    let still_hidden = |view: &Value| -> bool {
        view["dm"]["stillHidden"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["slot"] == json!({"group": "quickFacts", "field": "playerAccount"}))
    };
    assert!(
        !still_hidden(&for_dm),
        "a closed condition isn't 'still hidden': no reveal opens it"
    );

    // A player character whose type only A may know: only A learns who plays it.
    let pc = json!({"quickFacts": {
        "characterType": {"value": {"key": "playerCharacter"}, "audience": only(&[world.a.id])},
        "playerAccount": {"value": world.b.id},
    }});
    assert_eq!(
        world.update_page(tobin, json!({"sheet": pc})).await.status(),
        StatusCode::OK
    );
    let for_a = world.view(tobin, &world.a.cookie).await.unwrap();
    assert_eq!(
        for_a["sheet"]["quickFacts"]["playerAccount"]["value"],
        json!(world.b.id)
    );
    assert_eq!(for_a["accounts"][0]["displayName"], "Player B");
    let for_b = world.view(tobin, &world.b.cookie).await.unwrap();
    assert!(for_b["sheet"].get("quickFacts").is_none());
    assert!(for_b.get("accounts").is_none());
    let for_dm = world.view(tobin, &world.dm.cookie).await.unwrap();
    assert!(still_hidden(&for_dm));

    // An id that isn't a player's is refused, naming the sheet.
    let foreign = json!({"quickFacts": {
        "characterType": {"value": {"key": "playerCharacter"}},
        "playerAccount": {"value": world.dm.id},
    }});
    assert_error(
        world.update_page(tobin, json!({"sheet": foreign})).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown_player",
    )
    .await;
}

#[tokio::test]
async fn sheet_errors_name_the_character_field() {
    let world = World::new().await;
    let universe = world.universe("Faerûn", everyone()).await;
    let page = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    for (sheet, code, field) in [
        (
            json!({"quickFacts": {"alignment": {"value": {"key": "lawfulAwesome"}}}}),
            "unknown_option",
            "sheet.quickFacts.alignment",
        ),
        (
            json!({"personality": {"traits": {"value": [{"key": "dragonish"}]}}}),
            "unknown_option",
            "sheet.personality.traits",
        ),
        (
            json!({"social": {"speech": {"value": {"type": "doc", "content": [{"type": "script"}]}}}}),
            "rich_text_invalid",
            "sheet.social.speech",
        ),
        (
            json!({"naming": {"epithet": {"value": "x".repeat(201)}}}),
            "invalid_text",
            "sheet.naming.epithet",
        ),
        (
            json!({"quickFacts": {"placeOfBirth": {"value": "Waterdeep"}}}),
            "invalid_sheet",
            "sheet",
        ),
    ] {
        let response = world.update_page(page, json!({"sheet": sheet})).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let error = body_json(response).await;
        assert_eq!(error["error"]["code"], code, "{error}");
        assert_eq!(error["error"]["field"], field, "{error}");
    }
}

/// ADR-023's Character rows, written out by hand: field, group, relation kind, the character's
/// side, the kind of page to create at the other end, and whether that page lists the character
/// among its residents (ADR-079: born, living or currently in a region; living, currently or
/// working at a site).
const RELATION_ROWS: &[(&str, &str, &str, Side, &str, bool)] = &[
    (
        "species",
        "quickFacts",
        "ofSpecies",
        Side::Source,
        "generic",
        false,
    ),
    (
        "placeOfBirth",
        "quickFacts",
        "bornIn",
        Side::Source,
        "region",
        true,
    ),
    (
        "placeOfDeath",
        "quickFacts",
        "diedIn",
        Side::Source,
        "site",
        false,
    ),
    (
        "currentLocation",
        "quickFacts",
        "currentlyAt",
        Side::Source,
        "site",
        true,
    ),
    (
        "residence",
        "quickFacts",
        "residesIn",
        Side::Source,
        "region",
        true,
    ),
    (
        "affiliations",
        "quickFacts",
        "memberOf",
        Side::Source,
        "generic",
        false,
    ),
    (
        "affiliations",
        "quickFacts",
        "leaderOf",
        Side::Source,
        "generic",
        false,
    ),
    (
        "worshippers",
        "divine",
        "worships",
        Side::Target,
        "character",
        false,
    ),
];

/// Characters in a page's derived "residents" list.
fn resident_ids(view: &Value) -> Vec<Uuid> {
    view["derived"]["residents"]
        .as_array()
        .map(|residents| {
            residents
                .iter()
                .map(|resident| resident["character"]["id"].as_str().unwrap().parse().unwrap())
                .collect()
        })
        .unwrap_or_default()
}

fn character_sheet(group: &str, deity: bool, section: Option<Value>) -> Value {
    let mut sheet =
        json!({"quickFacts": {"characterType": {"value": {"key": if deity { "deity" } else { "npc" }}}}});
    if let Some(audience) = section {
        let entry = sheet
            .as_object_mut()
            .unwrap()
            .entry(group)
            .or_insert_with(|| json!({}));
        entry["audience"] = audience;
    }
    sheet
}

#[tokio::test]
async fn every_relation_backed_field_shows_on_both_pages_and_follows_its_section() {
    let mut keys: Vec<(&str, &str)> = RELATION_ROWS.iter().map(|row| (row.0, row.1)).collect();
    keys.dedup();
    let declared: Vec<(&str, &str)> = CharacterSheet::RELATION_FIELDS
        .iter()
        .map(|field| (field.key, field.group))
        .collect();
    assert_eq!(keys, declared, "every relation-backed field is exercised");

    let world = World::new().await;
    let universe = world.universe("Faerûn", everyone()).await;
    for &(field, group, kind, side, other_kind, resident) in RELATION_ROWS {
        let deity = group == "divine";
        let character = world
            .typed_page(
                universe,
                "character",
                &format!("Holder of {field} {kind}"),
                everyone(),
                character_sheet(group, deity, None),
                None,
            )
            .await;
        let title = format!("Other end of {field} {kind}");
        let other = if other_kind == "generic" {
            world.page(universe, &title, everyone(), doc(vec![]), None).await
        } else {
            world
                .typed_page(universe, other_kind, &title, everyone(), json!({}), None)
                .await
        };
        let (source, target) = match side {
            Side::Source => (character, other),
            Side::Target => (other, character),
        };
        let relation = world
            .relation(
                json!({"sourcePageId": source, "targetPageId": target, "kind": kind,
                             "audience": everyone()}),
            )
            .await;
        for player in [&world.a, &world.b] {
            for page in [character, other] {
                assert_eq!(
                    relation_ids(&world.view(page, &player.cookie).await.unwrap()),
                    [relation],
                    "{field} ({kind}) for {} on {page}",
                    player.username
                );
            }
            let expected: &[Uuid] = if resident { &[character] } else { &[] };
            assert_eq!(
                resident_ids(&world.view(other, &player.cookie).await.unwrap()),
                expected,
                "{field} ({kind}): residents for {}",
                player.username
            );
        }

        // The section holding the field becomes A's only: B loses the relation on both pages.
        let narrowed = character_sheet(group, deity, Some(only(&[world.a.id])));
        assert_eq!(
            world
                .update_page(character, json!({"sheet": narrowed}))
                .await
                .status(),
            StatusCode::OK
        );
        for page in [character, other] {
            assert_eq!(
                relation_ids(&world.view(page, &world.a.cookie).await.unwrap()),
                [relation],
                "{field} ({kind}) for A"
            );
            let for_b = world.view(page, &world.b.cookie).await.unwrap();
            assert!(relation_ids(&for_b).is_empty(), "{field} ({kind}) leaks to B");
            assert!(!for_b.to_string().contains(&relation.to_string()));
        }
        // Derived lists read the same gate: the other page no longer lists the character for B.
        assert_eq!(
            resident_ids(&world.view(other, &world.a.cookie).await.unwrap()).len(),
            usize::from(resident)
        );
        assert!(resident_ids(&world.view(other, &world.b.cookie).await.unwrap()).is_empty());
        let for_dm = world.view(character, &world.dm.cookie).await.unwrap();
        assert_eq!(
            for_dm["relations"][0]["dm"]["effectiveAudience"],
            only(&[world.a.id]),
            "{field} ({kind})"
        );
        // View-as agrees with the players' own responses.
        for player in [&world.a, &world.b] {
            assert_eq!(
                view_as(&world, other, player.id).await,
                own_view(&world, other, &player.cookie).await
            );
        }

        // Worshippers sit in Divine: once the character is no deity, nobody but the DM sees them.
        if deity {
            let lapsed = character_sheet(group, false, None);
            assert_eq!(
                world
                    .update_page(character, json!({"sheet": lapsed}))
                    .await
                    .status(),
                StatusCode::OK
            );
            for player in [&world.a, &world.b] {
                for page in [character, other] {
                    assert!(relation_ids(&world.view(page, &player.cookie).await.unwrap()).is_empty());
                }
            }
            let for_dm = world.view(character, &world.dm.cookie).await.unwrap();
            assert_eq!(for_dm["relations"][0]["dm"]["effectiveAudience"], dm_only());
        }
    }
}

#[tokio::test]
async fn cardinality_limits_follow_the_catalogue() {
    let world = World::new().await;
    let universe = world.universe("Faerûn", everyone()).await;
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let inn = world
        .typed_page(universe, "site", "The Inn", everyone(), json!({}), None)
        .await;
    let north = world
        .typed_page(universe, "region", "The North", everyone(), json!({}), None)
        .await;
    let create = |kind: &'static str, target: Uuid| {
        let world = &world;
        async move {
            world
                .app
                .post(
                    "/api/v1/relations",
                    Some(&world.dm.cookie),
                    json!({"sourcePageId": aldric, "targetPageId": target, "kind": kind}),
                )
                .await
        }
    };
    // One birthplace, one place of death and one current location (SPEC §5.3).
    for kind in ["bornIn", "diedIn", "currentlyAt"] {
        assert_eq!(create(kind, inn).await.status(), StatusCode::CREATED, "{kind}");
        assert_error(
            create(kind, north).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            "relation_cardinality",
        )
        .await;
    }
    // Residences, species and affiliations have no limit.
    for kind in ["residesIn"] {
        assert_eq!(create(kind, inn).await.status(), StatusCode::CREATED);
        assert_eq!(create(kind, north).await.status(), StatusCode::CREATED);
    }
    for kind in ["ofSpecies", "memberOf", "leaderOf"] {
        for name in ["Elves", "Humans"] {
            let group = world
                .page(universe, &format!("{name} {kind}"), everyone(), doc(vec![]), None)
                .await;
            assert_eq!(create(kind, group).await.status(), StatusCode::CREATED, "{kind}");
        }
    }
    // Places and groups only, and worshippers only for deities.
    assert_error(
        create("bornIn", aldric).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "relation_to_self",
    )
    .await;
    let mara = world
        .typed_page(universe, "character", "Mara", everyone(), json!({}), None)
        .await;
    for (kind, code) in [
        ("residesIn", "relation_target_kind"),
        ("ofSpecies", "relation_target_kind"),
        ("worships", "relation_target_rule"),
    ] {
        assert_error(create(kind, mara).await, StatusCode::UNPROCESSABLE_ENTITY, code).await;
    }
}

#[tokio::test]
async fn list_filters_match_only_what_each_viewer_may_see() {
    let world = World::new().await;
    let universe = world.universe("Faerûn", everyone()).await;
    let characters = [
        (
            "Mara",
            everyone(),
            json!({"characterType": {"value": {"key": "deity"}, "audience": only(&[world.a.id])},
                   "status": {"value": {"key": "dead"}}}),
        ),
        (
            "Tam",
            everyone(),
            json!({"characterType": {"value": {"key": "npc"}},
                   "status": {"value": {"key": "alive"}, "audience": only(&[world.b.id])}}),
        ),
        (
            "Quill",
            everyone(),
            json!({"characterType": {"value": {"other": "Golem"}},
                   "status": {"value": {"other": "Dormant"}, "audience": dm_only()}}),
        ),
        (
            "Hidden Hal",
            dm_only(),
            json!({"characterType": {"value": {"key": "npc"}}, "status": {"value": {"key": "alive"}}}),
        ),
    ];
    for (title, audience, quick_facts) in characters {
        world
            .typed_page(
                universe,
                "character",
                title,
                audience,
                json!({"quickFacts": quick_facts}),
                None,
            )
            .await;
    }
    let list = |cookie: String, query: String| {
        let world = &world;
        async move {
            let response = world
                .app
                .get_as(&format!("/api/v1/universes/{universe}/pages?{query}"), &cookie)
                .await;
            assert_eq!(response.status(), StatusCode::OK, "{query}");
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
    let (dm, a, b) = (
        world.dm.cookie.clone(),
        world.a.cookie.clone(),
        world.b.cookie.clone(),
    );
    for (query, for_dm, for_a, for_b) in [
        ("type=deity", &["Mara"][..], &["Mara"][..], &[][..]),
        ("type=npc", &["Hidden Hal", "Tam"][..], &["Tam"][..], &["Tam"][..]),
        ("type=golem", &["Quill"][..], &["Quill"][..], &["Quill"][..]),
        ("type=playerCharacter", &[][..], &[][..], &[][..]),
        ("status=alive", &["Hidden Hal", "Tam"][..], &[][..], &["Tam"][..]),
        ("status=dead", &["Mara"][..], &["Mara"][..], &["Mara"][..]),
        ("status=dormant", &["Quill"][..], &[][..], &[][..]),
        (
            "type=npc&status=alive",
            &["Hidden Hal", "Tam"][..],
            &[][..],
            &["Tam"][..],
        ),
    ] {
        let query = format!("kind=character&{query}");
        for (cookie, expected, who) in [(&dm, for_dm, "DM"), (&a, for_a, "A"), (&b, for_b, "B")] {
            assert_eq!(
                titles(&list(cookie.clone(), query.clone()).await),
                expected,
                "{query} as {who}"
            );
        }
    }
    // Unfiltered, each list carries only the facts its viewer may see.
    let all_a = list(a, "kind=character".to_owned()).await;
    let all_b = list(b, "kind=character".to_owned()).await;
    assert_eq!(titles(&all_a), ["Mara", "Quill", "Tam"]);
    assert_eq!(titles(&all_b), ["Mara", "Quill", "Tam"]);
    for (text, hidden) in [
        (all_a.to_string(), ["alive", "Dormant"]),
        (all_b.to_string(), ["deity", "Dormant"]),
    ] {
        for value in hidden {
            assert!(!text.contains(value), "{value} leaked into {text}");
        }
    }
    let anonymous = world
        .app
        .get(&format!("/api/v1/universes/{universe}/pages?kind=character"))
        .await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
}

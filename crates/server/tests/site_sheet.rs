//! The site sheet over HTTP (SPEC §6.3): a filled sheet as the DM, both players, the DM viewing
//! as a player and an anonymous caller; relation-backed fields from both ends and their gates;
//! cardinality; and list filters.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{World, assert_error, body_bytes, body_json, dm_only, doc, everyone, only, paragraph, secret};
use loreforge_domain::kinds::meta;
use loreforge_domain::pages::PageKind;
use loreforge_domain::relations::{Endpoints, Side};
use serde_json::{Value, json};
use uuid::Uuid;

/// Page titles a list should return, in order.
type Titles = &'static [&'static str];

fn rich(text: &str) -> Value {
    doc(vec![paragraph(text)])
}

fn relation_ids(view: &Value) -> Vec<Uuid> {
    view.get("relations")
        .and_then(Value::as_array)
        .map(|relations| {
            relations
                .iter()
                .map(|relation| relation["id"].as_str().unwrap().parse().unwrap())
                .collect()
        })
        .unwrap_or_default()
}

/// A page's raw response body as `cookie` sees it, optionally as a DM viewing as `view_as`.
async fn page_bytes(
    world: &World,
    page: Uuid,
    cookie: Option<&str>,
    view_as: Option<Uuid>,
) -> (StatusCode, Vec<u8>) {
    let uri = format!("/api/v1/pages/{page}");
    let response = match view_as {
        Some(player) => {
            world
                .app
                .call_viewing_as(Method::GET, &uri, cookie, &player.to_string(), None)
                .await
        }
        None => world.app.call(Method::GET, &uri, cookie, None).await,
    };
    let status = response.status();
    (status, body_bytes(response).await)
}

/// Every group filled in, with one section for A only, one field for B only, one field for
/// nobody but the DM, a secret block inside an open prompt, and the DM group.
fn filled(a: Uuid, b: Uuid) -> Value {
    json!({
        "quickFacts": {
            "siteType": {"value": {"key": "town"}},
            "otherNames": {"value": ["Millford", "the Wheel"]},
            "pronunciation": {"value": "MILL-brook"},
            "currentStatus": {"value": {"key": "thriving"}},
            "population": {"value": "zqpopulationforbzq", "audience": only(&[b])},
            "demonym": {"value": "Brookers"},
            "size": {"value": "twelve streets"},
            "founded": {"value": {"sortKey": 0, "display": "Year of the Wheel", "parts": {"year": 312}}},
            "governmentType": {"value": "guild council"},
            "services": {"value": [{"key": "inn"}, {"key": "smith"}, {"other": "bathhouse"}]},
            "dangerLevel": {"value": {"key": "low"}},
            "levelRange": {"value": "1–3"},
            "explorationStatus": {"value": {"key": "visited"}},
        },
        "common": {
            "history": {"value": rich("zqhistoryopenzq")},
            "rumorsHooks": {"value": doc(vec![paragraph("zqrumoropenzq"), secret(only(&[a]), "zqrumorforazq")])},
        },
        "settlement": {
            "audience": only(&[a]),
            "government": {"value": rich("zqgovernmentforazq")},
            "districts": {"value": rich("zqdistrictsforazq")},
        },
        "structure": {"purpose": {"value": rich("zqpurposeopenzq")}},
        "adventureSite": {"origin": {"value": rich("zqorigindmzq"), "audience": dm_only()}},
        "dm": {
            "secrets": {"value": rich("zqsecretsdmzq")},
            "dmNotes": {"value": rich("zqnotesdmzq")},
        },
    })
}

#[tokio::test]
async fn a_filled_site_reads_right_for_every_viewer() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let site = world
        .typed_page(universe, "site", "Millbrook", everyone(), json!({}), None)
        .await;
    let sheet = filled(world.a.id, world.b.id);
    // The editor saves the whole draft, again and again: the stored sheet stays the same.
    for _ in 0..2 {
        let response = world.update_page(site, json!({"sheet": sheet})).await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    let for_dm = world.view(site, &world.dm.cookie).await.unwrap();
    assert_eq!(for_dm["sheet"]["kind"], "site");
    assert_eq!(for_dm["sheet"]["settlement"]["audience"], only(&[world.a.id]));
    assert_eq!(
        for_dm["sheet"]["quickFacts"]["population"]["audience"],
        only(&[world.b.id])
    );
    assert_eq!(
        for_dm["sheet"]["quickFacts"]["services"]["value"],
        json!([{"key": "inn"}, {"key": "smith"}, {"other": "bathhouse"}])
    );
    let dm_text = for_dm.to_string();
    for sentinel in [
        "zqpopulationforbzq",
        "zqgovernmentforazq",
        "zqorigindmzq",
        "zqsecretsdmzq",
        "zqnotesdmzq",
        "zqrumorforazq",
    ] {
        assert!(dm_text.contains(sentinel), "the DM misses {sentinel}");
    }
    let hidden: Vec<&Value> = for_dm["dm"]["stillHidden"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item.get("slot"))
        .collect();
    for (group, field) in [
        ("settlement", None),
        ("quickFacts", Some("population")),
        ("adventureSite", Some("origin")),
    ] {
        assert!(
            hidden
                .iter()
                .any(|slot| slot["group"] == group && slot.get("field").and_then(Value::as_str) == field),
            "{group}.{field:?} is still hidden"
        );
    }
    assert!(
        !hidden.iter().any(|slot| slot["group"] == "dm"),
        "the DM group is DM-only by design, not \"still hidden\""
    );

    let open = [
        "Millford",
        "MILL-brook",
        "Brookers",
        "twelve streets",
        "Year of the Wheel",
        "guild council",
        "bathhouse",
        "zqhistoryopenzq",
        "zqrumoropenzq",
        "zqpurposeopenzq",
    ];
    for (who, sees, never) in [
        (
            &world.a,
            vec!["zqgovernmentforazq", "zqdistrictsforazq", "zqrumorforazq"],
            vec!["zqpopulationforbzq"],
        ),
        (
            &world.b,
            vec!["zqpopulationforbzq"],
            vec!["zqgovernmentforazq", "zqdistrictsforazq", "zqrumorforazq"],
        ),
    ] {
        let view = world.view(site, &who.cookie).await.unwrap();
        let text = view.to_string();
        for sentinel in open.iter().chain(&sees) {
            assert!(text.contains(sentinel), "{} misses {sentinel}", who.username);
        }
        for sentinel in never
            .iter()
            .chain(&["zqorigindmzq", "zqsecretsdmzq", "zqnotesdmzq"])
        {
            assert!(!text.contains(sentinel), "{sentinel} leaked to {}", who.username);
        }
        assert!(!text.contains("audience"), "players never receive audiences");
        assert!(view["sheet"].get("dm").is_none(), "no DM group for players");
        assert!(
            view["sheet"].get("adventureSite").is_none(),
            "a section whose only value is hidden is absent"
        );
        assert!(view.get("dm").is_none());

        // The DM viewing as this player gets exactly the player's own response.
        let own = page_bytes(&world, site, Some(&who.cookie), None).await;
        let viewing_as = page_bytes(&world, site, Some(&world.dm.cookie), Some(who.id)).await;
        assert_eq!(own.0, StatusCode::OK);
        assert_eq!(viewing_as, own, "viewing as {}", who.username);
    }

    // Anonymous callers get nothing.
    let (status, anonymous) = page_bytes(&world, site, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let anonymous: Value = serde_json::from_slice(&anonymous).unwrap();
    assert_eq!(anonymous["error"]["code"], "unauthenticated");
    assert!(!anonymous.to_string().contains("zq"));
}

#[tokio::test]
async fn hidden_slots_read_exactly_like_empty_ones() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let (a, b) = (world.a.id, world.b.id);
    let full = world
        .typed_page(universe, "site", "Millbrook", everyone(), filled(a, b), None)
        .await;
    // For each player, the same site written without anything that player may not see.
    let mut for_a = filled(a, b);
    for_a["quickFacts"].as_object_mut().unwrap().remove("population");
    for_a["settlement"].as_object_mut().unwrap().remove("audience");
    for_a.as_object_mut().unwrap().remove("adventureSite");
    for_a.as_object_mut().unwrap().remove("dm");
    let mut for_b = filled(a, b);
    for_b["quickFacts"]["population"]
        .as_object_mut()
        .unwrap()
        .remove("audience");
    for_b["common"]["rumorsHooks"] = json!({"value": rich("zqrumoropenzq")});
    for key in ["settlement", "adventureSite", "dm"] {
        for_b.as_object_mut().unwrap().remove(key);
    }
    for (who, sheet) in [(&world.a, for_a), (&world.b, for_b)] {
        let twin = world
            .typed_page(universe, "site", "Millbrook", everyone(), sheet, None)
            .await;
        let seen = world.view(full, &who.cookie).await.unwrap();
        let expected = world.view(twin, &who.cookie).await.unwrap();
        assert!(seen["sheet"]["quickFacts"]["siteType"]["value"].is_object());
        assert!(seen["sheet"]["common"].is_object());
        assert_eq!(
            serde_json::to_string(&seen["sheet"]).unwrap(),
            serde_json::to_string(&expected["sheet"]).unwrap(),
            "{} sees hidden slots differently from empty ones",
            who.username
        );
    }
}

/// A sheet of `kind` whose `group` is A's only. A conditioned group is opened by its deciding
/// field, like the canary does, so only the audience under test can hide it.
fn section_for_a(kind: PageKind, group: &str, a: Uuid) -> Value {
    let kind_meta = meta().kinds.into_iter().find(|meta| meta.kind == kind).unwrap();
    let mut sheet = serde_json::Map::new();
    sheet.insert(group.into(), json!({"audience": only(&[a])}));
    for condition in kind_meta.conditions.iter().filter(|c| c.group == group) {
        let deciding = sheet.entry(condition.when.0).or_insert_with(|| json!({}));
        deciding[condition.when.1] = json!({"value": {"key": condition.equals}});
    }
    Value::Object(sheet)
}

#[tokio::test]
async fn every_relation_backed_field_reads_from_both_ends_and_follows_its_sections() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let site_meta = meta()
        .kinds
        .into_iter()
        .find(|meta| meta.kind == PageKind::Site)
        .unwrap();
    assert_eq!(site_meta.relation_fields.len(), 5);
    let mut checked = 0;
    for field in site_meta.relation_fields {
        assert_eq!(field.side, Side::Target, "{}", field.key);
        let Endpoints::Only(others) = field.other else {
            panic!("{}: the other end is narrowed", field.key)
        };
        for &other_kind in others {
            for &kind in field.kinds {
                let label = format!("{} {} {}", field.key, other_kind.as_str(), kind.key());
                let site = world
                    .typed_page(
                        universe,
                        "site",
                        &format!("Site for {label}"),
                        everyone(),
                        json!({"quickFacts": {"siteType": {"value": {"key": "village"}}}}),
                        None,
                    )
                    .await;
                let other = if other_kind == PageKind::Generic {
                    world
                        .page(
                            universe,
                            &format!("Other for {label}"),
                            everyone(),
                            doc(vec![]),
                            None,
                        )
                        .await
                } else {
                    world
                        .typed_page(
                            universe,
                            other_kind.as_str(),
                            &format!("Other for {label}"),
                            everyone(),
                            json!({}),
                            None,
                        )
                        .await
                };
                let relation = world
                    .relation(json!({"sourcePageId": other, "targetPageId": site, "kind": kind,
                                     "audience": everyone()}))
                    .await;

                // Everyone entitled sees it on both pages, from the right direction.
                for cookie in [&world.dm.cookie, &world.a.cookie, &world.b.cookie] {
                    let on_site = world.view(site, cookie).await.unwrap();
                    let on_other = world.view(other, cookie).await.unwrap();
                    assert_eq!(relation_ids(&on_site), [relation], "{label}");
                    assert_eq!(relation_ids(&on_other), [relation], "{label}");
                    assert_eq!(on_site["relations"][0]["direction"], "incoming", "{label}");
                    assert_eq!(on_other["relations"][0]["direction"], "outgoing", "{label}");
                    assert_eq!(on_site["relations"][0]["other"]["id"], json!(other));
                }

                // The site's quick facts (which hold the field) for A only: gone for B on both pages.
                let narrowed = json!({"quickFacts": {"audience": only(&[world.a.id]),
                                     "siteType": {"value": {"key": "village"}}}});
                assert_eq!(
                    world.update_page(site, json!({"sheet": narrowed})).await.status(),
                    StatusCode::OK
                );
                for page in [site, other] {
                    let for_a = world.view(page, &world.a.cookie).await.unwrap();
                    let for_b = world.view(page, &world.b.cookie).await.unwrap();
                    assert_eq!(relation_ids(&for_a), [relation], "{label}");
                    assert!(
                        relation_ids(&for_b).is_empty(),
                        "{label}: the gate hides it from B"
                    );
                }
                let for_dm = world.view(other, &world.dm.cookie).await.unwrap();
                assert_eq!(
                    for_dm["relations"][0]["dm"]["effectiveAudience"],
                    only(&[world.a.id]),
                    "{label}"
                );
                let reopened = json!({"quickFacts": {"siteType": {"value": {"key": "village"}}}});
                assert_eq!(
                    world.update_page(site, json!({"sheet": reopened})).await.status(),
                    StatusCode::OK
                );
                assert_eq!(
                    relation_ids(&world.view(site, &world.b.cookie).await.unwrap()),
                    [relation],
                    "{label}: opening the section opens the relation"
                );

                // The other end: a section there backing the same relation gates it too…
                let other_meta = meta()
                    .kinds
                    .into_iter()
                    .find(|meta| meta.kind == other_kind)
                    .unwrap();
                let backing = other_meta.relation_fields.iter().find(|other_field| {
                    other_field.kinds.contains(&kind) && other_field.side == Side::Source
                });
                if let Some(backing) = backing {
                    let gated = section_for_a(other_kind, backing.group, world.a.id);
                    assert_eq!(
                        world.update_page(other, json!({"sheet": gated})).await.status(),
                        StatusCode::OK
                    );
                    assert!(
                        relation_ids(&world.view(site, &world.b.cookie).await.unwrap()).is_empty(),
                        "{label}: the other end's section gates it"
                    );
                    assert_eq!(
                        world.update_page(other, json!({"sheet": {}})).await.status(),
                        StatusCode::OK
                    );
                }
                // …and so does the other page's own audience.
                assert_eq!(
                    world
                        .update_page(other, json!({"audience": only(&[world.a.id])}))
                        .await
                        .status(),
                    StatusCode::OK
                );
                let site_for_b = world.view(site, &world.b.cookie).await.unwrap();
                assert!(relation_ids(&site_for_b).is_empty(), "{label}: hidden end");
                assert!(!site_for_b.to_string().contains(&other.to_string()));
                assert_eq!(
                    relation_ids(&world.view(site, &world.a.cookie).await.unwrap()),
                    [relation],
                    "{label}"
                );
                checked += 1;
            }
        }
    }
    // rulerOwner (rules, owns), rulingOrganization, founder (character, generic), notable NPCs,
    // factions present.
    assert_eq!(checked, 7);
}

#[tokio::test]
async fn site_relations_keep_the_catalogue_limits() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let north = world
        .typed_page(universe, "region", "The North", everyone(), json!({}), None)
        .await;
    let frostgate = world
        .typed_page(universe, "site", "Frostgate", everyone(), json!({}), Some(north))
        .await;
    let mill = world
        .typed_page(universe, "site", "The Mill", everyone(), json!({}), Some(north))
        .await;
    let aldric = world
        .typed_page(universe, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let mara = world
        .typed_page(universe, "character", "Mara", everyone(), json!({}), None)
        .await;
    let guild = world
        .page(universe, "The Millers' Guild", everyone(), doc(vec![]), None)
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

    // The site's own fields have no limit: two rulers, two notable NPCs, a guild that rules and
    // is present.
    for request in [
        json!({"sourcePageId": aldric, "targetPageId": frostgate, "kind": "rules"}),
        json!({"sourcePageId": mara, "targetPageId": frostgate, "kind": "rules"}),
        json!({"sourcePageId": mara, "targetPageId": frostgate, "kind": "owns"}),
        json!({"sourcePageId": guild, "targetPageId": frostgate, "kind": "rules"}),
        json!({"sourcePageId": guild, "targetPageId": frostgate, "kind": "presentAt"}),
        json!({"sourcePageId": aldric, "targetPageId": frostgate, "kind": "notableAt"}),
        json!({"sourcePageId": mara, "targetPageId": frostgate, "kind": "notableAt"}),
        json!({"sourcePageId": aldric, "targetPageId": frostgate, "kind": "founded"}),
        json!({"sourcePageId": guild, "targetPageId": frostgate, "kind": "founded"}),
    ] {
        world.relation(request).await;
    }
    assert_eq!(
        relation_ids(&world.view(frostgate, &world.dm.cookie).await.unwrap()).len(),
        9
    );

    // Limits that involve a site still hold: one capital per region, one birthplace per person.
    world
        .relation(json!({"sourcePageId": frostgate, "targetPageId": north, "kind": "capitalOf"}))
        .await;
    world
        .relation(json!({"sourcePageId": aldric, "targetPageId": frostgate, "kind": "bornIn"}))
        .await;
    let cases = [
        (
            json!({"sourcePageId": mill, "targetPageId": north, "kind": "capitalOf"}),
            "relation_cardinality",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": mill, "kind": "bornIn"}),
            "relation_cardinality",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": frostgate, "kind": "rules"}),
            "relation_exists",
        ),
        // The catalogue's endpoints: a site rules nothing, factions are groups, NPCs are people.
        (
            json!({"sourcePageId": mill, "targetPageId": frostgate, "kind": "rules"}),
            "relation_source_kind",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": frostgate, "kind": "presentAt"}),
            "relation_source_kind",
        ),
        (
            json!({"sourcePageId": guild, "targetPageId": frostgate, "kind": "notableAt"}),
            "relation_source_kind",
        ),
        (
            json!({"sourcePageId": aldric, "targetPageId": north, "kind": "notableAt"}),
            "relation_target_kind",
        ),
    ];
    for (request, code) in cases {
        assert_error(create(request).await, StatusCode::UNPROCESSABLE_ENTITY, code).await;
    }
}

#[tokio::test]
async fn site_lists_filter_on_what_each_viewer_may_see() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let (a, b) = (world.a.id, world.b.id);
    for (title, quick_facts) in [
        (
            "Millbrook",
            json!({"siteType": {"value": {"key": "village"}},
                   "currentStatus": {"value": {"key": "thriving"}, "audience": only(&[a])}}),
        ),
        (
            "Blackspire",
            json!({"siteType": {"value": {"key": "dungeon"}, "audience": only(&[b])},
                   "currentStatus": {"value": {"key": "abandoned"}}}),
        ),
        (
            "Old Keep",
            json!({"siteType": {"value": {"other": "watchtower ruin"}},
                   "currentStatus": {"value": {"key": "ruined"}}}),
        ),
        (
            "Mossy Hollow",
            json!({"audience": dm_only(), "siteType": {"value": {"key": "village"}},
                   "currentStatus": {"value": {"key": "hidden"}}}),
        ),
    ] {
        world
            .typed_page(
                universe,
                "site",
                title,
                everyone(),
                json!({"quickFacts": quick_facts}),
                None,
            )
            .await;
    }
    // Other kinds never show in site lists.
    world
        .typed_page(universe, "region", "The Vale", everyone(), json!({}), None)
        .await;
    let list = |cookie: String, query: &'static str| {
        let world = &world;
        async move {
            let response = world
                .app
                .get_as(&format!("/api/v1/universes/{universe}/pages{query}"), &cookie)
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
    let (dm, pa, pb) = (
        world.dm.cookie.clone(),
        world.a.cookie.clone(),
        world.b.cookie.clone(),
    );
    // (query, what the DM lists, what A lists, what B lists)
    let cases: [(&str, Titles, Titles, Titles); 8] = [
        (
            "?kind=site",
            &["Blackspire", "Millbrook", "Mossy Hollow", "Old Keep"],
            &["Blackspire", "Millbrook", "Mossy Hollow", "Old Keep"],
            &["Blackspire", "Millbrook", "Mossy Hollow", "Old Keep"],
        ),
        (
            "?kind=site&type=village",
            &["Millbrook", "Mossy Hollow"],
            &["Millbrook"],
            &["Millbrook"],
        ),
        ("?kind=site&type=dungeon", &["Blackspire"], &[], &["Blackspire"]),
        (
            "?kind=site&type=watchtower%20ruin",
            &["Old Keep"],
            &["Old Keep"],
            &["Old Keep"],
        ),
        ("?kind=site&status=thriving", &["Millbrook"], &["Millbrook"], &[]),
        ("?kind=site&status=hidden", &["Mossy Hollow"], &[], &[]),
        (
            "?kind=site&type=village&status=thriving",
            &["Millbrook"],
            &["Millbrook"],
            &[],
        ),
        (
            "?kind=site&status=abandoned",
            &["Blackspire"],
            &["Blackspire"],
            &["Blackspire"],
        ),
    ];
    for (query, for_dm, for_a, for_b) in cases {
        assert_eq!(titles(&list(dm.clone(), query).await), for_dm, "DM {query}");
        assert_eq!(titles(&list(pa.clone(), query).await), for_a, "A {query}");
        assert_eq!(titles(&list(pb.clone(), query).await), for_b, "B {query}");
    }
    // The facts in a plain list show only what each player may see.
    let all_for_a = list(pa.clone(), "?kind=site").await.to_string();
    let all_for_b = list(pb.clone(), "?kind=site").await.to_string();
    assert!(all_for_a.contains("thriving") && !all_for_a.contains("dungeon"));
    assert!(all_for_b.contains("dungeon") && !all_for_b.contains("thriving"));
    for text in [&all_for_a, &all_for_b] {
        assert!(!text.contains("\"hidden\""), "Mossy Hollow's facts are DM-only");
    }
    // The DM viewing as A lists exactly what A lists.
    let viewing_as = world
        .app
        .call_viewing_as(
            Method::GET,
            &format!("/api/v1/universes/{universe}/pages?kind=site"),
            Some(&world.dm.cookie),
            &a.to_string(),
            None,
        )
        .await;
    assert_eq!(body_json(viewing_as).await, list(pa, "?kind=site").await);
}

//! The visibility predicate is written out in SQL in several queries (ADR-016): page lookup,
//! search candidates (titles and each viewer's full-text index), backlink candidates, mention targets,
//! the home feed and the DM's drafts, the tree skeleton, page lists and the
//! uses of an asset. This test builds every combination of universe audience × page audience ×
//! trash, and checks that each endpoint backed by those queries shows each viewer exactly the
//! pages (and image files) an independent, hand-written rule says they may see. The derived reads
//! (full-text rows and the feed) are also asked directly, with a stale row planted for every probe
//! and viewer, so their own live-visibility join is what's tested. Maps get the same:
//! map lookup and lists, map and layer image files, and pins on the map and on the pages they link.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;

use axum::http::{Method, StatusCode};
use common::{Actor, World, body_json, doc, everyone, image_block, mention, only, paragraph};
use loreforge_server::repo::audience::ViewerKey;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Aud {
    Dm,
    All,
    A,
    B,
    AB,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    Dm,
    A,
    B,
}

/// The rule, written independently of the code under test (SPEC §4).
fn admits(audience: Aud, who: Who) -> bool {
    match (audience, who) {
        (_, Who::Dm) | (Aud::All, _) => true,
        (Aud::Dm, _) => false,
        (Aud::A, Who::A) | (Aud::B, Who::B) | (Aud::AB, Who::A | Who::B) => true,
        (Aud::A, Who::B) | (Aud::B, Who::A) => false,
    }
}

fn json_audience(audience: Aud, world: &World) -> Value {
    match audience {
        Aud::Dm => json!({"kind": "dm"}),
        Aud::All => everyone(),
        Aud::A => only(&[world.a.id]),
        Aud::B => only(&[world.b.id]),
        Aud::AB => only(&[world.a.id, world.b.id]),
    }
}

struct Probe {
    id: Uuid,
    universe: Uuid,
    universe_audience: Aud,
    audience: Aud,
    trashed: bool,
}

impl Probe {
    fn visible_to(&self, who: Who) -> bool {
        !self.trashed && admits(self.universe_audience, who) && admits(self.audience, who)
    }
}

fn ids(values: &Value, key: &str) -> BTreeSet<Uuid> {
    values
        .get(key)
        .or(Some(values))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| item["id"].as_str().unwrap().parse().unwrap())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn relations_agree_with_the_visibility_rule() {
    // A relation is visible to a viewer iff its own audience, both endpoint pages (each narrowed
    // by its universe, never trashed) and any gate admit the viewer (INV-3, INV-5).
    let world = World::new().await;
    let app = &world.app;
    let open = world.universe("Open", everyone()).await;
    let hub = world
        .typed_page(open, "site", "Hub", everyone(), json!({}), None)
        .await;

    struct RelationProbe {
        id: Uuid,
        end_universe: Aud,
        end_page: Aud,
        trashed: bool,
        own: Aud,
    }
    impl RelationProbe {
        fn visible_to(&self, who: Who) -> bool {
            !self.trashed
                && admits(self.end_universe, who)
                && admits(self.end_page, who)
                && admits(self.own, who)
        }
    }

    let mut probes = Vec::new();
    // The far end varies (universe × page audience × trash); the relation is for everyone.
    for universe_audience in [Aud::All, Aud::A, Aud::Dm] {
        let universe = world
            .universe(
                &format!("{universe_audience:?}"),
                json_audience(universe_audience, &world),
            )
            .await;
        for audience in [Aud::Dm, Aud::All, Aud::A, Aud::B, Aud::AB] {
            for trashed in [false, true] {
                let character = world
                    .typed_page(
                        universe,
                        "character",
                        &format!("c {universe_audience:?} {audience:?} {trashed}"),
                        json_audience(audience, &world),
                        json!({}),
                        None,
                    )
                    .await;
                let id = world
                    .relation(
                        json!({"sourcePageId": character, "targetPageId": hub, "kind": "residesIn",
                                     "audience": everyone()}),
                    )
                    .await;
                if trashed {
                    app.call(
                        Method::DELETE,
                        &format!("/api/v1/pages/{character}"),
                        Some(&world.dm.cookie),
                        None,
                    )
                    .await;
                }
                probes.push(RelationProbe {
                    id,
                    end_universe: universe_audience,
                    end_page: audience,
                    trashed,
                    own: Aud::All,
                });
            }
        }
    }
    // Both ends visible to all; the relation's own audience varies.
    for own in [Aud::Dm, Aud::All, Aud::A, Aud::B, Aud::AB] {
        let character = world
            .typed_page(
                open,
                "character",
                &format!("own {own:?}"),
                everyone(),
                json!({}),
                None,
            )
            .await;
        let id = world
            .relation(
                json!({"sourcePageId": character, "targetPageId": hub, "kind": "worksAt",
                             "audience": json_audience(own, &world)}),
            )
            .await;
        probes.push(RelationProbe {
            id,
            end_universe: Aud::All,
            end_page: Aud::All,
            trashed: false,
            own,
        });
    }

    let viewers: [(Who, &Actor); 3] = [(Who::Dm, &world.dm), (Who::A, &world.a), (Who::B, &world.b)];
    for (who, actor) in viewers {
        let expected: BTreeSet<Uuid> = probes
            .iter()
            .filter(|probe| probe.visible_to(who))
            .map(|probe| probe.id)
            .collect();
        let view = body_json(app.get_as(&format!("/api/v1/pages/{hub}"), &actor.cookie).await).await;
        assert_eq!(ids(&view, "relations"), expected, "{who:?} relations on the hub");
        // Derived: every visible residesIn/worksAt relation names its character among the residents.
        let residents: BTreeSet<Uuid> = view["derived"]["residents"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| item["character"]["id"].as_str().unwrap().parse().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        let expected_residents = view["relations"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| item["other"]["id"].as_str().unwrap().parse().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            residents, expected_residents,
            "{who:?} residents follow visible relations"
        );
    }
}

#[tokio::test]
async fn asset_files_agree_with_the_visibility_rule() {
    // A player may fetch an image's files iff a use of it is visible: universe ∩ page ∩ slot, the
    // page outside the trash (ADR-107). Every probe page uses one image as its page image (the
    // page's own audience) and one in a secret block of each audience, all players included.
    let world = World::new().await;
    let app = &world.app;

    struct AssetProbe {
        asset: Uuid,
        universe: Aud,
        page: Aud,
        trashed: bool,
        /// `None`: the page image, seen with the page.
        slot: Option<Aud>,
    }
    impl AssetProbe {
        fn visible_to(&self, who: Who) -> bool {
            // DMs may fetch any image (ADR-107).
            who == Who::Dm
                || (!self.trashed
                    && admits(self.universe, who)
                    && admits(self.page, who)
                    && self.slot.is_none_or(|slot| admits(slot, who)))
        }
    }

    let mut probes = Vec::new();
    for universe_audience in [Aud::All, Aud::A, Aud::AB, Aud::Dm] {
        let universe = world
            .universe(
                &format!("{universe_audience:?}"),
                json_audience(universe_audience, &world),
            )
            .await;
        for audience in [Aud::Dm, Aud::All, Aud::A, Aud::B, Aud::AB] {
            for trashed in [false, true] {
                let cover = world.image("cover.png", 1).await;
                let mut blocks = Vec::new();
                let mut uses = vec![(cover, None)];
                for slot in [Aud::Dm, Aud::All, Aud::A, Aud::B, Aud::AB] {
                    let asset = world.image("block.png", 2).await;
                    blocks.push(json!({"type": "secretBlock", "attrs": {"id": null,
                        "audience": json_audience(slot, &world), "label": null},
                        "content": [image_block(asset, "", "")]}));
                    uses.push((asset, Some(slot)));
                }
                let id = world
                    .page(
                        universe,
                        &format!("images {universe_audience:?} {audience:?} {trashed}"),
                        json_audience(audience, &world),
                        doc(blocks),
                        None,
                    )
                    .await;
                let response = world.update_page(id, json!({"image": {"assetId": cover}})).await;
                assert_eq!(response.status(), StatusCode::OK);
                if trashed {
                    app.call(
                        Method::DELETE,
                        &format!("/api/v1/pages/{id}"),
                        Some(&world.dm.cookie),
                        None,
                    )
                    .await;
                }
                probes.extend(uses.into_iter().map(|(asset, slot)| AssetProbe {
                    asset,
                    universe: universe_audience,
                    page: audience,
                    trashed,
                    slot,
                }));
            }
        }
    }

    let viewers: [(Who, &Actor); 3] = [(Who::Dm, &world.dm), (Who::A, &world.a), (Who::B, &world.b)];
    for (who, actor) in viewers {
        for probe in &probes {
            let status = app
                .get_as(&format!("/api/v1/assets/{}/display", probe.asset), &actor.cookie)
                .await
                .status();
            let expected = if probe.visible_to(who) {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            };
            assert_eq!(
                status, expected,
                "{who:?}: slot {:?} on a page for {:?} in {:?}, trashed {}",
                probe.slot, probe.page, probe.universe, probe.trashed
            );
        }
    }
}

#[tokio::test]
async fn every_query_agrees_with_the_visibility_rule() {
    let world = World::new().await;
    let app = &world.app;
    let open = world.universe("Open", everyone()).await;
    let target = world.page(open, "Target", everyone(), doc(vec![]), None).await;

    let mut probes = Vec::new();
    for universe_audience in [Aud::All, Aud::A, Aud::Dm] {
        let universe = world
            .universe(
                &format!("{universe_audience:?}"),
                json_audience(universe_audience, &world),
            )
            .await;
        for audience in [Aud::Dm, Aud::All, Aud::A, Aud::B, Aud::AB] {
            for trashed in [false, true] {
                let id = world
                    .page(
                        universe,
                        &format!("probe {universe_audience:?} {audience:?} {trashed}"),
                        json_audience(audience, &world),
                        doc(vec![
                            mention(target, "the target"),
                            paragraph("the probetext word"),
                        ]),
                        None,
                    )
                    .await;
                if trashed {
                    app.call(
                        Method::DELETE,
                        &format!("/api/v1/pages/{id}"),
                        Some(&world.dm.cookie),
                        None,
                    )
                    .await;
                }
                probes.push(Probe {
                    id,
                    universe,
                    universe_audience,
                    audience,
                    trashed,
                });
            }
        }
    }
    let hub_body = doc(probes.iter().map(|probe| mention(probe.id, "a probe")).collect());
    let hub = world.page(open, "Hub", everyone(), hub_body, None).await;
    world.app.drain().await;
    let all_probes: BTreeSet<Uuid> = probes.iter().map(|probe| probe.id).collect();

    let viewers: [(Who, &Actor); 3] = [(Who::Dm, &world.dm), (Who::A, &world.a), (Who::B, &world.b)];
    for (who, actor) in viewers {
        let expected: BTreeSet<Uuid> = probes
            .iter()
            .filter(|probe| probe.visible_to(who))
            .map(|probe| probe.id)
            .collect();

        // Full-text hits: each viewer's own index, joined with the page's live visibility.
        let text_hits = body_json(
            app.get_as("/api/v1/search?q=probetext&mode=full&limit=50", &actor.cookie)
                .await,
        )
        .await;
        assert_eq!(ids(&text_hits, ""), expected, "{who:?} full-text search");

        // The home screen: a player's feed holds every visible probe (nothing was marked read);
        // the DM's drafts are the probes no player can see.
        let home = body_json(app.get_as("/api/v1/home", &actor.cookie).await).await;
        let listed = |list: &Value| -> BTreeSet<Uuid> {
            list.as_array()
                .unwrap()
                .iter()
                .map(|item| item["page"]["id"].as_str().unwrap().parse().unwrap())
                .filter(|id| all_probes.contains(id))
                .collect()
        };
        if who == Who::Dm {
            let drafts: BTreeSet<Uuid> = probes
                .iter()
                .filter(|probe| !probe.trashed && !probe.visible_to(Who::A) && !probe.visible_to(Who::B))
                .map(|probe| probe.id)
                .collect();
            assert_eq!(listed(&home["dashboard"]["drafts"]), drafts, "DM drafts");
        } else {
            assert_eq!(listed(&home["feed"]["newForYou"]), expected, "{who:?} feed");
        }

        // Page lookup (find_visible).
        for probe in &probes {
            let status = app
                .get_as(&format!("/api/v1/pages/{}", probe.id), &actor.cookie)
                .await
                .status();
            let expected_status = if probe.visible_to(who) {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            };
            assert_eq!(
                status, expected_status,
                "{who:?} page {:?} in {:?}",
                probe.audience, probe.universe_audience
            );
        }

        // Search candidates.
        let hits = body_json(app.get_as("/api/v1/search?q=probe&limit=50", &actor.cookie).await).await;
        assert_eq!(ids(&hits, ""), expected, "{who:?} search");

        // Backlink candidates: every probe mentions the target.
        let target_view = body_json(
            app.get_as(&format!("/api/v1/pages/{target}"), &actor.cookie)
                .await,
        )
        .await;
        assert_eq!(ids(&target_view, "backlinks"), expected, "{who:?} backlinks");

        // Mention targets: the hub mentions every probe.
        let hub_view = body_json(app.get_as(&format!("/api/v1/pages/{hub}"), &actor.cookie).await).await;
        assert_eq!(ids(&hub_view, "mentions"), expected, "{who:?} mention previews");

        // Tree skeletons, per universe.
        for universe_audience in [Aud::All, Aud::A, Aud::Dm] {
            let universe = probes
                .iter()
                .find(|probe| probe.universe_audience == universe_audience)
                .unwrap()
                .universe;
            let response = app
                .get_as(&format!("/api/v1/universes/{universe}/tree"), &actor.cookie)
                .await;
            if !admits(universe_audience, who) {
                assert_eq!(
                    response.status(),
                    StatusCode::NOT_FOUND,
                    "{who:?} tree of {universe_audience:?}"
                );
                let list = app
                    .get_as(&format!("/api/v1/universes/{universe}/pages"), &actor.cookie)
                    .await;
                assert_eq!(
                    list.status(),
                    StatusCode::NOT_FOUND,
                    "{who:?} list of {universe_audience:?}"
                );
                continue;
            }
            let in_universe: BTreeSet<Uuid> = probes
                .iter()
                .filter(|probe| probe.universe == universe && probe.visible_to(who))
                .map(|probe| probe.id)
                .collect();
            assert_eq!(
                ids(&body_json(response).await, ""),
                in_universe,
                "{who:?} tree of {universe_audience:?}"
            );

            // Page lists (list_visible), with and without a kind filter.
            for query in ["", "?kind=generic"] {
                let response = app
                    .get_as(
                        &format!("/api/v1/universes/{universe}/pages{query}"),
                        &actor.cookie,
                    )
                    .await;
                assert_eq!(response.status(), StatusCode::OK, "{who:?} list{query}");
                assert_eq!(
                    ids(&body_json(response).await, ""),
                    in_universe,
                    "{who:?} list{query} of {universe_audience:?}"
                );
            }
            let other_kind = app
                .get_as(
                    &format!("/api/v1/universes/{universe}/pages?kind=character"),
                    &actor.cookie,
                )
                .await;
            assert!(ids(&body_json(other_kind).await, "").is_empty());
        }
    }

    // Derived rows can be stale (ADR-019): the reads behind full-text hits and the feed must join
    // each page's live visibility themselves. With the job's rows all built, nothing hidden is
    // left to filter, so give every viewer a state row and a document for every probe, as if
    // every probe had been visible to them once, and ask those queries directly (the domain's
    // own re-check would mask a broken SQL predicate behind the endpoints).
    app.state.derive.pause();
    let viewers: [(Who, &Actor); 3] = [(Who::Dm, &world.dm), (Who::A, &world.a), (Who::B, &world.b)];
    let mut conn = app.db.writer.acquire().await.unwrap();
    for (who, actor) in viewers {
        let key = if who == Who::Dm {
            "dm".to_owned()
        } else {
            actor.id.hyphenated().to_string()
        };
        let table = loreforge_server::repo::derived::ensure_slot(&mut conn, &key)
            .await
            .unwrap();
        for probe in &probes {
            let seq: i64 = sqlx::query_scalar("SELECT seq FROM pages WHERE id = ?")
                .bind(probe.id)
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            sqlx::query(
                "INSERT OR REPLACE INTO viewer_page_state (viewer_key, page_seq, projection_hash, visible_changed_at)
                 VALUES (?, ?, zeroblob(32), 1)",
            )
            .bind(&key)
            .bind(seq)
            .execute(&mut *conn)
            .await
            .unwrap();
            loreforge_server::repo::derived::fts_put(&mut conn, table, seq, "a probe", "the probetext word")
                .await
                .unwrap();
        }
    }
    drop(conn);
    let reader = &app.db.reader;
    for (who, actor) in viewers {
        let expected: BTreeSet<Uuid> = probes
            .iter()
            .filter(|probe| probe.visible_to(who))
            .map(|probe| probe.id)
            .collect();
        let (key, sql_viewer) = if who == Who::Dm {
            ("dm".to_owned(), ViewerKey::dm())
        } else {
            let key = actor.id.hyphenated().to_string();
            let viewer = ViewerKey {
                is_dm: false,
                player: key.clone(),
            };
            (key, viewer)
        };
        let table = loreforge_server::repo::derived::slot_of(reader, &key)
            .await
            .unwrap()
            .unwrap();
        let text: BTreeSet<Uuid> = loreforge_server::repo::derived::text_hits(
            reader,
            table,
            "\"probetext\"",
            &sql_viewer,
            None,
            None,
            500,
        )
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.candidate.id)
        .collect();
        assert_eq!(text, expected, "{who:?} full-text rows, stale ones planted");
        let feed: BTreeSet<Uuid> = loreforge_server::repo::home::feed(reader, &sql_viewer, &key, None, 500)
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .filter(|id| all_probes.contains(id))
            .collect();
        assert_eq!(feed, expected, "{who:?} feed rows, stale ones planted");

        // And the endpoints still agree.
        let text_hits = body_json(
            app.get_as("/api/v1/search?q=probetext&mode=full&limit=50", &actor.cookie)
                .await,
        )
        .await;
        assert_eq!(
            ids(&text_hits, ""),
            expected,
            "{who:?} full-text search, stale rows"
        );
        if who != Who::Dm {
            let home = body_json(app.get_as("/api/v1/home", &actor.cookie).await).await;
            let listed: BTreeSet<Uuid> = home["feed"]["newForYou"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["page"]["id"].as_str().unwrap().parse().unwrap())
                .filter(|id| all_probes.contains(id))
                .collect();
            assert_eq!(listed, expected, "{who:?} feed, stale rows");
        }
    }
}

#[tokio::test]
async fn maps_agree_with_the_visibility_rule() {
    // Maps: universe ∩ map. Layers and their image files: ∩ layer. Pins and areas (ADR-134):
    // ∩ group ∩ floor ∩ own audience, on the map and in the linked page's "On maps" list (SPEC §8,
    // INV-3).
    let world = World::new().await;
    let app = &world.app;
    let audiences = [Aud::Dm, Aud::All, Aud::A, Aud::B, Aud::AB];
    let viewers: [(Who, &Actor); 3] = [(Who::Dm, &world.dm), (Who::A, &world.a), (Who::B, &world.b)];

    // Maps and their images, in universes of every audience.
    let mut maps: Vec<(Uuid, Uuid, Aud, Aud, Uuid)> = Vec::new();
    let mut seed = 1;
    for universe_audience in [Aud::All, Aud::A, Aud::Dm] {
        let universe = world
            .universe(
                &format!("{universe_audience:?}"),
                json_audience(universe_audience, &world),
            )
            .await;
        for audience in audiences {
            let map = world
                .map(
                    universe,
                    &format!("m {universe_audience:?} {audience:?}"),
                    json_audience(audience, &world),
                )
                .await;
            let image = world.map_image(map, 16, 16, seed).await;
            seed += 1;
            maps.push((map, universe, universe_audience, audience, image));
        }
    }
    for (who, actor) in viewers {
        for universe_audience in [Aud::All, Aud::A, Aud::Dm] {
            let universe = maps.iter().find(|m| m.2 == universe_audience).unwrap().1;
            let response = app
                .get_as(&format!("/api/v1/universes/{universe}/maps"), &actor.cookie)
                .await;
            if !admits(universe_audience, who) {
                assert_eq!(
                    response.status(),
                    StatusCode::NOT_FOUND,
                    "{who:?} maps of {universe_audience:?}"
                );
                continue;
            }
            let expected: BTreeSet<Uuid> = maps
                .iter()
                .filter(|m| m.1 == universe && admits(m.3, who))
                .map(|m| m.0)
                .collect();
            assert_eq!(
                ids(&body_json(response).await, ""),
                expected,
                "{who:?} list of {universe_audience:?}"
            );
        }
        for (map, _, universe_audience, audience, image) in &maps {
            let visible = admits(*universe_audience, who) && admits(*audience, who);
            let expected = if visible {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            };
            let response = app.get_as(&format!("/api/v1/maps/{map}"), &actor.cookie).await;
            assert_eq!(
                response.status(),
                expected,
                "{who:?} map {universe_audience:?} {audience:?}"
            );
            let response = app
                .get_as(&format!("/api/v1/map-images/{image}/thumb"), &actor.cookie)
                .await;
            assert_eq!(
                response.status(),
                expected,
                "{who:?} thumb {universe_audience:?} {audience:?}"
            );
        }
    }

    // One open map: layers of every audience with images, and pins and areas in every group ×
    // floor × own audience, all linking to one open page.
    let open = maps[1].1;
    let (map, base_image) = maps
        .iter()
        .find(|m| m.2 == Aud::All && m.3 == Aud::All)
        .map(|m| (m.0, m.4))
        .unwrap();
    let page = world
        .typed_page(open, "site", "Linked", everyone(), json!({}), None)
        .await;
    let mut layers = Vec::new();
    let mut floors = vec![(None, None)];
    let mut groups = vec![(None, None)];
    for audience in audiences {
        let overlay = world
            .map_part(
                map,
                "layers",
                json!({"kind": "overlay", "name": "o", "audience": json_audience(audience, &world)}),
            )
            .await;
        let image = world.layer_image(overlay, 8, 8, seed).await;
        seed += 1;
        layers.push((audience, image));
        let floor = world
            .map_part(
                map,
                "layers",
                json!({"kind": "floor", "name": "f", "audience": json_audience(audience, &world)}),
            )
            .await;
        floors.push((Some(floor), Some(audience)));
        let group = world
            .map_part(
                map,
                "groups",
                json!({"name": "g", "audience": json_audience(audience, &world)}),
            )
            .await;
        groups.push((Some(group), Some(audience)));
    }
    let mut pins: Vec<(Uuid, Option<Aud>, Option<Aud>, Aud)> = Vec::new();
    let mut areas: Vec<(Uuid, Option<Aud>, Option<Aud>, Aud)> = Vec::new();
    for (group, group_audience) in &groups {
        for (floor, floor_audience) in &floors {
            for audience in [Aud::Dm, Aud::All, Aud::A, Aud::B] {
                let id = world
                    .map_part(
                        map,
                        "pins",
                        json!({"x": 1, "y": 1, "label": "p", "groupId": group, "floorId": floor,
                               "link": {"page": page}, "audience": json_audience(audience, &world)}),
                    )
                    .await;
                pins.push((id, *group_audience, *floor_audience, audience));
                let id = world
                    .map_part(
                        map,
                        "areas",
                        json!({"shape": {"kind": "rectangle", "x": 1, "y": 1, "width": 2, "height": 2},
                               "label": "a", "groupId": group, "floorId": floor, "link": {"page": page},
                               "audience": json_audience(audience, &world)}),
                    )
                    .await;
                areas.push((id, *group_audience, *floor_audience, audience));
            }
        }
    }
    let placed = |page: &Value, key: &str, id: &str| -> BTreeSet<Uuid> {
        page["derived"][key]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| item[id].as_str().unwrap().parse().unwrap())
                    .collect()
            })
            .unwrap_or_default()
    };
    for (who, actor) in viewers {
        let key = if who == Who::Dm {
            ViewerKey::dm()
        } else {
            ViewerKey {
                is_dm: false,
                player: actor.id.hyphenated().to_string(),
            }
        };
        let admitted = |parts: &[(Uuid, Option<Aud>, Option<Aud>, Aud)]| -> BTreeSet<Uuid> {
            parts
                .iter()
                .filter(|(_, group, floor, own)| {
                    group.is_none_or(|group| admits(group, who))
                        && floor.is_none_or(|floor| admits(floor, who))
                        && admits(*own, who)
                })
                .map(|(id, ..)| *id)
                .collect()
        };
        let expected = admitted(&pins);
        let view = body_json(app.get_as(&format!("/api/v1/maps/{map}"), &actor.cookie).await).await;
        assert_eq!(ids(&view, "pins"), expected, "{who:?} pins");
        let linked = body_json(app.get_as(&format!("/api/v1/pages/{page}"), &actor.cookie).await).await;
        assert_eq!(
            placed(&linked, "pins", "pinId"),
            expected,
            "{who:?} pins on the linked page"
        );

        // Areas: the view, the page's list, and the SQL lists behind both agree (ADR-016).
        let expected = admitted(&areas);
        assert_eq!(ids(&view, "areas"), expected, "{who:?} areas");
        assert_eq!(
            placed(&linked, "areas", "areaId"),
            expected,
            "{who:?} areas on the linked page"
        );
        let listed: BTreeSet<Uuid> = loreforge_server::repo::maps::areas(&app.db.reader, &key, map)
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(listed, expected, "{who:?} areas in SQL");
        let listed: BTreeSet<Uuid> =
            loreforge_server::repo::maps::area_placements(&app.db.reader, &key, page)
                .await
                .unwrap()
                .into_iter()
                .map(|row| row.part_id)
                .collect();
        assert_eq!(listed, expected, "{who:?} area placements in SQL");

        // The map's images: the base one and those of the layers the viewer may see, both in the
        // list SQL hands the projector (pre-filtered like every other list, ADR-016) and in the view.
        let mut expected: BTreeSet<Uuid> = layers
            .iter()
            .filter(|(audience, _)| admits(*audience, who))
            .map(|(_, image)| *image)
            .collect();
        expected.insert(base_image);
        let listed: BTreeSet<Uuid> = loreforge_server::repo::maps::images(&app.db.reader, &key, map)
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(listed, expected, "{who:?} map images in SQL");
        let mut shown: BTreeSet<Uuid> = view["layers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|layer| layer["image"]["id"].as_str())
            .map(|id| id.parse().unwrap())
            .collect();
        shown.insert(view["image"]["id"].as_str().unwrap().parse().unwrap());
        assert_eq!(shown, expected, "{who:?} map images in the view");

        for (audience, image) in &layers {
            let expected = if admits(*audience, who) {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            };
            let response = app
                .get_as(&format!("/api/v1/map-images/{image}/image"), &actor.cookie)
                .await;
            assert_eq!(response.status(), expected, "{who:?} layer image {audience:?}");
        }
    }

    // Every map above (universe × map) reached from open places: it depicts an open region, a pin
    // and an area on it lead to an open site, an open pin and an open area on an open map lead to
    // it, and an open region names it as its main map. Each shows exactly where the map itself may
    // be seen.
    let depicted = world
        .typed_page(open, "region", "Depicted", everyone(), json!({}), None)
        .await;
    let pinned = world
        .typed_page(open, "site", "Pinned", everyone(), json!({}), None)
        .await;
    let hub = world.map(open, "Hub", everyone()).await;
    world.map_image(hub, 16, 16, seed).await;
    // (map, universe audience, map audience, its pin, the hub's pin to it, the region naming it)
    let mut reached: Vec<(Uuid, Aud, Aud, Uuid, Uuid, Uuid)> = Vec::new();
    // (its area, the hub's area to it), in the same order.
    let mut reached_areas: Vec<(Uuid, Uuid)> = Vec::new();
    let square = json!({"kind": "rectangle", "x": 1, "y": 1, "width": 2, "height": 2});
    for (map, _, universe_audience, audience, _) in &maps {
        let response = app
            .call(
                Method::PATCH,
                &format!("/api/v1/maps/{map}"),
                Some(&world.dm.cookie),
                Some(json!({"depictsPageId": depicted})),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let pin = world
            .map_part(
                *map,
                "pins",
                json!({"x": 1, "y": 1, "label": "to the site", "link": {"page": pinned}, "audience": everyone()}),
            )
            .await;
        let link = world
            .map_part(
                hub,
                "pins",
                json!({"x": 1, "y": 1, "label": "to the map", "link": {"map": map}, "audience": everyone()}),
            )
            .await;
        let area = world
            .map_part(
                *map,
                "areas",
                json!({"shape": square, "label": "to the site", "link": {"page": pinned}, "audience": everyone()}),
            )
            .await;
        let area_link = world
            .map_part(
                hub,
                "areas",
                json!({"shape": square, "label": "to the map", "link": {"map": map}, "audience": everyone()}),
            )
            .await;
        reached_areas.push((area, area_link));
        let region = world
            .typed_page(
                open,
                "region",
                "Named",
                everyone(),
                json!({"quickFacts": {"mainMap": {"value": [map]}}}),
                None,
            )
            .await;
        reached.push((*map, *universe_audience, *audience, pin, link, region));
    }
    // Every reached map listed in creation order, over two regions (a field holds ten at most).
    let mut listings = Vec::new();
    for (n, chunk) in reached.chunks(8).enumerate() {
        let listed: Vec<Uuid> = chunk.iter().map(|r| r.0).collect();
        let region = world
            .typed_page(
                open,
                "region",
                &format!("Listing {n}"),
                everyone(),
                json!({"quickFacts": {"mainMap": {"value": listed}}}),
                None,
            )
            .await;
        listings.push((region, chunk));
    }
    assert_eq!(listings.len(), 2);
    for (who, actor) in viewers {
        let view = |path: String| async move { body_json(app.get_as(&path, &actor.cookie).await).await };
        let visible = |universe: Aud, audience: Aud| admits(universe, who) && admits(audience, who);
        let expected: BTreeSet<Uuid> = reached
            .iter()
            .filter(|r| visible(r.1, r.2))
            .map(|r| r.0)
            .collect();
        let page = view(format!("/api/v1/pages/{depicted}")).await;
        assert_eq!(ids(&page["derived"], "maps"), expected, "{who:?} maps depicting");
        let expected_pins: BTreeSet<Uuid> = reached
            .iter()
            .filter(|r| visible(r.1, r.2))
            .map(|r| r.3)
            .collect();
        let page = view(format!("/api/v1/pages/{pinned}")).await;
        assert_eq!(
            placed(&page, "pins", "pinId"),
            expected_pins,
            "{who:?} pins on the site"
        );
        let expected_areas: BTreeSet<Uuid> = reached
            .iter()
            .zip(&reached_areas)
            .filter(|(r, _)| visible(r.1, r.2))
            .map(|(_, (area, _))| *area)
            .collect();
        assert_eq!(
            placed(&page, "areas", "areaId"),
            expected_areas,
            "{who:?} areas on the site"
        );
        let hub_view = view(format!("/api/v1/maps/{hub}")).await;
        for ((map, universe_audience, audience, _, link, region), (_, area_link)) in
            reached.iter().zip(&reached_areas)
        {
            let shown = visible(*universe_audience, *audience);
            let pin = hub_view["pins"]
                .as_array()
                .unwrap()
                .iter()
                .find(|pin| pin["id"] == link.to_string())
                .unwrap();
            assert_eq!(
                pin.get("linkMap").map(|target| target["id"].clone()),
                shown.then(|| json!(map.to_string())),
                "{who:?} hub pin to {universe_audience:?} {audience:?}"
            );
            let area = hub_view["areas"]
                .as_array()
                .unwrap()
                .iter()
                .find(|area| area["id"] == area_link.to_string())
                .unwrap();
            assert_eq!(
                area.get("linkMap").map(|target| target["id"].clone()),
                shown.then(|| json!(map.to_string())),
                "{who:?} hub area to {universe_audience:?} {audience:?}"
            );
            let page = view(format!("/api/v1/pages/{region}")).await;
            assert_eq!(
                page.get("sheet")
                    .and_then(|sheet| sheet["quickFacts"].get("mainMap"))
                    .map(|field| field["value"].clone()),
                shown.then(|| json!([map])),
                "{who:?} main map {universe_audience:?} {audience:?}"
            );
            assert_eq!(
                ids(&page, "maps"),
                if shown {
                    BTreeSet::from([*map])
                } else {
                    BTreeSet::new()
                },
                "{who:?} named maps {universe_audience:?} {audience:?}"
            );
        }
        // A list shows exactly the listed maps the viewer may see, in the DM's order.
        for (region, chunk) in &listings {
            let expected: Vec<Uuid> = chunk.iter().filter(|r| visible(r.1, r.2)).map(|r| r.0).collect();
            let page = view(format!("/api/v1/pages/{region}")).await;
            assert_eq!(
                page.get("sheet")
                    .and_then(|sheet| sheet["quickFacts"].get("mainMap"))
                    .map(|field| field["value"].clone()),
                (!expected.is_empty()).then(|| json!(expected)),
                "{who:?} listed maps"
            );
            assert_eq!(
                ids(&page, "maps"),
                expected.iter().copied().collect::<BTreeSet<_>>(),
                "{who:?} named maps of a list"
            );
        }
    }
}

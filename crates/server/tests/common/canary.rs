//! The leak-canary fixture (SPEC §11): a world with a unique sentinel in every hideable slot, a
//! hand-written table of who may see each one, and the machinery to call every GET operation in
//! the OpenAPI document with every id and query the fixture knows.
//!
//! The entitlement table is written out by hand, independently of the code under test, so a bug
//! in the visibility logic can't also bend the expectations.

use std::collections::{BTreeMap, BTreeSet};

use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use loreforge_domain::kinds::meta;
use loreforge_domain::pages::PageKind;
use loreforge_domain::relations::{Endpoints, Side};
use loreforge_server::openapi;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

use super::canary_maps::{self, TILES};
use super::canary_sheets::{self, SHEET_KINDS};
use super::{
    Actor, ORIGIN, World, body_bytes, body_json, dm_only, doc, everyone, header, image_block, mention, only,
    paragraph, test_png, token_from_url, upload_request,
};

/// Who is looking. DMs are entitled to everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Who {
    Anonymous,
    PlayerA,
    PlayerB,
}

pub struct Secret {
    pub value: String,
    /// Viewers (besides DMs) entitled to see this value.
    pub entitled: Vec<Who>,
}

/// Ids the fixture created, by what they are.
#[derive(Debug, Default, Clone)]
pub struct Ids {
    pub universe_open: Uuid,
    pub universe_dm: Uuid,
    pub universe_a: Uuid,
    pub page_open: Uuid,
    pub page_dm: Uuid,
    pub page_a: Uuid,
    pub page_child: Uuid,
    pub page_trashed: Uuid,
    pub page_in_dm_universe: Uuid,
    pub page_in_a_universe: Uuid,
    pub revisions: Vec<Uuid>,
    pub tags: Vec<Uuid>,
    pub invite: Uuid,
    /// One page per kind with a sheet, planned by `canary_sheets`.
    pub sheet_pages: Vec<(PageKind, Uuid)>,
    /// A session log (number A's only) and the character it features.
    pub session_pages: Vec<Uuid>,
    /// Pages whose sections gate the relations of relation-backed fields, and their other ends.
    pub gate_pages: Vec<Uuid>,
    /// Each gated relation (visible to A only, through its section) with the page gating it.
    pub gated_relations: Vec<(Uuid, Uuid)>,
    pub relations: Vec<Uuid>,
    /// Uploaded images, each used in one way (SPEC §9): the open page's image, page images of
    /// pages for A and for DMs, images in the open page's blocks for A and for DMs, one used
    /// nowhere, one on a trashed page and one on a page in A's universe.
    pub asset_open: Uuid,
    pub asset_page_a: Uuid,
    pub asset_page_dm: Uuid,
    pub asset_secret_a: Uuid,
    pub asset_secret_dm: Uuid,
    pub asset_unused: Uuid,
    pub asset_trashed: Uuid,
    pub asset_universe_a: Uuid,
    /// Images in the sheets' rich-text fields (two per field, see `canary_sheets`). They name
    /// nothing but themselves, so only their files are requested.
    pub sheet_assets: Vec<Uuid>,
    /// Maps, layers, groups, pins and their pages (see `canary_maps`).
    pub map_ids: Vec<Uuid>,
    /// Map and layer images.
    pub map_images: Vec<Uuid>,
    /// Maps and map images with the players who may see them (hidden-vs-missing probes).
    pub map_probes: Vec<(Uuid, Vec<Who>)>,
    /// Ids that name nothing, fixed for the whole run so transcripts can be compared.
    pub unknown: Uuid,
    pub unknown_revision: Uuid,
}

pub struct Fixture {
    pub world: World,
    pub secrets: Vec<Secret>,
    pub ids: Ids,
    /// For each sheet page, its sheet with every value B may not see changed.
    pub sheet_changes: Vec<(Uuid, Value)>,
    /// Map writes (path and PATCH body) that change only what B may not see, parts B can't see
    /// added (POST), and images replaced where B can't see them (upload paths).
    pub map_changes: Vec<(String, Value)>,
    pub map_additions: Vec<(String, Value)>,
    pub map_uploads: Vec<String>,
    /// Values worth trying as list filters (option keys and planted free values).
    pub filter_queries: Vec<String>,
    /// Sentinels that even DMs can't see outside the trash (a relation to a trashed page).
    pub hidden_from_dms: Vec<String>,
    /// One-time tokens (invite and password-reset links): shown once at creation, even to DMs.
    pub one_time: Vec<String>,
    /// The raw secrets of the agent tokens minted for the DM and both players (ADR-144).
    pub agent_tokens: AgentTokens,
    /// The same callers' OAuth access tokens (`lfo_`), with the same scopes.
    pub oauth_tokens: AgentTokens,
}

/// Full-set agent tokens (read-only, except `dm_write`), minted through `POST /api/v1/account/agent-tokens`.
pub struct AgentTokens {
    pub dm: String,
    pub a: String,
    pub b: String,
    /// The DM's token with the write scope (never publish); only the write sweep uses it.
    pub dm_write: String,
    /// The DM's token with the publish scope; only the publish sweep uses it (ADR-148).
    pub dm_publish: String,
}

impl AgentTokens {
    /// The bearer token `who` calls the MCP endpoint with (none for an anonymous caller).
    pub fn of(&self, who: Who) -> Option<&str> {
        match who {
            Who::Anonymous => None,
            Who::PlayerA => Some(&self.a),
            Who::PlayerB => Some(&self.b),
        }
    }
}

/// Sentinels are single lowercase tokens, so matching is a simple case-insensitive search.
fn sentinel(name: &str) -> String {
    format!("zq{name}zq")
}

fn secret_block(audience: Value, text: &str, label: &str) -> Value {
    json!({"type": "secretBlock", "attrs": {"id": null, "audience": audience, "label": label}, "content": [paragraph(text)]})
}

impl Fixture {
    pub async fn new() -> Self {
        let world = World::new().await;
        let (a, b) = (world.a.id, world.b.id);
        let mut secrets: Vec<Secret> = Vec::new();
        let mut hide = |value: String, entitled: &[Who]| {
            secrets.push(Secret {
                value: value.to_lowercase(),
                entitled: entitled.to_vec(),
            });
            value
        };
        use Who::{PlayerA, PlayerB};

        // Universes: one for everyone, one DM-only, one for A.
        let universe_open = world.universe("Aldermoor", everyone()).await;
        let universe_dm = world
            .universe(&hide(sentinel("universedm"), &[]), dm_only())
            .await;
        let universe_a = world
            .universe(&hide(sentinel("universea"), &[PlayerA]), only(&[a]))
            .await;
        world
            .app
            .call(
                Method::PATCH,
                &format!("/api/v1/universes/{universe_dm}"),
                Some(&world.dm.cookie),
                Some(json!({"summary": hide(sentinel("universedmsummary"), &[])})),
            )
            .await;
        world
            .app
            .call(
                Method::PATCH,
                &format!("/api/v1/universes/{universe_a}"),
                Some(&world.dm.cookie),
                Some(json!({"summary": hide(sentinel("universeasummary"), &[PlayerA])})),
            )
            .await;

        // Images, each used in one way below. Every one plants its id, its filename and the
        // ETags of both its files: a file served to someone it's hidden from shows up as its ETag.
        let mut image = |name: &str, seed: u16| {
            let filename = format!("{}.png", hide(sentinel(name), &[]));
            let world = &world;
            async move { world.image(&filename, seed).await }
        };
        let asset_open = image("fileopen", 1).await;
        let asset_page_a = image("filepagea", 2).await;
        let asset_page_dm = image("filepagedm", 3).await;
        let asset_secret_a = image("filesecreta", 4).await;
        let asset_secret_dm = image("filesecretdm", 5).await;
        let asset_unused = image("fileunused", 6).await;
        let asset_trashed = image("filetrashed", 7).await;
        let asset_universe_a = image("fileuniversea", 8).await;

        // Pages in the open universe, each level narrowing in turn.
        let page_dm = world
            .page(
                universe_open,
                &hide(sentinel("pagedmtitle"), &[]),
                dm_only(),
                doc(vec![paragraph(&hide(sentinel("pagedmbody"), &[]))]),
                None,
            )
            .await;
        world
            .update_page(page_dm, json!({"summary": hide(sentinel("pagedmsummary"), &[])}))
            .await;
        let page_a = world
            .page(
                universe_open,
                &hide(sentinel("pageatitle"), &[PlayerA]),
                only(&[a]),
                doc(vec![paragraph(&hide(sentinel("pageabody"), &[PlayerA]))]),
                None,
            )
            .await;
        world
            .update_page(
                page_a,
                json!({"summary": hide(sentinel("pageasummary"), &[PlayerA])}),
            )
            .await;
        // A visible page below a hidden one: it hangs under the root for players.
        let page_child = world
            .page(
                universe_open,
                "Toll house",
                everyone(),
                doc(vec![]),
                Some(page_dm),
            )
            .await;
        let page_trashed = world
            .page(
                universe_open,
                &hide(sentinel("trashedtitle"), &[]),
                everyone(),
                doc(vec![]),
                None,
            )
            .await;

        let body = doc(vec![
            paragraph("The square is busy."),
            secret_block(
                only(&[a]),
                &hide(sentinel("secretfora"), &[PlayerA]),
                &hide(sentinel("labelfora"), &[]),
            ),
            secret_block(
                only(&[b]),
                &hide(sentinel("secretforb"), &[PlayerB]),
                &hide(sentinel("labelforb"), &[]),
            ),
            secret_block(
                dm_only(),
                &hide(sentinel("secretfordm"), &[]),
                &hide(sentinel("labelfordm"), &[]),
            ),
            json!({"type": "secretBlock", "attrs": {"id": null, "audience": only(&[a]), "label": null},
                   "content": [mention(page_child, &hide(sentinel("mentionlabelfora"), &[PlayerA]))]}),
            mention(page_dm, "a stranger"),
            mention(page_a, "the watcher"),
            mention(page_trashed, "the old bridge"),
            json!({"type": "secretBlock", "attrs": {"id": null, "audience": only(&[a]), "label": null},
                   "content": [image_block(asset_secret_a, &hide(sentinel("imgaltsecreta"), &[PlayerA]),
                                           &hide(sentinel("imgcapsecreta"), &[PlayerA]))]}),
            json!({"type": "secretBlock", "attrs": {"id": null, "audience": dm_only(), "label": null},
                   "content": [image_block(asset_secret_dm, &hide(sentinel("imgaltsecretdm"), &[]),
                                           &hide(sentinel("imgcapsecretdm"), &[]))]}),
        ]);
        let page_open = world
            .page(universe_open, "Market square", everyone(), body, None)
            .await;
        world
            .update_page(
                page_open,
                json!({"tags": [
                    "Lore",
                    hide(sentinel("dmtag"), &[]),
                    hide(sentinel("sharedtag"), &[PlayerA, PlayerB]),
                ], "summary": "A busy square."}),
            )
            .await;
        let all_tags = body_json(world.app.get_as("/api/v1/tags", &world.dm.cookie).await).await;
        let shared = all_tags
            .as_array()
            .unwrap()
            .iter()
            .find(|tag| tag["name"] == sentinel("sharedtag"))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        world
            .app
            .call(
                Method::PATCH,
                &format!("/api/v1/tags/{shared}"),
                Some(&world.dm.cookie),
                Some(json!({"playerVisible": true})),
            )
            .await;
        // Maps: every hideable map slot, each container level narrowing in turn (canary_maps.rs).
        let planted_maps = canary_maps::plant(
            &world,
            (universe_open, universe_dm, universe_a),
            (page_open, page_dm, page_a),
        )
        .await;
        for (value, who) in &planted_maps.secrets {
            hide(value.clone(), who);
        }

        // Sheets of every kind, planned from the kinds' metadata (see canary_sheets.rs). Every
        // account field names its own player, invited under a sentinel name, so each account's
        // name and id are entitled exactly like the field naming it.
        let sheets: Vec<(PageKind, usize)> = SHEET_KINDS
            .into_iter()
            .flat_map(|kind| (0..canary_sheets::variants(kind)).map(move |variant| (kind, variant)))
            .collect();
        let mut accounts: BTreeMap<String, (Uuid, String)> = BTreeMap::new();
        for (kind, variant) in &sheets {
            for (slot, display_name) in canary_sheets::account_slots(*kind, *variant) {
                let username = format!("player-c{}", accounts.len());
                let account = world.app.invite_player(&world.dm, &username, &display_name).await;
                accounts.insert(slot, (account.id, display_name));
            }
        }
        assert!(
            accounts.len() >= 2,
            "the canary plants an account in every account field"
        );
        // Every rich-text field holds two images of its own (one beside its text, one in its
        // block for B), so each image's files are entitled exactly like the text next to it.
        // Hundreds of them: uploaded side by side.
        let mut uploads = tokio::task::JoinSet::new();
        let mut seed: u16 = 9;
        for (kind, variant) in &sheets {
            for slot in canary_sheets::image_slots(*kind, *variant) {
                let (router, cookie) = (world.app.router.clone(), world.dm.cookie.clone());
                uploads.spawn(async move {
                    let mut pair = [Uuid::nil(); 2];
                    for (asset, seed) in pair.iter_mut().zip([seed, seed + 1]) {
                        let request = upload_request(&cookie, "sheet.png", &test_png(seed));
                        let response = router.clone().oneshot(request).await.unwrap();
                        assert_eq!(response.status(), StatusCode::CREATED, "uploading a sheet image");
                        *asset = body_json(response).await["id"].as_str().unwrap().parse().unwrap();
                    }
                    (slot, pair)
                });
                seed += 2;
            }
        }
        let mut images: BTreeMap<String, (Uuid, Uuid)> = BTreeMap::new();
        while let Some(uploaded) = uploads.join_next().await {
            let (slot, [shown, in_block]) = uploaded.unwrap();
            images.insert(slot, (shown, in_block));
        }
        assert!(
            !images.is_empty(),
            "the canary plants images in every rich-text field"
        );
        let mut sheet_images: Vec<(Uuid, Vec<Who>)> = Vec::new();
        let mut counter = 0;
        let mut sheet_pages = Vec::new();
        let mut sheet_changes = Vec::new();
        let mut filter_queries: BTreeSet<String> = BTreeSet::new();
        for (kind, variant) in sheets {
            let planned = canary_sheets::plan(
                kind,
                variant,
                a,
                b,
                &accounts,
                &images,
                planted_maps.field_maps,
                &mut counter,
            );
            for (value, who) in &planned.secrets {
                hide(value.clone(), who);
            }
            sheet_images.extend(planned.images.iter().cloned());
            filter_queries.extend(planned.filter_queries.iter().cloned());
            let page = world
                .typed_page(
                    universe_open,
                    kind.as_str(),
                    &format!("Sheet {} {variant}", kind.as_str()),
                    everyone(),
                    planned.sheet,
                    None,
                )
                .await;
            sheet_pages.push((kind, page));
            sheet_changes.push((page, planned.changed_for_b));
        }

        // Relations, each isolating one way of being hidden (SPEC §5.3, INV-3, INV-5).
        let relation = |request: Value| {
            let world = &world;
            async move { world.relation(request).await }
        };
        let relation_dm = relation(
            json!({"sourcePageId": page_open, "targetPageId": page_child, "kind": "allyOf",
            "descriptor": hide(sentinel("reldmdescriptor"), &[]), "audience": dm_only(),
            "since": {"sortKey": 0, "display": hide(sentinel("reldmsince"), &[])}}),
        )
        .await;
        let relation_a = relation(json!({"sourcePageId": page_open, "targetPageId": page_child, "kind": "rivalOf",
            "descriptor": hide(sentinel("reladescriptor"), &[PlayerA]), "audience": only(&[a]), "attitudeForward": -2,
            "until": {"sortKey": 0, "display": hide(sentinel("relauntil"), &[PlayerA])}}))
        .await;
        let relation_hidden_end = relation(
            json!({"sourcePageId": page_open, "targetPageId": page_dm, "kind": "enemyOf",
            "descriptor": hide(sentinel("relhiddenend"), &[]), "audience": everyone()}),
        )
        .await;
        let relation_trashed_end = relation(
            json!({"sourcePageId": page_open, "targetPageId": page_trashed, "kind": "allyOf",
            "descriptor": hide(sentinel("reltrashedend"), &[]), "audience": everyone()}),
        )
        .await;
        let relation_notes = relation(json!({"sourcePageId": page_open, "targetPageId": page_child, "kind": "friendOf",
            "audience": everyone(), "notes": {
                "nicknames": {"value": hide(sentinel("notenicknames"), &[PlayerA, PlayerB])},
                "reason": {"value": hide(sentinel("notereason"), &[PlayerA]), "audience": only(&[a])},
                "commonalities": {"value": hide(sentinel("notecommonalities"), &[PlayerB]), "audience": only(&[b])},
                "acquaintances": {"value": hide(sentinel("noteacquaintances"), &[]), "audience": dm_only()},
                "legalStatus": {"value": hide(sentinel("notelegalstatus"), &[PlayerA, PlayerB])},
                "sharedSecrets": {"value": hide(sentinel("notesharedsecrets"), &[])},
            }}))
        .await;
        let relation_custom = relation(json!({"sourcePageId": page_child, "targetPageId": page_open, "kind": "custom",
            "customLabel": hide(sentinel("relcustomlabel"), &[PlayerA, PlayerB]),
            "customInverse": hide(sentinel("relcustominverse"), &[PlayerA, PlayerB]), "audience": everyone()}))
        .await;
        // Custom labels of relations not everyone may see.
        let relation_custom_a = relation(
            json!({"sourcePageId": page_open, "targetPageId": page_child, "kind": "custom",
            "customLabel": hide(sentinel("relcustomlabelfora"), &[PlayerA]),
            "customInverse": hide(sentinel("relcustominversefora"), &[PlayerA]), "audience": only(&[a])}),
        )
        .await;
        let relation_custom_dm = relation(
            json!({"sourcePageId": page_open, "targetPageId": page_child, "kind": "custom",
            "customLabel": hide(sentinel("relcustomlabelfordm"), &[]),
            "customInverse": hide(sentinel("relcustominversefordm"), &[]), "audience": dm_only()}),
        )
        .await;

        // Derived session lists: a session whose number only A may see features an open
        // character, and mentions an open page only inside a block for A. B must see the
        // session without its number on the character, and not at all on the mentioned page
        // (the differential changes both where B can't see them).
        let bard = world
            .typed_page(
                universe_open,
                "character",
                "Wandering bard",
                everyone(),
                json!({}),
                None,
            )
            .await;
        let session_number: i64 = 640_517_293;
        let mention_label = hide(sentinel("sessionmentionfora"), &[PlayerA]);
        let session_sheet = |number: i64, block_content: Value| {
            json!({
                "session": {"number": {"value": number, "audience": only(&[a])}},
                "story": {"recap": {"value": doc(vec![
                    paragraph("The bard sang at the toll house."),
                    json!({"type": "secretBlock", "attrs": {"id": null, "audience": only(&[a]), "label": null},
                           "content": [block_content]}),
                ])}},
            })
        };
        let session = world
            .typed_page(
                universe_open,
                "sessionLog",
                &hide(sentinel("sessiontitle"), &[PlayerA, PlayerB]),
                everyone(),
                session_sheet(session_number, mention(page_child, &mention_label)),
                None,
            )
            .await;
        hide(session_number.to_string(), &[PlayerA]);
        sheet_changes.push((
            session,
            session_sheet(session_number + 1, paragraph("zqchangedzq")),
        ));
        let relation_featured = relation(
            json!({"sourcePageId": session, "targetPageId": bard, "kind": "featuresCharacter",
            "audience": everyone()}),
        )
        .await;
        // Every relation-backed field gates its relations by the section holding it (ADR-023),
        // planned from the metadata so new fields are covered: a page of the kind whose backing
        // section is A's only, related to an open page of an allowed kind by an open relation.
        let mut relations_gated = Vec::new();
        let mut gate_pages = Vec::new();
        for kind in meta().kinds {
            for field in kind.relation_fields {
                let mut sheet = serde_json::Map::new();
                sheet.insert(field.group.into(), json!({"audience": only(&[a])}));
                // A conditioned section (Divine) must be open by its deciding field, for everyone.
                for condition in kind.conditions.iter().filter(|c| c.group == field.group) {
                    let deciding = sheet.entry(condition.when.0).or_insert_with(|| json!({}));
                    deciding[condition.when.1] = json!({"value": {"key": condition.equals}});
                }
                let gate = world
                    .typed_page(
                        universe_open,
                        kind.kind.as_str(),
                        &format!("Gate {}", field.key),
                        everyone(),
                        Value::Object(sheet),
                        None,
                    )
                    .await;
                let other_kind = match field.other {
                    Endpoints::Only(kinds) => kinds[0],
                    Endpoints::Any => PageKind::Generic,
                };
                let other = if other_kind == PageKind::Generic {
                    world
                        .page(
                            universe_open,
                            &format!("Other end of {}", field.key),
                            everyone(),
                            doc(vec![]),
                            None,
                        )
                        .await
                } else {
                    world
                        .typed_page(
                            universe_open,
                            other_kind.as_str(),
                            &format!("Other end of {}", field.key),
                            everyone(),
                            json!({}),
                            None,
                        )
                        .await
                };
                let (source, target) = match field.side {
                    Side::Source => (gate, other),
                    Side::Target => (other, gate),
                };
                let name = format!("relgate{}{}", kind.kind.as_str(), field.key).to_lowercase();
                let id = relation(json!({"sourcePageId": source, "targetPageId": target,
                    "kind": field.kinds[0], "descriptor": hide(sentinel(&name), &[PlayerA]),
                    "audience": everyone()}))
                .await;
                relations_gated.push((id, gate));
                gate_pages.extend([gate, other]);
            }
        }
        assert!(
            !relations_gated.is_empty(),
            "the canary plants a relation for every relation-backed field"
        );
        // Page images: seen by everyone who sees the page (ADR-105).
        for (page, asset, alt, entitled) in [
            (page_open, asset_open, "imgaltopen", &[PlayerA, PlayerB][..]),
            (page_a, asset_page_a, "imgaltpagea", &[PlayerA][..]),
            (page_dm, asset_page_dm, "imgaltpagedm", &[][..]),
        ] {
            let response = world
                .update_page(
                    page,
                    json!({"image": {"assetId": asset, "alt": hide(sentinel(alt), entitled)}}),
                )
                .await;
            assert_eq!(response.status(), StatusCode::OK, "setting a page image");
        }
        // A trashed page shows nothing outside the trash, to DMs either: its image is planted by
        // id and files alone (the DM sees those in the library).
        world
            .update_page(
                page_trashed,
                json!({"image": {"assetId": asset_trashed, "alt": "The old bridge"}}),
            )
            .await;
        world
            .app
            .call(
                Method::DELETE,
                &format!("/api/v1/pages/{page_trashed}"),
                Some(&world.dm.cookie),
                None,
            )
            .await;
        let page_in_dm_universe = world
            .page(
                universe_dm,
                &hide(sentinel("inuniversedm"), &[]),
                everyone(),
                doc(vec![]),
                None,
            )
            .await;
        let page_in_a_universe = world
            .page(
                universe_a,
                &hide(sentinel("inuniversea"), &[PlayerA]),
                everyone(),
                doc(vec![]),
                None,
            )
            .await;
        world
            .update_page(
                page_in_a_universe,
                json!({"image": {"assetId": asset_universe_a, "alt": hide(sentinel("imgaltuniversea"), &[PlayerA])}}),
            )
            .await;
        let relation_dm_universe = world
            .relation(
                json!({"sourcePageId": page_open, "targetPageId": page_in_dm_universe, "kind": "allyOf",
                "descriptor": hide(sentinel("reldmuniverse"), &[]), "audience": everyone()}),
            )
            .await;
        let relation_a_universe = world
            .relation(
                json!({"sourcePageId": page_open, "targetPageId": page_in_a_universe, "kind": "allyOf",
                "descriptor": hide(sentinel("relauniverse"), &[PlayerA]), "audience": everyone()}),
            )
            .await;
        for (id, entitled) in [
            (relation_dm, &[][..]),
            (relation_a, &[PlayerA][..]),
            (relation_hidden_end, &[][..]),
            (relation_trashed_end, &[][..]),
            (relation_dm_universe, &[][..]),
            (relation_a_universe, &[PlayerA][..]),
            (relation_custom_a, &[PlayerA][..]),
            (relation_custom_dm, &[][..]),
        ] {
            hide(id.to_string(), entitled);
        }
        for (id, _) in &relations_gated {
            hide(id.to_string(), &[PlayerA]);
        }
        // The first five keep their places: differential.rs picks them by position.
        let mut relations = vec![
            relation_dm,
            relation_a,
            relation_hidden_end,
            relation_trashed_end,
            relation_notes,
            relation_custom,
            relation_dm_universe,
            relation_a_universe,
            relation_custom_a,
            relation_custom_dm,
            relation_featured,
        ];
        relations.extend(relations_gated.iter().map(|(id, _)| *id));

        // The open universe's home page is hidden from players.
        world
            .app
            .call(
                Method::PATCH,
                &format!("/api/v1/universes/{universe_open}"),
                Some(&world.dm.cookie),
                Some(json!({"homePageId": page_dm})),
            )
            .await;

        // A revision holding content that is gone from the page (players never see revisions).
        sqlx::query("UPDATE page_revisions SET created_at = created_at - 3600000")
            .execute(&world.app.db.writer)
            .await
            .unwrap();
        let old = doc(vec![paragraph(&hide(sentinel("oldrevision"), &[]))]);
        world.update_page(page_open, json!({"body": old})).await;
        let current = world
            .app
            .get_as(&format!("/api/v1/pages/{page_open}/revisions"), &world.dm.cookie)
            .await;
        let revisions: Vec<Uuid> = body_json(current)
            .await
            .as_array()
            .unwrap()
            .iter()
            .map(|revision| revision["id"].as_str().unwrap().parse().unwrap())
            .collect();
        // Put the rich body back, so the page carries every sentinel again.
        sqlx::query("UPDATE page_revisions SET created_at = created_at - 3600000")
            .execute(&world.app.db.writer)
            .await
            .unwrap();
        let restore_to = revisions[1];
        let version = world.version(page_open).await;
        world
            .app
            .post(
                &format!("/api/v1/pages/{page_open}/revisions/{restore_to}/restore"),
                Some(&world.dm.cookie),
                json!({"version": version, "confirmWidening": true}),
            )
            .await;

        // Account data from M2: an invite preset, B's name (B sees it) and the one-time tokens.
        let invite = body_json(
            world
                .app
                .post(
                    "/api/v1/invites",
                    Some(&world.dm.cookie),
                    json!({"presetDisplayName": hide(sentinel("invitepreset"), &[])}),
                )
                .await,
        )
        .await;
        let mut one_time = Vec::new();
        let invite_token = token_from_url(invite["url"].as_str().unwrap());
        one_time.push(invite_token.to_lowercase());
        hide(invite_token, &[]);
        world
            .app
            .call(
                Method::PATCH,
                &format!("/api/v1/users/{b}"),
                Some(&world.dm.cookie),
                Some(json!({"displayName": hide(sentinel("playerbname"), &[PlayerB])})),
            )
            .await;
        let reset = body_json(
            world
                .app
                .call(
                    Method::POST,
                    &format!("/api/v1/users/{b}/password-reset"),
                    Some(&world.dm.cookie),
                    None,
                )
                .await,
        )
        .await;
        let reset_token = token_from_url(reset["url"].as_str().unwrap());
        one_time.push(reset_token.to_lowercase());
        hide(reset_token, &[]);

        // AI agent tokens (ADR-144): each name is entitled to its owner (DMs see all of them in
        // the admin list), and the one-time secrets are shown only at creation.
        let enabled = world
            .app
            .call(
                Method::PUT,
                "/api/v1/admin/agent-access",
                Some(&world.dm.cookie),
                Some(json!({"enabled": true})),
            )
            .await;
        assert_eq!(enabled.status(), StatusCode::OK);
        let mut minted = Vec::new();
        for (cookie, name, entitled, scopes) in [
            (
                &world.dm.cookie,
                sentinel("agenttokendm"),
                &[][..],
                json!(["read"]),
            ),
            (
                &world.a.cookie,
                sentinel("agenttokena"),
                &[PlayerA][..],
                json!(["read"]),
            ),
            (
                &world.b.cookie,
                sentinel("agenttokenb"),
                &[PlayerB][..],
                json!(["read"]),
            ),
            // The token the write sweep runs as: its name lands in revisions (DM-only).
            (
                &world.dm.cookie,
                sentinel("agenttokendmwrite"),
                &[][..],
                json!(["read", "write"]),
            ),
            (
                &world.dm.cookie,
                sentinel("agenttokendmpublish"),
                &[][..],
                json!(["read", "write", "publish"]),
            ),
        ] {
            let created = world
                .app
                .post(
                    "/api/v1/account/agent-tokens",
                    Some(cookie),
                    json!({"name": hide(name, entitled), "expiresInDays": 30, "toolSet": "full", "scopes": scopes}),
                )
                .await;
            assert_eq!(created.status(), StatusCode::CREATED);
            let secret = body_json(created).await["secret"].as_str().unwrap().to_owned();
            one_time.push(secret.to_lowercase());
            minted.push(secret.clone());
            hide(secret, &[]);
        }
        let [dm_token, a_token, b_token, dm_write_token, dm_publish_token]: [String; 5] =
            minted.try_into().unwrap();

        // The same five callers, connected through OAuth (ADR-151): the access tokens are
        // swept like the pasted ones, and their secrets (and refresh tokens) must never show.
        let mut oauth_minted = Vec::new();
        for (actor, scopes) in [
            (&world.dm, &["read"][..]),
            (&world.a, &["read"][..]),
            (&world.b, &["read"][..]),
            (&world.dm, &["write"][..]),
            (&world.dm, &["publish"][..]),
        ] {
            let (granted, _client) = super::oauth::connect(&world.app, actor, scopes).await;
            for field in ["access_token", "refresh_token"] {
                let secret = granted[field].as_str().unwrap().to_owned();
                one_time.push(secret.to_lowercase());
                hide(secret, &[]);
            }
            oauth_minted.push(granted["access_token"].as_str().unwrap().to_owned());
        }
        let [oauth_dm, oauth_a, oauth_b, oauth_dm_write, oauth_dm_publish]: [String; 5] =
            oauth_minted.try_into().unwrap();

        // Hidden ids must not appear either.
        for (id, entitled) in [
            (universe_dm, &[][..]),
            (universe_a, &[PlayerA][..]),
            (page_dm, &[][..]),
            (page_a, &[PlayerA][..]),
            (page_trashed, &[][..]),
            (page_in_dm_universe, &[][..]),
            (page_in_a_universe, &[PlayerA][..]),
        ] {
            hide(id.to_string(), entitled);
        }

        let assets = [
            (asset_open, &[PlayerA, PlayerB][..]),
            (asset_page_a, &[PlayerA][..]),
            (asset_page_dm, &[][..]),
            (asset_secret_a, &[PlayerA][..]),
            (asset_secret_dm, &[][..]),
            (asset_unused, &[][..]),
            (asset_trashed, &[][..]),
            (asset_universe_a, &[PlayerA][..]),
        ];
        let all_assets = assets
            .iter()
            .map(|(asset, entitled)| (*asset, entitled.to_vec()))
            .chain(sheet_images.iter().cloned());
        for (asset, entitled) in all_assets {
            hide(asset.to_string(), &entitled);
            // A small image's two files are the same bytes, so the same ETag: planted once.
            let mut etags = BTreeSet::new();
            for variant in ["display", "thumb"] {
                let file = world
                    .app
                    .get_as(&format!("/api/v1/assets/{asset}/{variant}"), &world.dm.cookie)
                    .await;
                assert_eq!(file.status(), StatusCode::OK);
                etags.insert(header(&file, "etag").unwrap().to_owned());
            }
            for etag in etags {
                hide(etag, &entitled);
            }
        }

        let tags = body_json(world.app.get_as("/api/v1/tags", &world.dm.cookie).await)
            .await
            .as_array()
            .unwrap()
            .iter()
            .map(|tag| tag["id"].as_str().unwrap().parse().unwrap())
            .collect();
        let ids = Ids {
            universe_open,
            universe_dm,
            universe_a,
            page_open,
            page_dm,
            page_a,
            page_child,
            page_trashed,
            page_in_dm_universe,
            page_in_a_universe,
            revisions,
            tags,
            invite: invite["invite"]["id"].as_str().unwrap().parse().unwrap(),
            sheet_pages,
            session_pages: vec![session, bard],
            gate_pages,
            gated_relations: relations_gated,
            relations,
            asset_open,
            asset_page_a,
            asset_page_dm,
            asset_secret_a,
            asset_secret_dm,
            asset_unused,
            asset_trashed,
            asset_universe_a,
            sheet_assets: sheet_images.iter().map(|(asset, _)| *asset).collect(),
            map_ids: planted_maps.ids,
            map_images: planted_maps.images,
            map_probes: planted_maps.probes,
            unknown: Uuid::now_v7(),
            unknown_revision: Uuid::now_v7(),
        };
        // Whatever the writes queued for the derive job: transcripts must not change under a
        // running job (and full-text search must hold everything a player is entitled to).
        world.app.drain().await;
        Self {
            world,
            secrets,
            ids,
            sheet_changes,
            map_changes: planted_maps.changes_for_b,
            map_additions: planted_maps.additions_for_b,
            map_uploads: planted_maps.uploads_for_b,
            filter_queries: filter_queries.into_iter().collect(),
            hidden_from_dms: vec![sentinel("reltrashedend"), relation_trashed_end.to_string()],
            one_time,
            agent_tokens: AgentTokens {
                dm: dm_token,
                a: a_token,
                b: b_token,
                dm_write: dm_write_token,
                dm_publish: dm_publish_token,
            },
            oauth_tokens: AgentTokens {
                dm: oauth_dm,
                a: oauth_a,
                b: oauth_b,
                dm_write: oauth_dm_write,
                dm_publish: oauth_dm_publish,
            },
        }
    }

    pub fn actor(&self, who: Who) -> Option<&Actor> {
        match who {
            Who::Anonymous => None,
            Who::PlayerA => Some(&self.world.a),
            Who::PlayerB => Some(&self.world.b),
        }
    }

    /// Every id a path parameter could take, hidden or not, plus unknown ones.
    pub fn all_ids(&self) -> Vec<Uuid> {
        let ids = &self.ids;
        let mut all = vec![
            ids.universe_open,
            ids.universe_dm,
            ids.universe_a,
            ids.page_open,
            ids.page_dm,
            ids.page_a,
            ids.page_child,
            ids.page_trashed,
            ids.page_in_dm_universe,
            ids.page_in_a_universe,
            ids.invite,
            self.world.dm.id,
            self.world.a.id,
            self.world.b.id,
            ids.unknown,
        ];
        all.extend(ids.sheet_pages.iter().map(|(_, page)| *page));
        all.extend(ids.session_pages.iter().copied());
        all.extend(ids.gate_pages.iter().copied());
        all.extend(&ids.revisions);
        all.extend(&ids.tags);
        all.extend([
            ids.asset_open,
            ids.asset_page_a,
            ids.asset_page_dm,
            ids.asset_secret_a,
            ids.asset_secret_dm,
            ids.asset_unused,
            ids.asset_trashed,
            ids.asset_universe_a,
        ]);
        all.extend(&ids.map_ids);
        all.extend(&ids.map_images);
        all
    }

    /// Every GET request to make: each GET operation with every id for its path parameters and,
    /// for search, a query per sentinel and per universe.
    pub fn get_requests(&self) -> Vec<(String, String)> {
        let document = serde_json::to_value(openapi::document()).unwrap();
        let ids = self.all_ids();
        let mut requests = Vec::new();
        for (path, item) in document["paths"].as_object().unwrap() {
            let Some(get) = item.get("get") else { continue };
            let operation = get["operationId"].as_str().unwrap().to_owned();
            let mut uris = vec![path.clone()];
            if path.contains("{id}") {
                uris = ids
                    .iter()
                    .map(|id| path.replace("{id}", &id.to_string()))
                    .collect();
            }
            if path.contains("{revisionId}") {
                let mut expanded = Vec::new();
                for uri in &uris {
                    for revision in self
                        .ids
                        .revisions
                        .iter()
                        .copied()
                        .chain([self.ids.unknown_revision])
                    {
                        expanded.push(uri.replace("{revisionId}", &revision.to_string()));
                    }
                }
                uris = expanded;
            }
            if path.contains("{variant}") {
                // Sheet images are only ever fetched as files.
                uris.extend(
                    self.ids
                        .sheet_assets
                        .iter()
                        .map(|asset| path.replace("{id}", &asset.to_string())),
                );
                uris = uris
                    .iter()
                    .flat_map(|uri| ["display", "thumb"].map(|variant| uri.replace("{variant}", variant)))
                    .collect();
            }
            if path.contains("{track}") {
                uris = uris.iter().map(|uri| uri.replace("{track}", "1")).collect();
            }
            if path.contains("{z}") {
                uris = uris
                    .iter()
                    .flat_map(|uri| {
                        TILES.iter().map(move |(z, x, y)| {
                            uri.replace("{z}", &z.to_string())
                                .replace("{x}", &x.to_string())
                                .replace("{y}", &y.to_string())
                        })
                    })
                    .collect();
            }
            if operation == "searchPages" {
                uris = self.search_queries();
            }
            if operation == "listPages" {
                uris.extend(self.list_queries());
            }
            for uri in uris {
                requests.push((operation.clone(), uri));
            }
        }
        requests
    }

    /// Filtered lists: every kind, every planted type or status value (hidden ones included, so
    /// a filter that matches a hidden value shows up as a difference), and every tag name.
    fn list_queries(&self) -> Vec<String> {
        let mut uris = Vec::new();
        for universe in [self.ids.universe_open, self.ids.universe_a, self.ids.universe_dm] {
            let base = format!("/api/v1/universes/{universe}/pages");
            for kind in PageKind::ALL {
                uris.push(format!("{base}?kind={}", kind.as_str()));
            }
            for value in &self.filter_queries {
                for filter in ["type", "status"] {
                    uris.push(format!("{base}?{filter}={}", urlencode(value)));
                }
            }
            for tag in ["lore", "zqdmtagzq", "zqsharedtagzq", "no such tag"] {
                uris.push(format!("{base}?tag={}", urlencode(tag)));
            }
        }
        uris
    }

    /// Every search query worth trying: short probes and a prefix of every planted sentinel.
    pub fn search_terms(&self) -> BTreeSet<String> {
        let mut queries: BTreeSet<String> = ["", "a", "e", "zq", "market"]
            .iter()
            .map(|q| (*q).to_owned())
            .collect();
        for secret in &self.secrets {
            queries.insert(secret.value.chars().take(12).collect());
        }
        queries
    }

    fn search_queries(&self) -> Vec<String> {
        let mut uris: Vec<String> = self
            .search_terms()
            .iter()
            .map(|q| format!("/api/v1/search?q={}&mode=full&limit=50", urlencode(q)))
            .collect();
        for universe in [
            self.ids.universe_open,
            self.ids.universe_dm,
            self.ids.universe_a,
            self.ids.unknown,
        ] {
            uris.push(format!("/api/v1/search?q=zq&universe={universe}&kind=generic"));
        }
        uris
    }

    /// The transcript of every GET request as `who` (optionally a DM viewing as a player).
    pub async fn transcripts(&self, cookie: Option<&str>, view_as: Option<Uuid>) -> BTreeMap<String, String> {
        let mut all = BTreeMap::new();
        for (_, uri) in self.get_requests() {
            let response = self.request(&uri, cookie, view_as, None).await;
            all.insert(uri, transcript(response).await);
        }
        all
    }

    pub async fn request(
        &self,
        uri: &str,
        cookie: Option<&str>,
        view_as: Option<Uuid>,
        if_none_match: Option<&str>,
    ) -> Response<Body> {
        let mut builder = Request::get(uri).header("origin", ORIGIN);
        if let Some(cookie) = cookie {
            builder = builder.header("cookie", cookie);
        }
        if let Some(view_as) = view_as {
            builder = builder.header("x-view-as", view_as.to_string());
        }
        if let Some(etag) = if_none_match {
            builder = builder.header("if-none-match", etag);
        }
        self.world.app.send(builder.body(Body::empty()).unwrap()).await
    }

    /// Sentinels in `transcripts` that `who` is not entitled to.
    pub fn leaks(&self, who: Who, transcripts: &BTreeMap<String, String>) -> Vec<String> {
        let mut found = Vec::new();
        for (uri, text) in transcripts {
            for secret in self
                .secrets
                .iter()
                .filter(|secret| !secret.entitled.contains(&who))
            {
                if text.contains(secret.value.as_str()) {
                    found.push(format!("{who:?}: {uri} leaks {}", secret.value));
                }
            }
        }
        found
    }
}

fn urlencode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// Headers that differ per request by design and carry no content.
pub const VOLATILE_HEADERS: &[&str] = &["x-request-id", "date"];

/// Status line, headers and body of a response, lowercased, without per-request headers.
pub async fn transcript(response: Response<Body>) -> String {
    let status: StatusCode = response.status();
    let mut text = format!("{status}\n");
    let mut headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter(|(name, _)| !VOLATILE_HEADERS.contains(&name.as_str()))
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap_or("").to_owned()))
        .collect();
    headers.sort();
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\n"));
    }
    text.push_str(&String::from_utf8_lossy(&body_bytes(response).await));
    text.to_lowercase()
}

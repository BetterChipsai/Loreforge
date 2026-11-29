use std::collections::HashMap;

use proptest::prelude::*;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use super::*;
use crate::accounts::Role;
use crate::audience::Audience;
use crate::maps::PlacementCandidate;
use crate::richtext::{Profile, validate};
use crate::universes::UniverseRecord;
use crate::viewer::Viewer;

const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);
const DM: Uuid = Uuid::from_u128(99);
const UNIVERSE: Uuid = Uuid::from_u128(0x500);

fn dm() -> Viewer {
    Viewer::new(DM, Role::Dm)
}

fn player(id: Uuid) -> Viewer {
    Viewer::new(id, Role::Player)
}

fn universe(audience: Audience) -> UniverseRecord {
    UniverseRecord {
        id: UNIVERSE,
        name: "Aldermoor".into(),
        summary: None,
        audience,
        home_page_id: None,
        created_at: OffsetDateTime::UNIX_EPOCH,
        updated_at: OffsetDateTime::UNIX_EPOCH,
    }
}

fn node(id: u128, parent: Option<u128>, audience: Audience) -> PageNode {
    PageNode {
        id: Uuid::from_u128(id),
        parent_id: parent.map(Uuid::from_u128),
        kind: PageKind::Generic,
        title: format!("Page {id}"),
        slug: format!("page-{id}"),
        audience,
        deleted: false,
    }
}

fn doc(content: Value) -> Doc {
    validate(&json!({"type": "doc", "content": content}), Profile::Full).unwrap()
}

fn paragraph(text: &str) -> Value {
    json!({"type": "paragraph", "content": [{"type": "text", "text": text}]})
}

fn secret(players: &[Uuid], text: &str) -> Value {
    json!({"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "players", "players": players}, "label": "for some"},
           "content": [paragraph(text)]})
}

fn mention(page: u128, label: &str) -> Value {
    json!({"type": "paragraph", "content": [{"type": "pageMention", "attrs": {"pageId": Uuid::from_u128(page), "label": label}}]})
}

fn record(id: u128, audience: Audience, body: Doc) -> PageRecord {
    PageRecord {
        id: Uuid::from_u128(id),
        universe_id: UNIVERSE,
        kind: PageKind::Generic,
        title: format!("Page {id}"),
        slug: format!("page-{id}"),
        summary: Some("A summary".into()),
        image: None,
        parent_id: None,
        audience,
        body,
        sheet: None,
        tags: vec![
            TagRecord {
                id: Uuid::from_u128(0x700),
                name: "Lore".into(),
                player_visible: true,
            },
            TagRecord {
                id: Uuid::from_u128(0x701),
                name: "zqdmonlytag".into(),
                player_visible: false,
            },
        ],
        version: 7,
        created_at: OffsetDateTime::UNIX_EPOCH,
        created_by: Some(DM),
        updated_at: OffsetDateTime::UNIX_EPOCH,
        updated_by: Some(DM),
        deleted: false,
    }
}

struct Fixture {
    universe: UniverseRecord,
    nodes: Vec<PageNode>,
    backlinks: Vec<BacklinkCandidate>,
    mentions: Vec<MentionCandidate>,
    names: HashMap<Uuid, String>,
    area_placements: Vec<PlacementCandidate>,
}

impl Fixture {
    fn new(universe_audience: Audience, nodes: Vec<PageNode>) -> Self {
        Self {
            universe: universe(universe_audience),
            nodes,
            backlinks: Vec::new(),
            mentions: Vec::new(),
            names: HashMap::from([(DM, "zqdmdisplayname".to_owned())]),
            area_placements: Vec::new(),
        }
    }

    fn project(&self, viewer: &Viewer, page: &PageRecord) -> Option<Value> {
        let tree = PageTree::new(viewer, UNIVERSE, &self.universe.audience, self.nodes.clone());
        let ctx = PageContext {
            universe: &self.universe,
            tree: &tree,
            backlinks: &self.backlinks,
            mentions: &self.mentions,
            relations: &[],
            residents: &[],
            sessions: &[],
            names: &self.names,
            depicting: &[],
            placements: &[],
            area_placements: &self.area_placements,
            map_refs: &[],
            changed_at: None,
        };
        project_page(viewer, page, &ctx).map(|view| serde_json::to_value(view.get()).unwrap())
    }
}

#[test]
fn input_rules() {
    assert_eq!(Title::parse("  The   Tower \n").unwrap().as_str(), "The Tower");
    assert!(Title::parse("   ").is_err());
    assert!(Title::parse(&"x".repeat(201)).is_err());
    assert_eq!(parse_summary(Some("  ")).unwrap(), None);
    assert!(parse_summary(Some(&"x".repeat(301))).is_err());
    assert_eq!(TagName::parse(" Lore ").unwrap().key(), "lore");
    assert_eq!(slugify("Die Brücke über den Fluss!"), "die-brucke-uber-den-fluss");
    assert_eq!(slugify("!!!"), "page");
    assert!(slugify(&"long title ".repeat(20)).len() <= 80);
}

#[test]
fn a_page_is_visible_only_within_its_universe_and_never_from_the_trash() {
    let fixture = Fixture::new(Audience::players([A]), vec![]);
    let page = record(1, Audience::AllPlayers, doc(json!([paragraph("open")])));
    assert!(fixture.project(&player(A), &page).is_some());
    assert!(
        fixture.project(&player(B), &page).is_none(),
        "the universe narrows the page"
    );
    let mut trashed = page.clone();
    trashed.deleted = true;
    assert!(
        fixture.project(&dm(), &trashed).is_none(),
        "trashed pages are hidden from DMs too"
    );
}

#[test]
fn players_never_receive_dm_metadata_or_hidden_tags() {
    let fixture = Fixture::new(Audience::AllPlayers, vec![]);
    let page = record(1, Audience::AllPlayers, doc(json!([paragraph("open")])));
    let view = fixture.project(&player(A), &page).unwrap();
    let text = view.to_string();
    for denied in [
        "\"dm\"",
        "version",
        "audience",
        "zqdmonlytag",
        "zqdmdisplayname",
        "playerVisible",
        "createdAt",
    ] {
        assert!(!text.contains(denied), "{denied} in {text}");
    }
    assert_eq!(view["tags"], json!([{"name": "Lore"}]));

    let dm_view = fixture.project(&dm(), &page).unwrap();
    assert_eq!(dm_view["dm"]["version"], 7);
    assert_eq!(dm_view["dm"]["createdBy"], "zqdmdisplayname");
    assert_eq!(
        dm_view["tags"][1],
        json!({"name": "zqdmonlytag", "playerVisible": false})
    );
}

#[test]
fn hidden_ancestors_are_skipped_in_breadcrumbs_and_child_lists() {
    // 10 (all) → 11 (DM only) → 12 (all) → 13 (for B only)
    let nodes = vec![
        node(10, None, Audience::AllPlayers),
        node(11, Some(10), Audience::Dm),
        node(12, Some(11), Audience::AllPlayers),
        node(13, Some(12), Audience::players([B])),
    ];
    let fixture = Fixture::new(Audience::AllPlayers, nodes);
    let page = PageRecord {
        parent_id: Some(Uuid::from_u128(11)),
        ..record(12, Audience::AllPlayers, doc(json!([])))
    };
    let for_a = fixture.project(&player(A), &page).unwrap();
    assert_eq!(
        for_a["ancestors"],
        json!([{"id": Uuid::from_u128(10), "title": "Page 10", "slug": "page-10", "kind": "generic"}])
    );
    assert!(for_a.get("children").is_none());
    let for_b = fixture.project(&player(B), &page).unwrap();
    assert_eq!(for_b["children"][0]["id"], json!(Uuid::from_u128(13)));
    let for_dm = fixture.project(&dm(), &page).unwrap();
    assert_eq!(for_dm["ancestors"].as_array().unwrap().len(), 2);

    let tree = PageTree::new(&player(A), UNIVERSE, &Audience::AllPlayers, fixture.nodes.clone());
    assert_eq!(
        tree.visible_parent(Uuid::from_u128(12)),
        Some(Uuid::from_u128(10))
    );
    assert!(tree.would_cycle(Uuid::from_u128(10), Uuid::from_u128(13)));
    assert!(!tree.would_cycle(Uuid::from_u128(13), Uuid::from_u128(10)));
}

#[test]
fn a_tree_built_for_someone_else_is_refused() {
    let fixture = Fixture::new(Audience::AllPlayers, vec![]);
    let page = record(1, Audience::AllPlayers, doc(json!([])));
    let dm_tree = PageTree::new(&dm(), UNIVERSE, &Audience::AllPlayers, vec![]);
    let ctx = PageContext {
        universe: &fixture.universe,
        tree: &dm_tree,
        backlinks: &[],
        mentions: &[],
        relations: &[],
        residents: &[],
        sessions: &[],
        names: &fixture.names,
        depicting: &[],
        placements: &[],
        area_placements: &[],
        map_refs: &[],
        changed_at: None,
    };
    assert!(project_page(&player(A), &page, &ctx).is_none());
    assert!(project_tree(&player(A), &fixture.universe, &dm_tree).is_none());
}

#[test]
fn derived_lists_the_areas_its_viewer_may_see() {
    use crate::maps::MapCandidate;
    let candidate = |id: u128, label: &str, audience: Audience| PlacementCandidate {
        map: MapCandidate {
            id: Uuid::from_u128(0x600),
            title: "The Vale".into(),
            audience: Audience::AllPlayers,
            universe_audience: Audience::AllPlayers,
            image: None,
        },
        part_id: Uuid::from_u128(id),
        label: label.into(),
        audience,
        group: None,
        floor: None,
    };
    let page = record(1, Audience::AllPlayers, doc(json!([])));
    let mut fixture = Fixture::new(Audience::AllPlayers, vec![]);
    fixture.area_placements = vec![
        candidate(0x801, "zqforbonlyzq", Audience::players([B])),
        candidate(0x802, "The mill", Audience::AllPlayers),
    ];
    let for_a = fixture.project(&player(A), &page).unwrap();
    assert_eq!(
        for_a["derived"],
        json!({"areas": [{"map": {"id": Uuid::from_u128(0x600), "title": "The Vale"}, "areaId": Uuid::from_u128(0x802), "label": "The mill"}]})
    );
    assert!(!for_a.to_string().contains("zqforbonlyzq"));
    let for_b = fixture.project(&player(B), &page).unwrap();
    assert_eq!(for_b["derived"]["areas"].as_array().unwrap().len(), 2);

    // Nothing visible: no `derived` at all, as if the page had no areas (hidden = empty).
    fixture.area_placements.truncate(1);
    let for_a = fixture.project(&player(A), &page).unwrap();
    assert!(for_a.get("derived").is_none(), "{for_a}");
    assert!(!for_a.to_string().contains(&Uuid::from_u128(0x801).to_string()));
}

#[test]
fn backlinks_respect_the_audience_of_the_mentioning_slot() {
    let mut fixture = Fixture::new(Audience::AllPlayers, vec![]);
    fixture.backlinks = vec![
        BacklinkCandidate {
            source: node(20, None, Audience::AllPlayers),
            universe_audience: Audience::AllPlayers,
            slot: Some(Audience::players([A])),
        },
        BacklinkCandidate {
            source: node(21, None, Audience::Dm),
            universe_audience: Audience::AllPlayers,
            slot: None,
        },
    ];
    let page = record(1, Audience::AllPlayers, doc(json!([])));
    let ids = |view: &Value| -> Vec<Value> {
        view.get("backlinks")
            .and_then(Value::as_array)
            .map(|links| links.iter().map(|link| link["id"].clone()).collect())
            .unwrap_or_default()
    };
    assert_eq!(
        ids(&fixture.project(&player(A), &page).unwrap()),
        vec![json!(Uuid::from_u128(20))]
    );
    assert!(ids(&fixture.project(&player(B), &page).unwrap()).is_empty());
    assert_eq!(ids(&fixture.project(&dm(), &page).unwrap()).len(), 2);
}

#[test]
fn mentions_of_hidden_pages_degrade_and_previews_follow_the_projection() {
    let mut fixture = Fixture::new(Audience::AllPlayers, vec![]);
    fixture.mentions = vec![
        MentionCandidate {
            node: node(30, None, Audience::AllPlayers),
            universe_audience: Audience::AllPlayers,
            summary: Some("visible summary".into()),
            image: None,
        },
        MentionCandidate {
            node: node(31, None, Audience::Dm),
            universe_audience: Audience::AllPlayers,
            summary: Some("zqhiddensummary".into()),
            image: None,
        },
    ];
    let body = doc(json!([
        mention(31, "The Pale King"),
        json!({"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "players", "players": [A]}, "label": null},
               "content": [mention(30, "Bridge")]}),
        mention(32, "Gone"),
    ]));
    let page = record(1, Audience::AllPlayers, body);

    let for_b = fixture.project(&player(B), &page).unwrap();
    let text = for_b.to_string();
    assert!(text.contains("The Pale King"));
    for denied in [
        Uuid::from_u128(31).to_string(),
        Uuid::from_u128(30).to_string(),
        "zqhiddensummary".into(),
    ] {
        assert!(!text.contains(&denied), "{denied}");
    }
    assert!(
        for_b.get("mentions").is_none(),
        "the only visible target sits in a block B can't see"
    );

    let for_a = fixture.project(&player(A), &page).unwrap();
    assert_eq!(for_a["mentions"][0]["summary"], "visible summary");

    let for_dm = fixture.project(&dm(), &page).unwrap();
    let statuses: HashMap<String, String> = for_dm["dm"]["mentions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["pageId"].as_str().unwrap().to_owned(),
                m["status"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(statuses[&Uuid::from_u128(31).to_string()], "narrower");
    assert_eq!(statuses[&Uuid::from_u128(30).to_string()], "ok");
    assert_eq!(statuses[&Uuid::from_u128(32).to_string()], "missing");
}

#[test]
fn the_dm_sees_what_is_still_hidden() {
    let fixture = Fixture::new(Audience::AllPlayers, vec![]);
    let page = record(
        1,
        Audience::AllPlayers,
        doc(json!([
            paragraph("open"),
            secret(
                &[A],
                "The innkeeper is a spy and has been for a very long time, since before the war began."
            ),
        ])),
    );
    let view = fixture.project(&dm(), &page).unwrap();
    let hidden = view["dm"]["stillHidden"].as_array().unwrap();
    assert_eq!(hidden.len(), 1);
    assert_eq!(hidden[0]["kind"], "secretBlock");
    assert!(hidden[0]["excerpt"].as_str().unwrap().ends_with('…'));
}

#[test]
fn a_hidden_image_reads_as_its_alt_text_in_still_hidden() {
    let fixture = Fixture::new(Audience::AllPlayers, vec![]);
    let ledger = json!({"type": "image", "attrs": {"assetId": Uuid::from_u128(0xa55e7),
        "alt": "A ledger page listing night arrivals", "caption": "Kept behind the bar", "size": "medium"}});
    let page = record(
        1,
        Audience::AllPlayers,
        doc(json!([
            paragraph("open"),
            {"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "dm"}, "label": null},
             "content": [ledger]},
        ])),
    );
    let view = fixture.project(&dm(), &page).unwrap();
    let hidden = view["dm"]["stillHidden"].as_array().unwrap();
    assert_eq!(hidden[0]["excerpt"], "A ledger page listing night arrivals");
}

#[test]
fn search_matches_only_visible_titles() {
    let candidate = |id: u128, title: &str, audience: Audience| SearchCandidate {
        node: PageNode {
            title: title.into(),
            ..node(id, None, audience)
        },
        universe_id: UNIVERSE,
        universe_audience: Audience::AllPlayers,
        summary: None,
    };
    let candidates = vec![
        candidate(1, "Über den Nebel", Audience::AllPlayers),
        candidate(2, "The Misty Uber Road", Audience::AllPlayers),
        candidate(3, "Uberwald (secret)", Audience::Dm),
    ];
    let hits = project_search(&player(A), "uber", &candidates, 10);
    let titles: Vec<&str> = hits.get().iter().map(|hit| hit.title.as_str()).collect();
    assert_eq!(titles, ["Über den Nebel", "The Misty Uber Road"]);
    assert_eq!(project_search(&dm(), "uber", &candidates, 10).get().len(), 3);
    assert!(project_search(&dm(), "  ", &candidates, 10).get().is_empty());
}

/// Whether restoring `restored` over `current` widens anything (body only).
fn widens(current: &Doc, restored: &Doc) -> bool {
    let snapshot = |body: &Doc| RevisionSnapshot::new("Tower".into(), None, body.clone(), vec![], None, None);
    restore_widens(&snapshot(current), &snapshot(restored))
}

#[test]
fn restoring_widens_when_hidden_text_would_become_visible() {
    let current = doc(json!([paragraph("open"), secret(&[A], "the secret")]));
    // An older version where the secret was still plain text.
    let older = doc(json!([paragraph("open"), paragraph("the secret")]));
    assert!(widens(&current, &older));
    // Restoring removed text, or text that is equally hidden, doesn't widen anything.
    let removed = doc(json!([paragraph("open")]));
    assert!(!widens(&current, &removed));
    assert!(!widens(&current, &current));
    // Text that never existed in the current version is restored content, not a widening.
    let other = doc(json!([paragraph("something new")]));
    assert!(!widens(&current, &other));
    // A block whose audience grew widens.
    let wider = doc(json!([paragraph("open"), secret(&[A, B], "the secret")]));
    assert!(widens(&current, &wider));
}

fn image_block(asset: Uuid) -> Value {
    json!({"type": "image", "attrs": {"assetId": asset, "alt": null, "caption": null, "size": "medium"}})
}

#[test]
fn restoring_widens_when_a_hidden_image_would_become_visible() {
    let tower = Uuid::from_u128(0xa55e7);
    let hidden = json!({"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "dm"}, "label": null},
                        "content": [image_block(tower)]});
    let current = doc(json!([paragraph("open"), hidden]));
    // An older version showed the image openly: restoring it would show players the file.
    assert!(widens(
        &current,
        &doc(json!([paragraph("open"), image_block(tower)]))
    ));
    assert!(!widens(&current, &doc(json!([paragraph("open")]))));
    // As the page's image it is just as visible.
    let snapshot = |image: Option<PageImage>| {
        RevisionSnapshot::new("Tower".into(), None, current.clone(), vec![], image, None)
    };
    let as_cover = PageImage::parse(tower, None).unwrap();
    assert!(restore_widens(&snapshot(None), &snapshot(Some(as_cover.clone()))));
    assert!(!restore_widens(
        &snapshot(Some(as_cover.clone())),
        &snapshot(Some(as_cover))
    ));
}

fn ordered(items: &[&str]) -> Value {
    json!({"type": "orderedList", "attrs": {"start": 1}, "content": items.iter().map(|item| {
        json!({"type": "listItem", "content": [paragraph(item)]})
    }).collect::<Vec<_>>()})
}

#[test]
fn restoring_sees_through_lists_quotes_and_labels() {
    // "Beta" moved from a numbered list into a DM-only block, renumbered there.
    let current = doc(json!([
        ordered(&["Alpha"]),
        {"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "dm"}, "label": null}, "content": [ordered(&["Beta"])]},
    ]));
    let older = doc(json!([ordered(&["Alpha", "Beta"])]));
    assert!(widens(&current, &older), "renumbered list item");

    // A quote made secret, restored as a plain paragraph.
    let current = doc(json!([
        {"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "dm"}, "label": null},
         "content": [{"type": "blockquote", "content": [paragraph("the oath")]}]},
    ]));
    assert!(
        widens(&current, &doc(json!([paragraph("the oath")]))),
        "quote to paragraph"
    );

    // A secret block's label (DM-only) restored as text.
    let current = doc(json!([
        {"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "dm"}, "label": "The heir lives"},
         "content": [paragraph("details")]},
    ]));
    assert!(
        widens(&current, &doc(json!([paragraph("The heir lives")]))),
        "label"
    );

    // Table cells count one by one.
    let current = doc(json!([
        {"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "dm"}, "label": null},
         "content": [paragraph("vault code")]},
    ]));
    let table = doc(
        json!([{"type": "table", "content": [{"type": "tableRow", "content": [
            {"type": "tableCell", "attrs": {"colspan": 1, "rowspan": 1, "colwidth": null}, "content": [paragraph("vault code")]},
            {"type": "tableCell", "attrs": {"colspan": 1, "rowspan": 1, "colwidth": null}, "content": [paragraph("other")]}
        ]}]}]),
    );
    assert!(widens(&current, &table), "table cell");
}

#[test]
fn restoring_a_sheet_asks_before_showing_hidden_values() {
    use crate::kinds::Sheet;
    let snapshot = |sheet: Value| {
        let sheet = Sheet::parse(PageKind::Character, sheet).unwrap();
        RevisionSnapshot::new("Aldric".into(), None, Doc::default(), vec![], None, Some(sheet))
    };
    let dead_for_dm =
        json!({"quickFacts": {"status": {"value": {"key": "dead"}, "audience": {"kind": "dm"}}}});
    let dead_for_all = json!({"quickFacts": {"status": {"value": {"key": "dead"}}}});
    let dead_for_b = json!({"quickFacts": {"status": {"value": {"key": "dead"}, "audience": {"kind": "players", "players": [B]}}}});
    // A select key (not text) whose audience grows is a widening, for everyone or one player.
    assert!(restore_widens(
        &snapshot(dead_for_dm.clone()),
        &snapshot(dead_for_all.clone())
    ));
    assert!(restore_widens(
        &snapshot(dead_for_dm.clone()),
        &snapshot(dead_for_b)
    ));
    // Narrowing is not.
    assert!(!restore_widens(
        &snapshot(dead_for_all),
        &snapshot(dead_for_dm.clone())
    ));
    // A different value in the same slot is restored content, not a widening.
    let alive = json!({"quickFacts": {"status": {"value": {"key": "alive"}}}});
    assert!(!restore_widens(&snapshot(dead_for_dm.clone()), &snapshot(alive)));
    // Text moved from the DM group into a visible field is caught too.
    let in_dm =
        json!({"dm": {"dmNotes": {"value": {"type": "doc", "content": [paragraph("the heir lives")]}}}});
    let in_divine = json!({
        "quickFacts": {"characterType": {"value": {"key": "deity"}}},
        "divine": {"divineDomains": {"value": {"type": "doc", "content": [paragraph("the heir lives")]}}},
    });
    assert!(restore_widens(&snapshot(in_dm), &snapshot(in_divine)));
    // Diffs show sheet values and audiences.
    let lines: Vec<String> = diff_snapshots(&snapshot(json!({})), &snapshot(dead_for_dm))
        .into_iter()
        .map(|line| line.text)
        .collect();
    assert!(
        lines.contains(&"quickFacts.status: key:dead".to_owned()),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"[quickFacts.status] visible to DM only".to_owned()),
        "{lines:?}"
    );
}

#[test]
fn restoring_a_sheet_asks_before_showing_a_hidden_main_map() {
    use crate::kinds::Sheet;
    let map = Uuid::from_u128(0x600);
    let snapshot = |main_map: Value| {
        let sheet = Sheet::parse(PageKind::Region, json!({"quickFacts": {"mainMap": main_map}})).unwrap();
        RevisionSnapshot::new("The Vale".into(), None, Doc::default(), vec![], None, Some(sheet))
    };
    let for_dm = snapshot(json!({"value": map, "audience": {"kind": "dm"}}));
    let for_all = snapshot(json!({"value": map, "audience": {"kind": "allPlayers"}}));
    let for_b = snapshot(json!({"value": map, "audience": {"kind": "players", "players": [B]}}));
    // Players would learn which map is the region's main map.
    assert!(restore_widens(&for_dm, &for_all));
    assert!(restore_widens(&for_dm, &for_b));
    // Narrowing, or the same audience, is not a widening.
    assert!(!restore_widens(&for_all, &for_dm));
    assert!(!restore_widens(&for_all, &for_all));
    // Another map in the same slot is restored content, not a widening.
    let other = snapshot(json!({"value": Uuid::from_u128(0x601), "audience": {"kind": "allPlayers"}}));
    assert!(!restore_widens(&for_dm, &other));
}

#[test]
fn restoring_a_sheet_asks_before_reopening_a_relation_gate() {
    use crate::kinds::Sheet;
    use crate::relations::{RelationCandidate, RelationContent, RelationEnd, RelationKind, RelationRecord};
    const DEITY: u128 = 0x30;
    let snapshot = |sheet: Value| {
        let sheet = Sheet::parse(PageKind::Character, sheet).unwrap();
        RevisionSnapshot::new(
            "The Pale Lady".into(),
            None,
            Doc::default(),
            vec![],
            None,
            Some(sheet),
        )
    };
    let deity = |divine: Value| {
        snapshot(json!({"quickFacts": {"characterType": {"value": {"key": "deity"}}}, "divine": divine}))
    };
    let open = deity(json!({}));
    let closed = deity(json!({"audience": {"kind": "dm"}}));
    let for_a = deity(json!({"audience": {"kind": "players", "players": [A]}}));
    let npc = snapshot(json!({"quickFacts": {"characterType": {"value": {"key": "npc"}}}}));
    // A worshipper's `worships` relation, gated at the deity's end as the stored gate says.
    let worships = |audience: Audience, worshipper: Audience, gate: Option<Audience>| {
        let end = |id: u128, audience: Audience, gate: Option<Audience>| RelationEnd {
            node: PageNode {
                kind: PageKind::Character,
                ..node(id, None, audience)
            },
            universe_audience: Audience::AllPlayers,
            gate,
        };
        RelationCandidate {
            record: RelationRecord {
                id: Uuid::from_u128(0x40),
                source: Uuid::from_u128(0x31),
                target: Uuid::from_u128(DEITY),
                kind: RelationKind::Worships,
                content: RelationContent::default(),
                audience,
                version: 1,
                created_at: OffsetDateTime::UNIX_EPOCH,
                updated_at: OffsetDateTime::UNIX_EPOCH,
            },
            source: end(0x31, worshipper, None),
            target: end(DEITY, Audience::AllPlayers, gate),
        }
    };
    let page = Uuid::from_u128(DEITY);
    let widens = |current: &RevisionSnapshot, restored: &RevisionSnapshot, relation: RelationCandidate| {
        // The content check alone never sees these: Divine holds no values.
        assert!(!restore_widens(current, restored));
        restore_widens_relations(page, current, restored, &[relation])
    };
    let everyone = || worships(Audience::AllPlayers, Audience::AllPlayers, Some(Audience::Dm));

    // Divine narrowed to DMs since: restoring the open revision reveals the relation.
    assert!(widens(&closed, &open, everyone()));
    // A closed condition gates like a DM-only section: restoring "deity" over "npc" reveals it.
    assert!(widens(&npc, &open, everyone()));
    // Narrowing, or keeping the gate, is no widening.
    let ungated = worships(Audience::AllPlayers, Audience::AllPlayers, None);
    assert!(!widens(&open, &closed, ungated.clone()));
    assert!(!widens(&open, &npc, ungated));
    assert!(!widens(&closed, &closed, everyone()));
    // Opening the gate reveals nothing when the relation itself is hidden from players.
    assert!(!widens(
        &closed,
        &open,
        worships(Audience::Dm, Audience::AllPlayers, Some(Audience::Dm))
    ));
    // A player named only at the other end is checked too: the worshipper's page is A's only.
    assert!(widens(
        &closed,
        &open,
        worships(Audience::AllPlayers, Audience::players([A]), Some(Audience::Dm))
    ));
    assert!(widens(&closed, &for_a, everyone()));
    assert!(!widens(
        &for_a,
        &open,
        worships(
            Audience::AllPlayers,
            Audience::players([A]),
            Some(Audience::players([A]))
        )
    ));
    // A snapshot without a sheet keeps the current one, and so its gates.
    let no_sheet = RevisionSnapshot::new("The Pale Lady".into(), None, Doc::default(), vec![], None, None);
    assert!(!restore_widens_relations(page, &closed, &no_sheet, &[everyone()]));
    // Relations elsewhere are not this page's to gate.
    assert!(!restore_widens_relations(
        Uuid::from_u128(0x99),
        &closed,
        &open,
        &[everyone()]
    ));
}

#[test]
fn descendants_follow_the_viewers_tree_at_any_depth() {
    // 10 (all) → 11 (DM only) → 12 (all) → 13 (all); 14 (A only) under 12; 20 elsewhere.
    let nodes = vec![
        node(10, None, Audience::AllPlayers),
        node(11, Some(10), Audience::Dm),
        node(12, Some(11), Audience::AllPlayers),
        node(13, Some(12), Audience::AllPlayers),
        node(14, Some(12), Audience::players([A])),
        node(20, None, Audience::AllPlayers),
    ];
    let ids = |raw: &[u128]| raw.iter().copied().map(Uuid::from_u128).collect::<Vec<_>>();
    let tree = |viewer: &Viewer| PageTree::new(viewer, UNIVERSE, &Audience::AllPlayers, nodes.clone());
    assert_eq!(
        tree(&dm()).descendants(Uuid::from_u128(10)),
        ids(&[11, 12, 13, 14])
    );
    // A hidden middle page doesn't cut its subtree off: it hangs under the nearest visible one.
    assert_eq!(
        tree(&player(A)).descendants(Uuid::from_u128(10)),
        ids(&[12, 13, 14])
    );
    assert_eq!(tree(&player(B)).descendants(Uuid::from_u128(10)), ids(&[12, 13]));
    assert_eq!(tree(&player(B)).descendants(Uuid::from_u128(12)), ids(&[13]));
    assert!(tree(&player(A)).descendants(Uuid::from_u128(13)).is_empty());
    assert!(tree(&dm()).descendants(Uuid::from_u128(20)).is_empty());
}

#[test]
fn diffs_show_what_restoring_changes() {
    let current = RevisionSnapshot::new(
        "Tower".into(),
        None,
        doc(json!([paragraph("new line")])),
        vec![],
        None,
        None,
    );
    let old = RevisionSnapshot::new(
        "Tower".into(),
        Some("sum".into()),
        doc(json!([paragraph("old line")])),
        vec![],
        None,
        None,
    );
    let diff = diff_snapshots(&current, &old);
    let render: Vec<String> = diff
        .iter()
        .map(|line| format!("{:?} {}", line.kind, line.text))
        .collect();
    assert_eq!(
        render,
        [
            "Unchanged # Tower",
            "Removed new line",
            "Added > sum",
            "Added old line"
        ]
    );
}

#[test]
fn diffs_name_images_by_a_short_label() {
    use crate::kinds::Sheet;
    // UUIDv7s uploaded in the same minute share their first digits; the label takes the last.
    let first = Uuid::from_u128(0x0199_8a3c_0000_7000_8000_0000_1111_1111);
    let second = Uuid::from_u128(0x0199_8a3c_0000_7000_8000_0000_2222_2222);
    let snapshot = |asset: Uuid| {
        let virtues = json!({"type": "doc", "content": [image_block(asset)]});
        let sheet = Sheet::parse(
            PageKind::Character,
            json!({"personality": {"virtues": {"value": virtues}}}),
        )
        .unwrap();
        RevisionSnapshot::new(
            "Tower".into(),
            None,
            doc(json!([image_block(asset)])),
            vec![],
            Some(PageImage::parse(asset, Some("The tower")).unwrap()),
            Some(sheet),
        )
    };
    let changed: Vec<String> = diff_snapshots(&snapshot(first), &snapshot(second))
        .into_iter()
        .filter(|line| line.kind == DiffKind::Added)
        .map(|line| line.text)
        .collect();
    // Swapping an image without alt text shows, in the body and in the sheet alike.
    assert_eq!(
        changed,
        [
            "Image 22222222: The tower",
            "[image 22222222: ]",
            "personality.virtues: [image 22222222: ]"
        ]
    );
}

// ---- non-interference ---------------------------------------------------------------------

fn arb_audience() -> impl Strategy<Value = Audience> {
    prop_oneof![
        Just(Audience::Dm),
        Just(Audience::AllPlayers),
        Just(Audience::players([A])),
        Just(Audience::players([B])),
        Just(Audience::players([A, B])),
    ]
}

proptest! {
    /// Changing anything a player can't see never changes that player's page bytes: DM-only
    /// metadata, tags that aren't player-visible, and secret blocks hidden from them.
    #[test]
    fn hidden_changes_never_reach_a_player(
        block_audience in arb_audience(),
        page_audience in arb_audience(),
        universe_audience in arb_audience(),
        version in 1i64..100,
        viewer_is_a in any::<bool>(),
        edited in "[a-z]{1,10}",
    ) {
        let viewer = player(if viewer_is_a { A } else { B });
        let fixture = Fixture::new(universe_audience.clone(), vec![]);
        let body = |text: &str| doc(json!([
            paragraph("open"),
            {"type": "secretBlock", "attrs": {"id": Uuid::from_u128(0x900), "audience": block_audience, "label": text},
             "content": [paragraph(text)]},
        ]));
        let page = record(1, page_audience.clone(), body("original"));
        let before = fixture.project(&viewer, &page).map(|view| view.to_string());

        let page_effective = effective_audience(&universe_audience, &page_audience);
        let block_hidden = !Audience::narrow(Some(&block_audience), &page_effective).admits(&viewer);
        let mut changed = page.clone();
        changed.version = version;
        changed.updated_by = Some(Uuid::now_v7());
        changed.tags[1].name = edited.clone();
        if block_hidden {
            changed.body = body(&edited);
        }
        let after = fixture.project(&viewer, &changed).map(|view| view.to_string());
        prop_assert_eq!(before, after);
    }
}

// ---- the page's own content: projection hash and search document (SPEC §7) -------------------

fn relation_to(
    other: u128,
    own: Audience,
    other_audience: Audience,
    descriptor: &str,
) -> crate::relations::RelationCandidate {
    use crate::relations::{RelationCandidate, RelationContent, RelationEnd, RelationKind, RelationRecord};
    let end = |id: u128, audience: Audience| RelationEnd {
        node: PageNode {
            id: Uuid::from_u128(id),
            parent_id: None,
            kind: PageKind::Generic,
            title: format!("Page {id}"),
            slug: format!("page-{id}"),
            audience,
            deleted: false,
        },
        universe_audience: Audience::AllPlayers,
        gate: None,
    };
    RelationCandidate {
        record: RelationRecord {
            id: Uuid::from_u128(0x800 + other),
            source: Uuid::from_u128(1),
            target: Uuid::from_u128(other),
            kind: RelationKind::AllyOf,
            content: RelationContent {
                descriptor: Some(descriptor.to_owned()),
                ..RelationContent::default()
            },
            audience: own,
            version: 1,
            created_at: OffsetDateTime::UNIX_EPOCH,
            updated_at: OffsetDateTime::UNIX_EPOCH,
        },
        source: end(1, Audience::AllPlayers),
        target: end(other, other_audience),
    }
}

fn content_of(
    viewer: &Viewer,
    page: &PageRecord,
    universe_audience: &Audience,
    relations: &[crate::relations::RelationCandidate],
) -> Option<PageContent> {
    project_content(
        viewer,
        page,
        &ContentContext {
            universe_audience,
            mentions: &[],
            relations,
            map_refs: &[],
        },
    )
}

#[test]
fn hidden_and_trashed_pages_have_no_content_for_the_viewer() {
    let page = record(1, Audience::players([A]), doc(json!([paragraph("open")])));
    assert!(content_of(&player(A), &page, &Audience::AllPlayers, &[]).is_some());
    assert!(content_of(&player(B), &page, &Audience::AllPlayers, &[]).is_none());
    assert!(content_of(&player(A), &page, &Audience::players([B]), &[]).is_none());
    let mut trashed = page.clone();
    trashed.deleted = true;
    assert!(content_of(&dm(), &trashed, &Audience::AllPlayers, &[]).is_none());
}

#[test]
fn the_search_document_holds_what_the_viewer_sees_and_nothing_else() {
    let mut page = record(
        1,
        Audience::AllPlayers,
        doc(json!([
            paragraph("an open line"),
            secret(&[A], "zqforazq"),
            {"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "dm"}, "label": "zqdmlabelzq"},
             "content": [paragraph("zqfordmzq \u{E000}marked\u{E001}")]},
        ])),
    );
    page.summary = Some("zqsummaryzq".into());
    page.image = Some(PageImage::parse(Uuid::from_u128(0x77), Some("zqaltzq")).unwrap());
    let relations = [
        relation_to(2, Audience::AllPlayers, Audience::AllPlayers, "zqopenrelationzq"),
        relation_to(3, Audience::AllPlayers, Audience::players([B]), "zqhiddenendzq"),
        relation_to(4, Audience::Dm, Audience::AllPlayers, "zqdmrelationzq"),
    ];
    let for_a = content_of(&player(A), &page, &Audience::AllPlayers, &relations)
        .unwrap()
        .search_document();
    assert_eq!(for_a.title, "Page 1");
    for seen in [
        "an open line",
        "zqforazq",
        "zqsummaryzq",
        "zqaltzq",
        "zqopenrelationzq",
    ] {
        assert!(for_a.body.contains(seen), "A should find {seen}");
    }
    for hidden in [
        "zqfordmzq",
        "zqdmlabelzq",
        "zqhiddenendzq",
        "zqdmrelationzq",
        "zqdmonlytag",
        "Lore",
    ] {
        assert!(!for_a.body.contains(hidden), "A must not find {hidden}");
    }
    let for_b = content_of(&player(B), &page, &Audience::AllPlayers, &relations)
        .unwrap()
        .search_document();
    assert!(!for_b.body.contains("zqforazq"));
    assert!(for_b.body.contains("zqhiddenendzq"));
    // DMs find everything, but never a snippet marker that came with the content.
    let for_dm = content_of(&dm(), &page, &Audience::AllPlayers, &relations)
        .unwrap()
        .search_document();
    for seen in ["zqforazq", "zqfordmzq", "zqdmlabelzq", "zqdmrelationzq", "marked"] {
        assert!(for_dm.body.contains(seen), "DMs should find {seen}");
    }
    assert!(!for_dm.body.contains(SNIPPET_START) && !for_dm.body.contains(SNIPPET_END));
}

#[test]
fn options_and_relation_kinds_are_found_by_their_names_where_the_viewer_sees_them() {
    use crate::kinds::Sheet;
    use crate::labels::{option_labels, relation_labels};
    use crate::relations::{Direction, RelationKind};
    let mut page = record(1, Audience::AllPlayers, doc(json!([])));
    page.kind = PageKind::Character;
    page.sheet = Some(
        Sheet::parse(
            PageKind::Character,
            json!({
                "quickFacts": {"characterType": {"value": {"key": "deity"}}},
                "personality": {"traits": {
                    "value": [{"key": "brave"}, {"other": "zqowntraitzq"}],
                    "audience": {"kind": "players", "players": [A]},
                }},
            }),
        )
        .unwrap(),
    );
    let relations = [relation_to(
        2,
        Audience::AllPlayers,
        Audience::AllPlayers,
        "a descriptor",
    )];
    let document = |viewer: &Viewer| {
        content_of(viewer, &page, &Audience::AllPlayers, &relations)
            .unwrap()
            .search_document()
            .body
    };
    let lines = |text: String| -> Vec<String> { text.lines().map(str::to_owned).collect() };
    let (for_a, for_b) = (lines(document(&player(A))), lines(document(&player(B))));
    let names = |names: Vec<&str>| -> Vec<String> { names.into_iter().map(str::to_owned).collect() };
    let deity = names(option_labels(PageKind::Character, "characterType", "deity"));
    let brave = names(option_labels(PageKind::Character, "traits", "brave"));
    let ally = names(relation_labels(RelationKind::AllyOf, Direction::Outgoing));
    assert_eq!(deity, ["Deity", "Gottheit"]);
    assert_eq!(brave.len(), 2);
    assert_eq!(ally.len(), 2);
    for name in deity.iter().chain(&brave).chain(&ally) {
        assert!(for_a.contains(name), "A should find {name}");
    }
    assert!(for_a.contains(&"zqowntraitzq".to_owned()));
    // B can't see the traits field: neither its curated names nor its own value are there.
    for name in deity.iter().chain(&ally) {
        assert!(for_b.contains(name), "B should find {name}");
    }
    for name in brave.iter().chain([&"zqowntraitzq".to_owned()]) {
        assert!(!for_b.contains(name), "B must not find {name}");
    }
    // The names are search text only: the hash covers the keys, so it doesn't move with them.
    let hash = content_of(&player(B), &page, &Audience::AllPlayers, &relations)
        .unwrap()
        .hash();
    let mut renamed = page.clone();
    renamed.sheet = Some(
        Sheet::parse(
            PageKind::Character,
            json!({
                "quickFacts": {"characterType": {"value": {"key": "deity"}}},
                "personality": {"traits": {
                    "value": [{"key": "cowardly"}],
                    "audience": {"kind": "players", "players": [A]},
                }},
            }),
        )
        .unwrap(),
    );
    assert_eq!(
        content_of(&player(B), &renamed, &Audience::AllPlayers, &relations)
            .unwrap()
            .hash(),
        hash
    );
}

#[test]
fn content_hashes_follow_visible_changes_only() {
    let page = record(
        1,
        Audience::AllPlayers,
        doc(json!([paragraph("open"), secret(&[B], "for b")])),
    );
    let hash = |viewer: &Viewer, page: &PageRecord| {
        content_of(viewer, page, &Audience::AllPlayers, &[]).map(|content| content.hash())
    };
    let before_a = hash(&player(A), &page);
    let before_b = hash(&player(B), &page);
    assert_ne!(before_a, before_b);

    // B's block changes: B's hash moves, A's doesn't.
    let mut changed = page.clone();
    changed.body = doc(json!([paragraph("open"), secret(&[B], "for b, rewritten")]));
    assert_eq!(hash(&player(A), &changed), before_a);
    assert_ne!(hash(&player(B), &changed), before_b);

    // Revealing the block to A moves A's hash and not B's.
    let mut revealed = page.clone();
    revealed.body = doc(json!([paragraph("open"), secret(&[A, B], "for b")]));
    assert_ne!(hash(&player(A), &revealed), before_a);
    assert_eq!(hash(&player(B), &revealed), before_b);

    // The visible title moves everyone's.
    let mut renamed = page.clone();
    renamed.title = "Renamed".into();
    assert_ne!(hash(&player(A), &renamed), before_a);
}

#[test]
fn relation_order_and_the_other_pages_title_dont_move_the_hash() {
    let page = record(1, Audience::AllPlayers, doc(json!([])));
    let relations = [
        relation_to(2, Audience::AllPlayers, Audience::AllPlayers, "first"),
        relation_to(3, Audience::AllPlayers, Audience::AllPlayers, "second"),
    ];
    let mut renamed = relations.clone();
    renamed[0].target.node.title = "Zebra".into();
    renamed.reverse();
    let hash = |relations: &[crate::relations::RelationCandidate]| {
        content_of(&player(A), &page, &Audience::AllPlayers, relations)
            .unwrap()
            .hash()
    };
    assert_eq!(hash(&relations), hash(&renamed));
    let mut described = relations.clone();
    described[1].record.content.descriptor = Some("changed".into());
    assert_ne!(hash(&relations), hash(&described));
}

/// The projection hashes of a region page whose main map was saved as one map id, pinned while
/// the field still held one id. They must never change (ADR-116): a stored hash that moves with
/// nothing new to see would put the page in "New for you" and stamp a new `updatedAt`.
const ONE_MAIN_MAP_PLAYER_HASH: &str = "67b52393b56873336a8c35e0824de67920feb3d2d7bfa8b65e948dd4b7a50fca";
const ONE_MAIN_MAP_DM_HASH: &str = "3d6d3880a81d82849f75a7301fbbf379a6e0702a71ca643b0872c0bd9c798471";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn a_page_with_one_main_map_keeps_its_projection_hash() {
    use crate::kinds::Sheet;
    use crate::maps::MapCandidate;
    use sha2::{Digest, Sha256};
    let map = Uuid::from_u128(0x600);
    let sheet = json!({"quickFacts": {"mainMap": {"value": map, "audience": {"kind": "allPlayers"}}}});
    let page = PageRecord {
        kind: PageKind::Region,
        title: "The Vale".into(),
        summary: None,
        sheet: Some(Sheet::parse(PageKind::Region, sheet).unwrap()),
        tags: vec![],
        ..record(1, Audience::AllPlayers, Doc::default())
    };
    let map_refs = [MapCandidate {
        id: map,
        title: "The Vale".into(),
        audience: Audience::AllPlayers,
        universe_audience: Audience::AllPlayers,
        image: None,
    }];
    let content = |viewer: &Viewer| {
        let ctx = ContentContext {
            universe_audience: &Audience::AllPlayers,
            mentions: &[],
            relations: &[],
            map_refs: &map_refs,
        };
        project_content(viewer, &page, &ctx).unwrap()
    };
    // The exact bytes behind each hash: players never get the slot's audience, the DM does.
    let for_player = format!(
        r#"{{"kind":"region","title":"The Vale","sheet":{{"kind":"region","quickFacts":{{"mainMap":{{"value":"{map}"}}}}}}}}"#
    );
    let for_dm = format!(
        r#"{{"kind":"region","title":"The Vale","sheet":{{"kind":"region","quickFacts":{{"mainMap":{{"value":"{map}","audience":{{"kind":"allPlayers"}}}}}}}}}}"#
    );
    for (viewer, bytes, golden) in [
        (player(A), &for_player, ONE_MAIN_MAP_PLAYER_HASH),
        (dm(), &for_dm, ONE_MAIN_MAP_DM_HASH),
    ] {
        let content = content(&viewer);
        assert_eq!(&serde_json::to_string(&content).unwrap(), bytes);
        assert_eq!(hex(&Sha256::digest(bytes.as_bytes())), golden);
        assert_eq!(hex(&content.hash()), golden);
    }
}

#[test]
fn the_page_view_and_the_content_agree_on_the_body() {
    let fixture = Fixture::new(Audience::AllPlayers, vec![]);
    let page = record(
        1,
        Audience::AllPlayers,
        doc(json!([paragraph("open"), secret(&[A], "for a")])),
    );
    for viewer in [player(A), player(B), dm()] {
        let view = fixture.project(&viewer, &page).unwrap();
        let content =
            serde_json::to_value(content_of(&viewer, &page, &Audience::AllPlayers, &[]).unwrap()).unwrap();
        assert_eq!(view["body"], content["body"]);
        assert_eq!(view["title"], content["title"]);
    }
}

proptest! {
    /// Changing anything a player can't see never changes their content hash or their search
    /// document, and the document never holds the hidden text (INV-8).
    #[test]
    fn hidden_changes_never_move_a_players_hash(
        block_audience in arb_audience(),
        relation_audience in arb_audience(),
        page_audience in arb_audience(),
        universe_audience in arb_audience(),
        viewer_is_a in any::<bool>(),
        edited in "[a-y]{1,10}",
    ) {
        let viewer = player(if viewer_is_a { A } else { B });
        let body = |text: &str| doc(json!([
            paragraph("open"),
            {"type": "secretBlock", "attrs": {"id": Uuid::from_u128(0x900), "audience": block_audience, "label": text},
             "content": [paragraph(&format!("zz{text}zz"))]},
        ]));
        let page = record(1, page_audience.clone(), body("original"));
        let relations = [relation_to(2, relation_audience.clone(), Audience::AllPlayers, "zzrelationzz")];
        let before = content_of(&viewer, &page, &universe_audience, &relations);

        let page_effective = effective_audience(&universe_audience, &page_audience);
        let block_hidden = !Audience::narrow(Some(&block_audience), &page_effective).admits(&viewer);
        let relation_hidden = !relation_audience.intersect(&page_effective).admits(&viewer);
        let mut changed = page.clone();
        changed.version += 1;
        changed.updated_by = Some(Uuid::now_v7());
        changed.tags[1].name = edited.clone();
        if block_hidden {
            changed.body = body(&edited);
        }
        let mut changed_relations = relations.clone();
        if relation_hidden {
            changed_relations[0].record.content.descriptor = Some(format!("zz{edited}zz"));
        }
        let after = content_of(&viewer, &changed, &universe_audience, &changed_relations);
        prop_assert_eq!(before.as_ref().map(PageContent::hash), after.as_ref().map(PageContent::hash));
        if let Some(after) = after {
            let document = after.search_document();
            // Hidden text is never in the document; visible text always is.
            prop_assert_eq!(block_hidden, !document.body.contains("zzoriginalzz"));
            let edited_text = format!("zz{edited}zz");
            prop_assert!(!document.body.contains(&edited_text));
            prop_assert_eq!(relation_hidden, !document.body.contains("zzrelationzz"));
            prop_assert!(!document.body.contains("zqdmonlytag"));
        }
    }
}

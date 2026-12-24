//! Lore Markdown for pages: a player's text never holds what the projection hid.

use super::*;
use crate::kinds::Sheet;
use crate::relations::RelationCandidate;
use crate::visibility::Projected;

const HIDDEN_PAGE: u128 = 0x300;
const OPEN_PAGE: u128 = 0x301;
const HIDDEN_RELATED: u128 = 0x302;

fn candidate(id: u128, audience: Audience) -> MentionCandidate {
    MentionCandidate {
        node: node(id, None, audience),
        universe_audience: Audience::AllPlayers,
        summary: None,
        image: None,
    }
}

/// A character page with a secret block, a DM-only sheet group, a hidden and an open mention, a
/// hidden and an open relation and a backlink.
fn world() -> (Fixture, PageRecord, Vec<RelationCandidate>) {
    let secret_for_dm = json!({"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "dm"}, "label": "zqlabelzq"},
        "content": [paragraph("zqsecretbodyzq")]});
    let body = doc(json!([
        paragraph("A plain story."),
        mention(HIDDEN_PAGE, "Hidden Keep"),
        mention(OPEN_PAGE, "Open Keep"),
        secret_for_dm,
    ]));
    let mut page = record(1, Audience::AllPlayers, body);
    page.kind = PageKind::Character;
    page.sheet = Some(
        Sheet::parse(
            PageKind::Character,
            json!({
                "quickFacts": {
                    "characterType": {"value": {"key": "npc"}},
                    "age": {"value": "40"},
                    "titles": {"value": ["Warden", "Keeper"]},
                },
                "appearance": {"physicalCondition": {"value": {"type": "doc", "content": [
                    paragraph("Scarred hands"),
                    {"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "dm"}, "label": null},
                     "content": [paragraph("zqsheetsecretzq")]},
                ]}}},
                "dm": {"secrets": {"value": {"type": "doc", "content": [paragraph("zqdmgroupzq")]}}},
            }),
        )
        .unwrap(),
    );
    let mut fixture = Fixture::new(
        Audience::AllPlayers,
        vec![node(OPEN_PAGE, None, Audience::AllPlayers)],
    );
    fixture.mentions = vec![
        candidate(HIDDEN_PAGE, Audience::Dm),
        candidate(OPEN_PAGE, Audience::AllPlayers),
    ];
    fixture.backlinks = vec![BacklinkCandidate {
        source: node(OPEN_PAGE, None, Audience::AllPlayers),
        universe_audience: Audience::AllPlayers,
        slot: None,
    }];
    let relations = vec![
        relation_to(
            OPEN_PAGE,
            Audience::AllPlayers,
            Audience::AllPlayers,
            "old friends",
        ),
        relation_to(
            HIDDEN_RELATED,
            Audience::AllPlayers,
            Audience::Dm,
            "zqhiddenrelationzq",
        ),
    ];
    (fixture, page, relations)
}

fn markdown_of(
    fixture: &Fixture,
    viewer: &Viewer,
    page: &PageRecord,
    relations: &[RelationCandidate],
    sections: Option<&[String]>,
) -> String {
    page_markdown(&view_of(fixture, viewer, page, relations), &|_| None, sections)
}

fn view_of(
    fixture: &Fixture,
    viewer: &Viewer,
    page: &PageRecord,
    relations: &[RelationCandidate],
) -> Projected<PageView> {
    let tree = PageTree::new(
        viewer,
        UNIVERSE,
        &fixture.universe.audience,
        fixture.nodes.clone(),
    );
    let ctx = PageContext {
        universe: &fixture.universe,
        tree: &tree,
        backlinks: &fixture.backlinks,
        mentions: &fixture.mentions,
        relations,
        residents: &[],
        sessions: &[],
        names: &fixture.names,
        depicting: &[],
        placements: &[],
        area_placements: &fixture.area_placements,
        map_refs: &fixture.map_refs,
        changed_at: None,
    };
    project_page(viewer, page, &ctx).unwrap()
}

#[test]
fn a_players_page_leaves_out_everything_hidden() {
    let (fixture, page, relations) = world();
    let text = markdown_of(&fixture, &player(A), &page, &relations, None);
    let open = Uuid::from_u128(OPEN_PAGE);
    assert!(text.starts_with("# Page 1\n"), "{text}");
    assert!(text.contains("**Kind:** Character"), "{text}");
    assert!(text.contains("**Universe:** Aldermoor"), "{text}");
    assert!(text.contains("A summary"), "{text}");
    assert!(text.contains("## Overview"), "{text}");
    assert!(text.contains("Hidden Keep"), "the label stays as text: {text}");
    assert!(text.contains(&format!("[[Open Keep|page:{open}]]")), "{text}");
    assert!(
        text.contains("## Quickfacts") || text.contains("## Quick facts"),
        "{text}"
    );
    assert!(text.contains("- **Character type:** Npc"), "{text}");
    assert!(text.contains("- **Age:** 40"), "{text}");
    assert!(text.contains("- **Titles:**\n  - Warden\n  - Keeper"), "{text}");
    assert!(
        text.contains("## Appearance\n\n### Physical condition\n\nScarred hands"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "- ally of [[Page {OPEN_PAGE}|page:{open}]] — old friends"
        )),
        "{text}"
    );
    assert!(text.contains("## Referenced by"), "{text}");
    assert!(text.contains("## Tags\n\n- Lore"), "{text}");
    for denied in [
        "zqsecretbodyzq",
        "zqsheetsecretzq",
        "zqlabelzq",
        "zqdmgroupzq",
        "## DM",
        ":::secret",
        "zqdmonlytag",
        "zqdmdisplayname",
        "zqhiddenrelationzq",
        "Version",
    ] {
        assert!(!text.contains(denied), "{denied} in {text}");
    }
    for hidden in [HIDDEN_PAGE, HIDDEN_RELATED] {
        assert!(!text.contains(&Uuid::from_u128(hidden).to_string()), "{text}");
    }
}

#[test]
fn a_dms_page_adds_secrets_the_dm_group_and_dm_info() {
    let (fixture, page, relations) = world();
    let text = markdown_of(&fixture, &dm(), &page, &relations, None);
    assert!(
        text.contains(":::secret{audience=\"dm\" label=\"zqlabelzq\"}\nzqsecretbodyzq\n:::"),
        "{text}"
    );
    assert!(
        text.contains(":::secret{audience=\"dm\"}\nzqsheetsecretzq\n:::"),
        "a secret block in a sheet field is there for the DM: {text}"
    );
    assert!(text.contains("## DM\n\n### Secrets\n\nzqdmgroupzq"), "{text}");
    assert!(
        text.contains(&format!("[[Hidden Keep|page:{}]]", Uuid::from_u128(HIDDEN_PAGE))),
        "{text}"
    );
    assert!(text.contains("zqhiddenrelationzq"), "{text}");
    assert!(text.contains("zqdmonlytag (DM only)"), "{text}");
    let info = text.split("## DM info").nth(1).expect("a DM info section");
    assert!(info.contains("**Version:** 7"), "{info}");
    assert!(info.contains("**Audience:** all players"), "{info}");
    assert!(info.contains("zqdmdisplayname"), "{info}");
    assert!(text.trim_end().ends_with(info.trim_end()), "DM info comes last");
}

#[test]
fn the_sections_filter_matches_headings_and_keys_and_ignores_unknown_names() {
    let (fixture, page, relations) = world();
    let wanted = ["appearance", "Referenced By", "quickFacts", "nonsense"].map(str::to_owned);
    let text = markdown_of(&fixture, &player(A), &page, &relations, Some(&wanted));
    assert!(text.starts_with("# Page 1"), "{text}");
    assert!(text.contains("## Appearance"), "{text}");
    assert!(text.contains("## Referenced by"), "{text}");
    assert!(text.contains("- **Age:** 40"), "{text}");
    for skipped in ["## Overview", "## Relations", "## Tags"] {
        assert!(!text.contains(skipped), "{skipped} in {text}");
    }
    let none = markdown_of(&fixture, &player(A), &page, &relations, Some(&[]));
    assert!(none.starts_with("# Page 1") && !none.contains("## "), "{none}");
}

#[test]
fn sections_in_order_come_in_the_order_asked_and_only_once() {
    let (fixture, page, relations) = world();
    let view = view_of(&fixture, &player(A), &page, &relations);
    let text = page_markdown_in_order(
        &view,
        &|_| None,
        &["tags", "Appearance", "appearance", "quickFacts", "nonsense", "dm"],
    );
    assert!(text.starts_with("# Page 1"), "{text}");
    assert!(text.contains("A summary"), "the head is always there: {text}");
    let at = |heading: &str| {
        text.find(heading)
            .unwrap_or_else(|| panic!("{heading} in {text}"))
    };
    assert!(
        at("## Tags") < at("## Appearance") && at("## Appearance") < at("## Quick"),
        "{text}"
    );
    assert_eq!(text.matches("## Appearance").count(), 1, "{text}");
    for skipped in ["## Overview", "## Relations", "## DM", "zqdmgroupzq"] {
        assert!(!text.contains(skipped), "{skipped} in {text}");
    }
}

#[test]
fn page_markdown_is_deterministic() {
    let (fixture, page, relations) = world();
    assert_eq!(
        markdown_of(&fixture, &dm(), &page, &relations, None),
        markdown_of(&fixture, &dm(), &page, &relations, None)
    );
}

#[test]
fn snippets_turn_match_markers_into_bold_and_escape_the_rest() {
    assert_eq!(
        snippet_markdown("the \u{E000}dragon\u{E001} *sleeps* [here]"),
        "the **dragon** \\*sleeps\\* \\[here\\]"
    );
    assert_eq!(snippet_markdown("a \u{E000}b c"), "a **b c**");
    assert_eq!(snippet_markdown("a\u{E001} b \u{E000}\u{E001}c"), "a b c");
    assert_eq!(snippet_markdown("\u{E000} x \u{E001}"), " **x** ");
    assert_eq!(snippet_markdown(""), "");
}

fn region_with_maps(maps: &[Uuid]) -> PageRecord {
    let mut page = record(1, Audience::AllPlayers, doc(json!([])));
    page.kind = PageKind::Region;
    page.sheet = Some(
        Sheet::parse(
            PageKind::Region,
            json!({"quickFacts": {"mainMap": {"value": maps, "audience": {"kind": "allPlayers"}}}}),
        )
        .unwrap(),
    );
    page
}

fn map_candidate(id: u128, title: &str, audience: Audience) -> crate::maps::MapCandidate {
    crate::maps::MapCandidate {
        id: Uuid::from_u128(id),
        title: title.into(),
        audience,
        universe_audience: Audience::AllPlayers,
        image: None,
    }
}

#[test]
fn the_maps_field_lists_the_maps_and_never_a_hidden_one_to_a_player() {
    let (open, hidden) = (0x610, 0x611);
    let page = region_with_maps(&[Uuid::from_u128(open), Uuid::from_u128(hidden)]);
    let mut fixture = Fixture::new(Audience::AllPlayers, vec![]);
    fixture.map_refs = vec![
        map_candidate(open, "The Vale", Audience::AllPlayers),
        map_candidate(hidden, "zqhiddenmapzq", Audience::Dm),
    ];
    let for_player = markdown_of(&fixture, &player(A), &page, &[], None);
    assert!(
        for_player.contains(&format!("[The Vale](map:{})", Uuid::from_u128(open))),
        "{for_player}"
    );
    assert!(!for_player.contains("zqhiddenmapzq"), "{for_player}");
    assert!(
        !for_player.contains(&Uuid::from_u128(hidden).to_string()),
        "{for_player}"
    );
    let for_dm = markdown_of(&fixture, &dm(), &page, &[], None);
    assert!(
        for_dm.contains(&format!("[zqhiddenmapzq](map:{})", Uuid::from_u128(hidden))),
        "{for_dm}"
    );
    assert!(for_dm.contains("(map:"), "{for_dm}");
}

#[test]
fn area_placements_and_hidden_labels_are_escaped() {
    let page = record(1, Audience::AllPlayers, doc(json!([])));
    let mut fixture = Fixture::new(Audience::AllPlayers, vec![]);
    let placement = |part: u128, label: &str, audience: Audience| crate::maps::PlacementCandidate {
        map: map_candidate(0x620, "The Vale", Audience::AllPlayers),
        part_id: Uuid::from_u128(part),
        label: label.into(),
        audience,
        group: None,
        floor: None,
    };
    fixture.area_placements = vec![
        placement(0x801, "Mill *[x]*", Audience::AllPlayers),
        placement(0x802, "zqdmareazq", Audience::Dm),
    ];
    let for_player = markdown_of(&fixture, &player(A), &page, &[], None);
    assert!(
        for_player.contains(&format!(
            "Area \"Mill \\*\\[x\\]\\*\" on [The Vale](map:{}) (area `{}`)",
            Uuid::from_u128(0x620),
            Uuid::from_u128(0x801)
        )),
        "{for_player}"
    );
    assert!(!for_player.contains("zqdmareazq"), "{for_player}");
    let for_dm = markdown_of(&fixture, &dm(), &page, &[], None);
    assert!(for_dm.contains("zqdmareazq"), "{for_dm}");
}

#[test]
fn search_hits_become_a_numbered_list_of_links() {
    let viewer = Viewer::new(Uuid::from_u128(1), crate::accounts::Role::Dm);
    let mut one = node(0x401, None, Audience::AllPlayers);
    one.title = "The [Old] Tower".into();
    let candidates = vec![SearchCandidate {
        node: one,
        universe_id: Uuid::from_u128(9),
        universe_audience: Audience::AllPlayers,
        summary: Some("A *tall*\nbuilding".into()),
    }];
    let hits = project_search(&viewer, "tower", &candidates, 10);
    let text = search_markdown(&hits);
    assert_eq!(
        text,
        format!(
            "1. [[The \\[Old\\] Tower|page:{}]] (generic) — A \\*tall\\* building\n",
            Uuid::from_u128(0x401)
        )
    );
    assert_eq!(
        search_markdown(&project_search(&viewer, "zzz", &candidates, 10)),
        "No pages found.\n"
    );
}

#![allow(clippy::unwrap_used)]

use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use super::*;
use crate::accounts::Role;
use crate::pages::PageKind;

const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);
const DM: Uuid = Uuid::from_u128(99);
const UNIVERSE: Uuid = Uuid::from_u128(0x500);

fn player(id: Uuid) -> Viewer {
    Viewer::new(id, Role::Player)
}

fn at(seconds: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_700_000_000 + seconds).unwrap()
}

fn node(id: u128, kind: PageKind, audience: Audience) -> PageNode {
    PageNode {
        id: Uuid::from_u128(id),
        parent_id: None,
        kind,
        title: format!("Page {id}"),
        slug: format!("page-{id}"),
        audience,
        deleted: false,
    }
}

fn universe(audience: Audience) -> UniverseRecord {
    UniverseRecord {
        id: UNIVERSE,
        name: "Aldermoor".into(),
        summary: None,
        audience,
        home_page_id: None,
        created_at: at(0),
        updated_at: at(0),
    }
}

fn feed_item(id: u128, audience: Audience, seconds: i64) -> FeedCandidate {
    FeedCandidate {
        node: node(id, PageKind::Generic, audience),
        universe_id: UNIVERSE,
        universe_name: "Aldermoor".into(),
        universe_audience: Audience::AllPlayers,
        summary: Some(format!("summary {id}")),
        changed_at: at(seconds),
    }
}

fn session(id: u128, number: Option<serde_json::Value>, recap: serde_json::Value) -> RecapCandidate {
    let mut session = json!({"recap": {"value": recap}});
    if let Some(number) = number {
        session = json!({"number": number, "recap": {"value": recap}});
        // The number lives in the session group, the recap in the story group.
        let number = session["number"].clone();
        session = json!({"session": {"number": number}, "story": {"recap": session["recap"].clone()}});
    } else {
        session = json!({"story": session});
    }
    RecapCandidate {
        node: node(id, PageKind::SessionLog, Audience::AllPlayers),
        universe_audience: Audience::AllPlayers,
        sheet: Some(Sheet::parse(PageKind::SessionLog, session).unwrap()),
        changed_at: Some(at(i64::try_from(id).unwrap())),
    }
}

fn text(text: &str) -> serde_json::Value {
    json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]})
}

fn secret_text(players: &[Uuid], text: &str) -> serde_json::Value {
    json!({"type": "doc", "content": [{"type": "secretBlock",
        "attrs": {"id": null, "audience": {"kind": "players", "players": players}, "label": null},
        "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]}]})
}

fn input<'a>(
    universes: &'a [(UniverseRecord, Option<HomePageCandidate>)],
    feed: &'a [FeedCandidate],
    sessions: &'a [RecapCandidate],
    characters: &'a [CharacterCandidate],
    pages: &'a [DashboardCandidate],
) -> HomeInput<'a> {
    HomeInput {
        universes,
        feed,
        sessions,
        characters,
        pages,
    }
}

#[test]
fn players_get_a_feed_of_visible_pages_newest_first() {
    let universes = [(universe(Audience::AllPlayers), None)];
    let feed = [
        feed_item(1, Audience::AllPlayers, 10),
        feed_item(2, Audience::players([A]), 30),
        feed_item(3, Audience::Dm, 40),
        feed_item(4, Audience::AllPlayers, 20),
    ];
    let home = project_home(&player(A), &input(&universes, &feed, &[], &[], &[]));
    let home = home.get();
    assert!(home.dashboard.is_none());
    let feed_view = home.feed.as_ref().unwrap();
    let ids: Vec<Uuid> = feed_view.new_for_you.iter().map(|item| item.page.id).collect();
    assert_eq!(ids, [2, 4, 1].map(Uuid::from_u128));
    assert!(!feed_view.more);
    assert_eq!(home.universes.len(), 1);

    let for_b = project_home(&player(B), &input(&universes, &feed, &[], &[], &[]));
    let ids: Vec<Uuid> = for_b
        .get()
        .feed
        .as_ref()
        .unwrap()
        .new_for_you
        .iter()
        .map(|item| item.page.id)
        .collect();
    assert_eq!(ids, [4, 1].map(Uuid::from_u128));
}

#[test]
fn the_feed_is_capped_and_says_so() {
    let feed: Vec<FeedCandidate> = (0..60)
        .map(|id| feed_item(id + 10, Audience::AllPlayers, i64::try_from(id).unwrap()))
        .collect();
    let home = project_home(&player(A), &input(&[], &feed, &[], &[], &[]));
    let feed_view = home.get().feed.clone().unwrap();
    assert_eq!(feed_view.new_for_you.len(), FEED_LIMIT);
    assert!(feed_view.more);
}

#[test]
fn previously_on_is_the_latest_recap_the_player_may_see() {
    let sessions = [
        session(11, Some(json!({"value": 1})), text("the first evening")),
        session(12, Some(json!({"value": 2})), secret_text(&[B], "only b knows")),
        session(13, None, text("an unnumbered night")),
        session(
            14,
            Some(json!({"value": 3, "audience": {"kind": "players", "players": [B]}})),
            text("number hidden from a"),
        ),
    ];
    let home = project_home(&player(A), &input(&[], &[], &sessions, &[], &[]));
    let recap = home.get().feed.as_ref().unwrap().previously_on.clone().unwrap();
    // Session 2's recap is hidden from A, and session 3's number is: the latest A may see with a
    // number is session 1.
    assert_eq!(recap.page.id, Uuid::from_u128(11));
    assert_eq!(recap.number, Some(1));
    assert_eq!(recap.excerpt, "the first evening");

    let for_b = project_home(&player(B), &input(&[], &[], &sessions, &[], &[]));
    let recap = for_b.get().feed.as_ref().unwrap().previously_on.clone().unwrap();
    assert_eq!(recap.page.id, Uuid::from_u128(14));
    assert_eq!(recap.number, Some(3));
}

#[test]
fn the_recap_excerpt_cannot_read_as_a_fence_or_a_list() {
    for line in [":::secret{audience=\"all players\"}", "1. a list"] {
        let sessions = [session(11, Some(json!({"value": 1})), text(line))];
        let home = project_home(&player(A), &input(&[], &[], &sessions, &[], &[]));
        let markdown = home_markdown(&home);
        assert!(
            !markdown
                .lines()
                .any(|l| l.starts_with(":::") || l.starts_with("1.")),
            "{markdown}"
        );
    }
}

#[test]
fn your_characters_are_visible_player_characters_naming_the_viewer() {
    let character = |id: u128, account: Uuid, account_audience: Option<Audience>| {
        let mut account_slot = json!({"value": account});
        if let Some(audience) = account_audience {
            account_slot["audience"] = serde_json::to_value(audience).unwrap();
        }
        CharacterCandidate {
            node: node(id, PageKind::Character, Audience::AllPlayers),
            universe_audience: Audience::AllPlayers,
            sheet: Some(
                Sheet::parse(
                    PageKind::Character,
                    json!({"quickFacts": {"characterType": {"value": {"key": "playerCharacter"}},
                                          "playerAccount": account_slot}}),
                )
                .unwrap(),
            ),
        }
    };
    let characters = [
        character(21, A, None),
        character(22, A, Some(Audience::players([B]))),
        character(23, B, None),
    ];
    let home = project_home(&player(A), &input(&[], &[], &[], &characters, &[]));
    let mine: Vec<Uuid> = home
        .get()
        .feed
        .as_ref()
        .unwrap()
        .your_characters
        .iter()
        .map(|page| page.id)
        .collect();
    assert_eq!(mine, [Uuid::from_u128(21)]);
}

#[test]
fn dms_get_the_dashboard_of_drafts_and_recent_edits() {
    let page = |id: u128, audience: Audience, universe_audience: Audience, seconds: i64| DashboardCandidate {
        node: node(id, PageKind::Generic, audience),
        universe_id: UNIVERSE,
        universe_name: "Aldermoor".into(),
        universe_audience,
        updated_at: at(seconds),
    };
    let pages = [
        page(31, Audience::Dm, Audience::AllPlayers, 5),
        page(32, Audience::AllPlayers, Audience::AllPlayers, 9),
        page(33, Audience::players([A]), Audience::players([B]), 7),
        page(34, Audience::AllPlayers, Audience::Dm, 1),
    ];
    let home = project_home(&Viewer::new(DM, Role::Dm), &input(&[], &[], &[], &[], &pages));
    let home = home.get();
    assert!(home.feed.is_none());
    let dashboard = home.dashboard.as_ref().unwrap();
    let drafts: Vec<Uuid> = dashboard.drafts.iter().map(|item| item.page.id).collect();
    assert_eq!(drafts, [33, 31, 34].map(Uuid::from_u128));
    let recent: Vec<Uuid> = dashboard.recent_edits.iter().map(|item| item.page.id).collect();
    assert_eq!(recent, [32, 33, 31, 34].map(Uuid::from_u128));
}

#[test]
fn the_feed_and_the_dashboard_render_as_markdown() {
    let a = Uuid::from_u128(0xA);
    let record = UniverseRecord {
        id: Uuid::from_u128(0x500),
        name: "Aldermoor".into(),
        summary: None,
        audience: Audience::AllPlayers,
        home_page_id: None,
        created_at: at(0),
        updated_at: at(0),
    };
    let candidates = vec![
        feed_item(1, Audience::AllPlayers, 10),
        feed_item(2, Audience::Dm, 20),
    ];
    let universes = vec![(record, None)];
    let home = project_home(&player(a), &input(&universes, &candidates, &[], &[], &[]));
    let text = home_markdown(&home);
    assert!(text.starts_with("# What's new\n\n## New for you"));
    assert!(text.contains("[[") && text.contains("2023-11-14T22:13:30Z"));
    assert!(text.contains("## Universes") && text.contains("Aldermoor"));
    assert!(
        !text.contains(&Uuid::from_u128(2).to_string()),
        "the DM-only page is not there"
    );
}

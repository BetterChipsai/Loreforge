//! The home screen and visits (SPEC §7, ADR-039, ADR-119): "New for you" from each player's own
//! projection, visits on an injectable clock, "Mark all read", the latest recap, "Your character",
//! the DM's dashboard, and the `updatedAt` players see.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{Actor, World, assert_error, body_json, dm_only, doc, everyone, only, paragraph, secret};
use serde_json::{Value, json};
use uuid::Uuid;

const MINUTE: i64 = 60_000;

async fn home(world: &World, actor: &Actor) -> Value {
    let response = world.app.get_as("/api/v1/home", &actor.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    body_json(response).await
}

fn new_for_you(home: &Value) -> Vec<Uuid> {
    home["feed"]["newForYou"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["page"]["id"].as_str().unwrap().parse().unwrap())
        .collect()
}

async fn mark_read(world: &World, actor: &Actor) {
    let response = world
        .app
        .call(Method::POST, "/api/v1/home/read", Some(&actor.cookie), None)
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

/// A world on a stopped clock, so visits and change times are exact.
async fn world_on_a_clock() -> World {
    let world = World::new().await;
    world.app.state.clock.set(1_800_000_000_000);
    world
}

#[tokio::test]
async fn new_for_you_lists_visible_changes_since_the_feed_starts() {
    let world = world_on_a_clock().await;
    let (a, b) = (world.a.id, world.b.id);
    let open = world.universe("Aldermoor", everyone()).await;
    let square = world
        .page(
            open,
            "Market square",
            everyone(),
            doc(vec![paragraph("stalls")]),
            None,
        )
        .await;
    world.app.state.clock.advance(MINUTE);
    let for_a = world
        .page(
            open,
            "A's letter",
            only(&[a]),
            doc(vec![paragraph("dear a")]),
            None,
        )
        .await;
    world
        .page(open, "DM notes", dm_only(), doc(vec![paragraph("secret")]), None)
        .await;

    // A fresh player's feed holds everything they can see, newest first.
    assert_eq!(new_for_you(&home(&world, &world.a).await), [for_a, square]);
    assert_eq!(new_for_you(&home(&world, &world.b).await), [square]);
    let item = &home(&world, &world.b).await["feed"]["newForYou"][0];
    assert_eq!(item["universe"]["name"], "Aldermoor");
    assert!(item["updatedAt"].is_string());

    // Mark all read empties it; later visible changes come back, hidden ones don't.
    mark_read(&world, &world.a).await;
    mark_read(&world, &world.b).await;
    assert!(new_for_you(&home(&world, &world.a).await).is_empty());
    world.app.state.clock.advance(MINUTE);
    world
        .update_page(
            square,
            json!({"body": doc(vec![paragraph("stalls"), secret(only(&[b]), "for b")])}),
        )
        .await;
    world.app.drain().await;
    assert!(
        new_for_you(&home(&world, &world.a).await).is_empty(),
        "A can't see what changed"
    );
    assert_eq!(new_for_you(&home(&world, &world.b).await), [square]);

    // The DM gets the dashboard instead of a feed.
    let dm_home = home(&world, &world.dm).await;
    assert!(dm_home.get("feed").is_none());
    assert!(dm_home["dashboard"].is_object());
}

#[tokio::test]
async fn a_new_visit_moves_the_feed_to_where_the_last_visit_started() {
    let world = world_on_a_clock().await;
    let open = world.universe("Open", everyone()).await;
    let first = world.page(open, "First", everyone(), doc(vec![]), None).await;
    world.app.state.derive.pause();
    let clock = &world.app.state.clock;

    // Visit one: A looks around and marks everything read.
    home(&world, &world.a).await;
    mark_read(&world, &world.a).await;
    clock.advance(10 * MINUTE);
    let second = world.page(open, "Second", everyone(), doc(vec![]), None).await;
    clock.advance(5 * MINUTE);
    // Still the same visit (no 30-minute gap): the feed is unchanged by visiting.
    assert_eq!(new_for_you(&home(&world, &world.a).await), [second]);

    // Visit two, after a long break: the feed starts where visit one started (the mark-all-read
    // in it was later, so it wins), and what changed during the break is new.
    clock.advance(2 * 60 * MINUTE);
    let third = world.page(open, "Third", everyone(), doc(vec![]), None).await;
    clock.advance(MINUTE);
    assert_eq!(new_for_you(&home(&world, &world.a).await), [third, second]);
    clock.advance(5 * MINUTE);
    let fourth = world.page(open, "Fourth", everyone(), doc(vec![]), None).await;

    // Visit three: the feed now starts where visit two started, so only what changed since then
    // is new; visit four starts it where visit three started.
    clock.advance(60 * MINUTE);
    assert_eq!(new_for_you(&home(&world, &world.a).await), [fourth]);
    clock.advance(60 * MINUTE);
    assert!(new_for_you(&home(&world, &world.a).await).is_empty());
    let for_b = new_for_you(&home(&world, &world.b).await);
    assert_eq!(
        for_b,
        [fourth, third, second, first],
        "B's feed doesn't move with A's visits"
    );
}

#[tokio::test]
async fn viewing_as_a_player_shows_their_feed_and_can_neither_visit_nor_mark_it_read() {
    let world = world_on_a_clock().await;
    let open = world.universe("Open", everyone()).await;
    let page = world.page(open, "Page", everyone(), doc(vec![]), None).await;
    let as_a = |method: Method, uri: &'static str| {
        let world = &world;
        async move {
            world
                .app
                .call_viewing_as(method, uri, Some(&world.dm.cookie), &world.a.id.to_string(), None)
                .await
        }
    };
    let viewed = body_json(as_a(Method::GET, "/api/v1/home").await).await;
    assert_eq!(viewed, home(&world, &world.a).await);
    assert_eq!(new_for_you(&viewed), [page]);
    assert_error(
        as_a(Method::POST, "/api/v1/home/read").await,
        StatusCode::FORBIDDEN,
        "view_as_read_only",
    )
    .await;
    assert_eq!(new_for_you(&home(&world, &world.a).await), [page]);

    // A DM's requests while viewing as A never start A's visits.
    let since = |world: &World| {
        let reader = world.app.db.reader.clone();
        let id = world.a.id;
        async move {
            let row: (Option<i64>, Option<i64>, Option<i64>) =
                sqlx::query_as("SELECT active_at, visit_started_at, feed_since FROM users WHERE id = ?")
                    .bind(id)
                    .fetch_one(&reader)
                    .await
                    .unwrap();
            row
        }
    };
    let before = since(&world).await;
    world.app.state.clock.advance(3 * 60 * MINUTE);
    as_a(Method::GET, "/api/v1/home").await;
    as_a(Method::GET, "/api/v1/universes").await;
    assert_eq!(since(&world).await, before);
}

#[tokio::test]
async fn previously_on_shows_the_latest_recap_the_player_may_see() {
    let world = world_on_a_clock().await;
    let (a, b) = (world.a.id, world.b.id);
    let open = world.universe("Open", everyone()).await;
    let session = |number: i64, recap: Value, number_audience: Option<Value>| {
        let mut number_slot = json!({"value": number});
        if let Some(audience) = number_audience {
            number_slot["audience"] = audience;
        }
        json!({"session": {"number": number_slot}, "story": {"recap": {"value": recap}}})
    };
    let first = world
        .typed_page(
            open,
            "sessionLog",
            "Session one",
            everyone(),
            session(1, doc(vec![paragraph("The party met in a tavern.")]), None),
            None,
        )
        .await;
    let second = world
        .typed_page(
            open,
            "sessionLog",
            "Session two",
            everyone(),
            session(2, doc(vec![secret(only(&[b]), "Only B was there.")]), None),
            None,
        )
        .await;
    let for_b = &home(&world, &world.b).await["feed"]["previouslyOn"];
    assert_eq!(for_b["page"]["id"], second.to_string());
    assert_eq!(for_b["number"], 2);
    assert_eq!(for_b["excerpt"], "Only B was there.");
    let for_a = &home(&world, &world.a).await["feed"]["previouslyOn"];
    assert_eq!(for_a["page"]["id"], first.to_string());
    assert_eq!(for_a["excerpt"], "The party met in a tavern.");
    let _ = a;
}

#[tokio::test]
async fn your_character_is_a_visible_player_character_naming_you() {
    let world = World::new().await;
    let (a, b) = (world.a.id, world.b.id);
    let open = world.universe("Open", everyone()).await;
    let pc = |player: Uuid, account_audience: Value| {
        json!({"quickFacts": {
            "characterType": {"value": {"key": "playerCharacter"}},
            "playerAccount": {"value": player, "audience": account_audience},
        }})
    };
    let mine = world
        .typed_page(open, "character", "Mira", everyone(), pc(a, everyone()), None)
        .await;
    world
        .typed_page(open, "character", "Tobin", everyone(), pc(b, everyone()), None)
        .await;
    // A character naming A where only B may see the account field is not A's to know about.
    world
        .typed_page(
            open,
            "character",
            "Changeling",
            everyone(),
            pc(a, only(&[b])),
            None,
        )
        .await;
    let characters = home(&world, &world.a).await["feed"]["yourCharacters"].clone();
    assert_eq!(
        characters,
        json!([{"id": mine, "title": "Mira", "slug": "mira", "kind": "character"}])
    );
}

#[tokio::test]
async fn the_dm_dashboard_lists_drafts_and_recent_edits() {
    let world = world_on_a_clock().await;
    let open = world.universe("Open", everyone()).await;
    let hidden = world.universe("Hidden", dm_only()).await;
    let published = world.page(open, "Published", everyone(), doc(vec![]), None).await;
    world.app.state.clock.advance(MINUTE);
    let draft = world.page(open, "Draft", dm_only(), doc(vec![]), None).await;
    world.app.state.clock.advance(MINUTE);
    let in_hidden = world.page(hidden, "Unseen", everyone(), doc(vec![]), None).await;
    let dashboard = home(&world, &world.dm).await["dashboard"].clone();
    let page_ids = |list: &Value| -> Vec<Uuid> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|item| item["page"]["id"].as_str().unwrap().parse().unwrap())
            .collect()
    };
    assert_eq!(page_ids(&dashboard["drafts"]), [in_hidden, draft]);
    assert_eq!(page_ids(&dashboard["recentEdits"]), [in_hidden, draft, published]);
    assert!(dashboard["recentEdits"][0]["updatedAt"].is_string());
    // Players get no dashboard, whatever they ask.
    assert!(home(&world, &world.a).await.get("dashboard").is_none());
}

#[tokio::test]
async fn players_see_when_what_they_can_see_last_changed() {
    let world = world_on_a_clock().await;
    let (a, b) = (world.a.id, world.b.id);
    let open = world.universe("Open", everyone()).await;
    let page = world
        .page(
            open,
            "Tavern",
            everyone(),
            doc(vec![paragraph("open"), secret(only(&[a]), "for a")]),
            None,
        )
        .await;
    let updated = |actor: &Actor| {
        let world = &world;
        let cookie = actor.cookie.clone();
        async move { world.view(page, &cookie).await.unwrap()["updatedAt"].clone() }
    };
    let a_before = updated(&world.a).await;
    let b_before = updated(&world.b).await;
    assert!(a_before.is_string() && b_before.is_string());

    // A's block changes: only A's time moves.
    world.app.state.clock.advance(MINUTE);
    world
        .update_page(
            page,
            json!({"body": doc(vec![paragraph("open"), secret(only(&[a]), "for a, changed")])}),
        )
        .await;
    world.app.drain().await;
    assert_ne!(updated(&world.a).await, a_before);
    assert_eq!(updated(&world.b).await, b_before);

    // A visible edit moves both; DM-only details (tags) move neither.
    world.app.state.clock.advance(MINUTE);
    world.update_page(page, json!({"title": "The tavern"})).await;
    let (a_now, b_now) = (updated(&world.a).await, updated(&world.b).await);
    assert_ne!(b_now, b_before);
    world.app.state.clock.advance(MINUTE);
    world.update_page(page, json!({"tags": ["dm only tag"]})).await;
    world.app.drain().await;
    assert_eq!(updated(&world.a).await, a_now);
    assert_eq!(updated(&world.b).await, b_now);
    let _ = b;
}

/// Unix milliseconds of an `updatedAt`.
fn at_ms(value: &Value) -> i64 {
    let text = value.as_str().unwrap_or_else(|| panic!("no time in {value}"));
    let at = time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).unwrap();
    i64::try_from(at.unix_timestamp_nanos() / 1_000_000).unwrap()
}

/// What the background job derives is stamped with the time of the event that queued it (ADR-123):
/// one time for everything one event queued, however many steps the job takes and whenever it
/// runs, so the times can't be used to count the pages hidden from a player. A later edit the
/// player can't see then finds nothing stale, and moves nothing.
#[tokio::test]
async fn queued_changes_take_the_time_of_their_event() {
    let world = world_on_a_clock().await;
    let clock = &world.app.state.clock;
    world.app.state.derive.pause();

    // A hidden universe with more pages than one step of the job takes, a few of them for B.
    let realm = world.universe("Realm", dm_only()).await;
    let mut for_b = Vec::new();
    for index in 0..60 {
        let audience = if index % 7 == 0 { everyone() } else { dm_only() };
        let page = world
            .page(
                realm,
                &format!("Page {index}"),
                audience.clone(),
                doc(vec![]),
                None,
            )
            .await;
        if audience == everyone() {
            for_b.push(page);
        }
    }
    world.app.drain().await;
    clock.advance(MINUTE);
    let revealed = clock.now_ms();
    let response = world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/universes/{realm}"),
            Some(&world.dm.cookie),
            Some(json!({"audience": everyone()})),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    // The job runs later, in several steps.
    clock.advance(MINUTE);
    assert!(world.app.drain().await > 2 * 25);
    let feed = home(&world, &world.b).await["feed"]["newForYou"].clone();
    let items = feed.as_array().unwrap();
    assert_eq!(items.len(), for_b.len());
    for item in items {
        assert_eq!(at_ms(&item["updatedAt"]), revealed, "{item}");
    }
    for page in &for_b {
        let view = world.view(*page, &world.b.cookie).await.unwrap();
        assert_eq!(at_ms(&view["updatedAt"]), revealed, "page {page}");
    }

    // A queued refresh: a page B sees mentions one B can't; the DM reveals that one. The mention
    // turns into a link for B, stamped with the reveal, even though the job runs later.
    let open = world.universe("Open", everyone()).await;
    let hidden = world.page(open, "Hidden", dm_only(), doc(vec![]), None).await;
    let mentioning = world
        .page(
            open,
            "Mentioning",
            everyone(),
            doc(vec![common::mention(hidden, "a secret")]),
            None,
        )
        .await;
    world.app.drain().await;
    clock.advance(MINUTE);
    let shown = clock.now_ms();
    world.update_page(hidden, json!({"audience": everyone()})).await;
    clock.advance(MINUTE);
    world.app.drain().await;
    let view = world.view(mentioning, &world.b.cookie).await.unwrap();
    assert_eq!(at_ms(&view["updatedAt"]), shown);
    // Then an edit B can't see: nothing of B's moves.
    let home_before = home(&world, &world.b).await;
    clock.advance(MINUTE);
    world.update_page(mentioning, json!({"tags": ["dm notes"]})).await;
    world.app.drain().await;
    let view = world.view(mentioning, &world.b.cookie).await.unwrap();
    assert_eq!(at_ms(&view["updatedAt"]), shown);
    assert_eq!(home(&world, &world.b).await, home_before);
}

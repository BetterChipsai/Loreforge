//! Full-text search (SPEC §7, ADR-116–118): titles first, then text with snippets, from each
//! viewer's own index of their own projection. Hidden text is never found, narrowing applies in
//! the write that causes it (the background job paused), and `reindex` rebuilds everything.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{Actor, World, body_json, dm_only, doc, everyone, mention, only, paragraph, secret};
use serde_json::{Value, json};
use uuid::Uuid;

async fn search(world: &World, actor: &Actor, query: &str) -> Vec<Value> {
    search_uri(
        world,
        actor,
        &format!("/api/v1/search?mode=full&limit=50&q={}", encode(query)),
    )
    .await
}

async fn search_uri(world: &World, actor: &Actor, uri: &str) -> Vec<Value> {
    let response = world.app.get_as(uri, &actor.cookie).await;
    assert_eq!(response.status(), StatusCode::OK, "{uri}");
    body_json(response).await.as_array().unwrap().clone()
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn ids(hits: &[Value]) -> Vec<Uuid> {
    hits.iter()
        .map(|hit| hit["id"].as_str().unwrap().parse().unwrap())
        .collect()
}

fn found(hits: &[Value], page: Uuid) -> bool {
    ids(hits).contains(&page)
}

/// A viewer's full-text table, if they have one yet.
async fn fts_table(world: &World, actor: &Actor) -> Option<String> {
    let key = if actor.id == world.dm.id {
        "dm".to_owned()
    } else {
        actor.id.hyphenated().to_string()
    };
    let slot: Option<i64> = sqlx::query_scalar("SELECT slot FROM search_slots WHERE viewer_key = ?")
        .bind(key)
        .fetch_optional(&world.app.db.reader)
        .await
        .unwrap();
    slot.map(|slot| format!("search_{slot}"))
}

/// How many documents the viewer's own table holds for a page: what feeds their ranking (ADR-038).
async fn documents_of(world: &World, actor: &Actor, page: Uuid) -> i64 {
    let Some(table) = fts_table(world, actor).await else {
        return 0;
    };
    let reader = &world.app.db.reader;
    let seq: i64 = sqlx::query_scalar("SELECT seq FROM pages WHERE id = ?")
        .bind(page)
        .fetch_one(reader)
        .await
        .unwrap();
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM {table} WHERE rowid = ?"
    )))
    .bind(seq)
    .fetch_one(reader)
    .await
    .unwrap()
}

/// How many documents in the viewer's own table hold a word, whatever page they belong to.
async fn documents_with(world: &World, actor: &Actor, word: &str) -> i64 {
    let Some(table) = fts_table(world, actor).await else {
        return 0;
    };
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM {table} WHERE {table} MATCH ?"
    )))
    .bind(format!("\"{word}\""))
    .fetch_one(&world.app.db.reader)
    .await
    .unwrap()
}

#[tokio::test]
async fn full_text_finds_titles_first_then_text_with_snippets() {
    let world = World::new().await;
    let open = world.universe("Aldermoor", everyone()).await;
    let titled = world
        .page(open, "The lighthouse keeper", everyone(), doc(vec![]), None)
        .await;
    let texted = world
        .page(
            open,
            "Harbour",
            everyone(),
            doc(vec![paragraph("Ships steer by the lighthouse on the cliffs.")]),
            None,
        )
        .await;

    let hits = search(&world, &world.a, "lighthouse").await;
    assert_eq!(ids(&hits), [titled, texted]);
    assert!(hits[0].get("snippet").is_none(), "title hits carry no snippet");
    let snippet = hits[1]["snippet"].as_str().unwrap();
    assert!(
        snippet.contains("\u{E000}lighthouse\u{E001}"),
        "the matched word is marked: {snippet}"
    );

    // Prefixes of the last word, accents and case don't matter; every word must match.
    assert_eq!(ids(&search(&world, &world.a, "CLIFF").await), [texted]);
    assert_eq!(ids(&search(&world, &world.a, "ships cliffs").await), [texted]);
    assert!(search(&world, &world.a, "ships mountains").await.is_empty());
    let accented = world
        .page(
            open,
            "Notes",
            everyone(),
            doc(vec![paragraph("Crème brûlée in Ærøskøbing")]),
            None,
        )
        .await;
    assert_eq!(ids(&search(&world, &world.a, "creme brulee").await), [accented]);

    // `mode=titles` (the mention picker) never looks at text.
    let titles = search_uri(&world, &world.a, "/api/v1/search?q=lighthouse").await;
    assert_eq!(ids(&titles), [titled]);
}

#[tokio::test]
async fn what_a_viewer_cannot_see_is_never_found() {
    let world = World::new().await;
    let (a, b) = (world.a.id, world.b.id);
    let open = world.universe("Open", everyone()).await;
    let hidden = world.universe("Hidden", dm_only()).await;
    let page = world
        .page(
            open,
            "Tavern",
            everyone(),
            doc(vec![
                paragraph("zqopenwordzq"),
                secret(only(&[a]), "zqforazq"),
                secret(dm_only(), "zqfordmzq"),
            ]),
            None,
        )
        .await;
    let for_a = world
        .page(open, "Diary", only(&[a]), doc(vec![paragraph("zqdiaryzq")]), None)
        .await;
    let in_hidden = world
        .page(
            hidden,
            "Vault",
            everyone(),
            doc(vec![paragraph("zqvaultzq")]),
            None,
        )
        .await;
    let trashed = world
        .page(open, "Old", everyone(), doc(vec![paragraph("zqtrashedzq")]), None)
        .await;
    world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{trashed}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    world.app.drain().await;

    for (actor, word, expected) in [
        (&world.a, "zqopenwordzq", Some(page)),
        (&world.b, "zqopenwordzq", Some(page)),
        (&world.a, "zqforazq", Some(page)),
        (&world.b, "zqforazq", None),
        (&world.a, "zqfordmzq", None),
        (&world.dm, "zqfordmzq", Some(page)),
        (&world.a, "zqdiaryzq", Some(for_a)),
        (&world.b, "zqdiaryzq", None),
        (&world.a, "zqvaultzq", None),
        (&world.dm, "zqvaultzq", Some(in_hidden)),
        (&world.dm, "zqtrashedzq", None),
    ] {
        let hits = search(&world, actor, word).await;
        assert_eq!(
            ids(&hits),
            expected.into_iter().collect::<Vec<_>>(),
            "{} {word}",
            actor.username
        );
        // A snippet only ever shows what the viewer may see.
        let text = serde_json::to_string(&hits).unwrap();
        if actor.id == b {
            assert!(
                !text.contains("zqforazq") && !text.contains("zqfordmzq"),
                "{text}"
            );
        }
    }
    // Viewing as A finds what A finds.
    let response = world
        .app
        .call_viewing_as(
            Method::GET,
            "/api/v1/search?mode=full&q=zqforazq",
            Some(&world.dm.cookie),
            &a.to_string(),
            None,
        )
        .await;
    assert_eq!(ids(body_json(response).await.as_array().unwrap()), [page]);
    let response = world
        .app
        .call_viewing_as(
            Method::GET,
            "/api/v1/search?mode=full&q=zqfordmzq",
            Some(&world.dm.cookie),
            &a.to_string(),
            None,
        )
        .await;
    assert!(body_json(response).await.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn filters_by_kind_and_universe_apply_to_text_hits() {
    let world = World::new().await;
    let north = world.universe("North", everyone()).await;
    let south = world.universe("South", everyone()).await;
    let article = world
        .page(
            north,
            "Article",
            everyone(),
            doc(vec![paragraph("zqsharedzq")]),
            None,
        )
        .await;
    let other = world
        .page(
            south,
            "Elsewhere",
            everyone(),
            doc(vec![paragraph("zqsharedzq")]),
            None,
        )
        .await;
    let character = world
        .typed_page(
            north,
            "character",
            "Hero",
            everyone(),
            json!({"personality": {"motivation": {"value": doc(vec![paragraph("zqsharedzq")])}}}),
            None,
        )
        .await;
    let mut all = ids(&search(&world, &world.a, "zqsharedzq").await);
    all.sort();
    let mut expected = vec![article, other, character];
    expected.sort();
    assert_eq!(all, expected);
    let in_north = search_uri(
        &world,
        &world.a,
        &format!("/api/v1/search?mode=full&q=zqsharedzq&universe={north}"),
    )
    .await;
    assert_eq!(ids(&in_north).len(), 2);
    assert!(!found(&in_north, other));
    let characters = search_uri(
        &world,
        &world.a,
        "/api/v1/search?mode=full&q=zqsharedzq&kind=character",
    )
    .await;
    assert_eq!(ids(&characters), [character]);
    let limited = search_uri(&world, &world.a, "/api/v1/search?mode=full&q=zqsharedzq&limit=1").await;
    assert_eq!(limited.len(), 1);
}

#[tokio::test]
async fn query_syntax_is_never_read_as_fts_syntax() {
    let world = World::new().await;
    let open = world.universe("Open", everyone()).await;
    world
        .page(
            open,
            "Plain",
            everyone(),
            doc(vec![paragraph("near or and not")]),
            None,
        )
        .await;
    for query in [
        "\"",
        "*",
        "a*b",
        "NEAR(a b)",
        "title:x",
        "^start",
        "(",
        ")",
        "-",
        "+",
        "OR",
        "AND NOT",
        "\"unclosed",
        "{x}",
        "a:b:c",
        "\u{E000}",
        "''",
        "%",
        "…",
    ] {
        let uri = format!("/api/v1/search?mode=full&q={}", encode(query));
        let response = world.app.get_as(&uri, &world.a.cookie).await;
        assert_eq!(response.status(), StatusCode::OK, "{query}");
    }
    // Words that are operators in FTS5 are just words.
    assert_eq!(search(&world, &world.a, "near or").await.len(), 1);
}

#[tokio::test]
async fn relation_text_is_found_only_where_the_relation_is_visible() {
    let world = World::new().await;
    let open = world.universe("Open", everyone()).await;
    let elsewhere = world.universe("Elsewhere", everyone()).await;
    let hero = world
        .typed_page(open, "character", "Hero", everyone(), json!({}), None)
        .await;
    let rival = world
        .typed_page(elsewhere, "character", "Rival", everyone(), json!({}), None)
        .await;
    world
        .relation(
            json!({"sourcePageId": hero, "targetPageId": rival, "kind": "rivalOf",
                         "descriptor": "zqoldgrudgezq", "audience": everyone()}),
        )
        .await;
    assert_eq!(ids(&search(&world, &world.b, "zqoldgrudgezq").await).len(), 2);

    // Hiding the other universe from B hides the relation on Hero at once, job or not.
    world.app.state.derive.pause();
    world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/universes/{elsewhere}"),
            Some(&world.dm.cookie),
            Some(json!({"audience": only(&[world.a.id])})),
        )
        .await;
    assert!(search(&world, &world.b, "zqoldgrudgezq").await.is_empty());
    assert_eq!(ids(&search(&world, &world.a, "zqoldgrudgezq").await).len(), 2);
    // Gone from B's own table, not just filtered out: it would still sway B's ranking.
    assert_eq!(documents_of(&world, &world.b, rival).await, 0);
    assert_eq!(documents_with(&world, &world.b, "zqoldgrudgezq").await, 0);

    // Widening comes back through the job.
    world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/universes/{elsewhere}"),
            Some(&world.dm.cookie),
            Some(json!({"audience": everyone()})),
        )
        .await;
    world.app.drain().await;
    assert_eq!(ids(&search(&world, &world.b, "zqoldgrudgezq").await).len(), 2);

    // Narrowing the other page hides the relation on Hero at once too.
    world
        .update_page(rival, json!({"audience": only(&[world.a.id])}))
        .await;
    assert!(search(&world, &world.b, "zqoldgrudgezq").await.is_empty());
    assert_eq!(documents_of(&world, &world.b, rival).await, 0);
    assert_eq!(documents_with(&world, &world.b, "zqoldgrudgezq").await, 0);
}

const MINUTE: i64 = 60_000;

/// Unix milliseconds of the `updatedAt` a viewer gets for a page: when what they can see of it
/// last changed.
async fn changed_at(world: &World, actor: &Actor, page: Uuid) -> i64 {
    let view = world.view(page, &actor.cookie).await.unwrap();
    let text = view["updatedAt"]
        .as_str()
        .unwrap_or_else(|| panic!("no updatedAt in {view}"));
    let at = time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).unwrap();
    i64::try_from(at.unix_timestamp_nanos() / 1_000_000).unwrap()
}

/// The pages a viewer finds by a word, in id order.
async fn finds(world: &World, actor: &Actor, word: &str) -> Vec<Uuid> {
    let mut found = ids(&search(world, actor, word).await);
    found.sort();
    found
}

fn sorted(mut pages: Vec<Uuid>) -> Vec<Uuid> {
    pages.sort();
    pages
}

/// Changes a relation as the DM, based on its current version as seen from `page`.
async fn patch_relation(world: &World, page: Uuid, id: Uuid, mut change: Value) -> StatusCode {
    let view = world.view(page, &world.dm.cookie).await.unwrap();
    change["version"] = view["relations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|relation| relation["id"] == json!(id))
        .unwrap()["dm"]["version"]
        .clone();
    world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/relations/{id}"),
            Some(&world.dm.cookie),
            Some(change),
        )
        .await
        .status()
}

/// A relation's text (descriptor, notes, custom labels) is in the search document of both its
/// pages. Narrowing the relation, one of its notes, or deleting it takes that text out of the
/// viewer's own index in the same write, with the job paused (ADR-019, ADR-117); `updatedAt` moves
/// for exactly the viewers whose view of the pages changed.
#[tokio::test]
async fn narrowing_or_deleting_a_relation_takes_its_text_out_at_once() {
    let world = World::new().await;
    let clock = &world.app.state.clock;
    clock.set(1_800_000_000_000);
    let a = world.a.id;
    let open = world.universe("Open", everyone()).await;
    let character = |title: &'static str| {
        let world = &world;
        async move {
            world
                .typed_page(open, "character", title, everyone(), json!({}), None)
                .await
        }
    };
    let (hero, rival) = (character("Hero").await, character("Rival").await);
    let (mara, friend) = (character("Mara").await, character("Friend").await);
    let (knight, lord) = (character("Knight").await, character("Lord").await);
    let rivalry = world
        .relation(
            json!({"sourcePageId": hero, "targetPageId": rival, "kind": "rivalOf",
                         "descriptor": "zqgrudgezq", "audience": everyone()}),
        )
        .await;
    let bond = world
        .relation(
            json!({"sourcePageId": mara, "targetPageId": friend, "kind": "friendOf",
                         "notes": {"reason": {"value": "zqreasonzq"}}, "audience": everyone()}),
        )
        .await;
    let oath = world
        .relation(
            json!({"sourcePageId": knight, "targetPageId": lord, "kind": "custom",
                         "customLabel": "zqsworntozq", "customInverse": "zqguardedbyzq",
                         "audience": everyone()}),
        )
        .await;
    world.app.drain().await;
    for (word, pages) in [
        ("zqgrudgezq", vec![hero, rival]),
        ("zqreasonzq", vec![mara, friend]),
        // Each end reads a custom relation by its own label.
        ("zqsworntozq", vec![knight]),
        ("zqguardedbyzq", vec![lord]),
    ] {
        assert_eq!(finds(&world, &world.b, word).await, sorted(pages), "{word}");
    }
    world.app.state.derive.pause();

    // (a) The relation narrows to A.
    let a_before = changed_at(&world, &world.a, rival).await;
    clock.advance(MINUTE);
    let now = clock.now_ms();
    assert_eq!(
        patch_relation(&world, hero, rivalry, json!({"audience": only(&[a])})).await,
        StatusCode::OK
    );
    assert!(search(&world, &world.b, "zqgrudgezq").await.is_empty());
    assert_eq!(documents_with(&world, &world.b, "zqgrudgezq").await, 0);
    assert_eq!(
        finds(&world, &world.a, "zqgrudgezq").await,
        sorted(vec![hero, rival])
    );
    for page in [hero, rival] {
        assert_eq!(changed_at(&world, &world.b, page).await, now, "B's view changed");
    }
    assert_eq!(changed_at(&world, &world.a, rival).await, a_before, "A's didn't");

    // (b) One of its notes narrows to A; the relation stays for everyone.
    let a_before = changed_at(&world, &world.a, friend).await;
    clock.advance(MINUTE);
    let now = clock.now_ms();
    assert_eq!(
        patch_relation(
            &world,
            mara,
            bond,
            json!({"notes": {"reason": {"value": "zqreasonzq", "audience": only(&[a])}}})
        )
        .await,
        StatusCode::OK
    );
    assert!(search(&world, &world.b, "zqreasonzq").await.is_empty());
    assert_eq!(documents_with(&world, &world.b, "zqreasonzq").await, 0);
    assert_eq!(
        finds(&world, &world.a, "zqreasonzq").await,
        sorted(vec![mara, friend])
    );
    for page in [mara, friend] {
        assert_eq!(changed_at(&world, &world.b, page).await, now, "B's view changed");
    }
    assert_eq!(changed_at(&world, &world.a, friend).await, a_before, "A's didn't");

    // (c) The relation is deleted: its labels go from everyone's index.
    clock.advance(MINUTE);
    let now = clock.now_ms();
    let deleted = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/relations/{oath}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    for actor in [&world.dm, &world.a, &world.b] {
        for word in ["zqsworntozq", "zqguardedbyzq"] {
            assert!(search(&world, actor, word).await.is_empty(), "{word}");
            assert_eq!(documents_with(&world, actor, word).await, 0, "{word}");
        }
    }
    for actor in [&world.a, &world.b] {
        for page in [knight, lord] {
            assert_eq!(changed_at(&world, actor, page).await, now);
        }
    }
}

/// A sheet section can gate the relations it shows (ADR-023), and the relation's text sits in the
/// other page's search document too. Narrowing or closing that gate takes the text out of that
/// document in the same write, with the job paused: a session's "session" section gates the
/// characters it features, and a deity's Divine section (open only while `characterType` says
/// deity, for whoever may see that field) gates its worshippers.
#[tokio::test]
async fn narrowing_a_relation_gate_takes_its_text_out_at_once() {
    let world = World::new().await;
    let clock = &world.app.state.clock;
    clock.set(1_800_000_000_000);
    let a = world.a.id;
    let open = world.universe("Open", everyone()).await;
    let aldric = world
        .typed_page(open, "character", "Aldric", everyone(), json!({}), None)
        .await;
    let session = world
        .typed_page(
            open,
            "sessionLog",
            "Session 5",
            everyone(),
            json!({"session": {"number": {"value": 5}}}),
            None,
        )
        .await;
    world
        .relation(
            json!({"sourcePageId": session, "targetPageId": aldric, "kind": "featuresCharacter",
                         "descriptor": "zqcrownzq", "audience": everyone()}),
        )
        .await;
    let deity = |audience: Value| json!({"quickFacts": {"characterType": {"value": {"key": "deity"}, "audience": audience}}});
    let pale = world
        .typed_page(
            open,
            "character",
            "The Pale Lady",
            everyone(),
            deity(everyone()),
            None,
        )
        .await;
    let brannoc = world
        .typed_page(open, "character", "Brannoc", everyone(), json!({}), None)
        .await;
    world
        .relation(
            json!({"sourcePageId": brannoc, "targetPageId": pale, "kind": "worships",
                         "descriptor": "zqdevotionzq", "audience": everyone()}),
        )
        .await;
    world.app.drain().await;
    assert_eq!(
        finds(&world, &world.b, "zqcrownzq").await,
        sorted(vec![aldric, session])
    );
    assert_eq!(
        finds(&world, &world.b, "zqdevotionzq").await,
        sorted(vec![brannoc, pale])
    );
    world.app.state.derive.pause();

    // (d) The session's "session" section narrows to A: the character it features is derived
    // again in that write.
    let a_before = changed_at(&world, &world.a, aldric).await;
    clock.advance(MINUTE);
    let now = clock.now_ms();
    let narrowed = json!({"session": {"audience": only(&[a]), "number": {"value": 5}}});
    assert_eq!(
        world
            .update_page(session, json!({"sheet": narrowed}))
            .await
            .status(),
        StatusCode::OK
    );
    assert!(search(&world, &world.b, "zqcrownzq").await.is_empty());
    assert_eq!(documents_with(&world, &world.b, "zqcrownzq").await, 0);
    assert_eq!(
        finds(&world, &world.a, "zqcrownzq").await,
        sorted(vec![aldric, session])
    );
    assert_eq!(
        changed_at(&world, &world.b, aldric).await,
        now,
        "B's view changed"
    );
    assert_eq!(changed_at(&world, &world.a, aldric).await, a_before, "A's didn't");

    // (e) The deity's `characterType` narrows to A, which narrows Divine to A...
    let a_before = changed_at(&world, &world.a, brannoc).await;
    clock.advance(MINUTE);
    let now = clock.now_ms();
    assert_eq!(
        world
            .update_page(pale, json!({"sheet": deity(only(&[a]))}))
            .await
            .status(),
        StatusCode::OK
    );
    assert!(search(&world, &world.b, "zqdevotionzq").await.is_empty());
    assert_eq!(documents_with(&world, &world.b, "zqdevotionzq").await, 0);
    assert_eq!(
        finds(&world, &world.a, "zqdevotionzq").await,
        sorted(vec![brannoc, pale])
    );
    assert_eq!(
        changed_at(&world, &world.b, brannoc).await,
        now,
        "B's view changed"
    );
    assert_eq!(
        changed_at(&world, &world.a, brannoc).await,
        a_before,
        "A's didn't"
    );

    // ...and then the deity becomes an NPC, which closes Divine for every player.
    let b_before = changed_at(&world, &world.b, brannoc).await;
    clock.advance(MINUTE);
    let now = clock.now_ms();
    let npc = json!({"quickFacts": {"characterType": {"value": {"key": "npc"}}}});
    assert_eq!(
        world.update_page(pale, json!({"sheet": npc})).await.status(),
        StatusCode::OK
    );
    for actor in [&world.a, &world.b] {
        assert!(search(&world, actor, "zqdevotionzq").await.is_empty());
        assert_eq!(documents_with(&world, actor, "zqdevotionzq").await, 0);
    }
    assert_eq!(
        finds(&world, &world.dm, "zqdevotionzq").await,
        sorted(vec![brannoc, pale])
    );
    assert_eq!(
        changed_at(&world, &world.a, brannoc).await,
        now,
        "A's view changed now"
    );
    assert_eq!(
        changed_at(&world, &world.b, brannoc).await,
        b_before,
        "B's didn't: B lost the relation before"
    );
}

#[tokio::test]
async fn narrowing_applies_in_the_write_that_causes_it() {
    let world = World::new().await;
    let (a, b) = (world.a.id, world.b.id);
    let open = world.universe("Open", everyone()).await;
    let page = world
        .page(
            open,
            "Tavern",
            everyone(),
            doc(vec![secret(only(&[a, b]), "zqsharedsecretzq")]),
            None,
        )
        .await;
    let other = world
        .page(
            open,
            "Stables",
            everyone(),
            doc(vec![paragraph("zqstableszq")]),
            None,
        )
        .await;
    world.app.drain().await;
    assert!(found(&search(&world, &world.b, "zqsharedsecretzq").await, page));
    world.app.state.derive.pause();

    // The block narrows to A.
    world
        .update_page(
            page,
            json!({"body": doc(vec![secret(only(&[a]), "zqsharedsecretzq")])}),
        )
        .await;
    assert!(search(&world, &world.b, "zqsharedsecretzq").await.is_empty());
    assert!(found(&search(&world, &world.a, "zqsharedsecretzq").await, page));
    // Each step leaves nothing hidden in B's own table either: it would still sway B's ranking.
    assert_eq!(documents_with(&world, &world.b, "zqsharedsecretzq").await, 0);

    // The page narrows to A.
    world.update_page(other, json!({"audience": only(&[a])})).await;
    assert!(search(&world, &world.b, "zqstableszq").await.is_empty());
    assert_eq!(documents_of(&world, &world.b, other).await, 0);
    assert_eq!(documents_of(&world, &world.a, other).await, 1);

    // The universe narrows to A.
    let third = world
        .page(open, "Mill", everyone(), doc(vec![paragraph("zqmillzq")]), None)
        .await;
    assert!(found(&search(&world, &world.b, "zqmillzq").await, third));
    world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/universes/{open}"),
            Some(&world.dm.cookie),
            Some(json!({"audience": only(&[a])})),
        )
        .await;
    assert!(search(&world, &world.b, "zqmillzq").await.is_empty());
    assert!(found(&search(&world, &world.a, "zqmillzq").await, third));
    for gone in [page, other, third] {
        assert_eq!(documents_of(&world, &world.b, gone).await, 0);
    }

    // The trash hides it from everyone, DMs included.
    world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{third}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert!(search(&world, &world.a, "zqmillzq").await.is_empty());
    assert!(search(&world, &world.dm, "zqmillzq").await.is_empty());
    assert_eq!(documents_of(&world, &world.a, third).await, 0);
    assert_eq!(documents_of(&world, &world.dm, third).await, 0);
    // Restoring brings it back at once.
    world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/trash/{third}/restore"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert!(found(&search(&world, &world.a, "zqmillzq").await, third));

    // Nothing for B is left behind in B's index for pages B can't see.
    let key = b.hyphenated().to_string();
    let rows: Vec<i64> = sqlx::query_scalar(
        "SELECT p.seq FROM viewer_page_state s JOIN pages p ON p.seq = s.page_seq \
         WHERE s.viewer_key = ? AND p.audience_kind <> 'all'",
    )
    .bind(&key)
    .fetch_all(&world.app.db.reader)
    .await
    .unwrap();
    assert!(
        rows.is_empty(),
        "B keeps state rows of pages B can't see: {rows:?}"
    );
}

#[tokio::test]
async fn deactivation_and_role_changes_apply_at_once_and_reactivation_rebuilds() {
    let world = World::new().await;
    let open = world.universe("Open", everyone()).await;
    let page = world
        .page(
            open,
            "Tavern",
            everyone(),
            doc(vec![paragraph("zqtavernzq")]),
            None,
        )
        .await;
    world.app.drain().await;
    let key = world.b.id.hyphenated().to_string();
    let count = |key: String| {
        let reader = world.app.db.reader.clone();
        async move {
            let states: i64 =
                sqlx::query_scalar("SELECT count(*) FROM viewer_page_state WHERE viewer_key = ?")
                    .bind(&key)
                    .fetch_one(&reader)
                    .await
                    .unwrap();
            let slots: i64 = sqlx::query_scalar("SELECT count(*) FROM search_slots WHERE viewer_key = ?")
                .bind(&key)
                .fetch_one(&reader)
                .await
                .unwrap();
            (states, slots)
        }
    };
    assert_eq!(count(key.clone()).await, (1, 1));

    world.app.state.derive.pause();
    let deactivated = world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/deactivate", world.b.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(deactivated.status(), StatusCode::OK);
    assert_eq!(
        count(key.clone()).await,
        (0, 0),
        "a deactivated player's rows go at once"
    );

    world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/reactivate", world.b.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    world.app.drain().await;
    assert_eq!(count(key.clone()).await, (1, 1), "the job rebuilds them");
    let b = Actor::from_sign_in(world.app.login("player-b", common::PASSWORD).await, "player-b").await;
    assert_eq!(ids(&search(&world, &b, "zqtavernzq").await), [page]);

    // A promoted player reads as a DM; their player rows go. Demoted again, they are rebuilt.
    world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", world.b.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(count(key.clone()).await, (0, 0));
    world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/demote", world.b.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(count(key.clone()).await, (0, 0));
    world.app.drain().await;
    assert_eq!(count(key).await, (1, 1));
}

#[tokio::test]
async fn reindex_rebuilds_every_index_and_keeps_change_times() {
    let world = World::new().await;
    let (a, b) = (world.a.id, world.b.id);
    let open = world.universe("Open", everyone()).await;
    let page = world
        .page(
            open,
            "Tavern",
            everyone(),
            doc(vec![paragraph("zqtavernzq"), secret(only(&[a]), "zqforazq")]),
            None,
        )
        .await;
    let mentioning = world
        .page(
            open,
            "Notes",
            everyone(),
            doc(vec![mention(page, "the tavern")]),
            None,
        )
        .await;
    world.app.drain().await;
    let before = world.view(page, &world.a.cookie).await.unwrap()["updatedAt"].clone();
    assert!(before.is_string());

    // A stray row in B's index (as a bug might leave one) and a missing one in A's.
    let slot = |key: String| {
        let reader = world.app.db.reader.clone();
        async move {
            let slot: i64 = sqlx::query_scalar("SELECT slot FROM search_slots WHERE viewer_key = ?")
                .bind(key)
                .fetch_one(&reader)
                .await
                .unwrap();
            slot
        }
    };
    let b_slot = slot(b.hyphenated().to_string()).await;
    let a_slot = slot(a.hyphenated().to_string()).await;
    let seq: i64 = sqlx::query_scalar("SELECT seq FROM pages WHERE id = ?")
        .bind(page)
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap();
    let mut conn = world.app.db.writer.acquire().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE search_{b_slot} SET body = 'zqforazq' WHERE rowid = {seq}"
    )))
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM search_{a_slot}")))
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);
    assert!(found(&search(&world, &world.b, "zqforazq").await, page));
    assert!(search(&world, &world.a, "zqtavernzq").await.is_empty());

    let clock = world.app.state.clock.clone();
    let pages = loreforge_server::services::derive::reindex(&world.app.db, || clock.now_ms())
        .await
        .unwrap();
    assert_eq!(pages, 2);
    assert!(search(&world, &world.b, "zqforazq").await.is_empty());
    assert_eq!(ids(&search(&world, &world.a, "zqforazq").await), [page]);
    assert_eq!(ids(&search(&world, &world.b, "tavern").await), [page, mentioning]);
    // Nothing visible changed, so neither did `updatedAt`.
    let after = world.view(page, &world.a.cookie).await.unwrap()["updatedAt"].clone();
    assert_eq!(before, after);
}

#[tokio::test]
async fn a_page_that_cannot_be_derived_never_blocks_the_others() {
    let world = World::new().await;
    let open = world.universe("Open", everyone()).await;
    let first = world
        .page(open, "First", everyone(), doc(vec![paragraph("zqfirstzq")]), None)
        .await;
    let broken = world
        .page(
            open,
            "Broken",
            everyone(),
            doc(vec![paragraph("zqbrokenzq")]),
            None,
        )
        .await;
    let last = world
        .page(open, "Last", everyone(), doc(vec![paragraph("zqlastzq")]), None)
        .await;
    world.app.drain().await;
    world.app.state.derive.pause();

    // A stored body that no longer reads back, every index emptied, and every page queued.
    let mut conn = world.app.db.writer.acquire().await.unwrap();
    sqlx::query(r#"UPDATE pages SET body = '{"type":"doc","content":[{"type":"script"}]}' WHERE id = ?"#)
        .bind(broken)
        .execute(&mut *conn)
        .await
        .unwrap();
    let slots: Vec<i64> = sqlx::query_scalar("SELECT slot FROM search_slots")
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    for slot in slots {
        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM search_{slot}")))
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO derive_queue (page_seq, queued_at) SELECT seq, 0 FROM pages WHERE true")
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);

    world.app.drain().await;
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM derive_queue")
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap();
    assert_eq!(queued, 0, "the broken page left the queue");
    assert_eq!(ids(&search(&world, &world.b, "zqfirstzq").await), [first]);
    assert_eq!(ids(&search(&world, &world.b, "zqlastzq").await), [last]);
    // The broken page is hidden from search and feeds (nothing derived), never shown stale.
    assert!(search(&world, &world.b, "zqbrokenzq").await.is_empty());
    let states: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM viewer_page_state s JOIN pages p ON p.seq = s.page_seq WHERE p.id = ?",
    )
    .bind(broken)
    .fetch_one(&world.app.db.reader)
    .await
    .unwrap();
    assert_eq!(states, 0);
}

#[tokio::test]
async fn a_page_that_cannot_be_derived_can_still_be_trashed_and_purged() {
    let world = World::new().await;
    let open = world.universe("Open", everyone()).await;
    let broken = world
        .page(
            open,
            "Broken",
            everyone(),
            doc(vec![paragraph("zqbrokenzq")]),
            None,
        )
        .await;
    world.app.drain().await;
    // A stored body that no longer reads back (an allowlist tightened in an upgrade, say).
    let mut conn = world.app.db.writer.acquire().await.unwrap();
    sqlx::query(r#"UPDATE pages SET body = '{"type":"doc","content":[{"type":"script"}]}' WHERE id = ?"#)
        .bind(broken)
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);

    let trashed = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{broken}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(trashed.status(), StatusCode::NO_CONTENT);
    assert!(search(&world, &world.b, "zqbrokenzq").await.is_empty());
    assert_eq!(documents_of(&world, &world.b, broken).await, 0);
    let purged = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/trash/{broken}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(purged.status(), StatusCode::NO_CONTENT);
}

/// Curated values are stored as keys; search finds them by the names the app shows, in English
/// and German, wherever the viewer may see them (ADR-124).
#[tokio::test]
async fn options_and_relation_kinds_are_found_by_their_names_in_both_languages() {
    let world = World::new().await;
    let a = world.a.id;
    let open = world.universe("Open", everyone()).await;
    let goddess = world
        .typed_page(
            open,
            "character",
            "Selune",
            everyone(),
            json!({
                "quickFacts": {"characterType": {"value": {"key": "deity"}}},
                "personality": {"traits": {"value": [{"key": "brave"}], "audience": only(&[a])}},
            }),
            None,
        )
        .await;
    let master = world
        .typed_page(open, "character", "Old master", everyone(), json!({}), None)
        .await;
    let pupil = world
        .typed_page(open, "character", "Young one", everyone(), json!({}), None)
        .await;
    world
        .relation(
            json!({"sourcePageId": master, "targetPageId": pupil, "kind": "mentorOf",
                         "audience": everyone()}),
        )
        .await;
    world.app.drain().await;

    for (actor, query, expected) in [
        (&world.b, "deity", vec![goddess]),
        (&world.b, "Gottheit", vec![goddess]),
        (&world.a, "brave", vec![goddess]),
        (&world.a, "mutig", vec![goddess]),
        // Only A may see the traits.
        (&world.b, "brave", vec![]),
        (&world.b, "mutig", vec![]),
        // Each end reads the relation its own way.
        (&world.b, "mentor", vec![master]),
        (&world.b, "student", vec![pupil]),
        (&world.b, "Schüler", vec![pupil]),
    ] {
        assert_eq!(
            ids(&search(&world, actor, query).await),
            expected,
            "{} {query}",
            actor.username
        );
    }
}

/// "ß" and "ss" find each other in text as they do in titles; snippets keep the text as written.
#[tokio::test]
async fn eszett_and_ss_find_each_other() {
    let world = World::new().await;
    let open = world.universe("Open", everyone()).await;
    let written_eszett = world
        .page(
            open,
            "First",
            everyone(),
            doc(vec![paragraph("Die alte Straße führt zum Hafen.")]),
            None,
        )
        .await;
    let written_ss = world
        .page(
            open,
            "Second",
            everyone(),
            doc(vec![paragraph("Hinter der Strasse liegt der Markt.")]),
            None,
        )
        .await;
    let mut both = vec![written_eszett, written_ss];
    both.sort();
    for query in ["strasse", "Straße", "STRASSE", "straß", "strass"] {
        let mut found = ids(&search(&world, &world.a, query).await);
        found.sort();
        assert_eq!(found, both, "{query}");
    }
    for query in ["alte strasse", "Strasse alte", "straße hafen"] {
        assert_eq!(
            ids(&search(&world, &world.a, query).await),
            [written_eszett],
            "{query}"
        );
    }
    let hits = search(&world, &world.a, "strasse hafen").await;
    let snippet = hits[0]["snippet"].as_str().unwrap();
    assert!(snippet.contains("\u{E000}Straße\u{E001}"), "{snippet}");
}

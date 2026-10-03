//! Leak canary (SPEC §11). Unique sentinels are planted in every hideable slot (universes, page
//! titles, summaries, bodies, secret blocks and their labels, tags, the trash, revisions, account
//! data, hidden ids and slugs). Every GET operation in the OpenAPI document is then called as
//! each player and anonymously, with every id and a search per sentinel; no response status,
//! header or body may contain a sentinel the caller isn't entitled to.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::canary::{Fixture, Who, transcript};
use common::only;
use serde_json::json;

#[tokio::test]
async fn players_and_anonymous_callers_see_only_what_they_are_entitled_to() {
    let fixture = Fixture::new().await;
    for who in [Who::Anonymous, Who::PlayerA, Who::PlayerB] {
        let cookie = fixture.actor(who).map(|actor| actor.cookie.clone());
        let transcripts = fixture.transcripts(cookie.as_deref(), None).await;
        let found = fixture.leaks(who, &transcripts);
        assert!(found.is_empty(), "leaks: {found:#?}");
    }
}

#[tokio::test]
async fn the_canary_can_see_what_dms_see() {
    // Positive control: the same scan as a DM finds every planted sentinel, so the negative test
    // can't pass vacuously (for example because every endpoint errored).
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    let transcripts = fixture.transcripts(Some(&world.dm.cookie), None).await;
    let joined: String = transcripts.values().map(String::as_str).collect();
    assert!(
        !fixture.one_time.is_empty(),
        "the fixture records its one-time tokens"
    );
    for secret in &fixture.secrets {
        // One-time tokens are only ever shown at creation, even to DMs; a relation to a trashed
        // page is hidden from everyone until the page comes back (SPEC §5.1). Everything else
        // (numbers and real dates included) must reach the DM.
        if !fixture.one_time.contains(&secret.value) && !fixture.hidden_from_dms.contains(&secret.value) {
            assert!(joined.contains(&secret.value), "DM scan misses {}", secret.value);
        }
    }
    // Restoring the trashed page brings its relation back.
    world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/trash/{}/restore", fixture.ids.page_trashed),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    let open = transcript(
        world
            .app
            .get_as(
                &format!("/api/v1/pages/{}", fixture.ids.page_open),
                &world.dm.cookie,
            )
            .await,
    )
    .await;
    for value in &fixture.hidden_from_dms {
        assert!(
            open.contains(value.as_str()),
            "{value} doesn't come back with its page"
        );
    }
}

#[tokio::test]
async fn each_player_sees_their_own_secrets() {
    // Positive control for players: every sentinel a player is entitled to reaches them, so the
    // entitlement table can't pass by being too strict or by endpoints failing for players.
    let fixture = Fixture::new().await;
    for who in [Who::PlayerA, Who::PlayerB] {
        let cookie = fixture.actor(who).map(|actor| actor.cookie.clone());
        let joined: String = fixture
            .transcripts(cookie.as_deref(), None)
            .await
            .into_values()
            .collect();
        for secret in fixture
            .secrets
            .iter()
            .filter(|secret| secret.entitled.contains(&who))
        {
            assert!(
                joined.contains(&secret.value),
                "{who:?} should see {}",
                secret.value
            );
        }
    }
}

#[tokio::test]
async fn narrowing_a_universe_hides_it_at_once() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    // Narrowing never waits for the background job (ADR-019): it stays paused.
    world.app.state.derive.pause();
    world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/universes/{}", fixture.ids.universe_open),
            Some(&world.dm.cookie),
            Some(json!({"audience": only(&[world.a.id])})),
        )
        .await;
    let transcripts = fixture.transcripts(Some(&world.b.cookie), None).await;
    let joined: String = transcripts.values().map(String::as_str).collect();
    for gone in ["market square", "toll house", "zqsecretforbzq", "aldermoor"] {
        assert!(!joined.contains(gone), "B still sees {gone}");
    }
}

#[tokio::test]
async fn narrowing_a_secret_block_hides_it_at_once() {
    // B's block on the open page goes back to the DM; with the job paused, no response for B may
    // still carry it (search snippets, feed and page alike), and A's entitlements hold.
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    world.app.state.derive.pause();
    let page = fixture.ids.page_open;
    let open = common::body_json(
        world
            .app
            .get_as(&format!("/api/v1/pages/{page}"), &world.dm.cookie)
            .await,
    )
    .await;
    let mut blocks = open["body"]["content"].as_array().unwrap().clone();
    for block in &mut blocks {
        if block.to_string().contains("zqsecretforbzq") {
            block["attrs"]["audience"] = json!({"kind": "dm"});
        }
    }
    let response = world
        .update_page(page, json!({"body": {"type": "doc", "content": blocks}}))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let transcripts = fixture.transcripts(Some(&world.b.cookie), None).await;
    let joined: String = transcripts.values().map(String::as_str).collect();
    assert!(
        !joined.contains("zqsecretforbzq"),
        "B still finds their old secret"
    );
    let found = fixture.leaks(Who::PlayerB, &transcripts);
    assert!(found.is_empty(), "leaks: {found:#?}");
}

#[tokio::test]
async fn conditional_requests_reveal_nothing() {
    // A hidden object must answer 404 whatever the validators say, and never 304 (INV-4).
    let fixture = Fixture::new().await;
    let cookie = fixture.world.b.cookie.clone();
    for (_, uri) in fixture.get_requests() {
        let plain = fixture.request(&uri, Some(&cookie), None, None).await;
        let status = plain.status();
        let plain = transcript(plain).await;
        let conditional = fixture.request(&uri, Some(&cookie), None, Some("*")).await;
        if status == StatusCode::OK {
            assert_eq!(conditional.status(), StatusCode::NOT_MODIFIED, "{uri}");
        } else {
            assert_eq!(transcript(conditional).await, plain, "{uri}");
        }
    }
}

#[tokio::test]
async fn another_viewers_etags_match_only_identical_content() {
    // An ETag is a hash of the exact bytes a viewer receives (INV-4), so a DM's validator may
    // only produce a 304 for a player when the player's content is byte-identical.
    let fixture = Fixture::new().await;
    let dm = fixture.world.dm.cookie.clone();
    let player = fixture.world.b.cookie.clone();
    for (_, uri) in fixture.get_requests() {
        let dm_response = fixture.request(&uri, Some(&dm), None, None).await;
        let Some(etag) = dm_response
            .headers()
            .get("etag")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
        else {
            continue;
        };
        let dm_body = common::body_bytes(dm_response).await;
        let plain = fixture.request(&uri, Some(&player), None, None).await;
        let plain_status = plain.status();
        let plain_body = common::body_bytes(plain).await;
        let conditional = fixture.request(&uri, Some(&player), None, Some(&etag)).await;
        if conditional.status() == StatusCode::NOT_MODIFIED {
            assert_eq!(plain_status, StatusCode::OK, "{uri}");
            assert_eq!(
                plain_body, dm_body,
                "{uri}: a DM validator matched different content"
            );
        } else {
            assert_eq!(conditional.status(), plain_status, "{uri}");
        }
    }
}

#[tokio::test]
async fn the_home_screen_shows_planted_recaps_to_players_entitled_to_them() {
    // Positive control for the recap slots the guard counts as planted (`RecapView.excerpt` and
    // `RecapView.number`): a player's "Previously on…" carries sentinels they may see, so a recap
    // that showed hidden text or a hidden number would be caught by the leak scan.
    let fixture = Fixture::new().await;
    let mut excerpts = Vec::new();
    let mut numbers = Vec::new();
    for who in [Who::PlayerA, Who::PlayerB] {
        let actor = fixture.actor(who).unwrap();
        let home = common::body_json(
            fixture
                .request("/api/v1/home", Some(&actor.cookie), None, None)
                .await,
        )
        .await;
        let recap = &home["feed"]["previouslyOn"];
        let excerpt = recap["excerpt"].as_str().unwrap_or_default().to_lowercase();
        let number = recap["number"].to_string();
        for secret in fixture
            .secrets
            .iter()
            .filter(|secret| secret.entitled.contains(&who))
        {
            if excerpt.contains(&secret.value) {
                excerpts.push(format!("{who:?}: {}", secret.value));
            }
            if number == secret.value {
                numbers.push(format!("{who:?}: {}", secret.value));
            }
        }
    }
    assert!(
        !excerpts.is_empty(),
        "no recap excerpt carries a planted sentinel"
    );
    assert!(!numbers.is_empty(), "no recap number is a planted sentinel");
}

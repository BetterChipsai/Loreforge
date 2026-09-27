//! Leak canary (SPEC §11), M2 skeleton. Unique sentinel strings are planted in every slot a player
//! must not see; every GET operation in the OpenAPI document is then called as each player and
//! anonymously, and no response body or header may contain a sentinel. M3 extends the fixtures to
//! world content and adds the differential suites.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::Method;
use common::{Actor, World, body_bytes, body_json, token_from_url};
use loreforge_server::openapi;
use serde_json::json;
use uuid::Uuid;

/// Sentinels are single lowercase tokens, so matching is simple and case-insensitive.
const INVITE_PRESET: &str = "zqcanaryinvitepreset";
const PLAYER_B_NAME: &str = "zqcanaryplayerbname";

/// Who is looking. Entitlements are written out by hand per sentinel, independent of the code
/// under test, so a bug in the visibility logic cannot also bend the expectations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Viewer {
    Anonymous,
    PlayerA,
    PlayerB,
}

struct Secret {
    value: String,
    /// Viewers (besides DMs) entitled to see this value.
    entitled: &'static [Viewer],
}

struct Fixture {
    world: World,
    secrets: Vec<Secret>,
    /// Every id a path parameter could take, hidden or not.
    ids: Vec<Uuid>,
}

async fn fixture() -> Fixture {
    let world = World::new().await;
    let app = &world.app;

    let invite = body_json(
        app.post(
            "/api/v1/invites",
            Some(&world.dm.cookie),
            json!({"presetDisplayName": INVITE_PRESET}),
        )
        .await,
    )
    .await;
    let invite_id: Uuid = invite["invite"]["id"].as_str().unwrap().parse().unwrap();
    let invite_token = token_from_url(invite["url"].as_str().unwrap());

    app.call(
        Method::PATCH,
        &format!("/api/v1/users/{}", world.b.id),
        Some(&world.dm.cookie),
        Some(json!({"displayName": PLAYER_B_NAME})),
    )
    .await;

    let reset = body_json(
        app.call(
            Method::POST,
            &format!("/api/v1/users/{}/password-reset", world.b.id),
            Some(&world.dm.cookie),
            None,
        )
        .await,
    )
    .await;
    let reset_token = token_from_url(reset["url"].as_str().unwrap());

    let ids = vec![world.dm.id, world.a.id, world.b.id, invite_id, Uuid::now_v7()];
    Fixture {
        secrets: vec![
            Secret {
                value: INVITE_PRESET.to_owned(),
                entitled: &[],
            },
            // Player B sees their own name (GET /auth/me); nobody else without DM rights does.
            Secret {
                value: PLAYER_B_NAME.to_owned(),
                entitled: &[Viewer::PlayerB],
            },
            Secret {
                value: invite_token.to_lowercase(),
                entitled: &[],
            },
            Secret {
                value: reset_token.to_lowercase(),
                entitled: &[],
            },
        ],
        ids,
        world,
    }
}

fn get_paths() -> Vec<String> {
    let document = serde_json::to_value(openapi::document()).unwrap();
    document["paths"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, item)| item.get("get").is_some())
        .map(|(path, _)| path.clone())
        .collect()
}

/// Everything a client receives: status line, headers and body, lowercased.
async fn transcript(fixture: &Fixture, uri: &str, actor: Option<&Actor>) -> String {
    let response = fixture
        .world
        .app
        .call(Method::GET, uri, actor.map(|a| a.cookie.as_str()), None)
        .await;
    let mut text = format!("{}\n", response.status());
    for (name, value) in response.headers() {
        text.push_str(&format!("{name}: {}\n", value.to_str().unwrap_or("")));
    }
    text.push_str(&String::from_utf8_lossy(&body_bytes(response).await));
    text.to_lowercase()
}

async fn transcripts_for(fixture: &Fixture, actor: Option<&Actor>) -> Vec<(String, String)> {
    let mut all = Vec::new();
    for path in get_paths() {
        let uris: Vec<String> = if path.contains('{') {
            fixture
                .ids
                .iter()
                .map(|id| path.replace("{id}", &id.to_string()))
                .collect()
        } else {
            vec![path.clone()]
        };
        for uri in uris {
            let text = transcript(fixture, &uri, actor).await;
            all.push((uri, text));
        }
    }
    all
}

fn leaks(fixture: &Fixture, viewer: Viewer, transcripts: &[(String, String)]) -> Vec<String> {
    let mut found = Vec::new();
    for (uri, text) in transcripts {
        for secret in fixture
            .secrets
            .iter()
            .filter(|secret| !secret.entitled.contains(&viewer))
        {
            if text.contains(secret.value.as_str()) {
                found.push(format!("{viewer:?}: {uri} leaks {}", secret.value));
            }
        }
    }
    found
}

#[tokio::test]
async fn players_and_anonymous_callers_never_see_dm_only_account_data() {
    let fixture = fixture().await;
    for (viewer, actor) in [
        (Viewer::Anonymous, None),
        (Viewer::PlayerA, Some(&fixture.world.a)),
        (Viewer::PlayerB, Some(&fixture.world.b)),
    ] {
        let transcripts = transcripts_for(&fixture, actor).await;
        let found = leaks(&fixture, viewer, &transcripts);
        assert!(found.is_empty(), "leaks: {found:#?}");
    }
}

#[tokio::test]
async fn the_canary_can_see_what_dms_see() {
    // Positive control: the same scan as a DM finds the planted data, so the negative test above
    // cannot pass vacuously (for example because every endpoint errored).
    let fixture = fixture().await;
    let transcripts = transcripts_for(&fixture, Some(&fixture.world.dm)).await;
    let joined: String = transcripts.iter().map(|(_, text)| text.as_str()).collect();
    assert!(joined.contains(INVITE_PRESET));
    assert!(joined.contains(PLAYER_B_NAME));
}

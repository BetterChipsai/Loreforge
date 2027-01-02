//! The Discord recorder in the server (ADR-165), against the stand-in for Discord its own tests use:
//! who may use it, where the token goes, the way from the token to a recording and its files, and
//! how the switch, updates and the server's stop treat a recording that runs. What a recording
//! holds is tested in `crates/recorder`.

#![allow(clippy::unwrap_used)]

mod common;
#[path = "../../recorder/tests/fake/mod.rs"]
mod fake;

use std::path::PathBuf;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use common::{World, assert_error, body_bytes, body_json, header};
use fake::{Discord, SERVER, TABLE, TOKEN};
use loreforge_recorder::Limits;
use loreforge_server::recorder::DiscordRecorder;
use serde_json::{Value, json};

const MODULE: &str = "/api/v1/admin/modules/discord-recorder";
const MIRA: u64 = 1;
const TOBIN: u64 = 2;

struct Table {
    world: World,
    discord: Discord,
}

fn limits() -> Limits {
    Limits {
        answer: Duration::from_secs(3),
        ..Limits::default()
    }
}

impl Table {
    async fn new() -> Self {
        let (world, discord) = (World::new().await, Discord::start().await);
        world.app.state.recorder.use_discord(&discord.api);
        world.app.state.recorder.set_limits(limits());
        Self { world, discord }
    }

    /// The bot is set up and online.
    async fn online() -> Self {
        let table = Self::new().await;
        let response = table.set(json!({ "token": TOKEN })).await;
        assert_eq!(response.status(), StatusCode::OK);
        table
            .module_until("the bot is online", |module| {
                module["state"] == "online" && module["servers"][0]["commands"] == true
            })
            .await;
        table
    }

    async fn dm(&self, method: Method, uri: &str, body: Option<Value>) -> Response<Body> {
        self.world
            .app
            .call(method, uri, Some(&self.world.dm.cookie), body)
            .await
    }

    async fn get(&self, uri: &str) -> Response<Body> {
        self.world.app.get_as(uri, &self.world.dm.cookie).await
    }

    async fn range(&self, uri: &str, range: &str) -> Response<Body> {
        let request = Request::get(uri)
            .header("cookie", &self.world.dm.cookie)
            .header("range", range);
        self.world.app.send(request.body(Body::empty()).unwrap()).await
    }

    async fn set(&self, body: Value) -> Response<Body> {
        self.dm(Method::PUT, MODULE, Some(body)).await
    }

    async fn module(&self) -> Value {
        body_json(self.get(MODULE).await).await
    }

    async fn recordings(&self) -> Value {
        body_json(self.get("/api/v1/recordings").await).await
    }

    async fn module_until(&self, what: &str, is: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..300 {
            let module = self.module().await;
            if is(&module) {
                return module;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never happened: {what}: {:#}", self.module().await);
    }

    /// Mira and Tobin are in the channel, a recording runs, and each has said something.
    async fn record(&self) {
        self.discord.joins(MIRA, TABLE);
        self.discord.joins(TOBIN, TABLE);
        self.discord.types(MIRA, "record");
        for _ in 0..300 {
            if self.recordings().await["live"]["state"] == "recording" && self.discord.world().call.settled()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for _ in 0..50 {
            {
                let mut world = self.discord.world();
                world.call.say(MIRA, &[0x78, 1, 2, 3, 4, 5, 6, 7], 0);
                world.call.say(TOBIN, &[0x78, 7, 6, 5, 4, 3, 2, 1], 0);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for _ in 0..100 {
            if self.recordings().await["live"]["speakers"]
                .as_array()
                .is_some_and(|all| all.len() == 2)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("nobody was heard: {:#}", self.recordings().await);
    }

    fn token_file(&self) -> PathBuf {
        self.world.app.state.config.data_dir.join("discord-recorder.json")
    }

    async fn stopped(&self) {
        self.world.app.state.recorder.finish().await;
    }
}

#[tokio::test]
async fn only_a_dm_in_their_own_view_uses_the_recorder() {
    let t = Table::online().await;
    t.record().await;
    assert_eq!(
        t.dm(Method::POST, "/api/v1/recordings/stop", None).await.status(),
        StatusCode::NO_CONTENT
    );
    let recording = t.recordings().await["recordings"][0].clone();
    let one = format!("/api/v1/recordings/{}", recording["id"].as_str().unwrap());
    let (track, archive) = (format!("{one}/tracks/1"), format!("{one}/archive"));
    let token = format!("{MODULE}/token");
    let (invitation, server) = (
        format!("{MODULE}/invitation"),
        format!("{MODULE}/servers/{SERVER}"),
    );

    let world = &t.world;
    for (method, uri, body) in [
        (Method::GET, MODULE, None),
        (Method::GET, "/api/v1/recordings", None),
        (Method::GET, &track, None),
        (Method::GET, &archive, None),
        (Method::PUT, MODULE, Some(json!({ "enabled": false }))),
        (Method::DELETE, &token, None),
        (Method::POST, &invitation, None),
        (Method::DELETE, &server, None),
        (Method::POST, "/api/v1/recordings/stop", None),
        (Method::DELETE, &one, None),
    ] {
        let response = world
            .app
            .call(method.clone(), uri, Some(&world.a.cookie), body.clone())
            .await;
        assert_error(response, StatusCode::FORBIDDEN, "forbidden").await;
        // Viewing as a player, a DM has what the player has: nothing.
        let as_player = world
            .app
            .call_viewing_as(
                method.clone(),
                uri,
                Some(&world.dm.cookie),
                &world.a.id.to_string(),
                body.clone(),
            )
            .await;
        let code = if method == Method::GET {
            "forbidden"
        } else {
            "view_as_read_only"
        };
        assert_error(as_player, StatusCode::FORBIDDEN, code).await;
        let response = world.app.call(method, uri, None, body).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }
    // Nothing of it happened.
    assert_eq!(t.module().await["state"], "online");
    assert_eq!(t.recordings().await["recordings"][0], recording);

    // Another site can't make a DM's browser fetch what was said.
    for uri in [&track, &archive] {
        let request = Request::get(uri.as_str())
            .header("cookie", &world.dm.cookie)
            .header("sec-fetch-site", "cross-site");
        let response = world.app.send(request.body(Body::empty()).unwrap()).await;
        assert_error(response, StatusCode::FORBIDDEN, "csrf_rejected").await;
    }
    t.stopped().await;
}

#[tokio::test]
async fn a_token_is_checked_kept_to_the_server_and_forgotten() {
    let t = Table::new().await;
    let fresh = t.module().await;
    assert_eq!(fresh["enabled"], false);
    assert_eq!(fresh["state"], "off");
    assert_eq!(fresh.get("tokenHint"), None);

    let response = t.set(json!({ "enabled": true })).await;
    assert_error(response, StatusCode::CONFLICT, "recorder_token_missing").await;
    let response = t.set(json!({ "token": "my password" })).await;
    assert_error(
        response,
        StatusCode::UNPROCESSABLE_ENTITY,
        "recorder_token_invalid",
    )
    .await;
    let response = t
        .set(json!({ "token": "a-bot-for-tests.AAAAAA.this-is-another-bots" }))
        .await;
    assert_error(
        response,
        StatusCode::UNPROCESSABLE_ENTITY,
        "recorder_token_refused",
    )
    .await;
    t.world.app.state.recorder.use_discord("http://127.0.0.1:1");
    let response = t.set(json!({ "token": TOKEN })).await;
    assert_error(response, StatusCode::BAD_GATEWAY, "recorder_discord_unreachable").await;
    assert!(!t.token_file().exists(), "nothing that failed is saved");

    // Saved, and the recorder is on: with the rest of what a DM pasted around it.
    t.world.app.state.recorder.use_discord(&t.discord.api);
    let response = t.set(json!({ "token": format!("  {TOKEN}\n") })).await;
    assert_eq!(response.status(), StatusCode::OK);
    let saved = String::from_utf8(body_bytes(response).await).unwrap();
    assert!(!saved.contains(TOKEN), "{saved}");
    let module = t
        .module_until("the bot is online", |module| module["state"] == "online")
        .await;
    assert_eq!(module["enabled"], true);
    assert_eq!(module["tokenHint"], TOKEN[TOKEN.len() - 4..]);
    assert!(!module.to_string().contains(TOKEN));
    assert!(std::fs::read_to_string(t.token_file()).unwrap().contains(TOKEN));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(t.token_file()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(!format!("{:?}", t.world.app.state).contains(TOKEN));

    // A token that doesn't work leaves the one that does.
    let response = t
        .set(json!({ "token": "a-bot-for-tests.AAAAAA.this-is-another-bots" }))
        .await;
    assert_error(
        response,
        StatusCode::UNPROCESSABLE_ENTITY,
        "recorder_token_refused",
    )
    .await;
    assert_eq!(t.module().await["state"], "online");

    // Off and on again keeps it.
    let off = body_json(t.set(json!({ "enabled": false })).await).await;
    assert_eq!((&off["enabled"], &off["state"]), (&json!(false), &json!("off")));
    assert_eq!(off["tokenHint"], module["tokenHint"]);
    assert_eq!(off["servers"], json!([]));
    let response = t.dm(Method::POST, &format!("{MODULE}/invitation"), None).await;
    assert_error(response, StatusCode::CONFLICT, "recorder_off").await;
    assert_eq!(t.set(json!({ "enabled": true })).await.status(), StatusCode::OK);
    t.module_until("the bot is online again", |module| module["state"] == "online")
        .await;

    let gone = body_json(t.dm(Method::DELETE, &format!("{MODULE}/token"), None).await).await;
    assert_eq!((&gone["enabled"], &gone["state"]), (&json!(false), &json!("off")));
    assert_eq!(gone.get("tokenHint"), None);
    assert!(!t.token_file().exists());
    assert!(t.world.app.state.recorder.status().is_none());
}

#[tokio::test]
async fn a_token_never_travels_over_plain_http() {
    let world = World::with_public_url("http://loreforge.example").await;
    let discord = Discord::start().await;
    world.app.state.recorder.use_discord(&discord.api);
    let response = world
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&world.dm.cookie),
            Some(json!({ "token": TOKEN })),
        )
        .await;
    assert_error(
        response,
        StatusCode::UNPROCESSABLE_ENTITY,
        "recorder_insecure_transport",
    )
    .await;
    assert!(discord.world().requests.is_empty());
}

#[tokio::test]
async fn a_token_discord_stops_accepting_and_a_damaged_file_are_said_so() {
    let t = Table::online().await;
    {
        let mut world = t.discord.world();
        world.token = "a-bot-for-tests.BBBBBB.a-new-token-was-made".to_owned();
    }
    // Discord checks it when the bot signs in the next time.
    for enabled in [false, true] {
        let response = t.set(json!({ "enabled": enabled })).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let module = t
        .module_until("the token is refused", |module| {
            module["state"] == "token_refused"
        })
        .await;
    assert_eq!(module["enabled"], true);
    let response = t
        .set(json!({ "token": "a-bot-for-tests.BBBBBB.a-new-token-was-made" }))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    t.module_until("the new token works", |module| module["state"] == "online")
        .await;

    std::fs::write(t.token_file(), "{").unwrap();
    assert_eq!(t.module().await["state"], "token_unreadable");
    assert_eq!(
        t.recordings().await["enabled"],
        false,
        "nobody can record with it"
    );
    assert_eq!(t.set(json!({ "enabled": false })).await.status(), StatusCode::OK);
    let response = t.set(json!({ "enabled": true })).await;
    assert_error(response, StatusCode::CONFLICT, "recorder_token_missing").await;
    // Saving one again repairs it.
    let response = t
        .set(json!({ "token": "a-bot-for-tests.BBBBBB.a-new-token-was-made" }))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    t.module_until("the bot is back", |module| module["state"] == "online")
        .await;
    t.stopped().await;
}

#[tokio::test]
async fn from_the_invitation_to_the_files() {
    let t = Table::online().await;
    let module = t.module().await;
    assert_eq!(module["bot"]["name"], "Scribe");
    let invite = module["bot"]["inviteUrl"].as_str().unwrap();
    assert!(
        invite.starts_with("https://discord.com/oauth2/authorize?client_id=901&"),
        "{invite}"
    );
    assert_eq!(module["servers"][0]["name"], "The table");
    assert_eq!(module["servers"][0]["id"], SERVER.to_string());
    assert_eq!(module.get("invitingUntil"), None);
    let response = t.dm(Method::POST, &format!("{MODULE}/invitation"), None).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let module = t
        .module_until("the invitation is open", |module| {
            module["invitingUntil"].is_i64()
        })
        .await;
    assert_eq!(
        (&module["recording"], &module["hasRecordings"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(t.recordings().await["recordings"], json!([]));

    t.record().await;
    let list = t.recordings().await;
    assert_eq!(list["enabled"], true);
    assert_eq!(list["recordings"], json!([]), "one that runs isn't listed yet");
    let live = &list["live"];
    assert_eq!(
        (&live["server"], &live["channel"]),
        (&json!("The table"), &json!("The round table"))
    );
    assert_eq!(live["people"], 2);
    assert_eq!(live["speakers"][0]["name"], "Mira");
    let one = format!("/api/v1/recordings/{}", live["id"].as_str().unwrap());
    assert_eq!(t.module().await["recording"], true);
    // Its files can't be had or deleted yet.
    let response = t.get(&format!("{one}/tracks/1")).await;
    assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    let response = t.get(&format!("{one}/archive")).await;
    assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    let response = t.dm(Method::DELETE, &one, None).await;
    assert_error(response, StatusCode::CONFLICT, "recording_in_progress").await;
    // An update would restart the server.
    #[cfg(unix)]
    {
        use loreforge_server::update::github::ReleaseSource;
        use loreforge_server::update::keys::trust_roots;
        let nowhere = ReleaseSource::serving("http://127.0.0.1:1", trust_roots()).unwrap();
        t.world.app.state.updates.use_source(nowhere);
        let response = t
            .dm(
                Method::POST,
                "/api/v1/admin/updates/install",
                Some(json!({ "version": "99.0.0" })),
            )
            .await;
        assert_error(response, StatusCode::CONFLICT, "recording_in_progress").await;
        assert!(!t.world.app.state.updates.installing());
    }

    let response = t.dm(Method::POST, "/api/v1/recordings/stop", None).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let list = t.recordings().await;
    assert_eq!(list.get("live"), None);
    let recording = &list["recordings"][0];
    assert_eq!(recording["ended"], "stopped");
    assert_eq!(recording["startedBy"], "Mira");
    assert!(
        recording["durationMs"].as_u64().unwrap() >= 1_000,
        "{recording:#}"
    );
    let names: Vec<&str> = recording["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|track| track["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Mira", "Tobin"]);
    assert_eq!(t.module().await["hasRecordings"], true);

    // A track, whole and in parts.
    let uri = format!("{one}/tracks/{}", recording["tracks"][0]["id"].as_str().unwrap());
    let response = t.get(&uri).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "content-type"), Some("audio/ogg"));
    assert_eq!(header(&response, "accept-ranges"), Some("bytes"));
    assert_eq!(header(&response, "cache-control"), Some("private, no-store"));
    assert_eq!(header(&response, "content-encoding"), None);
    let size = recording["tracks"][0]["sizeBytes"].as_u64().unwrap();
    assert_eq!(
        header(&response, "content-length"),
        Some(size.to_string().as_str())
    );
    let mira = body_bytes(response).await;
    assert_eq!(mira.len() as u64, size);
    assert!(mira.starts_with(b"OggS"));
    let response = t.range(&uri, "bytes=10-19").await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        header(&response, "content-range"),
        Some(format!("bytes 10-19/{size}").as_str())
    );
    assert_eq!(body_bytes(response).await, mira[10..20]);
    let response = t.range(&uri, "bytes=-5").await;
    assert_eq!(body_bytes(response).await, mira[mira.len() - 5..]);
    let response = t.range(&uri, &format!("bytes={size}-")).await;
    assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(
        header(&response, "content-range"),
        Some(format!("bytes */{size}").as_str())
    );

    // All of them.
    let response = t.get(&format!("{one}/archive")).await;
    assert_eq!(header(&response, "content-type"), Some("application/zip"));
    assert_eq!(header(&response, "content-disposition"), Some("attachment"));
    let length: usize = header(&response, "content-length").unwrap().parse().unwrap();
    let archive = body_bytes(response).await;
    assert_eq!(archive.len(), length);
    assert!(archive.starts_with(b"PK\x03\x04"));
    assert!(archive.windows(mira.len()).any(|part| part == mira));
    for name in ["Mira.ogg", "Tobin.ogg"] {
        assert!(
            archive.windows(name.len()).any(|part| part == name.as_bytes()),
            "{name}"
        );
    }

    // For the other parts of the server.
    let recorder: &DiscordRecorder = &t.world.app.state.recorder;
    let finished = recorder.finished().await;
    assert_eq!(finished.len(), 1);
    let (track, _) = recorder.open(finished[0].id, MIRA).await.unwrap().unwrap();
    assert_eq!((track.name.as_str(), track.size), ("Mira", size));
    assert!(recorder.open(finished[0].id, 77).await.unwrap().is_none());

    // What isn't there isn't there, however it is asked for.
    for uri in [
        format!("{one}/tracks/77"),
        format!("{one}/tracks/..%2F1"),
        format!("{one}/tracks/session"),
        "/api/v1/recordings/0193f0c2-a8e7-7d10-b5c1-e0a1b2c3d4e5/tracks/1".to_owned(),
        "/api/v1/recordings/..%2F..%2Fassets/archive".to_owned(),
    ] {
        assert_error(t.get(&uri).await, StatusCode::NOT_FOUND, "not_found").await;
    }

    // The recordings don't need the bot. Deleted, one is gone for good.
    assert_eq!(t.set(json!({ "enabled": false })).await.status(), StatusCode::OK);
    assert_eq!(t.recordings().await["recordings"].as_array().unwrap().len(), 1);
    assert_eq!(t.get(&uri).await.status(), StatusCode::OK);
    assert_eq!(
        t.dm(Method::DELETE, &one, None).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_error(
        t.dm(Method::DELETE, &one, None).await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    assert_error(t.get(&uri).await, StatusCode::NOT_FOUND, "not_found").await;
    assert_eq!(t.recordings().await["recordings"], json!([]));
    assert_eq!(t.module().await["hasRecordings"], false);
    let folder = t.world.app.state.config.data_dir.join("recordings");
    let left: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["servers.json"]);
}

#[tokio::test]
async fn switching_off_ends_a_recording_and_keeps_it() {
    let t = Table::online().await;
    t.record().await;
    let response = t.set(json!({ "enabled": false })).await;
    assert_eq!(response.status(), StatusCode::OK);
    let list = t.recordings().await;
    assert_eq!(list["enabled"], false);
    assert_eq!(list.get("live"), None);
    let recording = &list["recordings"][0];
    assert_eq!(recording["tracks"].as_array().unwrap().len(), 2);
    assert!(recording["sizeBytes"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn no_recording_begins_on_a_full_disk() {
    let t = Table::online().await;
    t.discord.joins(MIRA, TABLE);
    t.world
        .app
        .state
        .updates
        .set_disk(Some(loreforge_server::update::space::Disk {
            free_bytes: Some(1024),
            ..Default::default()
        }));
    assert_eq!(t.recordings().await["freeBytes"], 1024);
    t.discord.types(MIRA, "record");
    t.discord
        .until("the bot says why", |world| {
            world.said().iter().any(|text| text.contains("space"))
        })
        .await;
    assert_eq!(t.recordings().await.get("live"), None);
    assert_eq!(t.module().await["lastFailure"], "disk");
    t.stopped().await;
}

#[tokio::test]
async fn the_server_signs_the_bot_in_and_a_restart_only_pauses_a_recording() {
    let t = Table::online().await;
    let state = &t.world.app.state;
    t.record().await;
    let id = t.recordings().await["live"]["id"].clone();
    state.recorder.finish().await;
    assert!(state.recorder.status().is_none());
    assert_eq!(t.recordings().await["recordings"], json!([]), "it isn't over");
    // Once the server stops, nothing signs in any more.
    state.recorder.refresh(&state.db).await;
    assert!(state.recorder.status().is_none());

    // The next start on the same data directory.
    let recorder = DiscordRecorder::new(&state.config, &state.updates);
    recorder.use_discord(&t.discord.api);
    recorder.set_limits(limits());
    let mut next = state.clone();
    next.recorder = recorder.clone();
    next.shutdown = tokio_util::sync::CancellationToken::new();
    recorder.begin(&next);
    let mut goes_on = false;
    let mut live = None;
    for _ in 0..1_500 {
        live = recorder.status().and_then(|status| status.recording);
        if live.is_some() {
            break;
        }
        // From here on no update may begin, which would restart the server once more.
        assert!(!goes_on || recorder.recording());
        goes_on |= recorder.recording();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(goes_on, "an update waits for it");
    assert_eq!(json!(live.unwrap().id), id, "the same recording goes on");
    recorder.stop().await;
    assert_eq!(recorder.finished().await.len(), 1);
    next.shutdown.cancel();
    recorder.finish().await;
    assert!(recorder.status().is_none());
}

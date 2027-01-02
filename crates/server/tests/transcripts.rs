//! Transcripts of sessions (ADR-164) end to end against a fake speech-to-text service: recordings
//! are passed on and transcribed in the background, lines can be corrected, sound goes after a
//! week, and every way the service can fail. Nobody but a DM in the DM's own view gets any of it:
//! not a player, not an AI agent, not the export.

// The stand-in for the model server is an axum app of its own.
#![allow(clippy::unwrap_used, clippy::disallowed_methods, clippy::disallowed_types)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode, header};
use axum::routing::post;
use common::canary::{Fixture, Who};
use common::speech_fake::{self, FakeSpeech};
use common::{
    ORIGIN, World, assert_error, body_bytes, body_json, dm_only, doc, everyone, header as head, paragraph,
};
use futures_util::stream;
use loreforge_domain::transcripts::{KEEP_AUDIO_MS, MAX_RECORDINGS};
use loreforge_server::speech::OnItsWay;
use loreforge_server::speech::work::tidy;
use serde_json::{Value, json};
use uuid::Uuid;

const ALL: &str = "/api/v1/transcripts";
const SOUND: &[u8] = b"OggS the sound of one player";

struct Table {
    world: World,
    service: Arc<FakeSpeech>,
}

impl Table {
    async fn new() -> Self {
        let (world, service) = speech_fake::world().await;
        world.app.state.clock.set(1_800_000_000_000);
        Self { world, service }
    }

    async fn call(&self, method: Method, uri: &str, body: Option<Value>) -> Response<Body> {
        self.world
            .app
            .call(method, uri, Some(&self.world.dm.cookie), body)
            .await
    }

    async fn ok(&self, method: Method, uri: &str, body: Option<Value>) -> Value {
        let response = self.call(method, uri, body).await;
        let status = response.status();
        let body = body_json(response).await;
        assert!(status.is_success(), "{uri}: {status} {body}");
        body
    }

    /// A new German transcript; its path.
    async fn transcript(&self) -> String {
        let made = self
            .ok(
                Method::POST,
                ALL,
                Some(json!({"title": "Session 4", "language": "de"})),
            )
            .await;
        format!("{ALL}/{}", made["id"].as_str().unwrap())
    }

    async fn upload(&self, transcript: &str, speaker: &str) -> Response<Body> {
        self.world
            .app
            .send(upload(
                &self.world.dm.cookie,
                transcript,
                speaker,
                Body::from(SOUND),
                SOUND.len(),
            ))
            .await
    }

    /// Adds a recording and waits until the service was asked for its transcript.
    async fn add(&self, transcript: &str, speaker: &str) -> Uuid {
        let response = self.upload(transcript, speaker).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let view = body_json(response).await;
        let id = view["recordings"].as_array().unwrap().last().unwrap()["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        self.until("the service is asked", || self.service.is_asked(id))
            .await;
        id
    }

    async fn until(&self, what: &str, check: impl Fn() -> bool) {
        for _ in 0..500 {
            if check() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("waited too long until {what}");
    }

    /// Waits until the transcript is no longer being worked on.
    async fn settled(&self, transcript: &str) -> Value {
        for _ in 0..500 {
            let view = self.ok(Method::GET, transcript, None).await;
            if view["status"] != "working" {
                return view;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the transcript is still being worked on");
    }
}

fn upload(dm: &str, transcript: &str, speaker: &str, body: Body, length: usize) -> Request<Body> {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("speaker", speaker)
        .append_pair("fileName", "1-mira.ogg")
        .finish();
    Request::builder()
        .method(Method::POST)
        .uri(format!("{transcript}/recordings?{query}"))
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, dm)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, length)
        .body(body)
        .unwrap()
}

fn said(view: &Value) -> Vec<(i64, &str)> {
    view["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| (line["startMs"].as_i64().unwrap(), line["text"].as_str().unwrap()))
        .collect()
}

#[tokio::test]
async fn a_session_becomes_one_transcript_of_all_its_players() {
    let table = Table::new().await;
    let universe = table.world.universe("Coast", everyone()).await;
    let log = table
        .world
        .typed_page(universe, "sessionLog", "Session 4", dm_only(), json!({}), None)
        .await;
    let made = table
        .ok(
            Method::POST,
            ALL,
            Some(json!({"title": "  The lighthouse ", "pageId": log, "language": "de"})),
        )
        .await;
    assert_eq!(made["title"], "The lighthouse");
    assert_eq!(made["page"], json!({"id": log, "title": "Session 4"}));
    assert_eq!(made["status"], "empty");
    let transcript = format!("{ALL}/{}", made["id"].as_str().unwrap());

    let mira = table.add(&transcript, "Mira").await;
    let tobin = table.add(&transcript, "Tobin").await;
    let waiting = table.ok(Method::GET, &transcript, None).await;
    assert_eq!(waiting["status"], "working");
    assert_eq!(waiting["recordings"][0]["speaker"], "Mira");
    assert_eq!(waiting["recordings"][0]["fileName"], "1-mira.ogg");
    assert_eq!(waiting["recordings"][0]["durationMs"], 14_400_000);
    {
        let stored = table.service.recordings.lock().unwrap();
        let first = &stored[&mira.simple().to_string()];
        assert_eq!(first.bytes, SOUND, "passed on unchanged");
        assert_eq!(first.transcript.as_ref().unwrap()["language"], "de");
    }

    // One after the other, and in between it shows how far the first one is.
    let mut running = speech_fake::example("transcript.running");
    running["position_ms"] = json!(60_000);
    table.service.set(mira, running);
    table.service.finish(tobin, &[(2_000, 3_000, "Ich komme mit.")]);
    for _ in 0..500 {
        let view = table.ok(Method::GET, &transcript, None).await;
        if view["recordings"][0]["positionMs"] == 60_000 && view["recordings"][1]["status"] == "done" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let half = table.ok(Method::GET, &transcript, None).await;
    assert_eq!(half["status"], "working");
    assert_eq!(said(&half), [(2_000, "Ich komme mit.")]);

    table.service.finish(
        mira,
        &[
            (1_000, 1_900, "Ich gehe vor.\u{7}\n Leise. "),
            (1_950, 1_990, "   "),
            (4_000, 5_000, "Da ist niemand."),
        ],
    );
    let view = table.settled(&transcript).await;
    assert_eq!(view["status"], "done");
    assert_eq!(
        said(&view),
        [
            (1_000, "Ich gehe vor. Leise."),
            (2_000, "Ich komme mit."),
            (4_000, "Da ist niemand.")
        ]
    );
    assert_eq!(view["lines"][1]["recordingId"], json!(tobin));
    assert_eq!(
        view["recordings"][0]["audioUntil"],
        1_800_000_000_000_i64 + KEEP_AUDIO_MS
    );

    let all = table.ok(Method::GET, ALL, None).await;
    assert_eq!(all["module"]["state"], "ready");
    assert_eq!(all["module"]["gpu"], true);
    assert_eq!(all["transcripts"][0]["id"], made["id"]);
    assert!(
        all["transcripts"][0].get("lines").is_none(),
        "the list stays small"
    );

    // A session log in the trash is no longer named; the transcript stays.
    let gone = table
        .call(Method::DELETE, &format!("/api/v1/pages/{log}"), None)
        .await;
    assert_eq!(gone.status(), StatusCode::NO_CONTENT);
    let view = table.ok(Method::GET, &transcript, None).await;
    assert!(view["page"].is_null(), "{view}");
    assert_eq!(view["lines"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn a_dm_corrects_what_was_heard() {
    let table = Table::new().await;
    let transcript = table.transcript().await;
    let other = table.transcript().await;
    let mira = table.add(&transcript, "Mira").await;
    table
        .service
        .finish(mira, &[(0, 900, "Der Leuchtturn."), (1_000, 1_900, "Ähm.")]);
    table.settled(&transcript).await;
    let line = |transcript: &str, seq: i64| format!("{transcript}/recordings/{mira}/lines/{seq}");

    let fixed = table
        .call(
            Method::PUT,
            &line(&transcript, 0),
            Some(json!({"text": " Der Leuchtturm. "})),
        )
        .await;
    assert_eq!(fixed.status(), StatusCode::NO_CONTENT);
    let gone = table.call(Method::DELETE, &line(&transcript, 1), None).await;
    assert_eq!(gone.status(), StatusCode::NO_CONTENT);
    let renamed = table
        .ok(
            Method::PUT,
            &format!("{transcript}/recordings/{mira}"),
            Some(json!({"speaker": "Mira (Anna)"})),
        )
        .await;
    assert_eq!(renamed["recordings"][0]["speaker"], "Mira (Anna)");
    assert_eq!(said(&renamed), [(0, "Der Leuchtturm.")]);
    assert_eq!(renamed["lines"][0]["edited"], true);

    for text in ["", "  \n ", &"x".repeat(2_001)] {
        let refused = table
            .call(Method::PUT, &line(&transcript, 0), Some(json!({"text": text})))
            .await;
        assert_error(refused, StatusCode::UNPROCESSABLE_ENTITY, "invalid_line").await;
    }
    for speaker in ["", &"x".repeat(81)] {
        let refused = table
            .call(
                Method::PUT,
                &format!("{transcript}/recordings/{mira}"),
                Some(json!({"speaker": speaker})),
            )
            .await;
        assert_error(refused, StatusCode::UNPROCESSABLE_ENTITY, "invalid_speaker").await;
    }
    // Only under the transcript it belongs to.
    for uri in [line(&transcript, 1), line(&transcript, 7), line(&other, 0)] {
        let missing = table.call(Method::PUT, &uri, Some(json!({"text": "Hm."}))).await;
        assert_error(missing, StatusCode::NOT_FOUND, "not_found").await;
        let missing = table.call(Method::DELETE, &uri, None).await;
        assert_error(missing, StatusCode::NOT_FOUND, "not_found").await;
    }

    // Transcribing again starts over, in the transcript's language.
    let changed = table
        .ok(
            Method::PUT,
            &transcript,
            Some(json!({"title": "Session 4", "pageId": null, "language": "en", "keepAudio": false})),
        )
        .await;
    assert_eq!(said(&changed), [(0, "Der Leuchtturm.")]);
    let again = format!("{transcript}/recordings/{mira}/transcribe");
    let queued = table.ok(Method::POST, &again, None).await;
    assert_eq!((&queued["status"], said(&queued)), (&json!("working"), vec![]));
    table
        .until("it is asked again", || table.service.is_asked(mira))
        .await;
    assert_eq!(
        table.service.recordings.lock().unwrap()[&mira.simple().to_string()]
            .transcript
            .as_ref()
            .unwrap()["language"],
        "en"
    );
    let twice = table.call(Method::POST, &again, None).await;
    assert_error(twice, StatusCode::CONFLICT, "transcription_running").await;
}

#[tokio::test]
async fn a_recording_that_cant_be_transcribed_says_why() {
    let table = Table::new().await;
    let transcript = table.transcript().await;
    let mira = table.add(&transcript, "Mira").await;
    table.service.fail(mira, "unreadable");
    let view = table.settled(&transcript).await;
    assert_eq!(view["status"], "failed");
    assert_eq!(view["recordings"][0]["problem"], "unreadable");

    // A full GPU gets one more try by itself.
    let again = format!("{transcript}/recordings/{mira}/transcribe");
    let asked = || table.service.count("PUT /api/recordings") - 1;
    table.ok(Method::POST, &again, None).await;
    table
        .until("it is asked again", || table.service.is_asked(mira))
        .await;
    assert_eq!(asked(), 2);
    table.service.fail(mira, "gpu_memory");
    table.until("it is asked once more", || asked() == 3).await;
    assert_eq!(
        table.ok(Method::GET, &transcript, None).await["status"],
        "working"
    );
    table.service.fail(mira, "gpu_memory");
    let view = table.settled(&transcript).await;
    assert_eq!(view["recordings"][0]["problem"], "gpuMemory");
    assert_eq!(asked(), 3);

    // What the service can't name is told as such, not passed on.
    table.ok(Method::POST, &again, None).await;
    table
        .until("it is asked again", || table.service.is_asked(mira))
        .await;
    table.service.fail(mira, "<b>something new</b>");
    let view = table.settled(&transcript).await;
    assert_eq!(view["recordings"][0]["problem"], "internal");
    assert!(!view.to_string().contains("something new"));
}

#[tokio::test]
async fn one_recording_the_service_stumbles_over_doesnt_hold_up_the_others() {
    let table = Table::new().await;
    let transcript = table.transcript().await;
    let mira = table.add(&transcript, "Mira").await;
    let tobin = table.add(&transcript, "Tobin").await;
    table.service.set(
        mira,
        json!({"status": "daydreaming", "position_ms": 0, "error": null}),
    );
    table.service.finish(tobin, &[(0, 500, "Hallo.")]);
    for _ in 0..500 {
        if table.ok(Method::GET, &transcript, None).await["recordings"][1]["status"] == "done" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let view = table.ok(Method::GET, &transcript, None).await;
    assert_eq!(view["recordings"][1]["status"], "done");
    assert_eq!(view["recordings"][0]["status"], "queued");
}

#[tokio::test]
async fn work_goes_on_when_the_module_comes_back() {
    let table = Table::new().await;
    let transcript = table.transcript().await;
    let mira = table.add(&transcript, "Mira").await;
    let tobin = table.add(&transcript, "Tobin").await;

    speech_fake::install(&table.world.app, "not_installed").await;
    table.service.finish(mira, &[(0, 500, "Hallo.")]);
    // A reinstall without the recordings, for one of them.
    table
        .service
        .recordings
        .lock()
        .unwrap()
        .remove(&tobin.simple().to_string());
    tokio::time::sleep(Duration::from_millis(100)).await;
    let view = table.ok(Method::GET, &transcript, None).await;
    assert_eq!(
        view["status"], "working",
        "nothing is asked of a module that isn't installed"
    );
    let all = table.ok(Method::GET, ALL, None).await;
    assert_eq!(all["module"]["state"], "notInstalled");
    let refused = table.upload(&transcript, "Sela").await;
    assert_error(refused, StatusCode::SERVICE_UNAVAILABLE, "speech_unavailable").await;

    speech_fake::install(&table.world.app, "installed").await;
    let view = table.settled(&transcript).await;
    assert_eq!(said(&view), [(0, "Hallo.")]);
    assert_eq!(view["recordings"][1]["problem"], "gone");
    assert_eq!(view["recordings"][1]["hasAudio"], false);
    let again = table
        .call(
            Method::POST,
            &format!("{transcript}/recordings/{tobin}/transcribe"),
            None,
        )
        .await;
    assert_error(again, StatusCode::NOT_FOUND, "not_found").await;
}

#[tokio::test]
async fn a_service_that_speaks_another_contract_is_not_used() {
    let table = Table::new().await;
    let transcript = table.transcript().await;
    for version in ["2", "", "one"] {
        *table.service.version.lock().unwrap() = version;
        assert_eq!(
            table.ok(Method::GET, ALL, None).await["module"]["state"],
            "unavailable",
            "{version:?}"
        );
        let refused = table.upload(&transcript, "Mira").await;
        assert_error(refused, StatusCode::SERVICE_UNAVAILABLE, "speech_unavailable").await;
    }
    *table.service.version.lock().unwrap() = "1";
    *table.service.broken.lock().unwrap() = true;
    assert_eq!(
        table.ok(Method::GET, ALL, None).await["module"]["state"],
        "unavailable"
    );
}

#[tokio::test]
async fn an_upload_that_fails_says_why_and_leaves_nothing() {
    let table = Table::new().await;
    let transcript = table.transcript().await;
    for (status, code, expected) in [
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_audio",
            (StatusCode::UNPROCESSABLE_ENTITY, "recording_not_audio"),
        ),
        (
            StatusCode::INSUFFICIENT_STORAGE,
            "insufficient_storage",
            (StatusCode::INSUFFICIENT_STORAGE, "recording_no_space"),
        ),
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            (StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large"),
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            (StatusCode::SERVICE_UNAVAILABLE, "speech_unavailable"),
        ),
    ] {
        *table.service.refuses.lock().unwrap() = Some((status, code));
        assert_error(table.upload(&transcript, "Mira").await, expected.0, expected.1).await;
    }
    *table.service.refuses.lock().unwrap() = None;

    // The browser sends less than it said, or more.
    for length in [SOUND.len() + 10, SOUND.len() - 10] {
        let chunks = stream::iter([Ok::<_, std::io::Error>(SOUND)]);
        let request = upload(
            &table.world.dm.cookie,
            &transcript,
            "Mira",
            Body::from_stream(chunks),
            length,
        );
        let refused = table.world.app.send(request).await;
        assert_error(refused, StatusCode::BAD_REQUEST, "recording_broke_off").await;
    }
    // Nothing of these is even sent on.
    let sent = table.service.count("PUT");
    for length in ["", "0", "-1", "many"] {
        let mut request = upload(&table.world.dm.cookie, &transcript, "Mira", Body::from(SOUND), 1);
        let headers = request.headers_mut();
        headers.remove(header::CONTENT_LENGTH);
        if !length.is_empty() {
            headers.insert(header::CONTENT_LENGTH, length.parse().unwrap());
        }
        let refused = table.world.app.send(request).await;
        assert_error(refused, StatusCode::BAD_REQUEST, "invalid_recording").await;
    }
    let nameless = table.upload(&transcript, " ").await;
    assert_error(nameless, StatusCode::UNPROCESSABLE_ENTITY, "invalid_speaker").await;
    let nowhere = table.upload(&format!("{ALL}/{}", Uuid::now_v7()), "Mira").await;
    assert_error(nowhere, StatusCode::NOT_FOUND, "not_found").await;
    assert_eq!(table.service.count("PUT"), sent);

    let view = table.ok(Method::GET, &transcript, None).await;
    assert_eq!(view["recordings"], json!([]));
    table
        .until("nothing is left", || {
            table.service.recordings.lock().unwrap().is_empty()
        })
        .await;

    for _ in 0..MAX_RECORDINGS {
        assert_eq!(
            table.upload(&transcript, "Mira").await.status(),
            StatusCode::CREATED
        );
    }
    let full = table.upload(&transcript, "Mira").await;
    assert_error(full, StatusCode::CONFLICT, "too_many_recordings").await;
    assert_eq!(table.service.recordings.lock().unwrap().len(), MAX_RECORDINGS);
}

#[tokio::test]
async fn a_recording_plays_in_parts() {
    let table = Table::new().await;
    let transcript = table.transcript().await;
    let mira = table.add(&transcript, "Mira").await;
    let play = |range: Option<&str>| {
        let mut request = Request::builder()
            .uri(format!("{transcript}/recordings/{mira}/audio"))
            .header(header::COOKIE, &table.world.dm.cookie);
        if let Some(range) = range {
            request = request.header(header::RANGE, range);
        }
        table.world.app.send(request.body(Body::empty()).unwrap())
    };

    let whole = play(None).await;
    assert_eq!(whole.status(), StatusCode::OK);
    assert_eq!(head(&whole, "content-type"), Some("audio/ogg"));
    assert_eq!(head(&whole, "cache-control"), Some("no-store"));
    assert_eq!(head(&whole, "accept-ranges"), Some("bytes"));
    assert_eq!(head(&whole, "x-content-type-options"), Some("nosniff"));
    assert_eq!(body_bytes(whole).await, SOUND);

    let part = play(Some("bytes=0-3")).await;
    assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        head(&part, "content-range"),
        Some(format!("bytes 0-3/{}", SOUND.len()).as_str())
    );
    assert_eq!(body_bytes(part).await, b"OggS");
    assert_error(
        play(Some("bytes=0-999")).await,
        StatusCode::RANGE_NOT_SATISFIABLE,
        "invalid_range",
    )
    .await;
}

#[tokio::test]
async fn sound_goes_a_week_after_its_transcript_unless_a_dm_keeps_it() {
    let table = Table::new().await;
    let (app, clock) = (&table.world.app, &table.world.app.state.clock);
    let transcript = table.transcript().await;
    let kept = table.transcript().await;
    table
        .ok(
            Method::PUT,
            &kept,
            Some(json!({"title": "Kept", "pageId": null, "language": "de", "keepAudio": true})),
        )
        .await;
    let mira = table.add(&transcript, "Mira").await;
    let tobin = table.add(&kept, "Tobin").await;
    table.service.finish(mira, &[(0, 500, "Hallo.")]);
    table.service.finish(tobin, &[(0, 500, "Hallo.")]);
    table.settled(&transcript).await;
    let view = table.settled(&kept).await;
    assert!(view["recordings"][0]["audioUntil"].is_null());
    // Still to be transcribed: it stays, however long that takes.
    let sela = table.add(&transcript, "Sela").await;

    clock.advance(KEEP_AUDIO_MS - 1);
    tidy(&app.state).await.unwrap();
    assert!(table.service.has(mira));

    // One that nobody knows goes, one that is on its way stays.
    let (stray, coming) = (Uuid::now_v7(), Uuid::now_v7());
    let copy = table.service.recordings.lock().unwrap()[&mira.simple().to_string()].clone();
    for id in [stray, coming] {
        table
            .service
            .recordings
            .lock()
            .unwrap()
            .insert(id.simple().to_string(), copy.clone());
    }
    let on_its_way = OnItsWay::new(&app.state.speech, coming);
    clock.advance(1);
    tidy(&app.state).await.unwrap();
    assert!(!table.service.has(mira));
    assert!(!table.service.has(stray));
    for id in [tobin, sela, coming] {
        assert!(table.service.has(id));
    }
    drop(on_its_way);
    tidy(&app.state).await.unwrap();
    assert!(!table.service.has(coming));

    let view = table.ok(Method::GET, &transcript, None).await;
    assert_eq!(view["recordings"][0]["hasAudio"], false);
    assert_eq!(said(&view), [(0, "Hallo.")], "what was said stays");
    let silent = table
        .call(
            Method::GET,
            &format!("{transcript}/recordings/{mira}/audio"),
            None,
        )
        .await;
    assert_error(silent, StatusCode::NOT_FOUND, "not_found").await;

    // Deleting takes the sound along, at once.
    let deleted = table
        .call(Method::DELETE, &format!("{transcript}/recordings/{sela}"), None)
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    table
        .until("the recording is gone", || !table.service.has(sela))
        .await;
    let deleted = table.call(Method::DELETE, &kept, None).await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    table
        .until("the recording is gone", || !table.service.has(tobin))
        .await;
    assert_error(
        table.call(Method::GET, &kept, None).await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    assert_error(
        table.call(Method::DELETE, &kept, None).await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
}

#[tokio::test]
async fn a_transcript_belongs_to_a_session_log_or_to_nothing() {
    let table = Table::new().await;
    let universe = table.world.universe("Coast", everyone()).await;
    let page = table
        .world
        .page(
            universe,
            "The Temple",
            everyone(),
            doc(vec![paragraph("Old.")]),
            None,
        )
        .await;
    let transcript = table.transcript().await;
    for page in [page, Uuid::now_v7()] {
        let settings = json!({"title": "Session 4", "pageId": page, "language": "de"});
        let refused = table.call(Method::POST, ALL, Some(settings.clone())).await;
        assert_error(refused, StatusCode::UNPROCESSABLE_ENTITY, "invalid_session_log").await;
        let mut settings = settings;
        settings["keepAudio"] = json!(false);
        let refused = table.call(Method::PUT, &transcript, Some(settings)).await;
        assert_error(refused, StatusCode::UNPROCESSABLE_ENTITY, "invalid_session_log").await;
    }
    for title in ["", "   ", &"x".repeat(201)] {
        let refused = table
            .call(Method::POST, ALL, Some(json!({"title": title, "language": "de"})))
            .await;
        assert_error(refused, StatusCode::UNPROCESSABLE_ENTITY, "invalid_title").await;
    }
}

/// The module and the Assistant's model share a GPU, so the manager's model server unloads the
/// model before a transcription begins.
#[tokio::test]
async fn the_assistants_model_makes_room_first() {
    let asked: Arc<Mutex<Vec<Value>>> = Arc::default();
    let log = asked.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let unload = post(async move |body: String| {
        log.lock().unwrap().push(serde_json::from_str(&body).unwrap());
    });
    let model_server = Router::new().route("/api/generate", unload);
    tokio::spawn(async move { axum::serve(listener, model_server).await.unwrap() });

    let managed = common::manager_fake::setup(false).await;
    let state = &managed.app.state;
    state.chat.use_managed_endpoint(url.parse().unwrap());
    let (service, url) = speech_fake::start().await;
    state.speech.serve_from(url, speech_fake::TOKEN);
    state.speech.set_poll(Duration::from_millis(20));
    speech_fake::install(&managed.app, "installed").await;

    let dm = Some(managed.dm.cookie.as_str());
    let new = json!({"title": "Session 4", "language": "de"});
    let made = body_json(managed.app.call(Method::POST, ALL, dm, Some(new)).await).await;
    let transcript = format!("{ALL}/{}", made["id"].as_str().unwrap());
    let request = upload(
        managed.dm.cookie.as_str(),
        &transcript,
        "Mira",
        Body::from(SOUND),
        SOUND.len(),
    );
    assert_eq!(managed.app.send(request).await.status(), StatusCode::CREATED);
    for _ in 0..500 {
        if service.count("PUT /api/recordings") == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        service.count("PUT /api/recordings"),
        2,
        "the sound, then the order"
    );
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["keep_alive"], 0);
    assert!(asked[0]["model"].as_str().unwrap().starts_with("inkling-2-mini"));
    assert!(asked[0].get("prompt").is_none(), "nothing to answer");
}

/// Words planted in every slot of a transcript: title, who speaks, file name and line.
const PLANTED: [&str; 4] = ["zqtitlezq", "zqspeakerzq", "zqfilezq", "zqlinezq"];

/// The canary world with a transcript of the planted words, which its DM sees. Also the paths of
/// the transcript and of its recording's sound.
async fn planted() -> (Fixture, String, String) {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    let (service, url) = speech_fake::start().await;
    world.app.state.speech.serve_from(url, speech_fake::TOKEN);
    world.app.state.speech.set_poll(Duration::from_millis(20));
    speech_fake::install(&world.app, "installed").await;
    let dm = Some(world.dm.cookie.as_str());
    let new = json!({"title": PLANTED[0], "pageId": fixture.ids.session_pages[0], "language": "en"});
    let made = world.app.call(Method::POST, ALL, dm, Some(new)).await;
    assert_eq!(made.status(), StatusCode::CREATED);
    let transcript = format!("{ALL}/{}", body_json(made).await["id"].as_str().unwrap());
    let mut request = upload(&world.dm.cookie, &transcript, "", Body::from(SOUND), SOUND.len());
    *request.uri_mut() = format!(
        "{transcript}/recordings?speaker={}&fileName={}.ogg",
        PLANTED[1], PLANTED[2]
    )
    .parse()
    .unwrap();
    let added = world.app.send(request).await;
    assert_eq!(added.status(), StatusCode::CREATED);
    let recording: Uuid = body_json(added).await["recordings"][0]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let mut shown = String::new();
    for _ in 0..500 {
        if service.is_asked(recording) {
            service.finish(recording, &[(0, 500, PLANTED[3])]);
        }
        let view = world.app.call(Method::GET, &transcript, dm, None).await;
        shown = body_json(view).await.to_string();
        if shown.contains(PLANTED[3]) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for word in PLANTED {
        assert!(shown.contains(word), "the DM doesn't see {word}: {shown}");
    }
    let sound = format!("{transcript}/recordings/{recording}/audio");
    (fixture, transcript, sound)
}

fn assert_clean(who: &str, label: &str, text: &str) {
    for word in PLANTED {
        assert!(!text.contains(word), "{who}: {label} carries {word}");
    }
}

/// What was said at the table stays with the DMs: none of it is in a player's pages, lists or
/// search, and even for a DM it is nowhere but in the transcripts and a backup.
#[tokio::test]
async fn nobody_else_gets_a_word_of_it() {
    let (fixture, transcript, sound) = planted().await;
    let world = &fixture.world;
    let (dm, player) = (world.dm.cookie.as_str(), world.a.cookie.as_str());
    for (who, cookie, view_as) in [
        ("a player", player, None),
        ("a DM viewing as a player", dm, Some(world.a.id)),
        ("the DM", dm, None),
    ] {
        for (label, text) in fixture.transcripts(Some(cookie), view_as).await {
            // The transcripts themselves, and a backup, which is the whole database.
            if who == "the DM" && (label.contains(ALL) || label.ends_with("/admin/backup")) {
                continue;
            }
            assert_clean(who, &label, &text);
        }
        for word in PLANTED {
            let uri = format!("/api/v1/search?q={word}");
            let hits = match view_as {
                Some(id) => {
                    let id = id.to_string();
                    world
                        .app
                        .call_viewing_as(Method::GET, &uri, Some(cookie), &id, None)
                        .await
                }
                None => world.app.get_as(&uri, cookie).await,
            };
            assert_eq!(hits.status(), StatusCode::OK);
            assert_eq!(body_json(hits).await, json!([]), "{who}: {word}");
        }
    }
    let export = world.app.get_as("/api/v1/admin/export", dm).await;
    assert_eq!(export.status(), StatusCode::OK);
    let export = body_bytes(export).await;
    assert_clean("the DM", "the export", &String::from_utf8_lossy(&export));

    // The same answer whether there is such a transcript or not.
    let unknown = format!("{ALL}/{}", Uuid::now_v7());
    let as_player = world.a.id.to_string();
    for uri in [ALL, &transcript, &sound, &unknown] {
        let refused = world.app.get(uri).await;
        assert_error(refused, StatusCode::UNAUTHORIZED, "unauthenticated").await;
        let refused = world.app.get_as(uri, player).await;
        assert_error(refused, StatusCode::FORBIDDEN, "forbidden").await;
        let refused = world
            .app
            .call_viewing_as(Method::GET, uri, Some(dm), &as_player, None)
            .await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{uri}");
    }
}

/// No tool of an AI agent reads a transcript, not even for the DM's own agent.
#[tokio::test]
async fn no_ai_agent_gets_a_word_of_it() {
    let (fixture, ..) = planted().await;
    let requests = fixture.mcp_requests();
    assert!(!requests.is_empty());
    for (who, token) in [
        ("the DM's agent", Some(fixture.agent_tokens.dm.as_str())),
        ("a player's agent", fixture.agent_tokens.of(Who::PlayerA)),
    ] {
        for (label, text) in fixture.mcp_transcripts(token, &requests).await {
            assert!(text.starts_with("200"), "{who}: {label} was turned away");
            assert_clean(who, &label, &text);
        }
    }
}

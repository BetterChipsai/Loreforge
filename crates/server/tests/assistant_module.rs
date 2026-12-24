//! The Assistant module (ADR-155): its switch, the view a DM gets of the local model server and
//! the cloud model, and how the chat swaps its model at run time.

#![allow(clippy::unwrap_used, clippy::disallowed_methods)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::routing::get;
use common::chat::{EventReader, collect, names};
use common::{Actor, World, assert_error, body_json};
use loreforge_server::chat::fake::{Beat, ScriptedModel};
use loreforge_server::chat::provider::ModelMessage;
use loreforge_server::chat::{Active, ActiveSource, CLOUD_NUM_CTX, ChatLimits};
use loreforge_server::config::DEFAULT_ASSISTANT_MODEL;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{Notify, Semaphore};

const MODULE: &str = "/api/v1/admin/modules/assistant";

// ---- a fake Ollama (version and models only) -----------------------------------------------------

#[derive(Clone)]
struct Fake {
    version: Arc<Mutex<&'static str>>,
    models: Arc<Mutex<Vec<&'static str>>>,
}

struct Ollama {
    fake: Fake,
    url: String,
}

impl Ollama {
    async fn start(version: &'static str, models: &[&'static str]) -> Self {
        let fake = Fake {
            version: Arc::new(Mutex::new(version)),
            models: Arc::new(Mutex::new(models.to_vec())),
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route(
                "/api/version",
                get(|State(fake): State<Fake>| async move {
                    axum::Json(json!({"version": *fake.version.lock().unwrap()}))
                }),
            )
            .route(
                "/api/tags",
                get(|State(fake): State<Fake>| async move {
                    let models: Vec<Value> = fake
                        .models
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|name| json!({"name": name, "model": name}))
                        .collect();
                    axum::Json(json!({"models": models}))
                }),
            )
            .with_state(fake.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { fake, url }
    }
}

async fn view(world: &World) -> Value {
    let response = world.app.get_as(MODULE, &world.dm.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    body_json(response).await
}

async fn put(world: &World, enabled: bool) -> axum::http::Response<axum::body::Body> {
    world
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&world.dm.cookie),
            Some(json!({"enabled": enabled})),
        )
        .await
}

async fn status(world: &World, who: &Actor) -> Value {
    body_json(world.app.get_as("/api/v1/chat/status", &who.cookie).await).await
}

// ---- the switch ----------------------------------------------------------------------------------

#[tokio::test]
async fn switching_on_needs_a_model() {
    let world = World::new().await;
    let before = view(&world).await;
    assert_eq!(before["enabled"], false);
    assert_eq!(before["available"], false);
    assert_eq!(before["provider"], "none");
    assert_eq!(before["local"]["source"], "none");
    assert_eq!(before["cloud"]["enabled"], false);
    assert_eq!(before["cloud"]["state"], "off");
    let snapshot = world.app.snapshot().await;
    assert_error(
        put(&world, true).await,
        StatusCode::CONFLICT,
        "assistant_not_set_up",
    )
    .await;
    assert_eq!(
        snapshot,
        world.app.snapshot().await,
        "a refused switch changed data"
    );
    // Switching off is always allowed.
    assert_eq!(put(&world, false).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_hand_set_url_without_a_row_is_on() {
    let ollama = Ollama::start("0.40.22", &[DEFAULT_ASSISTANT_MODEL]).await;
    let world = World::with_env(&[("OLLAMA_URL", &ollama.url)]).await;
    let on = view(&world).await;
    assert_eq!(on["enabled"], true);
    assert_eq!(on["available"], true);
    assert_eq!(on["provider"], "local");
    assert_eq!(on["local"]["source"], "env");
    assert_eq!(status(&world, &world.a).await["available"], true);
}

#[tokio::test]
async fn switching_off_is_a_real_off() {
    let ollama = Ollama::start("0.9.1", &[]).await;
    let world = World::with_env(&[("OLLAMA_URL", &ollama.url)]).await;
    let off = body_json(put(&world, false).await).await;
    assert_eq!(off["enabled"], false);
    assert_eq!(off["available"], false);
    assert_eq!(off["provider"], "none");
    for who in [&world.dm, &world.a] {
        assert_eq!(status(&world, who).await["available"], false);
        let response = world
            .app
            .post("/api/v1/chat/conversations", Some(&who.cookie), json!({}))
            .await;
        assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "chat_unavailable").await;
    }
    // The switch gates the chat, not the model.
    assert!(world.app.state.chat.model_available());
    assert!(!world.app.state.chat.available());
    // On again: a hand-set URL is a model.
    let on = body_json(put(&world, true).await).await;
    assert_eq!(on["enabled"], true);
    assert_eq!(on["available"], true);
    assert_eq!(status(&world, &world.a).await["available"], true);
}

#[tokio::test]
async fn a_turn_that_waited_while_the_assistant_was_switched_off_ends_as_unavailable() {
    let ollama = Ollama::start("0.9.1", &[]).await;
    let world = World::with_env(&[("OLLAMA_URL", &ollama.url)]).await;
    let release = Arc::new(Notify::new());
    let held = release.clone();
    let model = Arc::new(ScriptedModel::new(move |_, _| {
        vec![
            Beat::text("working"),
            Beat::Wait(held.clone()),
            Beat::text(" done"),
        ]
    }));
    install_scripted(&world, model, ActiveSource::LocalEnv, 1);
    let first = world.app.new_conversation(&world.dm, None).await;
    let second = world.app.new_conversation(&world.a, None).await;
    let mut running = EventReader::new(world.app.send_chat(&world.dm, None, first, "hold").await);
    assert_eq!(running.next().await.unwrap().name, "delta");
    // The player's turn waits for the only slot; then the Assistant is switched off.
    let waiting = world.app.send_chat(&world.a, None, second, "hello").await;
    assert_eq!(waiting.status(), StatusCode::OK);
    let waiting = tokio::spawn(collect(waiting));
    tokio::time::sleep(Duration::from_millis(100)).await;
    world.app.state.chat.unpin();
    assert_eq!(put(&world, false).await.status(), StatusCode::OK);
    release.notify_one();
    let events = waiting.await.unwrap();
    assert_eq!(names(&events).last(), Some(&"error"));
    assert_eq!(events.last().unwrap().data["error"]["code"], "chat_unavailable");
    running.rest().await;
}

// ---- what the DM sees ----------------------------------------------------------------------------

#[tokio::test]
async fn the_view_reports_what_the_model_server_says() {
    let model = DEFAULT_ASSISTANT_MODEL;
    let ollama = Ollama::start("0.5.4", &[]).await;
    let world = World::with_env(&[("OLLAMA_URL", &ollama.url)]).await;
    let local = view(&world).await["local"].clone();
    assert_eq!(local["reachable"], true);
    assert_eq!(local["version"], "0.5.4");
    assert_eq!(local["toolsSupported"], false);
    assert_eq!(local["modelReady"], false);
    assert_eq!(local["model"], model);
    assert_eq!(local["numCtx"], 16_384);
    let host = local["host"].as_str().unwrap();
    assert!(ollama.url.ends_with(host), "{host} in {}", ollama.url);

    *ollama.fake.version.lock().unwrap() = "0.9.1";
    *ollama.fake.models.lock().unwrap() = vec![model];
    let local = view(&world).await["local"].clone();
    assert_eq!(local["toolsSupported"], true);
    assert_eq!(local["modelReady"], true);

    // Another model is not the configured one.
    *ollama.fake.models.lock().unwrap() = vec!["other:7b"];
    assert_eq!(view(&world).await["local"]["modelReady"], false);
}

#[tokio::test]
async fn a_model_named_without_a_tag_is_its_latest() {
    let ollama = Ollama::start("0.9.1", &["qwen2.5:latest"]).await;
    let world = World::with_env(&[("OLLAMA_URL", &ollama.url), ("ASSISTANT_MODEL", "qwen2.5")]).await;
    *ollama.fake.version.lock().unwrap() = "0.9.1";
    *ollama.fake.models.lock().unwrap() = vec!["qwen2.5:latest"];
    let local = view(&world).await["local"].clone();
    assert_eq!(local["model"], "qwen2.5");
    assert_eq!(local["modelReady"], true);
    // Another tag of the same name is a different model.
    *ollama.fake.models.lock().unwrap() = vec!["qwen2.5:7b"];
    assert_eq!(view(&world).await["local"]["modelReady"], false);
}

#[tokio::test]
async fn an_unreachable_server_is_reported_not_an_error() {
    // Nothing listens on port 9 of the loopback address.
    let world = World::with_env(&[("OLLAMA_URL", "http://127.0.0.1:9")]).await;
    let local = view(&world).await["local"].clone();
    assert_eq!(local["source"], "env");
    assert_eq!(local["reachable"], false);
    assert!(local["version"].is_null());
    assert!(local["toolsSupported"].is_null());
    assert!(local["modelReady"].is_null());
}

#[tokio::test]
async fn the_view_never_contains_a_key() {
    let world = World::new().await;
    let text = serde_json::to_string(&view(&world).await).unwrap();
    for forbidden in ["\"key\"", "apiKey", "secret", "sk-ant"] {
        assert!(!text.contains(forbidden), "{forbidden} in {text}");
    }
    let cloud = &view(&world).await["cloud"];
    assert_eq!(cloud["keySet"], false);
    assert!(cloud["keyHint"].is_null());
    assert_eq!(cloud["model"], "claude-opus-5-5");
    assert_eq!(cloud["modelChoices"].as_array().unwrap().len(), 3);
    assert_eq!(cloud["dailyTokenCeiling"], 2_000_000);
    assert_eq!(cloud["budgetTokens"], CLOUD_NUM_CTX);
    assert_eq!(cloud["allowed"], true);
}

#[tokio::test]
async fn the_hosts_cloud_switch_shows_and_a_row_without_a_key_is_off() {
    let world = World::with_env(&[("ASSISTANT_CLOUD", "off")]).await;
    assert_eq!(view(&world).await["cloud"]["allowed"], false);

    let world = World::new().await;
    {
        let mut conn = world.app.db.write().await.unwrap();
        loreforge_server::repo::modules::set_state(&mut conn, "assistant_cloud", "installed", 1)
            .await
            .unwrap();
        conn.commit().await.unwrap();
    }
    // A restored backup comes back with the row and no key file: off, and it says why.
    loreforge_server::chat::module::refresh(&world.app.state).await;
    let cloud = view(&world).await["cloud"].clone();
    assert_eq!(cloud["enabled"], true);
    assert_eq!(cloud["keySet"], false);
    assert_eq!(cloud["state"], "keyMissing");
    assert_eq!(view(&world).await["provider"], "none");
    assert_eq!(status(&world, &world.a).await["cloud"], false);
}

// ---- the chat status -----------------------------------------------------------------------------

fn install_scripted(world: &World, model: Arc<ScriptedModel>, source: ActiveSource, withheld: u8) {
    let limits = ChatLimits {
        num_ctx: if source == ActiveSource::Cloud {
            CLOUD_NUM_CTX
        } else {
            16_384
        },
        ..ChatLimits::default()
    };
    world.app.state.chat.install(Active {
        id: 0,
        provider: model,
        limits,
        slots: Arc::new(Semaphore::new(limits.concurrent_turns)),
        available: true,
        source,
        cloud: None,
        rulebooks_withheld: withheld == 1,
    });
}

#[tokio::test]
async fn the_chat_status_tells_everyone_about_the_cloud_and_only_a_dm_about_the_rulebooks() {
    let world = World::new().await;
    let model = Arc::new(ScriptedModel::new(|_, _| vec![]));
    install_scripted(&world, model, ActiveSource::Cloud, 1);
    let dm = status(&world, &world.dm).await;
    assert_eq!(dm["cloud"], true);
    assert_eq!(dm["rulebooksWithheld"], true);
    let player = status(&world, &world.a).await;
    assert_eq!(player["cloud"], true);
    assert_eq!(player["rulebooksWithheld"], false);
    // A DM viewing as a player is told what that player is told.
    let response = world
        .app
        .call_viewing_as(
            Method::GET,
            "/api/v1/chat/status",
            Some(&world.dm.cookie),
            &world.a.id.to_string(),
            None,
        )
        .await;
    let viewing = body_json(response).await;
    assert_eq!(viewing["cloud"], true);
    assert_eq!(viewing["rulebooksWithheld"], false);
}

// ---- changing the model at run time --------------------------------------------------------------

#[tokio::test]
async fn a_pinned_provider_survives_the_module_rows_until_unpinned() {
    let ollama = Ollama::start("0.9.1", &[]).await;
    let world = World::with_env(&[("OLLAMA_URL", &ollama.url)]).await;
    let fake = Arc::new(ScriptedModel::new(|_, _| vec![Beat::text("fake")]));
    world.app.state.chat.use_provider(fake);
    assert_eq!(world.app.state.chat.provider().kind(), "scripted");
    // A pinned provider is a model for modules that need one, as it is for the chat.
    assert!(world.app.state.chat.model_available());
    assert_eq!(put(&world, false).await.status(), StatusCode::OK);
    assert_eq!(world.app.state.chat.provider().kind(), "scripted");
    assert!(world.app.state.chat.available());
    world.app.state.chat.unpin();
    loreforge_server::chat::module::refresh(&world.app.state).await;
    assert!(!world.app.state.chat.available());
}

#[tokio::test]
async fn a_queued_turn_runs_on_the_model_that_is_there_when_it_gets_its_slot() {
    let world = World::new().await;
    let release = Arc::new(Notify::new());
    let held = release.clone();
    let cloud = Arc::new(ScriptedModel::new(move |request, _| {
        if request.messages.iter().any(|m| format!("{m:?}").contains("hold")) {
            // The first round waits and then calls a tool, so the turn needs a second round
            // after the model was swapped.
            if request
                .messages
                .iter()
                .any(|m| matches!(m, ModelMessage::Tool { .. }))
            {
                vec![Beat::text("cloud finished")]
            } else {
                vec![
                    Beat::text("cloud"),
                    Beat::Wait(held.clone()),
                    Beat::call("list_universes", json!({})),
                ]
            }
        } else {
            vec![Beat::text("cloud answer")]
        }
    }));
    let local = Arc::new(ScriptedModel::new(|_, _| vec![Beat::text("local answer")]));
    install_scripted(&world, cloud.clone(), ActiveSource::Cloud, 1);
    let first = world.app.new_conversation(&world.dm, None).await;
    let second = world.app.new_conversation(&world.a, None).await;
    let mut running = EventReader::new(world.app.send_chat(&world.dm, None, first, "hold").await);
    let first_delta = running.next().await.unwrap();
    assert_eq!(first_delta.data["text"], "cloud");
    let waiting = tokio::spawn(collect(
        world.app.send_chat(&world.a, None, second, "hello").await,
    ));
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The Assistant moves to a local model while the player waits for the cloud's only slot.
    install_scripted(&world, local.clone(), ActiveSource::LocalEnv, 0);
    release.notify_one();
    let events = waiting.await.unwrap();
    assert_eq!(names(&events).last(), Some(&"done"), "{events:?}");
    assert_eq!(common::chat::answer(&events), "local answer");
    assert!(
        cloud
            .requests()
            .iter()
            .all(|r| !format!("{r:?}").contains("hello")),
        "the player's message reached the cloud model"
    );
    assert_eq!(local.requests().len(), 1);
    // The turn that was running finished on the model it started with, second round included.
    let finished = running.rest().await;
    assert_eq!(names(&finished).last(), Some(&"done"), "{finished:?}");
    assert!(
        common::chat::answer(&finished).contains("cloud finished"),
        "{finished:?}"
    );
    assert_eq!(
        cloud.requests().len(),
        2,
        "the running turn's second round went elsewhere"
    );
    assert_eq!(
        local.requests().len(),
        1,
        "the running turn moved to the new model"
    );
}

#[tokio::test]
async fn the_queue_wait_is_one_deadline_across_a_change_of_model() {
    let world = World::new().await;
    let release = Arc::new(Notify::new());
    let held = release.clone();
    let first_model = Arc::new(ScriptedModel::new(move |request, _| {
        if format!("{:?}", request.messages).contains("hold") {
            vec![Beat::text("busy"), Beat::Wait(held.clone())]
        } else {
            vec![Beat::text("never")]
        }
    }));
    install_scripted(&world, first_model, ActiveSource::Cloud, 1);
    world.app.state.chat.set_limits(ChatLimits {
        queue_wait: Duration::from_millis(1500),
        ..world.app.state.chat.limits()
    });
    let first = world.app.new_conversation(&world.dm, None).await;
    let second = world.app.new_conversation(&world.a, None).await;
    let mut running = EventReader::new(world.app.send_chat(&world.dm, None, first, "hold").await);
    assert_eq!(running.next().await.unwrap().name, "delta");
    let started = Instant::now();
    let waiting = tokio::spawn(collect(
        world.app.send_chat(&world.a, None, second, "hello").await,
    ));
    tokio::time::sleep(Duration::from_millis(1000)).await;
    // A new model whose only slot is taken by someone else for good.
    let other = Arc::new(ScriptedModel::new(|_, _| vec![Beat::text("other")]));
    install_scripted(&world, other, ActiveSource::LocalEnv, 0);
    let jammed = world.app.state.chat.model_slots().acquire_owned().await.unwrap();
    release.notify_one();
    let events = waiting.await.unwrap();
    assert_eq!(events.last().unwrap().data["error"]["code"], "busy", "{events:?}");
    // One deadline of 1.5 s from the start. A wait that began again at the swap (after 1 s)
    // would end at about 2.5 s.
    assert!(
        started.elapsed() >= Duration::from_millis(1400),
        "the wait ended early: {:?}",
        started.elapsed()
    );
    assert!(
        started.elapsed() < Duration::from_millis(2000),
        "the wait started again instead of keeping its deadline: {:?}",
        started.elapsed()
    );
    drop(jammed);
    running.rest().await;
}

#[tokio::test]
async fn an_account_may_start_a_hundred_cloud_turns_a_day() {
    let world = World::new().await;
    let model = Arc::new(ScriptedModel::new(|_, _| vec![Beat::text("ok")]));
    install_scripted(&world, model, ActiveSource::Cloud, 1);
    let conversation = world.app.new_conversation(&world.a, None).await;
    let now = world.app.state.clock.now_ms();
    for _ in 0..99 {
        world.app.state.chat.admit(world.a.id, now).unwrap();
    }
    // The 100th is this one.
    let events = world.app.say(&world.a, None, conversation, "last").await;
    assert_eq!(names(&events).last(), Some(&"done"));
    let response = world
        .app
        .send_chat(&world.a, None, conversation, "one more")
        .await;
    assert_error(response, StatusCode::TOO_MANY_REQUESTS, "chat_cloud_daily_limit").await;
    // Someone else, and the local model, are not held back.
    let other = world.app.new_conversation(&world.b, None).await;
    assert_eq!(
        names(&world.app.say(&world.b, None, other, "hello").await).last(),
        Some(&"done")
    );
    let local = Arc::new(ScriptedModel::new(|_, _| vec![Beat::text("local")]));
    install_scripted(&world, local, ActiveSource::LocalEnv, 0);
    assert_eq!(
        names(&world.app.say(&world.a, None, conversation, "free").await).last(),
        Some(&"done")
    );
}

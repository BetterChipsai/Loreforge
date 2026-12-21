//! The Assistant's model on a server of the DM's own (ADR-161): the model a DM picks from the list
//! compiled in, a model server on another computer, the model an install downloads, and the
//! models a change leaves behind, which are deleted.

#![allow(clippy::unwrap_used, clippy::disallowed_methods, clippy::disallowed_types)]

mod common;

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::routing::{delete, get};
use axum::{Json, Router};
use common::manager_fake::{ASSISTANT, assistant_status, eventually, ollama as model_server, setup};
use common::{World, assert_error, body_json};
use loreforge_server::chat::ActiveSource;
use serde_json::{Value, json};
use tokio::net::TcpListener;

const MODULE: &str = "/api/v1/admin/modules/assistant";
const LOCAL: &str = "/api/v1/admin/modules/assistant/local";
const INKLING: &str = "inkling-2-mini:26b-a5b";
const GEMMA: &str = "gemma4:12b-it-q4_K_M";
const QWEN4: &str = "qwen4:35b-a3b-q4_K_M";
const QWEN25: &str = "qwen2.5:14b-instruct-q4_K_M";

// ---- a fake Ollama: its version, its models, and deleting one ------------------------------------

#[derive(Clone, Default)]
struct Fake {
    models: Arc<Mutex<Vec<String>>>,
    deleted: Arc<Mutex<Vec<String>>>,
}

struct Ollama {
    fake: Fake,
    url: String,
}

impl Ollama {
    async fn start(models: &[&str]) -> Self {
        let fake = Fake {
            models: Arc::new(Mutex::new(models.iter().map(|&m| m.to_owned()).collect())),
            ..Fake::default()
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route(
                "/api/version",
                get(|| async { Json(json!({"version": "0.40.22"})) }),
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
                    Json(json!({"models": models}))
                }),
            )
            .route(
                "/api/delete",
                delete(|State(fake): State<Fake>, Json(body): Json<Value>| async move {
                    let name = body["model"].as_str().unwrap_or_default().to_owned();
                    let mut models = fake.models.lock().unwrap();
                    if !models.contains(&name) {
                        return StatusCode::NOT_FOUND;
                    }
                    models.retain(|model| *model != name);
                    fake.deleted.lock().unwrap().push(name);
                    StatusCode::OK
                }),
            )
            .with_state(fake.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { fake, url }
    }

    fn deleted(&self) -> Vec<String> {
        let mut deleted = self.fake.deleted.lock().unwrap().clone();
        deleted.sort();
        deleted
    }

    fn models(&self) -> Vec<String> {
        let mut models = self.fake.models.lock().unwrap().clone();
        models.sort();
        models
    }
}

async fn view(world: &World) -> Value {
    let response = world.app.get_as(MODULE, &world.dm.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    body_json(response).await
}

async fn pick(world: &World, body: Value) -> axum::http::Response<axum::body::Body> {
    world
        .app
        .call(Method::PUT, LOCAL, Some(&world.dm.cookie), Some(body))
        .await
}

// ---- the pick -----------------------------------------------------------------------------------

#[tokio::test]
async fn a_dm_picks_a_model_from_the_list() {
    let world = World::new().await;
    let local = view(&world).await["local"].clone();
    assert_eq!(local["modelId"], "inkling-2-mini");
    assert_eq!(local["model"], INKLING);
    assert_eq!(local["modelSetByHost"], false);
    assert_eq!(local["choiceRemoved"], false);
    assert!(local["remoteUrl"].is_null());
    let tags: Vec<&str> = local["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["tag"].as_str().unwrap())
        .collect();
    assert_eq!(tags, [INKLING, GEMMA, QWEN4]);
    assert_eq!(local["models"][0]["recommended"], true);
    assert_eq!(local["models"][1]["name"], "Gemma 4 12B");
    assert_eq!(local["models"][2]["downloadBytes"], 37_u64 << 30);

    let response = pick(&world, json!({"model": "gemma-4-12b", "remoteUrl": null})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let local = body_json(response).await["local"].clone();
    assert_eq!(local["modelId"], "gemma-4-12b");
    assert_eq!(local["model"], GEMMA);
    assert_eq!(view(&world).await["local"]["model"], GEMMA);

    let snapshot = world.app.snapshot().await;
    for model in ["gone-1b", "", GEMMA] {
        assert_error(
            pick(&world, json!({"model": model, "remoteUrl": null})).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            "assistant_local_model_invalid",
        )
        .await;
    }
    assert_eq!(
        snapshot,
        world.app.snapshot().await,
        "a refused pick changed data"
    );
}

#[tokio::test]
async fn only_a_dm_picks_and_never_as_a_player() {
    let world = World::new().await;
    let body = json!({"model": "gemma-4-12b", "remoteUrl": "192.168.1.50"});
    let player = world
        .app
        .call(Method::PUT, LOCAL, Some(&world.a.cookie), Some(body.clone()))
        .await;
    assert_eq!(player.status(), StatusCode::FORBIDDEN);
    let anonymous = world.app.call(Method::PUT, LOCAL, None, Some(body)).await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    assert!(view(&world).await["local"]["remoteUrl"].is_null());
}

// ---- a model server on another computer ---------------------------------------------------------

#[tokio::test]
async fn a_model_server_on_another_computer() {
    let ollama = Ollama::start(&[GEMMA]).await;
    let world = World::new().await;
    let response = pick(&world, json!({"model": "gemma-4-12b", "remoteUrl": ollama.url})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let local = body_json(response).await["local"].clone();
    assert_eq!(local["source"], "remote");
    assert_eq!(local["remoteUrl"], format!("{}/", ollama.url));
    assert!(ollama.url.ends_with(local["host"].as_str().unwrap()));
    assert_eq!(local["reachable"], true);
    assert_eq!(local["version"], "0.40.22");
    assert_eq!(local["modelReady"], true);
    assert_eq!(local["models"][2]["needsNewerOllama"], false);

    // It is a model: the Assistant can be switched on, and answers from there.
    let on = world
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&world.dm.cookie),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(on.status(), StatusCode::OK);
    assert_eq!(body_json(on).await["provider"], "local");
    assert_eq!(world.app.state.chat.active().source, ActiveSource::LocalRemote);
    let status = body_json(world.app.get_as("/api/v1/chat/status", &world.a.cookie).await).await;
    assert_eq!(status["available"], true);

    // A model the other computer doesn't have: the card says so.
    let local = body_json(pick(&world, json!({"model": "qwen-4-35b", "remoteUrl": ollama.url})).await).await
        ["local"]
        .clone();
    assert_eq!(local["modelReady"], false);
    // Nothing on another computer is ever deleted.
    assert!(ollama.deleted().is_empty());

    // Back to this server's own, which has no model server: nothing answers.
    let local =
        body_json(pick(&world, json!({"model": "gemma-4-12b", "remoteUrl": null})).await).await["local"]
            .clone();
    assert_eq!(local["source"], "none");
    assert_eq!(world.app.state.chat.active().source, ActiveSource::None);
}

#[tokio::test]
async fn an_address_must_be_one() {
    let world = World::new().await;
    let snapshot = world.app.snapshot().await;
    for address in [
        "",
        "ftp://192.168.1.50",
        "http://user:secret@192.168.1.50:11434",
        "http://192.168.1.50:11434/api",
        "192.168.1.50:99999",
        "two words",
    ] {
        assert_error(
            pick(&world, json!({"model": "gemma-4-12b", "remoteUrl": address})).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            "assistant_server_invalid",
        )
        .await;
    }
    assert_eq!(snapshot, world.app.snapshot().await);
    // As typed: an IP address alone is Ollama's port.
    let local = body_json(
        pick(
            &world,
            json!({"model": "gemma-4-12b", "remoteUrl": " 127.0.0.1 "}),
        )
        .await,
    )
    .await["local"]
        .clone();
    assert_eq!(local["remoteUrl"], "http://127.0.0.1:11434/");
}

#[tokio::test]
async fn the_hosts_settings_win() {
    let ollama = Ollama::start(&["qwen3:8b"]).await;
    let world = World::with_env(&[("OLLAMA_URL", &ollama.url), ("ASSISTANT_MODEL", "qwen3:8b")]).await;
    let other = Ollama::start(&[GEMMA]).await;
    let response = pick(&world, json!({"model": "gemma-4-12b", "remoteUrl": other.url})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let local = body_json(response).await["local"].clone();
    // Saved, but the host's server and model answer.
    assert_eq!(local["source"], "env");
    assert_eq!(local["model"], "qwen3:8b");
    assert_eq!(local["modelSetByHost"], true);
    assert!(local["modelId"].is_null());
    assert_eq!(local["remoteUrl"], format!("{}/", other.url));
    assert_eq!(world.app.state.chat.active().source, ActiveSource::LocalEnv);
}

// ---- with the module manager --------------------------------------------------------------------

#[tokio::test]
async fn an_install_downloads_the_picked_model() {
    let rag = setup(false).await;
    let response = rag
        .app
        .call(
            Method::PUT,
            LOCAL,
            Some(&rag.dm.cookie),
            Some(json!({"model": "qwen-4-35b", "remoteUrl": null})),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let check = rag
        .app
        .get_as(&format!("{ASSISTANT}/install-check"), &rag.dm.cookie)
        .await;
    assert_eq!(check.status(), StatusCode::OK);
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    let install = rag.fake.calls_to(Method::POST, "/assistant/install");
    assert_eq!(
        install[0].body,
        Some(json!({"model": QWEN4, "modelBytes": 37_u64 << 30}))
    );
    // While the job runs, the pick waits.
    assert_error(
        rag.app
            .call(
                Method::PUT,
                LOCAL,
                Some(&rag.dm.cookie),
                Some(json!({"model": "gemma-4-12b", "remoteUrl": null})),
            )
            .await,
        StatusCode::CONFLICT,
        "busy",
    )
    .await;
}

/// The manager's model server holds the models it downloaded; once the picked one is there, the
/// others go, except a model the host pulled by hand and what Sourcebooks may use.
#[tokio::test]
async fn a_change_of_model_deletes_the_ones_it_replaced() {
    let ollama = Ollama::start(&[INKLING, GEMMA, QWEN25, "llama3.2:latest"]).await;
    let rag = setup(false).await;
    rag.app
        .state
        .chat
        .use_managed_endpoint(format!("{}/", ollama.url).parse().unwrap());
    rag.fake.set_for("assistant", assistant_status("installed", None));
    *rag.fake.components.lock().unwrap() = model_server("ollama/ollama:0.40.22", false, &[]);
    rag.set_row_of("assistant", "installed").await;
    rag.installer().await;
    assert_eq!(rag.source(), ActiveSource::LocalManaged);

    // A model that isn't downloaded yet: nothing goes.
    let pick_model = |model: &'static str| {
        let rag = &rag;
        async move {
            let response = rag
                .app
                .call(
                    Method::PUT,
                    LOCAL,
                    Some(&rag.dm.cookie),
                    Some(json!({"model": model, "remoteUrl": null})),
                )
                .await;
            assert_eq!(response.status(), StatusCode::OK);
        }
    };
    pick_model("qwen-4-35b").await;
    assert!(
        loreforge_server::chat::cleanup::run(&rag.app.state)
            .await
            .is_empty()
    );
    assert!(ollama.deleted().is_empty());

    // Gemma is there: Inkling and the former Qwen 2.5 go, the host's own model stays.
    pick_model("gemma-4-12b").await;
    eventually("the replaced models are deleted", || async {
        ollama.deleted().len() == 2
    })
    .await;
    assert_eq!(ollama.deleted(), [INKLING, QWEN25]);
    assert_eq!(ollama.models(), [GEMMA, "llama3.2:latest"]);

    // With Sourcebooks on the same server, whose model can't be read here, every model it may
    // ask for stays.
    ollama
        .fake
        .models
        .lock()
        .unwrap()
        .extend([INKLING.to_owned(), QWEN25.to_owned(), QWEN4.to_owned()]);
    *rag.fake.components.lock().unwrap() = model_server("ollama/ollama:0.40.22", false, &["sourcebooks"]);
    let deleted = loreforge_server::chat::cleanup::run(&rag.app.state).await;
    assert_eq!(deleted, [QWEN4]);
    assert!(ollama.models().contains(&INKLING.to_owned()));
    assert!(ollama.models().contains(&QWEN25.to_owned()));
}

/// Sourcebooks asks the manager's model server for the DM's model too (ADR-161), so that server is
/// cleaned whatever the Assistant uses; a model server on another computer never is.
#[tokio::test]
async fn the_managers_server_is_cleaned_while_the_assistant_uses_another_computer() {
    let managed = Ollama::start(&[INKLING, GEMMA, QWEN4]).await;
    let remote = Ollama::start(&[INKLING, GEMMA, QWEN4]).await;
    let rag = setup(false).await;
    rag.app
        .state
        .chat
        .use_managed_endpoint(format!("{}/", managed.url).parse().unwrap());
    rag.fake
        .set_for("assistant", assistant_status("not_installed", None));
    *rag.fake.components.lock().unwrap() = model_server("ollama/ollama:0.40.22", false, &["sourcebooks"]);
    rag.installer().await;
    let response = rag
        .app
        .call(
            Method::PUT,
            LOCAL,
            Some(&rag.dm.cookie),
            Some(json!({"model": "gemma-4-12b", "remoteUrl": remote.url})),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(rag.source(), ActiveSource::LocalRemote);

    // Sourcebooks' service can't be read here, so every model it may ask for stays; Qwen 4 goes.
    eventually("the replaced model is deleted", || async {
        managed.deleted().len() == 1
    })
    .await;
    assert_eq!(managed.deleted(), [QWEN4]);
    assert!(remote.deleted().is_empty());

    // Without the manager's model server, nothing is asked.
    *rag.fake.components.lock().unwrap() = json!([]);
    managed.fake.models.lock().unwrap().push(QWEN4.to_owned());
    assert!(
        loreforge_server::chat::cleanup::run(&rag.app.state)
            .await
            .is_empty()
    );
}

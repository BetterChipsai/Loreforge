//! DM suggestions (ADR-156) end to end against a scripted model: the module switch, who may ask,
//! what the model reads (only the passage, the DM's note and the player's own view), how answers
//! are read, and the reveal of the edited text to one player.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::{
    Actor, TestApp, World, assert_error, body_json, dm_only, doc, everyone, only, paragraph, secret,
};
use loreforge_domain::suggestions::{Ask, system_prompt};
use loreforge_server::chat::fake::{Beat, ScriptedModel};
use loreforge_server::chat::provider::{ModelError, ModelMessage, ModelRequest};
use loreforge_server::chat::{Active, ActiveSource, ChatLimits};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use uuid::Uuid;

/// A model that answers every request with `beats`.
fn answers(beats: Vec<Beat>) -> ScriptedModel {
    ScriptedModel::new(move |_, _| beats.clone())
}

fn checks_call() -> Beat {
    Beat::call(
        "suggest_checks",
        json!({"checks": [
            {"skill": "Arcana", "why": "She reads the sigils.", "steps": [
                {"dc": 15, "learns": "The sigils bind something."},
                {"dc": 10, "learns": "The sigils are old."}
            ]},
            {"skill": "History", "why": "She knows old cults.", "steps": [{"dc": 20, "learns": "A cult built it."}]}
        ]}),
    )
}

fn knowledge_call(text: &str) -> Beat {
    Beat::call(
        "suggest_knowledge",
        json!({"text": text, "note": "15 beats DC 10, not 20."}),
    )
}

/// The user message of a request.
fn prompt(request: &ModelRequest) -> String {
    request
        .messages
        .iter()
        .find_map(|message| match message {
            ModelMessage::User(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap()
}

struct Table {
    world: World,
    model: Arc<ScriptedModel>,
    /// Visible to everyone: an open paragraph, a DM-only block, a block for A and one for B.
    temple: Uuid,
    /// DM only.
    vault: Uuid,
}

const PASSAGE: &str = "zqthecultzq built it to bind a demon.";

async fn table(model: Option<ScriptedModel>, enabled: bool) -> Table {
    table_on(World::new().await, model, enabled).await
}

async fn table_on(world: World, model: Option<ScriptedModel>, enabled: bool) -> Table {
    let model = model.map(Arc::new);
    if let Some(model) = &model {
        world.app.state.chat.use_provider(model.clone());
    }
    let open = world.universe("Open", everyone()).await;
    let temple = world
        .page(
            open,
            "The Sunken Temple",
            everyone(),
            doc(vec![
                paragraph("zqopenzq The temple sits in the marsh."),
                secret(dm_only(), &format!("zqdmonlyzq {PASSAGE}")),
                secret(only(&[world.a.id]), "zqaknowszq A heard the bell."),
                secret(only(&[world.b.id]), "zqbknowszq B saw the door."),
                paragraph("Frogs live there."),
            ]),
            None,
        )
        .await;
    let vault = world
        .page(
            open,
            "The Vault",
            dm_only(),
            doc(vec![paragraph("zqvaultzq Gold.")]),
            None,
        )
        .await;
    world
        .typed_page(
            open,
            "character",
            "Mira",
            everyone(),
            json!({
                "quickFacts": {
                    "characterType": {"value": {"key": "playerCharacter"}},
                    "playerAccount": {"value": world.a.id},
                    "languages": {"value": ["zqdraconiczq Draconic"]},
                    "occupation": {"value": "zqoccupationzq Archivist"},
                },
                "personality": {"savviesIneptitudes": {"value": doc(vec![paragraph("zqsavvyzq Reads old scripts")])}},
                "appearance": {"specialAbilities": {"value": doc(vec![paragraph("zqdarkvisionzq Darkvision")])}},
                "possessions": {"skillsStats": {"value": doc(vec![paragraph("zqarcanazq Arcana +7")])}},
                "dm": {"secrets": {"value": doc(vec![paragraph("zqpcsecretzq She is a changeling.")])}},
            }),
            None,
        )
        .await;
    world
        .typed_page(
            open,
            "character",
            "Tobin",
            everyone(),
            json!({
                "quickFacts": {
                    "characterType": {"value": {"key": "playerCharacter"}},
                    "playerAccount": {"value": world.b.id},
                },
                "possessions": {"skillsStats": {"value": doc(vec![paragraph("zqtobinzq Athletics +5")])}},
            }),
            None,
        )
        .await;
    let table = Table {
        world,
        model: model.unwrap_or_else(|| Arc::new(answers(vec![]))),
        temple,
        vault,
    };
    if enabled {
        let response = table.switch(true).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    table
}

impl Table {
    fn app(&self) -> &TestApp {
        &self.world.app
    }

    async fn switch(&self, enabled: bool) -> axum::http::Response<axum::body::Body> {
        self.app()
            .call(
                Method::PUT,
                "/api/v1/admin/modules/dm-suggestions",
                Some(&self.world.dm.cookie),
                Some(json!({"enabled": enabled})),
            )
            .await
    }

    fn ask(&self, page: Uuid, player: &Actor) -> Value {
        json!({
            "pageId": page,
            "playerId": player.id,
            "selection": PASSAGE,
            "approach": "She studies the carvings.",
            "language": "de",
        })
    }

    async fn checks(&self, who: &Actor, body: Value) -> axum::http::Response<axum::body::Body> {
        self.app()
            .post("/api/v1/suggestions/checks", Some(&who.cookie), body)
            .await
    }

    async fn knowledge(&self, who: &Actor, body: Value) -> axum::http::Response<axum::body::Body> {
        self.app()
            .post("/api/v1/suggestions/knowledge", Some(&who.cookie), body)
            .await
    }

    async fn reveal(&self, who: &Actor, body: Value) -> axum::http::Response<axum::body::Body> {
        self.app()
            .post("/api/v1/suggestions/reveal", Some(&who.cookie), body)
            .await
    }
}

#[tokio::test]
async fn the_module_is_off_until_a_dm_switches_it_on() {
    let t = table(None, false).await;
    let dm = &t.world.dm;
    let view = body_json(
        t.app()
            .get_as("/api/v1/admin/modules/dm-suggestions", &dm.cookie)
            .await,
    )
    .await;
    assert_eq!(view, json!({"enabled": false, "modelAvailable": false}));

    for player in [&t.world.a, &t.world.b] {
        assert_error(
            t.app()
                .get_as("/api/v1/admin/modules/dm-suggestions", &player.cookie)
                .await,
            StatusCode::FORBIDDEN,
            "forbidden",
        )
        .await;
        let response = t
            .app()
            .call(
                Method::PUT,
                "/api/v1/admin/modules/dm-suggestions",
                Some(&player.cookie),
                Some(json!({"enabled": true})),
            )
            .await;
        assert_error(response, StatusCode::FORBIDDEN, "forbidden").await;
    }

    let on = t.switch(true).await;
    assert_eq!(
        body_json(on).await,
        json!({"enabled": true, "modelAvailable": false})
    );
    t.app().state.chat.use_provider(Arc::new(answers(vec![])));
    let view = body_json(
        t.app()
            .get_as("/api/v1/admin/modules/dm-suggestions", &dm.cookie)
            .await,
    )
    .await;
    assert_eq!(view, json!({"enabled": true, "modelAvailable": true}));
    assert_eq!(
        body_json(t.switch(false).await).await,
        json!({"enabled": false, "modelAvailable": true})
    );
}

#[tokio::test]
async fn while_the_module_is_off_its_endpoints_do_not_exist() {
    let t = table(Some(answers(vec![checks_call()])), false).await;
    let dm = &t.world.dm;
    assert_error(
        t.checks(dm, t.ask(t.temple, &t.world.a)).await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    let mut knowledge = t.ask(t.temple, &t.world.a);
    knowledge["skill"] = json!("arcana");
    knowledge["roll"] = json!(15);
    assert_error(
        t.knowledge(dm, knowledge).await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    let reveal = json!({"pageId": t.temple, "playerId": t.world.a.id, "text": "You see."});
    assert_error(t.reveal(dm, reveal).await, StatusCode::NOT_FOUND, "not_found").await;
    assert!(t.model.requests().is_empty());
}

#[tokio::test]
async fn without_a_model_suggestions_are_unavailable() {
    let t = table(None, true).await;
    assert_error(
        t.checks(&t.world.dm, t.ask(t.temple, &t.world.a)).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "suggestions_unavailable",
    )
    .await;
}

#[tokio::test]
async fn the_assistant_switch_gates_only_the_chat() {
    let model = Arc::new(answers(vec![checks_call()]));
    let t = table_on(World::new().await, None, true).await;
    // The Assistant is switched off; a model is still set up (the scripted one stands in for it).
    let response = t
        .app()
        .call(
            Method::PUT,
            "/api/v1/admin/modules/assistant",
            Some(&t.world.dm.cookie),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let limits = ChatLimits::default();
    t.app().state.chat.install(Active {
        id: 0,
        provider: model.clone(),
        limits,
        slots: Arc::new(Semaphore::new(limits.concurrent_turns)),
        available: false,
        source: ActiveSource::LocalEnv,
        cloud: None,
        rulebooks_withheld: false,
    });
    assert!(!t.app().state.chat.available());
    let view = body_json(
        t.app()
            .get_as("/api/v1/admin/modules/dm-suggestions", &t.world.dm.cookie)
            .await,
    )
    .await;
    assert_eq!(view, json!({"enabled": true, "modelAvailable": true}));
    let response = t.checks(&t.world.dm, t.ask(t.temple, &t.world.a)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(model.requests().len(), 1);
}

#[tokio::test]
async fn players_and_a_dm_viewing_as_a_player_get_nothing() {
    let t = table(Some(answers(vec![checks_call()])), true).await;
    for player in [&t.world.a, &t.world.b] {
        assert_error(
            t.checks(player, t.ask(t.temple, player)).await,
            StatusCode::FORBIDDEN,
            "forbidden",
        )
        .await;
        let reveal = json!({"pageId": t.temple, "playerId": player.id, "text": "You see."});
        assert_error(t.reveal(player, reveal).await, StatusCode::FORBIDDEN, "forbidden").await;
    }
    let response = t
        .app()
        .call_viewing_as(
            Method::POST,
            "/api/v1/suggestions/checks",
            Some(&t.world.dm.cookie),
            &t.world.a.id.to_string(),
            Some(t.ask(t.temple, &t.world.a)),
        )
        .await;
    assert_error(response, StatusCode::FORBIDDEN, "view_as_read_only").await;
    assert!(t.model.requests().is_empty());
}

#[tokio::test]
async fn checks_come_back_best_first_with_their_steps_in_order() {
    let t = table(
        Some(answers(vec![Beat::text("Let me think. "), checks_call()])),
        true,
    )
    .await;
    let response = t.checks(&t.world.dm, t.ask(t.temple, &t.world.a)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body_json(response).await;
    assert_eq!(
        view,
        json!({
            "checks": [
                {"skill": "arcana", "why": "She reads the sigils.", "steps": [
                    {"dc": 10, "learns": "The sigils are old."},
                    {"dc": 15, "learns": "The sigils bind something."}
                ]},
                {"skill": "history", "why": "She knows old cults.", "steps": [{"dc": 20, "learns": "A cult built it."}]}
            ],
            "playerCanSeePage": true
        })
    );
}

#[tokio::test]
async fn the_model_reads_the_passage_and_only_what_the_player_can_see() {
    let t = table(Some(answers(vec![checks_call()])), true).await;
    let response = t.checks(&t.world.dm, t.ask(t.temple, &t.world.a)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let requests = t.model.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.system, system_prompt(Ask::Checks));
    assert_eq!(request.messages.len(), 1);
    let tools: Vec<&str> = request.tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(tools, ["suggest_checks"]);

    let text = prompt(request);
    for expected in [
        PASSAGE,
        "She studies the carvings.",
        "Player A",
        "The Sunken Temple",
        "zqopenzq",
        "zqaknowszq",
        "zqarcanazq",
        "zqdraconiczq",
        "zqoccupationzq",
        "zqsavvyzq",
        "zqdarkvisionzq",
        "German",
    ] {
        assert!(text.contains(expected), "{expected} is missing from:\n{text}");
    }
    // The most telling parts of the character come first, so a cut for length takes the rest.
    let at = |needle: &str| text.find(needle).unwrap_or_default();
    assert!(at("zqdraconiczq") < at("zqarcanazq"), "{text}");
    assert!(at("zqarcanazq") < at("zqsavvyzq"), "{text}");
    assert!(at("zqsavvyzq") < at("zqdarkvisionzq"), "{text}");
    // The DM's text reaches the model only as the highlighted passage: never the rest of the DM's
    // block, another player's block, the character's DM group, another character or a hidden page.
    for leak in [
        "zqdmonlyzq",
        "zqbknowszq",
        "zqpcsecretzq",
        "zqtobinzq",
        "zqvaultzq",
    ] {
        assert!(!text.contains(leak), "{leak} leaked into:\n{text}");
    }

    // B's turn: B's own block and character, not A's.
    let response = t.checks(&t.world.dm, t.ask(t.temple, &t.world.b)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let text = prompt(&t.model.requests()[1]);
    assert!(text.contains("zqbknowszq") && text.contains("zqtobinzq"));
    for leak in ["zqaknowszq", "zqarcanazq", "zqdmonlyzq", "zqpcsecretzq"] {
        assert!(!text.contains(leak), "{leak} leaked into:\n{text}");
    }
}

#[tokio::test]
async fn a_page_the_player_cannot_see_is_nothing_they_know_and_cannot_take_a_reveal() {
    let t = table(Some(answers(vec![knowledge_call("You find gold.")])), true).await;
    let mut ask = t.ask(t.vault, &t.world.a);
    ask["skill"] = json!("investigation");
    ask["roll"] = json!(18);
    let response = t.knowledge(&t.world.dm, ask).await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body_json(response).await;
    assert_eq!(view["playerCanSeePage"], false);
    let text = prompt(&t.model.requests()[0]);
    assert!(text.contains("they can't see this page"));
    assert!(
        !text.contains("zqvaultzq"),
        "the page's own text stays out: {text}"
    );

    let before = t.world.version(t.vault).await;
    let reveal = json!({"pageId": t.vault, "playerId": t.world.a.id, "text": "You find gold."});
    assert_error(
        t.reveal(&t.world.dm, reveal).await,
        StatusCode::CONFLICT,
        "suggestion_page_hidden",
    )
    .await;
    assert_eq!(t.world.version(t.vault).await, before);
    assert!(t.world.view(t.vault, &t.world.a.cookie).await.is_none());
}

#[tokio::test]
async fn knowledge_is_the_tools_text_or_the_models_plain_answer() {
    let t = table(Some(answers(vec![knowledge_call("You recall the cult.")])), true).await;
    let mut ask = t.ask(t.temple, &t.world.a);
    ask["skill"] = json!("history");
    ask["roll"] = json!(15);
    let response = t.knowledge(&t.world.dm, ask.clone()).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        body_json(response).await,
        json!({"text": "You recall the cult.", "note": "15 beats DC 10, not 20.", "playerCanSeePage": true})
    );
    let request = &t.model.requests()[0];
    assert!(prompt(request).contains("History check, total 15"));
    assert_eq!(request.tools[0].name, "suggest_knowledge");

    t.app()
        .state
        .chat
        .use_provider(Arc::new(answers(vec![Beat::text("You recall nothing new.")])));
    let response = t.knowledge(&t.world.dm, ask).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        body_json(response).await,
        json!({"text": "You recall nothing new.", "playerCanSeePage": true})
    );
}

#[tokio::test]
async fn the_steps_the_dm_was_shown_decide_what_the_roll_earns() {
    let t = table(Some(answers(vec![knowledge_call("You recall the cult.")])), true).await;
    let mut ask = t.ask(t.temple, &t.world.a);
    ask["skill"] = json!("history");
    ask["roll"] = json!(16);
    ask["steps"] = json!([
        {"dc": 20, "learns": "zqstep20zq A demon sleeps below."},
        {"dc": 10, "learns": "zqstep10zq The carvings bind something."},
    ]);
    let response = t.knowledge(&t.world.dm, ask).await;
    assert_eq!(response.status(), StatusCode::OK);
    let text = prompt(&t.model.requests()[0]);
    let low = text.find("zqstep10zq").expect("the low step is in the prompt");
    let high = text.find("zqstep20zq").expect("the high step is in the prompt");
    assert!(low < high, "lowest first: {text}");
    assert!(text.contains("The total 16 reaches DC 10"), "{text}");
}

#[tokio::test]
async fn bad_input_is_refused_before_the_model_is_asked() {
    let t = table(Some(answers(vec![checks_call()])), true).await;
    let dm = &t.world.dm;
    let mut ask = t.ask(t.temple, &t.world.a);
    ask["selection"] = json!("   ");
    assert_error(
        t.checks(dm, ask).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_selection",
    )
    .await;
    let mut ask = t.ask(t.temple, &t.world.a);
    ask["approach"] = json!("a".repeat(1001));
    assert_error(
        t.checks(dm, ask).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_approach",
    )
    .await;
    let mut ask = t.ask(t.temple, &t.world.a);
    ask["playerId"] = json!(dm.id);
    assert_error(
        t.checks(dm, ask).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown_player",
    )
    .await;
    let mut ask = t.ask(t.temple, &t.world.a);
    ask["skill"] = json!("arcana");
    ask["roll"] = json!(99);
    assert_error(
        t.knowledge(dm, ask).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_roll",
    )
    .await;
    let mut ask = t.ask(t.temple, &t.world.a);
    ask["skill"] = json!("arcana");
    ask["roll"] = json!(12);
    ask["steps"] = json!([{"dc": 99, "learns": "Everything."}]);
    assert_error(
        t.knowledge(dm, ask).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_body",
    )
    .await;
    let mut ask = t.ask(t.temple, &t.world.a);
    ask["skill"] = json!("cooking");
    ask["roll"] = json!(9);
    assert_error(
        t.knowledge(dm, ask).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_body",
    )
    .await;
    assert_error(
        t.checks(dm, t.ask(Uuid::now_v7(), &t.world.a)).await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    assert!(t.model.requests().is_empty());
}

#[tokio::test]
async fn a_failing_or_useless_model_is_a_502() {
    let t = table(Some(answers(vec![Beat::Fail(ModelError::Upstream)])), true).await;
    let dm = &t.world.dm;
    assert_error(
        t.checks(dm, t.ask(t.temple, &t.world.a)).await,
        StatusCode::BAD_GATEWAY,
        "suggestion_failed",
    )
    .await;
    for beats in [
        vec![Beat::text("Roll Arcana, DC 15.")],
        vec![Beat::call(
            "suggest_checks",
            json!({"checks": [{"skill": "Cooking", "steps": [{"dc": 5, "learns": "x"}]}]}),
        )],
        vec![Beat::Truncate],
        vec![Beat::Finish {
            prompt_tokens: 16_384,
        }],
    ] {
        t.app().state.chat.use_provider(Arc::new(answers(beats.clone())));
        assert_error(
            t.checks(dm, t.ask(t.temple, &t.world.a)).await,
            StatusCode::BAD_GATEWAY,
            "suggestion_failed",
        )
        .await;
    }
}

async fn search_hits(t: &Table, who: &Actor, query: &str) -> usize {
    let response = t
        .app()
        .get_as(
            &format!("/api/v1/search?mode=full&limit=50&q={query}"),
            &who.cookie,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    body_json(response).await.as_array().unwrap().len()
}

/// The top-level blocks of the page as the DM stores them.
async fn body_blocks(t: &Table, page: Uuid) -> Vec<Value> {
    let view = t.world.view(page, &t.world.dm.cookie).await.unwrap();
    view["body"]["content"].as_array().unwrap().clone()
}

#[tokio::test]
async fn a_reveal_is_a_block_for_that_one_player_right_after_the_passage() {
    let t = table(Some(answers(vec![])), true).await;
    let a = &t.world.a;
    let b = &t.world.b;
    let before = t.world.version(t.temple).await;
    let response = t
        .reveal(
            &t.world.dm,
            json!({
                "pageId": t.temple,
                "playerId": a.id,
                "text": "zqrevealedzq The carvings bind a demon.\n\nThey are older than the temple.",
                "label": "zqlabelzq Arcana 17",
                "selection": "a demon.",
                "blockIndex": 1,
            }),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body_json(response).await;
    assert!(view["dm"]["version"].as_i64().unwrap() > before);

    let blocks = body_blocks(&t, t.temple).await;
    assert_eq!(blocks.len(), 6);
    let revealed = &blocks[2];
    assert_eq!(revealed["type"], "secretBlock");
    assert_eq!(revealed["attrs"]["audience"], only(&[a.id]));
    assert_eq!(revealed["attrs"]["label"], "zqlabelzq Arcana 17");
    assert_eq!(revealed["content"].as_array().unwrap().len(), 2);
    assert_eq!(
        blocks[3]["content"][0]["content"][0]["text"],
        "zqaknowszq A heard the bell."
    );

    let for_a = t.world.view(t.temple, &a.cookie).await.unwrap().to_string();
    assert!(for_a.contains("zqrevealedzq"));
    assert!(!for_a.contains("zqlabelzq"), "the label is for DMs only");
    let for_b = t.world.view(t.temple, &b.cookie).await.unwrap().to_string();
    assert!(!for_b.contains("zqrevealedzq"));

    // Search and the feed see it the same way.
    t.app().drain().await;
    assert_eq!(search_hits(&t, a, "zqrevealedzq").await, 1);
    assert_eq!(search_hits(&t, b, "zqrevealedzq").await, 0);

    // Not found in the page's text: at the end.
    let response = t
        .reveal(
            &t.world.dm,
            json!({"pageId": t.temple, "playerId": b.id, "text": "zqattheendzq", "selection": "not on this page"}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let blocks = body_blocks(&t, t.temple).await;
    assert_eq!(blocks.last().unwrap()["attrs"]["audience"], only(&[b.id]));
}

#[tokio::test]
async fn a_reveal_checks_its_text_and_its_player() {
    let t = table(Some(answers(vec![])), true).await;
    let dm = &t.world.dm;
    let reveal = |text: Value, label: Value, player: Uuid| json!({"pageId": t.temple, "playerId": player, "text": text, "label": label});
    assert_error(
        t.reveal(dm, reveal(json!(" "), Value::Null, t.world.a.id)).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_knowledge",
    )
    .await;
    assert_error(
        t.reveal(dm, reveal(json!("x".repeat(4001)), Value::Null, t.world.a.id))
            .await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_knowledge",
    )
    .await;
    assert_error(
        t.reveal(dm, reveal(json!("ok"), json!("l".repeat(101)), t.world.a.id))
            .await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_knowledge",
    )
    .await;
    assert_error(
        t.reveal(dm, reveal(json!("ok"), Value::Null, dm.id)).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown_player",
    )
    .await;
    let missing = json!({"pageId": Uuid::now_v7(), "playerId": t.world.a.id, "text": "ok"});
    assert_error(t.reveal(dm, missing).await, StatusCode::NOT_FOUND, "not_found").await;
}

//! The Sourcebooks tools in the DM's Assistant (ADR-154): when the model is offered them, what a
//! turn stores and shows (cards, only for the DM's own view), the taint after rulebook text, the
//! per-conversation session and its forgetting, and the turn's time budget.
#![cfg(feature = "rag")]
#![allow(clippy::unwrap_used, clippy::disallowed_methods)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::chat::{ChatWorld, EventReader, SseEvent, eventually, names, stored_rows};
use common::rag_fake::Fake;
use common::{Actor, TestApp, dm_only, doc, everyone, paragraph};
use loreforge_domain::chat::{DM_SYSTEM_PROMPT, SOURCEBOOKS_PROMPT};
use loreforge_domain::rag_text::{DATA_LINE, END_LINE};
use loreforge_server::chat::ChatLimits;
use loreforge_server::chat::fake::{Beat, ScriptedModel};
use loreforge_server::chat::provider::{ModelMessage, ModelRequest};
use loreforge_server::rag::ids::session_id;
use loreforge_server::repo::chat::{self, NewStep};
use loreforge_server::repo::modules as chat_modules;
use serde_json::{Value, json};
use uuid::Uuid;

const TOOLS: [&str; 3] = ["lookup_rules", "get_rules_entity", "ask_sourcebooks"];

type Plan = Arc<Mutex<Vec<Vec<(String, Value)>>>>;

/// A model that makes the planned calls round by round (round n of a turn runs `plan[n]`) and then
/// says "Done.".
fn planned() -> (ScriptedModel, Plan) {
    let plan: Plan = Arc::default();
    let shared = Arc::clone(&plan);
    let model = ScriptedModel::new(move |_, round| {
        let calls = shared.lock().unwrap().get(round).cloned().unwrap_or_default();
        if calls.is_empty() {
            vec![Beat::text("Done.")]
        } else {
            calls.into_iter().map(|(n, a)| Beat::call(n, a)).collect()
        }
    });
    (model, plan)
}

struct W {
    cw: ChatWorld,
    fake: Arc<Fake>,
    plan: Plan,
}

async fn world() -> W {
    let (model, plan) = planned();
    let (cw, fake) = ChatWorld::with_rag(model).await;
    W { cw, fake, plan }
}

impl W {
    fn app(&self) -> &TestApp {
        &self.cw.world.app
    }
    fn dm(&self) -> &Actor {
        &self.cw.world.dm
    }
    fn a(&self) -> &Actor {
        &self.cw.world.a
    }
    fn plan(&self, rounds: Vec<Vec<(&str, Value)>>) {
        *self.plan.lock().unwrap() = rounds
            .into_iter()
            .map(|r| r.into_iter().map(|(n, a)| (n.to_owned(), a)).collect())
            .collect();
    }
    async fn say(&self, conversation: Uuid, text: &str) -> Vec<SseEvent> {
        self.app().say(self.dm(), None, conversation, text).await
    }
    async fn conversation(&self) -> Uuid {
        self.app().new_conversation(self.dm(), None).await
    }
    async fn switch(&self, enabled: bool) {
        let response = self
            .app()
            .call(
                Method::PUT,
                "/api/v1/admin/modules/sourcebooks",
                Some(&self.dm().cookie),
                Some(json!({"enabled": enabled})),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    fn requests(&self) -> Vec<ModelRequest> {
        self.cw.model.requests()
    }
}

fn tool_names(request: &ModelRequest) -> Vec<String> {
    request.tools.iter().map(|t| t.name.clone()).collect()
}

fn tool_results(request: &ModelRequest) -> Vec<String> {
    request
        .messages
        .iter()
        .filter_map(|m| match m {
            ModelMessage::Tool { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect()
}

fn steps(events: &[SseEvent]) -> Vec<&SseEvent> {
    events.iter().filter(|e| e.is("step")).collect()
}

async fn wait_idle(w: &W, who: &Actor, conversation: Uuid) {
    eventually("the turn is over", || async {
        !w.app().state.chat.in_flight().is_running(who.id, conversation)
    })
    .await;
}

// ---- what the model is offered --------------------------------------------------------------

#[tokio::test]
async fn the_dm_chat_offers_the_tools_only_while_sourcebooks_is_usable() {
    let w = world().await;
    let c = w.conversation().await;
    w.say(c, "hello").await;
    let first = &w.requests()[0];
    let names = tool_names(first);
    assert!(TOOLS.iter().all(|t| names.iter().any(|n| n == t)), "{names:?}");
    assert_eq!(names.len(), 28 + 3);
    assert_eq!(first.system, format!("{DM_SYSTEM_PROMPT}{SOURCEBOOKS_PROMPT}"));

    w.switch(false).await;
    w.say(c, "again").await;
    let last = w.requests().pop().unwrap();
    assert_eq!(tool_names(&last).len(), 28);
    assert_eq!(last.system, DM_SYSTEM_PROMPT);
    assert!(w.fake.calls().is_empty());
}

#[tokio::test]
async fn the_chat_offers_nothing_while_the_row_installs_or_uninstalls() {
    let w = world().await;
    let c = w.conversation().await;
    for state in ["installing", "uninstalling"] {
        let mut conn = w.app().db.writer.acquire().await.unwrap();
        chat_modules::set_state(&mut conn, "sourcebooks", state, 1)
            .await
            .unwrap();
        drop(conn);
        w.say(c, "hello").await;
        let last = w.requests().pop().unwrap();
        assert_eq!(tool_names(&last).len(), 28, "{state}");
        assert_eq!(last.system, DM_SYSTEM_PROMPT, "{state}");
    }
    assert!(w.fake.calls().is_empty());
}

#[tokio::test]
async fn players_and_view_as_never_get_them() {
    let w = world().await;
    let world = &w.cw.world;
    let player = world.app.new_conversation(&world.a, None).await;
    let viewed = world.app.new_conversation(&world.dm, Some(world.a.id)).await;
    w.plan(vec![vec![("ask_sourcebooks", json!({"message": "which table"}))]]);
    world.app.say(&world.a, None, player, "hi").await;
    world.app.say(&world.dm, Some(world.a.id), viewed, "hi").await;
    for request in w.requests() {
        assert!(tool_names(&request).iter().all(|n| !TOOLS.contains(&n.as_str())));
        assert!(!request.system.contains("Rules library"));
    }
    // The scripted call reads like any unknown tool, and the service was never asked.
    let results: Vec<String> = w.requests().iter().flat_map(tool_results).collect();
    assert!(results.iter().all(|r| r == "Unknown tool."), "{results:?}");
    assert!(!results.is_empty());
    assert!(w.fake.calls().is_empty());
    for c in [player, viewed] {
        let rows: Vec<Option<String>> =
            sqlx::query_scalar("SELECT content_json FROM messages WHERE conversation_id = ?")
                .bind(c)
                .fetch_all(&world.app.db.reader)
                .await
                .unwrap();
        assert!(rows.iter().all(Option::is_none));
    }
}

// ---- cards -------------------------------------------------------------------------------------

#[tokio::test]
async fn a_lookup_makes_a_step_with_a_card_for_the_dm() {
    let w = world().await;
    let c = w.conversation().await;
    w.plan(vec![vec![("lookup_rules", json!({"q": "ash wyrmling"}))]]);
    let events = w.say(c, "what is an ash wyrmling").await;
    assert_eq!(names(&events).last(), Some(&"done"));
    let step = steps(&events)[0];
    assert_eq!(step.data["step"]["tool"], "lookup_rules");
    assert!(step.data["step"]["card"].is_object(), "{}", step.data);
    assert!(step.data["step"].get("link").is_none());
    // Stored with a version marker, shown without it.
    let stored: String =
        sqlx::query_scalar("SELECT content_json FROM messages WHERE conversation_id = ? AND role = 'step'")
            .bind(c)
            .fetch_one(&w.app().db.reader)
            .await
            .unwrap();
    assert!(stored.contains(r#""v":1"#), "{stored}");
    let transcript = w.app().transcript(w.dm(), None, c).await;
    let message = transcript["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "step")
        .unwrap();
    assert!(message["step"]["card"].is_object());
    assert!(message["step"]["card"].get("v").is_none());
    // The model reads a short, labelled text and is told not to repeat it.
    let result = &tool_results(&w.requests().pop().unwrap())[0];
    assert!(
        result.starts_with(DATA_LINE) && result.contains(END_LINE),
        "{result}"
    );
    assert!(result.contains("The DM sees the full result on a card"));
    assert!(result.chars().count() < 3_000);
}

#[tokio::test]
async fn an_ask_makes_answer_suggestion_and_roll_cards() {
    let w = world().await;
    let c = w.conversation().await;
    for (message, mode) in [
        ("what does it do", "answer"),
        ("suggest something", "suggestion"),
        ("roll on the table", "roll"),
    ] {
        w.plan(vec![vec![("ask_sourcebooks", json!({"message": message}))]]);
        let events = w.say(c, "go").await;
        let card = &steps(&events)[0].data["step"]["card"];
        assert_eq!(card["mode"], mode, "{card}");
    }
}

#[tokio::test]
async fn a_stored_card_reaches_only_the_dm_own_view() {
    let w = world().await;
    let c = w.conversation().await;
    let mut tx = w.app().db.write().await.unwrap();
    let step = NewStep {
        tool: "lookup_rules".to_owned(),
        label: None,
        target: None,
        card: chat::card_json(&json!({"kind": "statblock", "text": "SENTINEL-CARD"})),
    };
    chat::insert_step(&mut tx, c, &step, 5).await.unwrap();
    tx.commit().await.unwrap();
    let dm = w.app().transcript(w.dm(), None, c).await;
    assert_eq!(dm["messages"][0]["step"]["card"]["text"], "SENTINEL-CARD");
    // Switching the module off erases no history: the stored card stays readable.
    w.switch(false).await;
    let off = w.app().transcript(w.dm(), None, c).await;
    assert_eq!(off["messages"][0]["step"]["card"]["text"], "SENTINEL-CARD");
    // Viewing as a player, the conversation is not there at all; nor is it for the player.
    for (who, view) in [(w.dm(), Some(w.a().id)), (w.a(), None)] {
        let response = w.app().chat_get(who, view, c).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(!common::chat::body_text(response).await.contains("SENTINEL-CARD"));
    }
}

#[tokio::test]
async fn a_card_over_64_kib_is_dropped_but_the_step_stays() {
    let w = world().await;
    let c = w.conversation().await;
    *w.fake.entity_text_len.lock().unwrap() = Some(70_000);
    w.plan(vec![vec![(
        "get_rules_entity",
        json!({"id": common::rag_fake::ENTITY}),
    )]]);
    let events = w.say(c, "show it").await;
    let step = steps(&events)[0];
    assert!(step.data["step"].get("card").is_none());
    let stored: Option<String> =
        sqlx::query_scalar("SELECT content_json FROM messages WHERE conversation_id = ? AND role = 'step'")
            .bind(c)
            .fetch_one(&w.app().db.reader)
            .await
            .unwrap();
    assert!(stored.is_none());
    // No card, so the model is not told the DM sees one, and it gets the longer text.
    let seen = format!("{:?}", w.requests().pop().unwrap().messages);
    assert!(!seen.contains("The DM sees the full result"));
    assert!(seen.len() > 5_000, "the longer text, not the 2,500-character one");
}

#[tokio::test]
async fn a_card_that_fits_tells_the_model_the_dm_sees_it() {
    let w = world().await;
    let c = w.conversation().await;
    w.plan(vec![vec![("lookup_rules", json!({"q": "ash wyrmling"}))]]);
    w.say(c, "show it").await;
    let seen = format!("{:?}", w.requests().pop().unwrap().messages);
    assert!(seen.contains("The DM sees the full result"));
}

#[tokio::test]
async fn a_stored_card_is_never_replayed_to_the_model() {
    let w = world().await;
    let c = w.conversation().await;
    w.plan(vec![vec![("lookup_rules", json!({"q": "ash wyrmling"}))]]);
    w.say(c, "first").await;
    w.plan(vec![]);
    w.say(c, "second").await;
    let request = w.requests().pop().unwrap();
    let all = format!("{:?}", request.messages);
    assert!(
        !all.contains("Ash Wyrmling") && !all.contains("Cinder Breath"),
        "{all}"
    );
    assert!(!all.contains(DATA_LINE));
}

// ---- the taint ---------------------------------------------------------------------------------

#[tokio::test]
async fn rulebook_text_in_a_turn_blocks_writes_for_the_rest_of_it() {
    let w = world().await;
    let universe = w.cw.world.universe("Realm", everyone()).await;
    let page =
        w.cw.world
            .page(universe, "Old Mill", dm_only(), doc(vec![paragraph("x")]), None)
            .await;
    let other =
        w.cw.world
            .page(universe, "Other Mill", dm_only(), doc(vec![paragraph("y")]), None)
            .await;
    let c = w.conversation().await;
    w.plan(vec![
        vec![("lookup_rules", json!({"q": "ash wyrmling"}))],
        vec![("trash_page", json!({"pageId": page}))],
        vec![("get_page", json!({"pageId": page}))],
    ]);
    let events = w.say(c, "go").await;
    assert_eq!(names(&events).last(), Some(&"done"));
    let results = tool_results(&w.requests().pop().unwrap());
    assert!(
        results[1].starts_with("Not allowed after reading rulebook text"),
        "{results:?}"
    );
    assert!(!results[2].starts_with("Not allowed"));
    let trashed: Option<i64> = sqlx::query_scalar("SELECT deleted_at FROM pages WHERE id = ?")
        .bind(page)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert!(trashed.is_none());
    let rows = stored_rows(w.app(), c).await;
    assert!(rows.iter().all(|r| r.0 != "action"));
    // The next turn starts clean.
    w.plan(vec![vec![("trash_page", json!({"pageId": other}))]]);
    w.say(c, "now trash the other").await;
    let trashed: Option<i64> = sqlx::query_scalar("SELECT deleted_at FROM pages WHERE id = ?")
        .bind(other)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert!(trashed.is_some());
}

#[tokio::test]
async fn rulebook_text_blocks_set_audience_and_publish_refusals_and_makes_no_card() {
    let w = world().await;
    let universe = w.cw.world.universe("Realm", everyone()).await;
    let hidden =
        w.cw.world
            .page(universe, "Old Mill", dm_only(), doc(vec![paragraph("x")]), None)
            .await;
    let live =
        w.cw.world
            .page(universe, "Open Mill", everyone(), doc(vec![paragraph("y")]), None)
            .await;
    let c = w.conversation().await;
    // Separate rounds, and the same round: the taint holds in both.
    w.plan(vec![
        vec![("lookup_rules", json!({"q": "ash wyrmling"}))],
        vec![(
            "set_audience",
            json!({"target": "page", "pageId": hidden, "version": 1, "audience": {"kind": "allPlayers"}}),
        )],
        vec![(
            "update_page",
            json!({"pageId": live, "version": 1, "title": "Renamed"}),
        )],
        vec![("get_page", json!({"pageId": hidden}))],
    ]);
    let events = w.say(c, "go").await;
    assert_eq!(names(&events).last(), Some(&"done"));
    assert!(!names(&events).contains(&"confirm"), "{:?}", names(&events));
    let results = tool_results(&w.requests().pop().unwrap());
    assert!(
        results[1].starts_with("Not allowed after reading rulebook text"),
        "{results:?}"
    );
    assert!(
        results[2].starts_with("Not allowed after reading rulebook text"),
        "{results:?}"
    );
    assert!(!results[3].starts_with("Not allowed"));
    assert!(stored_rows(w.app(), c).await.iter().all(|r| r.0 != "action"));

    let c = w.conversation().await;
    w.plan(vec![vec![
        ("lookup_rules", json!({"q": "ash wyrmling"})),
        (
            "set_audience",
            json!({"target": "page", "pageId": hidden, "version": 1, "audience": {"kind": "allPlayers"}}),
        ),
        (
            "update_page",
            json!({"pageId": live, "version": 1, "title": "Renamed"}),
        ),
    ]]);
    let events = w.say(c, "go").await;
    assert!(!names(&events).contains(&"confirm"), "{:?}", names(&events));
    let results = tool_results(&w.requests().pop().unwrap());
    assert!(
        results[1].starts_with("Not allowed after reading rulebook text"),
        "{results:?}"
    );
    assert!(
        results[2].starts_with("Not allowed after reading rulebook text"),
        "{results:?}"
    );
    assert!(stored_rows(w.app(), c).await.iter().all(|r| r.0 != "action"));
}

#[tokio::test]
async fn a_write_before_the_lookup_in_a_turn_still_runs() {
    let w = world().await;
    let universe = w.cw.world.universe("Realm", everyone()).await;
    let page =
        w.cw.world
            .page(universe, "Old Mill", dm_only(), doc(vec![paragraph("x")]), None)
            .await;
    let c = w.conversation().await;
    w.plan(vec![
        vec![("trash_page", json!({"pageId": page}))],
        vec![("lookup_rules", json!({"q": "ash wyrmling"}))],
    ]);
    w.say(c, "go").await;
    let trashed: Option<i64> = sqlx::query_scalar("SELECT deleted_at FROM pages WHERE id = ?")
        .bind(page)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert!(trashed.is_some());
}

// ---- sessions ----------------------------------------------------------------------------------

#[tokio::test]
async fn one_session_per_conversation() {
    let w = world().await;
    let (c1, c2) = (w.conversation().await, w.conversation().await);
    w.plan(vec![vec![(
        "ask_sourcebooks",
        json!({"message": "what does it do"}),
    )]]);
    w.say(c1, "a").await;
    w.say(c1, "b").await;
    w.say(c2, "c").await;
    let sessions = w.fake.chat_sessions();
    assert_eq!(sessions.len(), 3);
    assert_eq!(sessions[0], sessions[1]);
    assert_eq!(sessions[0], session_id(w.dm().id, c1));
    assert_eq!(sessions[2], session_id(w.dm().id, c2));
    assert_ne!(sessions[0], sessions[2]);
    // Nothing is forgotten after an ask: the session lives with the conversation.
    assert!(w.fake.forgotten().is_empty());
}

#[tokio::test]
async fn deleting_a_conversation_forgets_its_session() {
    let w = world().await;
    let c = w.conversation().await;
    let session = session_id(w.dm().id, c);
    let response = w.app().chat_delete(w.dm(), None, c).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(
        w.fake
            .wait_for(
                |calls| calls.iter().any(|c| c.path.ends_with(&session)),
                Duration::from_secs(5)
            )
            .await
    );
}

#[tokio::test]
async fn making_room_forgets_dropped_conversations() {
    let w = world().await;
    let mut tx = w.app().db.write().await.unwrap();
    let mut ids = Vec::new();
    for n in 0..100 {
        let id = Uuid::now_v7();
        chat::insert_conversation(&mut tx, id, w.dm().id, None, 1_000 + n)
            .await
            .unwrap();
        ids.push(id);
    }
    tx.commit().await.unwrap();
    w.app().new_conversation(w.dm(), None).await;
    let oldest = session_id(w.dm().id, ids[0]);
    assert!(
        w.fake
            .wait_for(
                |calls| calls.iter().any(|c| c.path.ends_with(&oldest)),
                Duration::from_secs(5)
            )
            .await
    );
}

#[tokio::test]
async fn demoting_a_dm_forgets_their_sessions_and_deletes_the_chats() {
    let w = world().await;
    let promoted = w
        .app()
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", w.a().id),
            Some(&w.dm().cookie),
            None,
        )
        .await;
    assert_eq!(promoted.status(), StatusCode::OK);
    let own = w.app().new_conversation(w.a(), None).await;
    let viewed = w.app().new_conversation(w.a(), Some(w.cw.world.b.id)).await;
    let demoted = w
        .app()
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/demote", w.a().id),
            Some(&w.dm().cookie),
            None,
        )
        .await;
    assert_eq!(demoted.status(), StatusCode::OK);
    let session = session_id(w.a().id, own);
    assert!(
        w.fake
            .wait_for(
                |calls| calls.iter().any(|c| c.path.ends_with(&session)),
                Duration::from_secs(5)
            )
            .await
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let other = session_id(w.a().id, viewed);
    assert!(w.fake.forgotten().iter().all(|s| *s != other));
}

#[tokio::test]
async fn a_revoked_turn_forgets_its_conversation() {
    let w = world().await;
    let promoted = w
        .app()
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", w.a().id),
            Some(&w.dm().cookie),
            None,
        )
        .await;
    assert_eq!(promoted.status(), StatusCode::OK);
    let hold = Arc::new(tokio::sync::Notify::new());
    *w.fake.hold_chat.lock().unwrap() = Some(hold.clone());
    w.plan(vec![vec![(
        "ask_sourcebooks",
        json!({"message": "what does it do"}),
    )]]);
    let c = w.app().new_conversation(w.a(), None).await;
    let reader = EventReader::new(w.app().send_chat(w.a(), None, c, "go").await);
    w.fake.wait_for_chats(1).await;
    let demoted = w
        .app()
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/demote", w.a().id),
            Some(&w.dm().cookie),
            None,
        )
        .await;
    assert_eq!(demoted.status(), StatusCode::OK);
    w.fake.clear();
    hold.notify_one();
    let _ = reader.rest().await;
    let session = session_id(w.a().id, c);
    assert!(
        w.fake
            .wait_for(
                |calls| calls.iter().any(|x| x.path.ends_with(&session)),
                Duration::from_secs(5)
            )
            .await,
        "{:?}",
        w.fake.calls()
    );
}

// ---- errors, time and the switch ----------------------------------------------------------------

#[tokio::test]
async fn busy_and_unavailable_read_as_text_in_the_turn() {
    let w = world().await;
    let c = w.conversation().await;
    w.fake.fail_with("/api/chat", StatusCode::TOO_MANY_REQUESTS);
    w.plan(vec![vec![(
        "ask_sourcebooks",
        json!({"message": "what does it do"}),
    )]]);
    let events = w.say(c, "go").await;
    assert_eq!(names(&events).last(), Some(&"done"));
    let results = tool_results(&w.requests().pop().unwrap());
    assert!(results[0].contains("busy"), "{results:?}");
    w.fake.fail.lock().unwrap().clear();
    w.fake.fail_with("/api/chat", StatusCode::SERVICE_UNAVAILABLE);
    let events = w.say(c, "again").await;
    assert_eq!(names(&events).last(), Some(&"done"));
    let results = tool_results(&w.requests().pop().unwrap());
    assert!(results[0].contains("not available"), "{results:?}");
}

#[tokio::test]
async fn ask_sourcebooks_gets_a_deadline_that_leaves_room_for_the_answer() {
    let w = world().await;
    let c = w.conversation().await;
    w.app().state.chat.set_limits(ChatLimits {
        turn_budget: Duration::from_secs(3),
        sourcebooks_answer_reserve: Duration::from_secs(1),
        sourcebooks_min_wait: Duration::from_millis(500),
        ..ChatLimits::default()
    });
    *w.fake.slow_chat.lock().unwrap() = Some(Duration::from_secs(5));
    w.plan(vec![vec![(
        "ask_sourcebooks",
        json!({"message": "what does it do"}),
    )]]);
    let started = std::time::Instant::now();
    let events = w.say(c, "go").await;
    assert_eq!(names(&events).last(), Some(&"done"));
    assert!(started.elapsed() < Duration::from_secs(4));
    let results = tool_results(&w.requests().pop().unwrap());
    assert!(results[0].starts_with("Sourcebooks took too long"), "{results:?}");
    wait_idle(&w, w.dm(), c).await;

    // With too little time left, the service is not asked at all.
    w.fake.clear();
    w.app().state.chat.set_limits(ChatLimits {
        turn_budget: Duration::from_secs(1),
        sourcebooks_answer_reserve: Duration::from_secs(1),
        sourcebooks_min_wait: Duration::from_millis(500),
        ..ChatLimits::default()
    });
    let c2 = w.conversation().await;
    let events = w.say(c2, "go").await;
    assert_eq!(names(&events).last(), Some(&"done"));
    let results = tool_results(&w.requests().pop().unwrap());
    assert!(results[0].starts_with("Not enough time is left"), "{results:?}");
    assert!(w.fake.calls_to("/api/chat").is_empty());
}

#[tokio::test]
async fn switching_the_module_off_mid_turn_reads_as_unknown() {
    let w = world().await;
    let c = w.conversation().await;
    let hold = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::clone(&hold);
    let model = ScriptedModel::new(move |_, round| match round {
        0 => vec![Beat::call("lookup_rules", json!({"q": "ash wyrmling"}))],
        1 => vec![
            Beat::Wait(Arc::clone(&gate)),
            Beat::call("lookup_rules", json!({"q": "ash wyrmling"})),
        ],
        _ => vec![Beat::text("Done.")],
    });
    let model = Arc::new(model);
    w.app().state.chat.use_provider(model.clone());
    let mut reader = EventReader::new(w.app().send_chat(w.dm(), None, c, "go").await);
    loop {
        let event = reader.next().await.unwrap();
        if event.is("step") {
            break;
        }
    }
    w.switch(false).await;
    hold.notify_one();
    let rest = reader.rest().await;
    assert_eq!(names(&rest).last(), Some(&"done"));
    let last = model.requests().pop().unwrap();
    let results = tool_results(&last);
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[1], "Unknown tool.");
    assert_eq!(w.fake.calls_to("/api/ask").len(), 1);
}

#[tokio::test]
async fn a_hidden_page_in_the_wiki_never_reaches_a_sourcebooks_card() {
    // The module's text has no wiki content in it: a DM-only page's sentinel stays out of cards.
    let w = world().await;
    let universe = w.cw.world.universe("Realm", everyone()).await;
    w.cw.world
        .page(
            universe,
            "Vault",
            dm_only(),
            doc(vec![paragraph("VAULT-SECRET")]),
            None,
        )
        .await;
    let c = w.conversation().await;
    w.plan(vec![vec![("lookup_rules", json!({"q": "ash wyrmling"}))]]);
    let events = w.say(c, "go").await;
    assert!(!events.iter().any(|e| e.data.to_string().contains("VAULT-SECRET")));
}

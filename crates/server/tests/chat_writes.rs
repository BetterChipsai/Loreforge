//! The DM's chat can change the wiki, and players see nothing new without the DM's click
//! (ADR-150): the write tools in the DM's own view, the confirmation cards that refusals and
//! `set_audience` become, the confirm and decline endpoints and everything around them, against a
//! scripted model.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use common::chat::{ChatWorld, SseEvent, card_ids, names, stored_rows, wiki_state};
use common::{Actor, TestApp, assert_error, body_json, dm_only, doc, everyone, paragraph};
use loreforge_domain::chat::{
    AUDIENCE_UNCHANGED_TEXT, DM_SYSTEM_PROMPT, SYSTEM_PROMPT, TOO_MANY_CARDS_TEXT, WAITING_TEXT,
};
use loreforge_server::chat::ChatLimits;
use loreforge_server::chat::fake::{Beat, ScriptedModel};
use loreforge_server::chat::provider::{ModelMessage, ModelRequest};
use serde_json::{Value, json};
use uuid::Uuid;

type Queue = Arc<Mutex<Vec<(String, Value)>>>;
type StoredMessage = (i64, String, String, String, Option<String>, Option<String>);

/// A model that makes the queued calls in the first round of a turn and then says "Done.".
fn scripted() -> (ScriptedModel, Queue) {
    let queue: Queue = Arc::default();
    let shared = Arc::clone(&queue);
    let model = ScriptedModel::new(move |_, round| {
        if round == 0 {
            let calls: Vec<(String, Value)> = std::mem::take(&mut *shared.lock().unwrap());
            if !calls.is_empty() {
                return calls
                    .into_iter()
                    .map(|(name, args)| Beat::call(name, args))
                    .collect();
            }
        }
        vec![Beat::text("Done.")]
    });
    (model, queue)
}

fn tool_results(request: &ModelRequest) -> Vec<String> {
    request
        .messages
        .iter()
        .filter_map(|message| match message {
            ModelMessage::Tool { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect()
}

/// A world with a live page, DM-only pages, a DM-only map and a live map with a live pin.
struct Wiki {
    cw: ChatWorld,
    queue: Queue,
    universe: Uuid,
    goose: Uuid,
    vault: Uuid,
    vault2: Uuid,
    dm_map: Uuid,
    open_map: Uuid,
    open_pin: Uuid,
}

async fn wiki() -> Wiki {
    let (model, queue) = scripted();
    let cw = ChatWorld::with(model).await;
    let w = &cw.world;
    let universe = w.universe("Realm", everyone()).await;
    let goose = w
        .page(
            universe,
            "The Gilded Goose",
            everyone(),
            doc(vec![paragraph("A tavern.")]),
            None,
        )
        .await;
    let vault = w
        .page(
            universe,
            "Vault of Whispers",
            dm_only(),
            doc(vec![paragraph("VAULT")]),
            None,
        )
        .await;
    let vault2 = w
        .page(
            universe,
            "Second Vault",
            dm_only(),
            doc(vec![paragraph("VAULT2")]),
            None,
        )
        .await;
    let dm_map = w.map(universe, "Hidden Coast", dm_only()).await;
    w.map_image(dm_map, 300, 200, 3).await;
    let open_map = w.map(universe, "The Coast", everyone()).await;
    w.map_image(open_map, 300, 200, 4).await;
    let open_pin = w
        .map_part(
            open_map,
            "pins",
            json!({"x": 20, "y": 20, "label": "Lighthouse", "audience": everyone()}),
        )
        .await;
    Wiki {
        cw,
        queue,
        universe,
        goose,
        vault,
        vault2,
        dm_map,
        open_map,
        open_pin,
    }
}

impl Wiki {
    fn app(&self) -> &TestApp {
        &self.cw.world.app
    }
    fn a(&self) -> &Actor {
        &self.cw.world.a
    }
    fn dm(&self) -> &Actor {
        &self.cw.world.dm
    }
    async fn version(&self, page: Uuid) -> i64 {
        self.cw.world.version(page).await
    }

    /// Queues `calls`, asks in a conversation and returns the stream.
    async fn ask(&self, conversation: Uuid, calls: Vec<(&str, Value)>) -> Vec<SseEvent> {
        *self.queue.lock().unwrap() = calls.into_iter().map(|(n, a)| (n.to_owned(), a)).collect();
        let events = self.app().say(self.dm(), None, conversation, "please").await;
        assert_eq!(names(&events).last(), Some(&"done"), "{:?}", names(&events));
        events
    }

    async fn conversation(&self) -> Uuid {
        self.app().new_conversation(self.dm(), None).await
    }

    /// Whether player A can read the page.
    async fn a_reads(&self, page: Uuid) -> bool {
        self.app()
            .get_as(&format!("/api/v1/pages/{page}"), &self.a().cookie)
            .await
            .status()
            == StatusCode::OK
    }

    async fn title_of(&self, page: Uuid) -> String {
        sqlx::query_scalar("SELECT title FROM pages WHERE id = ?")
            .bind(page)
            .fetch_one(&self.app().db.reader)
            .await
            .unwrap()
    }
}

/// The messages the transcript shows the DM, by role.
async fn roles(w: &Wiki, conversation: Uuid) -> Vec<String> {
    let transcript = w.app().transcript(w.dm(), None, conversation).await;
    transcript["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap().to_owned())
        .collect()
}

async fn the_card(w: &Wiki, conversation: Uuid, index: usize) -> Value {
    let transcript = w.app().transcript(w.dm(), None, conversation).await;
    transcript["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "action")
        .nth(index)
        .unwrap()
        .clone()
}

// ---- what the model is offered ------------------------------------------------------------------

#[tokio::test]
async fn the_dm_own_view_gets_the_dm_prompt_and_every_tool_players_and_view_as_the_read_ones() {
    let w = wiki().await;
    let dm = w.conversation().await;
    w.ask(dm, vec![]).await;
    let as_a = w.app().new_conversation(w.dm(), Some(w.a().id)).await;
    w.app().say(w.dm(), Some(w.a().id), as_a, "hello").await;
    let player = w.app().new_conversation(w.a(), None).await;
    w.app().say(w.a(), None, player, "hello").await;

    let requests = w.cw.model.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].system, DM_SYSTEM_PROMPT);
    assert_eq!(requests[0].tools.len(), 28);
    for request in &requests[1..] {
        assert_eq!(request.system, SYSTEM_PROMPT);
        assert_eq!(request.tools.len(), 12);
    }
    for request in &requests {
        assert!(
            request
                .tools
                .iter()
                .all(|t| !t.parameters.to_string().contains("viewAs"))
        );
    }
    // The DM prompt carries no campaign content (the same text for every DM, every time).
    assert!(!requests[0].system.contains("Gilded"));
}

#[tokio::test]
async fn a_write_call_by_a_player_or_under_view_as_does_nothing() {
    let w = wiki().await;
    let before = wiki_state(w.app()).await;
    for (who, view) in [(w.a().clone(), None), (w.dm().clone(), Some(w.a().id))] {
        let conversation = w.app().new_conversation(&who, view).await;
        *w.queue.lock().unwrap() = vec![
            (
                "update_page".to_owned(),
                json!({"pageId": w.goose, "version": 1, "title": "Hacked"}),
            ),
            (
                "set_audience".to_owned(),
                json!({"target": "page", "pageId": w.vault, "version": 1, "audience": {"kind": "allPlayers"}}),
            ),
            (
                "create_page".to_owned(),
                json!({"universeId": w.universe, "title": "Hacked"}),
            ),
        ];
        let events = w.app().say(&who, view, conversation, "go").await;
        assert!(!events.iter().any(|e| e.is("confirm")), "{:?}", names(&events));
        for step in events.iter().filter(|e| e.is("step")) {
            assert_eq!(step.data["step"], json!({"tool": "unknown"}));
        }
        let rows = stored_rows(w.app(), conversation).await;
        assert!(rows.iter().all(|row| row.0 != "action"));
    }
    assert_eq!(before, wiki_state(w.app()).await);
}

// ---- writes that need no card -------------------------------------------------------------------

#[tokio::test]
async fn creating_and_editing_dm_only_content_needs_no_card_and_players_see_nothing() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let events = w
        .ask(
            conversation,
            vec![
                (
                    "create_page",
                    json!({"universeId": w.universe, "kind": "generic", "title": "Draft Lair"}),
                ),
                (
                    "update_page",
                    json!({"pageId": w.vault, "version": w.version(w.vault).await, "summary": "edited"}),
                ),
            ],
        )
        .await;
    assert!(!events.iter().any(|e| e.is("confirm")));
    let steps: Vec<&SseEvent> = events.iter().filter(|e| e.is("step")).collect();
    assert_eq!(
        steps.len(),
        2,
        "{:?}",
        events.iter().map(|e| e.raw.clone()).collect::<Vec<_>>()
    );
    assert_eq!(steps[0].data["step"]["tool"], "create_page");
    assert_eq!(steps[0].data["step"]["label"], "Draft Lair");
    assert_eq!(steps[0].data["step"]["link"]["kind"], "page");
    assert_eq!(steps[1].data["step"]["label"], "Vault of Whispers");
    assert_eq!(
        roles(&w, conversation).await,
        ["user", "step", "step", "assistant"]
    );

    let created: Uuid = sqlx::query_scalar("SELECT id FROM pages WHERE title = 'Draft Lair'")
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert!(!w.a_reads(created).await, "a new page starts DM-only");
    assert!(!w.a_reads(w.vault).await);

    // Revisions of the chat's saves read "via Assistant", with the nil id and no token.
    let revisions = body_json(
        w.app()
            .get_as(&format!("/api/v1/pages/{}/revisions", w.vault), &w.dm().cookie)
            .await,
    )
    .await;
    assert_eq!(revisions[0]["viaTokenName"], "Assistant");
    let nil: Vec<(Vec<u8>, String)> = sqlx::query_as(
        "SELECT via_token_id, via_token_name FROM page_revisions WHERE via_token_id IS NOT NULL",
    )
    .fetch_all(&w.app().db.reader)
    .await
    .unwrap();
    assert!(!nil.is_empty());
    assert!(
        nil.iter()
            .all(|(id, name)| id == &[0u8; 16] && name == "Assistant")
    );
}

#[tokio::test]
async fn tags_sheets_trash_relations_pins_areas_revisions_and_still_hidden_work_without_cards() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    // A site page made by the chat, then its sheet, tags and the trash.
    w.ask(
        conversation,
        vec![(
            "create_page",
            json!({"universeId": w.universe, "kind": "site", "title": "Old Mill"}),
        )],
    )
    .await;
    let mill: Uuid = sqlx::query_scalar("SELECT id FROM pages WHERE title = 'Old Mill'")
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    let events = w
        .ask(
            conversation,
            vec![
                (
                    "set_sheet_fields",
                    json!({"pageId": mill, "version": w.version(mill).await,
                    "fields": [{"group": "quickFacts", "field": "population", "value": "40"}]}),
                ),
                (
                    "set_tags",
                    json!({"pageId": mill, "version": w.version(mill).await + 1, "add": ["ruin"]}),
                ),
                (
                    "create_relation",
                    json!({"sourcePageId": w.vault, "targetPageId": w.vault2, "kind": "friendOf"}),
                ),
                (
                    "create_pin",
                    json!({"mapId": w.dm_map, "x": 5, "y": 6, "label": "Cave"}),
                ),
                (
                    "create_area",
                    json!({"mapId": w.dm_map, "label": "Marsh",
                    "shape": {"kind": "circle", "x": 50, "y": 50, "radius": 9}}),
                ),
                ("list_revisions", json!({"pageId": mill})),
                ("list_still_hidden", json!({"pageId": w.vault})),
            ],
        )
        .await;
    let tools: Vec<&str> = events
        .iter()
        .filter(|e| e.is("step"))
        .map(|e| e.data["step"]["tool"].as_str().unwrap())
        .collect();
    assert_eq!(
        tools,
        [
            "set_sheet_fields",
            "set_tags",
            "create_relation",
            "create_pin",
            "create_area",
            "list_revisions",
            "list_still_hidden"
        ],
        "{:?}",
        events.iter().map(|e| e.data.to_string()).collect::<Vec<_>>()
    );
    assert!(!events.iter().any(|e| e.is("confirm")));
    let relation: (Uuid, i64) = sqlx::query_as("SELECT id, version FROM relations")
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    let pin: Uuid = sqlx::query_scalar("SELECT id FROM pins WHERE label = 'Cave'")
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    let area: Uuid = sqlx::query_scalar("SELECT id FROM map_areas WHERE label = 'Marsh'")
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    // The relation step links the page it is read from, the pin and area step link their map.
    let steps: Vec<&SseEvent> = events.iter().filter(|e| e.is("step")).collect();
    assert_eq!(steps[2].data["step"]["label"], "Vault of Whispers");
    assert_eq!(steps[3].data["step"]["link"]["kind"], "map");
    let events = w
        .ask(
            conversation,
            vec![
                (
                    "update_relation",
                    json!({"relationId": relation.0, "version": relation.1, "descriptor": "old friends"}),
                ),
                ("update_pin", json!({"pinId": pin, "label": "Deep cave"})),
                ("update_area", json!({"areaId": area, "label": "Salt marsh"})),
                ("delete_relation", json!({"relationId": relation.0})),
                ("trash_page", json!({"pageId": mill})),
            ],
        )
        .await;
    assert!(!events.iter().any(|e| e.is("confirm")), "{:?}", names(&events));
    assert_eq!(events.iter().filter(|e| e.is("step")).count(), 5);
    let pin_label: String = sqlx::query_scalar("SELECT label FROM pins WHERE id = ?")
        .bind(pin)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(pin_label, "Deep cave");
    let trashed: Option<i64> = sqlx::query_scalar("SELECT deleted_at FROM pages WHERE id = ?")
        .bind(mill)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert!(trashed.is_some());
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM relations")
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
    assert!(!roles(&w, conversation).await.contains(&"action".to_owned()));
}

// ---- cards --------------------------------------------------------------------------------------

/// The call that edits the live page "The Gilded Goose".
async fn edit_goose(w: &Wiki, title: &str) -> (&'static str, Value) {
    (
        "update_page",
        json!({"pageId": w.goose, "version": w.version(w.goose).await, "title": title}),
    )
}

async fn reveal(w: &Wiki, page: Uuid) -> (&'static str, Value) {
    (
        "set_audience",
        json!({"target": "page", "pageId": page, "version": w.version(page).await,
               "audience": {"kind": "allPlayers"}}),
    )
}

#[tokio::test]
async fn a_refused_edit_of_a_live_page_becomes_a_card_that_changes_nothing_until_confirmed() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let before = wiki_state(w.app()).await;
    let call = edit_goose(&w, "zqmodelwordszq").await;
    let events = w.ask(conversation, vec![call]).await;
    assert_eq!(names(&events), ["confirm", "delta", "done"]);
    assert_eq!(wiki_state(w.app()).await, before, "the call changed the wiki");

    // The model is told only the fixed waiting text.
    let requests = w.cw.model.requests();
    assert_eq!(tool_results(&requests[1]), [WAITING_TEXT]);

    // The card says what it does from fixed templates and the page's own title, not the model's.
    let confirm = &events[0].data["confirm"];
    assert_eq!(confirm["state"], "pending");
    assert_eq!(confirm["tool"], "update_page");
    assert_eq!(confirm["label"], "The Gilded Goose");
    assert_eq!(confirm["link"]["kind"], "page");
    let description = confirm["description"].as_str().unwrap();
    assert!(
        description.starts_with("Change the page \"The Gilded Goose\"."),
        "{description}"
    );
    assert!(description.contains("It touches: title."));
    assert!(description.ends_with("This would change what players can see."));
    // The card shows the start of what the click would write, so the DM clicks knowing it; the
    // stored arguments themselves are never sent.
    assert!(
        description.contains("It would write: title \"zqmodelwordszq\"."),
        "{description}"
    );
    assert!(!events[0].raw.contains("arguments"));

    // The stored thread: the card comes after the person's message, before the answer; the stored
    // arguments are never shown.
    assert_eq!(roles(&w, conversation).await, ["user", "action", "assistant"]);
    let card = the_card(&w, conversation, 0).await;
    assert_eq!(card["confirm"]["state"], "pending");
    assert!(!card.to_string().contains("\"arguments\""));

    // Confirming runs the stored call once, as a publish.
    let id = card_ids(&events)[0];
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(response.status(), StatusCode::OK);
    let card = body_json(response).await;
    assert_eq!(card["role"], "action");
    assert_eq!(card["confirm"]["state"], "confirmed");
    assert_eq!(w.title_of(w.goose).await, "zqmodelwordszq");
    // A step line records what ran, after the card.
    let rows = stored_rows(w.app(), conversation).await;
    let last = rows.last().unwrap();
    assert_eq!(
        (last.0.as_str(), last.2.as_deref()),
        ("step", Some("update_page"))
    );
    // The revision is attributed to the assistant.
    let revisions = body_json(
        w.app()
            .get_as(&format!("/api/v1/pages/{}/revisions", w.goose), &w.dm().cookie)
            .await,
    )
    .await;
    assert_eq!(revisions[0]["viaTokenName"], "Assistant");

    // A second click is refused, and the page stays as it is.
    let again = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_error(again, StatusCode::CONFLICT, "chat_action_not_pending").await;
    let decline = w.app().chat_decline(w.dm(), None, conversation, id).await;
    assert_error(decline, StatusCode::CONFLICT, "chat_action_not_pending").await;
}

#[tokio::test]
async fn moving_a_hidden_page_that_players_read_below_waits_for_the_click() {
    let w = wiki().await;
    let u = w.universe;
    let world = &w.cw.world;
    let mid = world
        .page(
            u,
            "Hidden Hall",
            dm_only(),
            doc(vec![paragraph("MID")]),
            Some(w.goose),
        )
        .await;
    let child = world
        .page(
            u,
            "Open Cellar",
            everyone(),
            doc(vec![paragraph("KID")]),
            Some(mid),
        )
        .await;
    let parent_of = |page: Uuid| {
        let db = w.app().db.reader.clone();
        async move {
            sqlx::query_scalar::<_, Option<Uuid>>("SELECT parent_id FROM pages WHERE id = ?")
                .bind(page)
                .fetch_one(&db)
                .await
                .unwrap()
        }
    };
    let conversation = w.conversation().await;
    let version = w.version(mid).await;
    let events = w
        .ask(
            conversation,
            vec![(
                "update_page",
                json!({"pageId": mid, "version": version, "parentId": null}),
            )],
        )
        .await;
    assert_eq!(names(&events), ["confirm", "delta", "done"]);
    assert_eq!(
        parent_of(mid).await,
        Some(w.goose),
        "the move ran without a click"
    );
    assert_eq!(parent_of(child).await, Some(mid));

    let id = card_ids(&events)[0];
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(parent_of(mid).await, None);
}

#[tokio::test]
async fn declining_leaves_the_wiki_alone_and_the_model_hears_it_next_turn() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let before = wiki_state(w.app()).await;
    let call = edit_goose(&w, "Nope").await;
    let events = w.ask(conversation, vec![call]).await;
    let id = card_ids(&events)[0];
    let response = w.app().chat_decline(w.dm(), None, conversation, id).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await["confirm"]["state"], "declined");
    assert_eq!(wiki_state(w.app()).await, before);
    let late = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_error(late, StatusCode::CONFLICT, "chat_action_not_pending").await;

    // The next turn's request carries the wiki's note, and nothing of the arguments.
    w.ask(conversation, vec![]).await;
    let requests = w.cw.model.requests();
    let last = requests.last().unwrap();
    let notes: Vec<&String> = last
        .messages
        .iter()
        .filter_map(|m| match m {
            ModelMessage::User(text) if text.starts_with("[Wiki notice]") => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(
        notes,
        ["[Wiki notice] The DM declined the change \"Change the page\". It was not applied."]
    );
    assert!(!format!("{:?}", last.messages).contains("Nope"));
}

#[tokio::test]
async fn the_notice_of_a_card_comes_after_the_reply_of_the_turn_that_made_it() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let call = edit_goose(&w, "Nope").await;
    let events = w.ask(conversation, vec![call]).await;
    let id = card_ids(&events)[0];
    w.app().chat_decline(w.dm(), None, conversation, id).await;
    w.ask(conversation, vec![]).await;
    let requests = w.cw.model.requests();
    let sent: Vec<String> = requests
        .last()
        .unwrap()
        .messages
        .iter()
        .map(|m| match m {
            ModelMessage::User(text) => format!("user: {text}"),
            ModelMessage::Assistant { text, .. } => format!("assistant: {text}"),
            ModelMessage::Tool { .. } => "tool".to_owned(),
        })
        .collect();
    let notice = sent.iter().position(|m| m.contains("[Wiki notice]")).unwrap();
    let reply = sent.iter().position(|m| m.starts_with("assistant:")).unwrap();
    assert!(reply < notice, "the reply comes before the notice: {sent:?}");
    assert_eq!(
        notice,
        sent.len() - 2,
        "the notice sits right before the new message: {sent:?}"
    );
}

#[tokio::test]
async fn a_confirmed_card_is_noted_for_the_model_as_applied() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let call = edit_goose(&w, "Better Goose").await;
    let events = w.ask(conversation, vec![call]).await;
    let id = card_ids(&events)[0];
    assert_eq!(
        w.app()
            .chat_confirm(w.dm(), None, conversation, id)
            .await
            .status(),
        StatusCode::OK
    );
    w.ask(conversation, vec![]).await;
    let requests = w.cw.model.requests();
    let texts: Vec<String> = requests
        .last()
        .unwrap()
        .messages
        .iter()
        .filter_map(|m| match m {
            ModelMessage::User(text) => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        texts.contains(
            &"[Wiki notice] The DM confirmed the change \"Change the page\" and it was applied.".to_owned()
        ),
        "{texts:?}"
    );
}

#[tokio::test]
async fn a_card_still_running_is_not_noted_as_applied() {
    let w = wiki().await;
    let (conversation, id) = waiting_card(&w).await;
    sqlx::query("UPDATE messages SET state = 'running' WHERE id = ?")
        .bind(id)
        .execute(&w.app().db.writer)
        .await
        .unwrap();
    w.ask(conversation, vec![]).await;
    let requests = w.cw.model.requests();
    let notes = requests
        .last()
        .unwrap()
        .messages
        .iter()
        .filter(|m| matches!(m, ModelMessage::User(text) if text.starts_with("[Wiki notice]")))
        .count();
    assert_eq!(notes, 0);
}

#[tokio::test]
async fn the_outcome_is_stored_even_when_the_session_ends_while_the_change_runs() {
    let w = wiki().await;
    let (conversation, id) = waiting_card(&w).await;
    // The DM signs out at the moment the change is saved.
    sqlx::query("CREATE TRIGGER sign_out AFTER UPDATE ON pages BEGIN DELETE FROM sessions; END")
        .execute(&w.app().db.writer)
        .await
        .unwrap();
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await["confirm"]["state"], "confirmed");
    assert_eq!(w.title_of(w.goose).await, "Pending title");
    let state: String = sqlx::query_scalar("SELECT state FROM messages WHERE id = ?")
        .bind(id)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(state, "confirmed");
    let steps: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE role = 'step' AND tool = 'update_page'")
            .fetch_one(&w.app().db.reader)
            .await
            .unwrap();
    assert_eq!(steps, 1);
}

#[tokio::test]
async fn set_audience_always_asks_and_confirming_shows_the_page_to_players() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let before = wiki_state(w.app()).await;
    let call = reveal(&w, w.vault).await;
    let events = w.ask(conversation, vec![call]).await;
    assert_eq!(card_ids(&events).len(), 1);
    // The dry run made no change, no job and no revision.
    assert_eq!(wiki_state(w.app()).await, before);
    assert!(!w.a_reads(w.vault).await);
    let requests = w.cw.model.requests();
    assert_eq!(tool_results(&requests[1]), [WAITING_TEXT]);
    let description = events[0].data["confirm"]["description"].as_str().unwrap();
    assert!(
        description.starts_with("Change who can see page \"Vault of Whispers\"."),
        "{description}"
    );
    assert!(description.contains("Audience: All players."), "{description}");
    assert!(description.contains("Reaches: all players."), "{description}");

    let id = card_ids(&events)[0];
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(body_json(response).await["confirm"]["state"], "confirmed");
    w.app().drain().await;
    assert!(w.a_reads(w.vault).await, "the click showed the page");

    // Narrowing needs a click too.
    let narrow = (
        "set_audience",
        json!({"target": "page", "pageId": w.vault, "version": w.version(w.vault).await, "audience": {"kind": "dm"}}),
    );
    let events = w.ask(conversation, vec![narrow]).await;
    assert_eq!(card_ids(&events).len(), 1);
    assert!(w.a_reads(w.vault).await, "narrowing waits for the click as well");
}

#[tokio::test]
async fn a_card_naming_players_reaches_those_players_even_if_names_change_before_the_click() {
    let w = wiki().await;
    for (id, name) in [(w.a().id, "Aria"), (w.cw.world.b.id, "Bram")] {
        sqlx::query("UPDATE users SET display_name = ? WHERE id = ?")
            .bind(name)
            .bind(id)
            .execute(&w.app().db.writer)
            .await
            .unwrap();
    }
    let conversation = w.conversation().await;
    let call = (
        "set_audience",
        json!({"target": "page", "pageId": w.vault, "version": w.version(w.vault).await,
               "audience": {"kind": "players", "players": ["Aria"]}}),
    );
    let events = w.ask(conversation, vec![call]).await;
    let id = card_ids(&events)[0];
    // Before the click: Aria renames, and Bram takes her name.
    for (user, name) in [(w.a().id, "Aria II"), (w.cw.world.b.id, "Aria")] {
        sqlx::query("UPDATE users SET display_name = ? WHERE id = ?")
            .bind(name)
            .bind(user)
            .execute(&w.app().db.writer)
            .await
            .unwrap();
    }
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(body_json(response).await["confirm"]["state"], "confirmed");
    w.app().drain().await;
    assert!(
        w.a_reads(w.vault).await,
        "the player the card named sees the page"
    );
    let b_status = w
        .app()
        .get_as(&format!("/api/v1/pages/{}", w.vault), &w.cw.world.b.cookie)
        .await
        .status();
    assert_eq!(
        b_status,
        StatusCode::NOT_FOUND,
        "the player who took the name does not"
    );
}

#[tokio::test]
async fn set_audience_that_changes_nothing_or_is_invalid_makes_no_card() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let same = (
        "set_audience",
        json!({"target": "page", "pageId": w.vault, "version": w.version(w.vault).await, "audience": {"kind": "dm"}}),
    );
    let unknown = (
        "set_audience",
        json!({"target": "page", "pageId": Uuid::now_v7(), "version": 1, "audience": {"kind": "allPlayers"}}),
    );
    let bad = ("set_audience", json!({"target": "page"}));
    let events = w.ask(conversation, vec![same, unknown, bad]).await;
    assert!(card_ids(&events).is_empty());
    let requests = w.cw.model.requests();
    let results = tool_results(&requests[1]);
    assert_eq!(results[0], AUDIENCE_UNCHANGED_TEXT);
    assert!(results[1].starts_with("Not found"), "{results:?}");
    assert!(results[2].contains("pageId"), "{results:?}");
    assert_eq!(
        stored_rows(w.app(), conversation)
            .await
            .iter()
            .filter(|r| r.0 == "action")
            .count(),
        0
    );
}

#[tokio::test]
async fn set_audience_for_several_pins_is_refused_so_a_card_never_understates_who_gains_access() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let second =
        w.cw.world
            .map_part(
                w.dm_map,
                "pins",
                json!({"x": 30, "y": 30, "label": "Hidden pin", "audience": dm_only()}),
            )
            .await;
    let third =
        w.cw.world
            .map_part(
                w.dm_map,
                "pins",
                json!({"x": 40, "y": 40, "label": "Another pin", "audience": dm_only()}),
            )
            .await;
    let before = wiki_state(w.app()).await;
    let many = (
        "set_audience",
        json!({"target": "pin", "pinIds": [second, third], "audience": {"kind": "allPlayers"}}),
    );
    let events = w.ask(conversation, vec![many]).await;
    assert!(card_ids(&events).is_empty(), "no card for a multi-part call");
    let requests = w.cw.model.requests();
    let results = tool_results(&requests[1]);
    assert!(results[0].contains("one pin or area per call"), "{results:?}");
    assert_eq!(wiki_state(w.app()).await, before);
    // One pin at a time still makes a card.
    let one = (
        "set_audience",
        json!({"target": "pin", "pinIds": [second], "audience": {"kind": "allPlayers"}}),
    );
    let events = w.ask(conversation, vec![one]).await;
    let requests = w.cw.model.requests();
    assert_eq!(
        card_ids(&events).len(),
        1,
        "{:?}",
        tool_results(requests.last().unwrap())
    );
}

#[tokio::test]
async fn a_stale_card_fails_safe_and_a_card_past_its_time_cannot_be_confirmed() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let call = edit_goose(&w, "Stale").await;
    let events = w.ask(conversation, vec![call]).await;
    let id = card_ids(&events)[0];
    // The DM edits the page after the card was made: the stored version is stale.
    let response =
        w.cw.world
            .update_page(w.goose, json!({"summary": "changed meanwhile"}))
            .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(response.status(), StatusCode::OK);
    let card = body_json(response).await;
    assert_eq!(card["confirm"]["state"], "failed");
    assert_eq!(card["confirm"]["outcome"], "conflict");
    assert_eq!(w.title_of(w.goose).await, "The Gilded Goose");

    // Expiry: a card that expires at once.
    w.app().state.chat.set_limits(ChatLimits {
        confirm_ttl: Duration::ZERO,
        ..ChatLimits::default()
    });
    let call = edit_goose(&w, "Late").await;
    let events = w.ask(conversation, vec![call]).await;
    let late = card_ids(&events)[0];
    let before = wiki_state(w.app()).await;
    let response = w.app().chat_confirm(w.dm(), None, conversation, late).await;
    assert_error(response, StatusCode::CONFLICT, "chat_action_expired").await;
    assert_eq!(wiki_state(w.app()).await, before);
    let response = w.app().chat_decline(w.dm(), None, conversation, late).await;
    assert_error(response, StatusCode::CONFLICT, "chat_action_expired").await;
    let card = the_card(&w, conversation, 1).await;
    assert_eq!(card["confirm"]["state"], "expired");
    // It ran out of time: the card says so, not that a message replaced it.
    assert_eq!(card["confirm"]["outcome"], "timeout");
}

/// Whether player A's view of `page` shows any relation.
async fn a_sees_relation_on(w: &Wiki, page: Uuid) -> bool {
    w.cw.world
        .view(page, &w.a().cookie)
        .await
        .and_then(|view| {
            view.get("relations")
                .and_then(Value::as_array)
                .map(|r| !r.is_empty())
        })
        .unwrap_or(false)
}

#[tokio::test]
async fn trashing_a_page_players_can_see_waits_for_the_click() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let before = wiki_state(w.app()).await;
    let events = w
        .ask(conversation, vec![("trash_page", json!({"pageId": w.goose}))])
        .await;
    assert_eq!(card_ids(&events).len(), 1, "{:?}", names(&events));
    assert_eq!(wiki_state(w.app()).await, before, "the call changed the wiki");
    assert!(
        w.a_reads(w.goose).await,
        "the player still reads it until the click"
    );
    let requests = w.cw.model.requests();
    assert_eq!(tool_results(&requests[1]), [WAITING_TEXT]);
    let confirm = &events[0].data["confirm"];
    assert_eq!(confirm["tool"], "trash_page");
    assert_eq!(confirm["label"], "The Gilded Goose");

    // Declining keeps the page.
    let id = card_ids(&events)[0];
    let response = w.app().chat_decline(w.dm(), None, conversation, id).await;
    assert_eq!(body_json(response).await["confirm"]["state"], "declined");
    assert!(w.a_reads(w.goose).await);

    // Confirming trashes it, once.
    let events = w
        .ask(conversation, vec![("trash_page", json!({"pageId": w.goose}))])
        .await;
    let id = card_ids(&events)[0];
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(body_json(response).await["confirm"]["state"], "confirmed");
    w.app().drain().await;
    assert!(!w.a_reads(w.goose).await, "the click took the page away");
    // A DM-only page is still trashed without a card.
    let events = w
        .ask(conversation, vec![("trash_page", json!({"pageId": w.vault}))])
        .await;
    assert!(card_ids(&events).is_empty());
    let trashed: Option<i64> = sqlx::query_scalar("SELECT deleted_at FROM pages WHERE id = ?")
        .bind(w.vault)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert!(trashed.is_some());
}

#[tokio::test]
async fn deleting_and_editing_a_relation_players_can_see_wait_for_the_click() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let other =
        w.cw.world
            .page(
                w.universe,
                "The Mill",
                everyone(),
                doc(vec![paragraph("A mill.")]),
                None,
            )
            .await;
    let relation =
        w.cw.world
            .relation(
                json!({"sourcePageId": w.goose, "targetPageId": other, "kind": "friendOf",
                         "audience": everyone()}),
            )
            .await;
    assert!(a_sees_relation_on(&w, w.goose).await);
    let before = wiki_state(w.app()).await;

    // Editing its text (not only DM notes) is a refusal: a card.
    let events = w
        .ask(
            conversation,
            vec![(
                "update_relation",
                json!({"relationId": relation, "version": 1, "descriptor": "zqrelwordszq"}),
            )],
        )
        .await;
    assert_eq!(card_ids(&events).len(), 1, "{:?}", names(&events));
    assert_eq!(events[0].data["confirm"]["tool"], "update_relation");
    assert!(!events[0].raw.contains("zqrelwordszq"));
    assert_eq!(wiki_state(w.app()).await, before);

    // Deleting it is a card too: the player still sees it, Decline keeps it.
    let events = w
        .ask(
            conversation,
            vec![("delete_relation", json!({"relationId": relation}))],
        )
        .await;
    assert_eq!(card_ids(&events).len(), 1, "{:?}", names(&events));
    assert_eq!(wiki_state(w.app()).await, before);
    assert!(a_sees_relation_on(&w, w.goose).await);
    let id = card_ids(&events)[0];
    let response = w.app().chat_decline(w.dm(), None, conversation, id).await;
    assert_eq!(body_json(response).await["confirm"]["state"], "declined");
    assert!(a_sees_relation_on(&w, w.goose).await);

    let events = w
        .ask(
            conversation,
            vec![("delete_relation", json!({"relationId": relation}))],
        )
        .await;
    let id = card_ids(&events)[0];
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(body_json(response).await["confirm"]["state"], "confirmed");
    assert!(!a_sees_relation_on(&w, w.goose).await, "the click removed it");
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM relations WHERE id = ?")
        .bind(relation)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
}

#[tokio::test]
async fn editing_a_sheet_field_players_can_read_waits_for_the_click() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let mill =
        w.cw.world
            .typed_page(w.universe, "site", "Old Mill", everyone(), json!({}), None)
            .await;
    let before = wiki_state(w.app()).await;
    let events = w
        .ask(
            conversation,
            vec![(
                "set_sheet_fields",
                json!({"pageId": mill, "version": w.version(mill).await,
                       "fields": [{"group": "quickFacts", "field": "population", "value": "40"}]}),
            )],
        )
        .await;
    assert_eq!(card_ids(&events).len(), 1, "{:?}", names(&events));
    assert_eq!(events[0].data["confirm"]["tool"], "set_sheet_fields");
    assert_eq!(wiki_state(w.app()).await, before);
    let id = card_ids(&events)[0];
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(body_json(response).await["confirm"]["state"], "confirmed");
    assert_ne!(wiki_state(w.app()).await, before);
}

#[tokio::test]
async fn a_failed_card_is_noted_for_the_model_with_its_reason() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let call = edit_goose(&w, "Stale").await;
    let events = w.ask(conversation, vec![call]).await;
    let id = card_ids(&events)[0];
    w.cw.world
        .update_page(w.goose, json!({"summary": "changed meanwhile"}))
        .await;
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(body_json(response).await["confirm"]["state"], "failed");
    w.ask(conversation, vec![]).await;
    let requests = w.cw.model.requests();
    let texts: Vec<String> = requests
        .last()
        .unwrap()
        .messages
        .iter()
        .filter_map(|m| match m {
            ModelMessage::User(text) => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        texts.contains(
            &"[Wiki notice] The DM confirmed the change \"Change the page\" but it could not be applied (the page had changed).".to_owned()
        ),
        "{texts:?}"
    );
    assert!(texts.iter().all(|t| !t.contains("Stale")), "{texts:?}");
}

#[tokio::test]
async fn confirming_works_while_another_turn_is_still_running() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let call = edit_goose(&w, "Confirmed mid-turn").await;
    let events = w.ask(conversation, vec![call]).await;
    let id = card_ids(&events)[0];

    // A second conversation's turn is held open by the model.
    let release = Arc::new(tokio::sync::Notify::new());
    let held = Arc::clone(&release);
    w.app()
        .state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(move |_, _| {
            vec![
                Beat::text("working"),
                Beat::Wait(Arc::clone(&held)),
                Beat::text(" done"),
            ]
        })));
    w.app().state.chat.set_limits(ChatLimits {
        concurrent_turns: 2,
        ..ChatLimits::default()
    });
    let other = w.conversation().await;
    let response = w.app().send_chat(w.dm(), None, other, "slow").await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut reader = common::chat::EventReader::new(response);
    assert_eq!(reader.next().await.unwrap().name, "delta");

    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await["confirm"]["state"], "confirmed");
    assert_eq!(w.title_of(w.goose).await, "Confirmed mid-turn");
    release.notify_waiters();
    let rest = reader.rest().await;
    assert_eq!(rest.last().map(|e| e.name.as_str()), Some("done"));
}

#[tokio::test]
async fn a_new_message_expires_the_cards_waiting() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let call = edit_goose(&w, "Too slow").await;
    let events = w.ask(conversation, vec![call]).await;
    let id = card_ids(&events)[0];
    w.ask(conversation, vec![]).await;
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "chat_action_expired", "{body}");
    // The text fits both a replaced card and one that ran out of time.
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("newer message") && message.contains("time ran out"),
        "{message}"
    );
    assert_eq!(w.title_of(w.goose).await, "The Gilded Goose");
    // A newer message ended it: the card says that, not that time ran out.
    let card = the_card(&w, conversation, 0).await;
    assert_eq!(card["confirm"]["state"], "expired");
    assert_eq!(card["confirm"]["outcome"], "superseded");
    // The model hears that it was not confirmed in time.
    let requests = w.cw.model.requests();
    let notified = requests.last().unwrap().messages.iter().any(|m| {
        matches!(m, ModelMessage::User(text) if text == "[Wiki notice] The change \"Change the page\" was not confirmed in time and was not applied.")
    });
    assert!(notified);
}

#[tokio::test]
async fn restoring_an_earlier_revision_of_a_live_page_waits_for_the_click() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    // The DM saves the vault, the assistant saves it again (a revision of its own), the DM then
    // shows it to players: restoring the first revision now changes what players read.
    let vault = w.vault;
    let response = w.cw.world.update_page(vault, json!({"summary": "first"})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let rename = (
        "update_page",
        json!({"pageId": vault, "version": w.version(vault).await, "title": "Vault II"}),
    );
    w.ask(conversation, vec![rename]).await;
    let response =
        w.cw.world
            .update_page(vault, json!({"audience": everyone()}))
            .await;
    assert_eq!(response.status(), StatusCode::OK);
    let revs = body_json(
        w.app()
            .get_as(&format!("/api/v1/pages/{vault}/revisions"), &w.dm().cookie)
            .await,
    )
    .await;
    let oldest = revs.as_array().unwrap().last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let call = (
        "restore_revision",
        json!({"pageId": vault, "revisionId": oldest, "version": w.version(vault).await}),
    );
    let events = w.ask(conversation, vec![call]).await;
    assert_eq!(card_ids(&events).len(), 1, "{:?}", names(&events));
    let description = events[0].data["confirm"]["description"].as_str().unwrap();
    assert!(description.contains("(revision 1, saved 20"), "{description}");
    assert!(
        description.contains("would change what players already read on this page"),
        "{description}"
    );
    assert_eq!(w.title_of(vault).await, "Vault II");
    let id = card_ids(&events)[0];
    let card = body_json(w.app().chat_confirm(w.dm(), None, conversation, id).await).await;
    assert_eq!(card["confirm"]["state"], "confirmed", "{card}");
    assert_eq!(w.title_of(vault).await, "Vault of Whispers");
}

/// The card text and link of a relation the DM sees: its two ends, "A – B", and page A.
#[tokio::test]
async fn a_relation_card_names_its_two_pages_and_links_the_first() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let mill =
        w.cw.world
            .page(
                w.universe,
                "The Mill",
                everyone(),
                doc(vec![paragraph("A mill.")]),
                None,
            )
            .await;
    let relation = w
        .cw
        .world
        .relation(
            json!({"sourcePageId": w.goose, "targetPageId": mill, "kind": "friendOf", "audience": everyone()}),
        )
        .await;
    let calls = [
        (
            "update_relation",
            json!({"relationId": relation, "version": 1, "descriptor": "old friends"}),
        ),
        ("delete_relation", json!({"relationId": relation})),
        (
            "set_audience",
            json!({"target": "relation", "relationId": relation, "version": 1, "audience": {"kind": "dm"}}),
        ),
    ];
    for (index, call) in calls.into_iter().enumerate() {
        let events = w.ask(conversation, vec![call.clone()]).await;
        assert_eq!(card_ids(&events).len(), 1, "{}: {:?}", call.0, names(&events));
        let confirm = &events[0].data["confirm"];
        assert_eq!(confirm["label"], "The Gilded Goose – The Mill", "{}", call.0);
        assert_eq!(confirm["link"]["kind"], "page", "{}", call.0);
        assert_eq!(confirm["link"]["id"], json!(w.goose), "{}", call.0);
        let description = confirm["description"].as_str().unwrap();
        if call.0 == "set_audience" {
            assert!(
                description.starts_with("Change who can see relation \"The Gilded Goose – The Mill\"."),
                "{description}"
            );
        } else {
            assert!(
                description.contains("\"The Gilded Goose – The Mill\""),
                "{call:?}: {description}"
            );
        }
        // The stored card says the same after a reload.
        let stored = the_card(&w, conversation, index).await;
        assert_eq!(stored["confirm"]["label"], "The Gilded Goose – The Mill");
    }
}

/// A restore card names the revision, and says plainly when restoring shows hidden content.
#[tokio::test]
async fn a_restore_card_names_the_revision_and_says_when_it_would_reveal_content() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let vault = w.vault;
    // Revision 1 reads ZQCARDWORD in the open; later the same text sits in a DM-only block.
    let response =
        w.cw.world
            .update_page(vault, json!({"body": doc(vec![paragraph("ZQCARDWORD")])}))
            .await;
    assert_eq!(response.status(), StatusCode::OK);
    let rename = (
        "update_page",
        json!({"pageId": vault, "version": w.version(vault).await, "title": "Vault II"}),
    );
    w.ask(conversation, vec![rename]).await;
    let response =
        w.cw.world
            .update_page(
                vault,
                json!({"body": doc(vec![common::secret(dm_only(), "ZQCARDWORD")])}),
            )
            .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response =
        w.cw.world
            .update_page(vault, json!({"audience": everyone()}))
            .await;
    assert_eq!(response.status(), StatusCode::OK);
    let revs = body_json(
        w.app()
            .get_as(&format!("/api/v1/pages/{vault}/revisions"), &w.dm().cookie)
            .await,
    )
    .await;
    let oldest = revs.as_array().unwrap().last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let call = (
        "restore_revision",
        json!({"pageId": vault, "revisionId": oldest, "version": w.version(vault).await}),
    );
    let events = w.ask(conversation, vec![call]).await;
    assert_eq!(card_ids(&events).len(), 1, "{:?}", names(&events));
    let description = events[0].data["confirm"]["description"].as_str().unwrap();
    assert!(
        description.contains("(revision 1, saved 20"),
        "the revision's number and day: {description}"
    );
    assert!(
        description.contains("would show content to players that is hidden from them now"),
        "{description}"
    );
    assert!(!description.contains("ZQCARDWORD"));
}

#[tokio::test]
async fn cards_are_capped_deduplicated_and_count_as_calls() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let first = edit_goose(&w, "One").await;
    let repeat = first.clone();
    let second = (
        "update_page",
        json!({"pageId": w.goose, "version": w.version(w.goose).await, "summary": "Two"}),
    );
    let third = (
        "update_page",
        json!({"pageId": w.goose, "version": w.version(w.goose).await, "title": "Three"}),
    );
    let fourth = reveal(&w, w.vault).await;
    let events = w
        .ask(conversation, vec![first, repeat, second, third, fourth])
        .await;
    assert_eq!(card_ids(&events).len(), 3);
    let requests = w.cw.model.requests();
    let results = tool_results(&requests[1]);
    assert_eq!(results.len(), 5);
    assert!(results[..4].iter().all(|r| r == WAITING_TEXT), "{results:?}");
    assert_eq!(results[4], TOO_MANY_CARDS_TEXT);

    // Cards count toward the tool-call cap.
    let other = w.conversation().await;
    w.app().state.chat.set_limits(ChatLimits {
        max_tool_calls: 1,
        ..ChatLimits::default()
    });
    let a = edit_goose(&w, "Cap one").await;
    let b = (
        "update_page",
        json!({"pageId": w.goose, "version": w.version(w.goose).await, "summary": "Cap two"}),
    );
    let events = w.ask(other, vec![a, b]).await;
    assert_eq!(card_ids(&events).len(), 1);
}

#[tokio::test]
async fn a_live_pin_or_area_edit_and_a_map_audience_change_wait_for_the_click() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let before = wiki_state(w.app()).await;
    let edit = ("update_pin", json!({"pinId": w.open_pin, "label": "Lantern"}));
    let reveal_map = (
        "set_audience",
        json!({"target": "map", "mapId": w.dm_map, "audience": {"kind": "allPlayers"}}),
    );
    let events = w.ask(conversation, vec![edit, reveal_map]).await;
    assert_eq!(card_ids(&events).len(), 2, "{:?}", names(&events));
    assert_eq!(wiki_state(w.app()).await, before);
    let first = events[0].data["confirm"]["description"].as_str().unwrap();
    assert!(first.starts_with("Change a map pin \"The Coast\"."), "{first}");
    let second = events[1].data["confirm"]["description"].as_str().unwrap();
    assert!(
        second.starts_with("Change who can see map \"Hidden Coast\"."),
        "{second}"
    );
    assert_eq!(events[0].data["confirm"]["link"]["kind"], "map");
    assert_eq!(events[0].data["confirm"]["link"]["id"], json!(w.open_map));
    let ids = card_ids(&events);
    for id in &ids {
        let card = body_json(w.app().chat_confirm(w.dm(), None, conversation, *id).await).await;
        assert_eq!(card["confirm"]["state"], "confirmed", "{card}");
    }
    let label: String = sqlx::query_scalar("SELECT label FROM pins WHERE id = ?")
        .bind(w.open_pin)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(label, "Lantern");
    let kind: String = sqlx::query_scalar("SELECT audience_kind FROM maps WHERE id = ?")
        .bind(w.dm_map)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(kind, "all");
}

// ---- who may click ------------------------------------------------------------------------------

/// A card waiting in a fresh conversation of the DM.
async fn waiting_card(w: &Wiki) -> (Uuid, Uuid) {
    let conversation = w.conversation().await;
    let call = edit_goose(w, "Pending title").await;
    let events = w.ask(conversation, vec![call]).await;
    (conversation, card_ids(&events)[0])
}

#[tokio::test]
async fn only_the_owning_dm_in_their_own_view_may_click_a_card() {
    let w = wiki().await;
    let (conversation, id) = waiting_card(&w).await;
    let (other_conversation, _) = waiting_card(&w).await;
    let before = wiki_state(w.app()).await;

    for verb in ["confirm", "decline"] {
        // A player: not a DM. Not signed in: 401.
        let response = w.app().chat_action(w.a(), None, conversation, id, verb).await;
        assert_error(response, StatusCode::FORBIDDEN, "forbidden").await;
        let response = w
            .app()
            .call(
                axum::http::Method::POST,
                &format!("/api/v1/chat/conversations/{conversation}/actions/{id}/{verb}"),
                None,
                None,
            )
            .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        // The same DM under view-as: a wiki write, refused as read-only.
        let response = w
            .app()
            .chat_action(w.dm(), Some(w.a().id), conversation, id, verb)
            .await;
        assert_error(response, StatusCode::FORBIDDEN, "view_as_read_only").await;
        // A card id under another conversation, or an unknown one: not found.
        let response = w
            .app()
            .chat_action(w.dm(), None, other_conversation, id, verb)
            .await;
        assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
        let response = w
            .app()
            .chat_action(w.dm(), None, conversation, Uuid::now_v7(), verb)
            .await;
        assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
        let response = w.app().chat_action(w.dm(), None, Uuid::now_v7(), id, verb).await;
        assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    }
    assert_eq!(wiki_state(w.app()).await, before);

    // A co-DM is a DM, but the conversation is not theirs.
    let promoted = w
        .app()
        .call(
            axum::http::Method::POST,
            &format!("/api/v1/users/{}/promote", w.a().id),
            Some(&w.dm().cookie),
            None,
        )
        .await;
    assert_eq!(promoted.status(), StatusCode::OK);
    for verb in ["confirm", "decline"] {
        let response = w.app().chat_action(w.a(), None, conversation, id, verb).await;
        assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    }
    assert_eq!(wiki_state(w.app()).await, before);
    // Nothing of it has moved: the owner can still click.
    let card = body_json(w.app().chat_confirm(w.dm(), None, conversation, id).await).await;
    assert_eq!(card["confirm"]["state"], "confirmed");
}

#[tokio::test]
async fn a_conversation_held_under_a_view_never_holds_or_confirms_cards() {
    let w = wiki().await;
    let as_a = w.app().new_conversation(w.dm(), Some(w.a().id)).await;
    // Even a card id planted in it (the rows could only get there by hand) cannot be claimed.
    sqlx::query(
        "INSERT INTO messages (id, conversation_id, seq, role, kind, text, tool, content_json, created_at, state, expires_at)
         VALUES (?, ?, 1, 'action', 'confirm', 'x', 'update_page', ?, 1, 'pending', 9999999999999)",
    )
    .bind(Uuid::now_v7())
    .bind(as_a)
    .bind(json!({"v": 1, "tool": "update_page", "arguments": {"pageId": w.goose, "version": 1, "title": "Planted"}}).to_string())
    .execute(&w.app().db.writer)
    .await
    .unwrap();
    let planted: Uuid = sqlx::query_scalar("SELECT id FROM messages WHERE conversation_id = ?")
        .bind(as_a)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    let response = w.app().chat_confirm(w.dm(), None, as_a, planted).await;
    assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    assert_eq!(w.title_of(w.goose).await, "The Gilded Goose");
    // Nor does it show in the view's own transcript.
    let transcript = w.app().transcript(w.dm(), Some(w.a().id), as_a).await;
    assert_eq!(transcript["messages"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn a_demoted_dms_cards_die_with_their_conversations() {
    let w = wiki().await;
    let promoted = w
        .app()
        .call(
            axum::http::Method::POST,
            &format!("/api/v1/users/{}/promote", w.a().id),
            Some(&w.dm().cookie),
            None,
        )
        .await;
    assert_eq!(promoted.status(), StatusCode::OK);
    let (conversation, id) = waiting_card(&w).await;
    // The co-DM steps the first DM down: sessions end and their conversations go.
    let demoted = w
        .app()
        .call(
            axum::http::Method::POST,
            &format!("/api/v1/users/{}/demote", w.dm().id),
            Some(&w.a().cookie),
            None,
        )
        .await;
    assert_eq!(demoted.status(), StatusCode::OK);
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert!(
        matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ),
        "{}",
        response.status()
    );
    assert_eq!(w.title_of(w.goose).await, "The Gilded Goose");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM messages WHERE role = 'action'")
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn a_card_cut_off_by_a_restart_fails_and_no_card_is_left_running() {
    let w = wiki().await;
    let (conversation, id) = waiting_card(&w).await;
    sqlx::query("UPDATE messages SET state = 'running' WHERE id = ?")
        .bind(id)
        .execute(&w.app().db.writer)
        .await
        .unwrap();
    assert_eq!(
        loreforge_server::repo::chat::sweep_running(&w.app().db.writer)
            .await
            .unwrap(),
        1
    );
    let card = the_card(&w, conversation, 0).await;
    assert_eq!(card["confirm"]["state"], "failed");
    // The change may or may not have been applied: the outcome says so, not "the server failed".
    assert_eq!(card["confirm"]["outcome"], "unknown");
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_error(response, StatusCode::CONFLICT, "chat_action_not_pending").await;
    // The model is told the same: check the page, do not assume.
    w.ask(conversation, vec![]).await;
    let requests = w.cw.model.requests();
    let notes: Vec<String> = requests
        .last()
        .unwrap()
        .messages
        .iter()
        .filter_map(|m| match m {
            ModelMessage::User(text) if text.starts_with("[Wiki notice]") => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("may or may not have been applied: check the page"),
        "{}",
        notes[0]
    );
    assert!(!notes[0].contains("could not be applied"), "{}", notes[0]);
}

#[tokio::test]
async fn the_card_is_confirmed_even_when_the_step_line_cannot_be_stored() {
    let w = wiki().await;
    let (conversation, id) = waiting_card(&w).await;
    sqlx::query(
        "CREATE TRIGGER no_steps BEFORE INSERT ON messages WHEN NEW.role = 'step' BEGIN SELECT RAISE(ABORT, 'no steps'); END",
    )
    .execute(&w.app().db.writer)
    .await
    .unwrap();
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await["confirm"]["state"], "confirmed");
    assert_eq!(w.title_of(w.goose).await, "Pending title", "the change is live");
    let state: String = sqlx::query_scalar("SELECT state FROM messages WHERE id = ?")
        .bind(id)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(state, "confirmed", "never left running");
}

#[tokio::test]
async fn a_conversation_deleted_while_its_change_runs_answers_not_found() {
    let w = wiki().await;
    let (conversation, id) = waiting_card(&w).await;
    sqlx::query("CREATE TRIGGER drop_chat AFTER UPDATE ON pages BEGIN DELETE FROM conversations; END")
        .execute(&w.app().db.writer)
        .await
        .unwrap();
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        w.title_of(w.goose).await,
        "Pending title",
        "the change itself ran"
    );
}

#[tokio::test]
async fn the_outcome_write_is_tried_once_more() {
    let w = wiki().await;
    let (conversation, id) = waiting_card(&w).await;
    // The first write of the outcome fails; the marker goes away before the second.
    sqlx::query("CREATE TABLE flaky (n INTEGER)")
        .execute(&w.app().db.writer)
        .await
        .unwrap();
    sqlx::query("INSERT INTO flaky VALUES (1)")
        .execute(&w.app().db.writer)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER flaky_outcome BEFORE UPDATE ON messages WHEN NEW.state = 'confirmed' AND (SELECT count(*) FROM flaky) > 0 BEGIN SELECT RAISE(ABORT, 'busy'); END",
    )
    .execute(&w.app().db.writer)
    .await
    .unwrap();
    let writer = w.app().db.writer.clone();
    let heal = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        sqlx::query("DELETE FROM flaky").execute(&writer).await.unwrap();
    });
    let response = w.app().chat_confirm(w.dm(), None, conversation, id).await;
    heal.await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await["confirm"]["state"], "confirmed");
}

#[tokio::test]
async fn a_shutdown_waits_for_a_confirmed_change_that_is_running() {
    let w = wiki().await;
    let (conversation, id) = waiting_card(&w).await;
    let gate = w.app().state.chat.hold_confirmations().await;
    let (response, ()) = tokio::join!(w.app().chat_confirm(w.dm(), None, conversation, id), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let started = std::time::Instant::now();
        w.app().state.chat.finish_turns(Duration::from_millis(300)).await;
        assert!(
            started.elapsed() >= Duration::from_millis(250),
            "finish_turns went on while a confirmed change was running: {:?}",
            started.elapsed()
        );
        assert_eq!(
            w.title_of(w.goose).await,
            "The Gilded Goose",
            "it was still waiting at the gate"
        );
        drop(gate);
    });
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(w.title_of(w.goose).await, "Pending title");
    // Nothing is left to wait for.
    let started = std::time::Instant::now();
    w.app().state.chat.finish_turns(Duration::from_secs(5)).await;
    assert!(started.elapsed() < Duration::from_secs(2));
}

// ---- migration, attribution and the session actor -----------------------------------------------

#[tokio::test]
async fn the_migration_keeps_every_row_of_a_chat_made_before_it() {
    use loreforge_server::db::{Db, MIGRATOR};
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loreforge.db");
    {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&path)
                    .create_if_missing(true)
                    .foreign_keys(true),
            )
            .await
            .unwrap();
        let mut old = sqlx::migrate::Migrator::DEFAULT;
        old.migrations = std::borrow::Cow::Owned(
            MIGRATOR
                .migrations
                .iter()
                .filter(|migration| migration.version < 15)
                .cloned()
                .collect(),
        );
        old.run(&pool).await.unwrap();
        let (user, conversation) = (Uuid::now_v7(), Uuid::now_v7());
        sqlx::query("INSERT INTO users (id, username, display_name, role, active, created_at, updated_at) VALUES (?, 'dm', 'DM', 'dm', 1, 1, 1)")
            .bind(user)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO conversations (id, user_id, title, created_at, updated_at) VALUES (?, ?, 'Old', 1, 2)")
            .bind(conversation)
            .bind(user)
            .execute(&pool)
            .await
            .unwrap();
        for (seq, role, tool) in [
            (1, "user", None),
            (2, "step", Some("get_page")),
            (3, "assistant", None),
        ] {
            sqlx::query("INSERT INTO messages (id, conversation_id, seq, role, text, tool, label, created_at) VALUES (?, ?, ?, ?, 'hi', ?, 'L', 5)")
                .bind(Uuid::now_v7())
                .bind(conversation)
                .bind(seq)
                .bind(role)
                .bind(tool)
                .execute(&pool)
                .await
                .unwrap();
        }
        pool.close().await;
    }
    let db = Db::open(&path).await.unwrap();
    let rows: Vec<StoredMessage> =
        sqlx::query_as("SELECT seq, role, kind, text, tool, state FROM messages ORDER BY seq")
            .fetch_all(&db.reader)
            .await
            .unwrap();
    assert_eq!(
        rows,
        [
            (1, "user".into(), "text".into(), "hi".into(), None, None),
            (
                2,
                "step".into(),
                "text".into(),
                "hi".into(),
                Some("get_page".into()),
                None
            ),
            (3, "assistant".into(), "text".into(), "hi".into(), None, None),
        ]
    );
    let indexes: Vec<String> = sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'messages' AND name NOT LIKE 'sqlite_%'")
        .fetch_all(&db.reader)
        .await
        .unwrap();
    assert_eq!(indexes, ["messages_pending"]);
    // The rebuilt table still ends a conversation's rows with it.
    sqlx::query("DELETE FROM conversations")
        .execute(&db.writer)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM messages")
        .fetch_one(&db.reader)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn the_assistants_saves_merge_only_with_each_other_and_survive_export() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    let vault = w.vault;
    let response =
        w.cw.world
            .update_page(vault, json!({"summary": "by the DM"}))
            .await;
    assert_eq!(response.status(), StatusCode::OK);
    for summary in ["assistant one", "assistant two"] {
        let call = (
            "update_page",
            json!({"pageId": vault, "version": w.version(vault).await, "summary": summary}),
        );
        w.ask(conversation, vec![call]).await;
    }
    let response =
        w.cw.world
            .update_page(vault, json!({"summary": "by the DM again"}))
            .await;
    assert_eq!(response.status(), StatusCode::OK);
    let revisions = body_json(
        w.app()
            .get_as(&format!("/api/v1/pages/{vault}/revisions"), &w.dm().cookie)
            .await,
    )
    .await;
    let via: Vec<Option<&str>> = revisions
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["viaTokenName"].as_str())
        .collect();
    // Newest first: the DM, one merged assistant revision, the DM.
    assert_eq!(via, [None, Some("Assistant"), None]);
    // A DM's backup and export hold a revision with the nil via id without trouble.
    for path in ["/api/v1/admin/backup", "/api/v1/admin/export"] {
        let response = w.app().get_as(path, &w.dm().cookie).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert!(!common::body_bytes(response).await.is_empty());
    }
}

#[tokio::test]
async fn the_session_actor_is_rechecked_on_every_write_and_never_trusts_the_token_switch() {
    use loreforge_domain::accounts::Role;
    use loreforge_domain::agents::{AgentScope, AgentScopes, AgentToolSet};
    use loreforge_server::agent::{self, AgentActor, Channel};
    let w = wiki().await;
    let session: [u8; 32] = {
        let hash: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM sessions WHERE user_id = ?")
            .bind(w.dm().id)
            .fetch_one(&w.app().db.reader)
            .await
            .unwrap();
        hash.try_into().unwrap()
    };
    let actor = |user: Uuid, session: [u8; 32], scopes: &[AgentScope]| AgentActor {
        token_id: Uuid::nil(),
        user_id: user,
        role: Role::Dm,
        tool_set: AgentToolSet::Full,
        scopes: AgentScopes::normalize(scopes),
        channel: Channel::Assistant { session },
    };
    let call = |a: AgentActor| {
        let (app, goose) = (w.app().state.clone(), w.vault);
        async move {
            agent::call_tool(
                &app,
                &a,
                "update_page",
                json!({"pageId": goose, "version": 1, "summary": "x"})
                    .as_object()
                    .cloned(),
            )
            .await
        }
    };
    // agent_access is off in this world: the chat does not care.
    assert!(
        call(actor(w.dm().id, session, &[AgentScope::Write]))
            .await
            .is_ok()
    );
    // A scope the actor lacks, another user's session, a session that never existed.
    let version = w.version(w.vault).await;
    let _ = version;
    for bad in [
        actor(w.dm().id, session, &[]),
        actor(w.a().id, session, &[AgentScope::Write]),
        actor(w.dm().id, [9; 32], &[AgentScope::Write]),
    ] {
        let err = call(bad).await.unwrap_err();
        assert_eq!(err, agent::ToolError::UnknownTool);
    }
    // The player's own session, even with write scopes granted to the actor: not a DM.
    let player_session: [u8; 32] = {
        let hash: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM sessions WHERE user_id = ?")
            .bind(w.a().id)
            .fetch_one(&w.app().db.reader)
            .await
            .unwrap();
        hash.try_into().unwrap()
    };
    let err = call(actor(w.a().id, player_session, &[AgentScope::Write]))
        .await
        .unwrap_err();
    assert_eq!(err, agent::ToolError::UnknownTool);
    // A signed-out session: the very next write is refused.
    let response = w
        .app()
        .call(
            axum::http::Method::POST,
            "/api/v1/auth/logout",
            Some(&w.dm().cookie),
            None,
        )
        .await;
    assert!(response.status().is_success());
    let err = call(actor(w.dm().id, session, &[AgentScope::Write]))
        .await
        .unwrap_err();
    assert_eq!(err, agent::ToolError::UnknownTool);
}

const HIDDEN_TITLE: &str = "zqhiddentitlezq";
const NEW_TEXT: &str = "zqnewtextzq";

/// Everything a player can read that could carry the DM's cards or writes, as one lowercase text:
/// the player's own chats (list, one, a fresh streamed answer), search, the page tree and list,
/// the feed, the pages themselves with their backlinks, the trash and the chat status.
async fn what_player_a_reads(w: &Wiki, hidden_page: Uuid, dm_conversation: Uuid) -> String {
    let player = w.app().new_conversation(w.a(), None).await;
    let events = w.app().say(w.a(), None, player, "anything new?").await;
    assert!(!events.iter().any(|e| e.is("confirm")));
    let mut seen = events.iter().map(|e| e.raw.to_lowercase()).collect::<String>();
    let universe = w.universe;
    let mut uris = vec![
        "/api/v1/chat/conversations".to_owned(),
        format!("/api/v1/chat/conversations/{player}"),
        "/api/v1/chat/status".to_owned(),
        "/api/v1/home".to_owned(),
        "/api/v1/universes".to_owned(),
        format!("/api/v1/universes/{universe}/tree"),
        format!("/api/v1/universes/{universe}/pages"),
        format!("/api/v1/pages/{}", w.goose),
        format!("/api/v1/pages/{}/revisions", w.goose),
        "/api/v1/trash".to_owned(),
    ];
    for query in [HIDDEN_TITLE, NEW_TEXT, "vault", "goose"] {
        uris.push(format!("/api/v1/search?mode=full&q={query}"));
        uris.push(format!("/api/v1/search?q={query}"));
    }
    for uri in uris {
        let response = w.app().get_as(&uri, &w.a().cookie).await;
        seen.push_str(&String::from_utf8_lossy(&common::body_bytes(response).await).to_lowercase());
        seen.push('\n');
    }
    // The hidden page, and the DM's conversation, are not there for a player: 404 both ways.
    let response = w
        .app()
        .get_as(&format!("/api/v1/pages/{hidden_page}"), &w.a().cookie)
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = w.app().chat_get(w.a(), None, dm_conversation).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = w.app().send_chat(w.a(), None, dm_conversation, "hello").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    seen
}

#[tokio::test]
async fn nothing_of_a_dms_cards_or_writes_reaches_a_player() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    // A DM-only page whose title is a sentinel (the audience card names it), and an edit of a live
    // page whose new text is a sentinel (the stored call holds it, the card never says it).
    let hidden =
        w.cw.world
            .page(
                w.universe,
                HIDDEN_TITLE,
                dm_only(),
                doc(vec![paragraph("quiet")]),
                None,
            )
            .await;
    let show = (
        "set_audience",
        json!({"target": "page", "pageId": hidden, "version": w.version(hidden).await,
               "audience": {"kind": "allPlayers"}}),
    );
    let edit = (
        "update_page",
        json!({"pageId": w.goose, "version": w.version(w.goose).await, "body": format!("## Overview\n\n{NEW_TEXT}")}),
    );
    let before = wiki_state(w.app()).await;
    let events = w.ask(conversation, vec![show, edit]).await;
    let ids = card_ids(&events);
    assert_eq!(ids.len(), 2, "{:?}", names(&events));
    assert_eq!(wiki_state(w.app()).await, before, "a card changes nothing");

    // The sentinels are really in the DM's cards, or the check below proves nothing.
    let dm_view = w
        .app()
        .transcript(w.dm(), None, conversation)
        .await
        .to_string()
        .to_lowercase();
    assert!(
        dm_view.contains(HIDDEN_TITLE),
        "the audience card names the page: {dm_view}"
    );
    let stored: Vec<String> = sqlx::query_scalar("SELECT content_json FROM messages WHERE role = 'action'")
        .fetch_all(&w.app().db.reader)
        .await
        .unwrap();
    assert!(
        stored.iter().any(|json| json.contains(NEW_TEXT)),
        "the stored call holds the new text"
    );
    let dm_pages = common::body_bytes(
        w.app()
            .get_as(&format!("/api/v1/universes/{}/tree", w.universe), &w.dm().cookie)
            .await,
    )
    .await;
    assert!(
        String::from_utf8_lossy(&dm_pages).contains(HIDDEN_TITLE),
        "the DM's own tree shows it"
    );

    let sentinels = [HIDDEN_TITLE, NEW_TEXT];
    let seen = what_player_a_reads(&w, hidden, conversation).await;
    for sentinel in sentinels {
        assert!(
            !seen.contains(sentinel),
            "{sentinel} reached a player with the cards pending"
        );
    }

    // Decline both: still nothing, and nothing changed.
    for id in ids {
        let response = w.app().chat_decline(w.dm(), None, conversation, id).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert_eq!(wiki_state(w.app()).await, before);
    let seen = what_player_a_reads(&w, hidden, conversation).await;
    for sentinel in sentinels {
        assert!(
            !seen.contains(sentinel),
            "{sentinel} reached a player after Decline"
        );
    }
    // The DM viewing as the player sees neither the DM's conversation nor its cards.
    let response = w.app().chat_get(w.dm(), Some(w.a().id), conversation).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let listed = body_json(w.app().chat_list(w.dm(), Some(w.a().id)).await).await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 0);
    // The player's chat never offered a write tool.
    for request in w.cw.model.requests().iter().filter(|r| r.system == SYSTEM_PROMPT) {
        assert!(
            request
                .tools
                .iter()
                .all(|t| !t.name.contains("update") && t.name != "set_audience")
        );
    }
}

#[tokio::test]
async fn the_dm_tool_schemas_leave_the_conversation_room_in_the_default_context() {
    let w = wiki().await;
    let conversation = w.conversation().await;
    w.ask(conversation, vec![]).await;
    let request = w.cw.model.requests().remove(0);
    let tool_chars: usize = request
        .tools
        .iter()
        .map(|t| t.name.len() + t.description.len() + t.parameters.to_string().len())
        .sum();
    let ctx = ChatLimits::default().num_ctx as usize;
    // The turn's own budget: 75% of the context at 3 characters per token, less what is fixed.
    let room = (ctx * 75 / 100 * 3).saturating_sub(tool_chars + request.system.chars().count());
    // At least 5000 characters of history and tool results, and more than half the budget.
    assert!(room >= 5000, "{room}");
    assert!(room * 2 > ctx * 75 / 100 * 3, "{room}");
}

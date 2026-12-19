//! The assistant chat (ADR-149) end to end: the endpoints, who may reach a conversation, the view
//! it is bound to, the tools the model is given, the limits and the way a turn ends, all against a
//! scripted model.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::chat::{ChatWorld, EventReader, SseEvent, answer, collect, eventually, names};
use common::{
    Actor, TestApp, World, assert_error, body_bytes, body_json, dm_only, doc, everyone, header, only,
    paragraph,
};
use loreforge_domain::chat::{DM_SYSTEM_PROMPT, SYSTEM_PROMPT};
use loreforge_server::chat::ChatLimits;
use loreforge_server::chat::fake::{Beat, ScriptedModel};
use loreforge_server::chat::provider::{ModelError, ModelMessage, ModelRequest};
use serde_json::{Value, json};
use tokio::sync::Notify;
use uuid::Uuid;

/// What the DM's own view is offered: the read tools and the write tools (ADR-150).
const DM_TOOLS: [&str; 28] = [
    "create_area",
    "create_page",
    "create_pin",
    "create_relation",
    "delete_relation",
    "describe_kind",
    "explore_links",
    "find_connection",
    "get_map",
    "get_page",
    "get_page_tree",
    "list_maps",
    "list_pages",
    "list_revisions",
    "list_still_hidden",
    "list_universes",
    "restore_revision",
    "search",
    "set_audience",
    "set_sheet_fields",
    "set_tags",
    "trash_page",
    "update_area",
    "update_page",
    "update_pin",
    "update_relation",
    "whats_new",
    "whoami",
];

const READ_TOOLS: [&str; 12] = [
    "describe_kind",
    "explore_links",
    "find_connection",
    "get_map",
    "get_page",
    "get_page_tree",
    "list_maps",
    "list_pages",
    "list_universes",
    "search",
    "whats_new",
    "whoami",
];

fn last_user(request: &ModelRequest) -> String {
    request
        .messages
        .iter()
        .rev()
        .find_map(|message| match message {
            ModelMessage::User(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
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

/// Looks one page up, then answers.
fn looks_up(page: Uuid) -> ScriptedModel {
    ScriptedModel::new(move |_, round| match round {
        0 => vec![Beat::call("get_page", json!({"pageId": page}))],
        _ => vec![Beat::text("Found it.")],
    })
}

fn says(text: &'static str) -> ScriptedModel {
    ScriptedModel::new(move |_, _| vec![Beat::text(text)])
}

/// A world with a visible page, a DM-only page, a page only B can see and a visible map.
struct Wiki {
    cw: ChatWorld,
    goose: Uuid,
    vault: Uuid,
    b_only: Uuid,
    map: Uuid,
}

async fn wiki(model: ScriptedModel) -> Wiki {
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
            doc(vec![paragraph("VAULT-SECRET")]),
            None,
        )
        .await;
    let b_only = w
        .page(
            universe,
            "Letter for B",
            only(&[w.b.id]),
            doc(vec![paragraph("B-SECRET")]),
            None,
        )
        .await;
    let map = w.map(universe, "The Coast", everyone()).await;
    Wiki {
        cw,
        goose,
        vault,
        b_only,
        map,
    }
}

impl Wiki {
    fn app(&self) -> &TestApp {
        &self.cw.world.app
    }
    fn a(&self) -> &Actor {
        &self.cw.world.a
    }
    fn b(&self) -> &Actor {
        &self.cw.world.b
    }
    fn dm(&self) -> &Actor {
        &self.cw.world.dm
    }
}

async fn messages_of(app: &TestApp, conversation: Uuid) -> Vec<(String, String, String)> {
    sqlx::query_as::<_, (String, String, String)>(
        "SELECT role, status, text FROM messages WHERE conversation_id = ? ORDER BY seq",
    )
    .bind(conversation)
    .fetch_all(&app.db.reader)
    .await
    .unwrap()
}

/// The wiki's own tables, to prove a turn changed no content.
async fn wiki_rows(app: &TestApp) -> Vec<String> {
    let mut rows = Vec::new();
    for query in [
        "SELECT hex(id) || '|' || title || '|' || version || '|' || audience_kind FROM pages ORDER BY id",
        "SELECT hex(id) || '|' || name || '|' || audience_kind FROM universes ORDER BY id",
        "SELECT hex(id) FROM page_revisions ORDER BY id",
    ] {
        let found: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_all(&app.db.reader)
            .await
            .unwrap();
        rows.extend(found);
    }
    rows
}

// ---- availability -------------------------------------------------------------------------------

#[tokio::test]
async fn without_a_model_the_chat_reports_itself_unavailable() {
    let world = World::new().await;
    let status = body_json(world.app.get_as("/api/v1/chat/status", &world.a.cookie).await).await;
    assert_eq!(
        status,
        json!({"available": false, "maxMessageChars": 2000, "cloud": false, "rulebooksWithheld": false})
    );
    let response = world
        .app
        .post("/api/v1/chat/conversations", Some(&world.a.cookie), json!({}))
        .await;
    assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "chat_unavailable").await;
    let response = world.app.send_chat(&world.a, None, Uuid::now_v7(), "hello").await;
    assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "chat_unavailable").await;
    // Listing is harmless and stays empty.
    let list = body_json(world.app.chat_list(&world.a, None).await).await;
    assert_eq!(list, json!({"items": []}));

    world.app.state.chat.use_provider(Arc::new(says("hi")));
    let status = body_json(world.app.get_as("/api/v1/chat/status", &world.a.cookie).await).await;
    assert_eq!(status["available"], true);
    // Anonymous callers learn nothing, not even that.
    let response = world.app.get("/api/v1/chat/status").await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

// ---- the happy path -----------------------------------------------------------------------------

#[tokio::test]
async fn a_player_asks_the_model_looks_a_page_up_and_the_answer_streams() {
    let w = wiki(ScriptedModel::new(|_, _| vec![])).await;
    let goose = w.goose;
    let model = Arc::new(looks_up(goose));
    w.app().state.chat.use_provider(model.clone());
    let conversation = w.app().new_conversation(w.a(), None).await;

    let events = w
        .app()
        .say(w.a(), None, conversation, "  Who runs the Goose?  ")
        .await;
    assert_eq!(names(&events).first(), Some(&"step"), "{:?}", names(&events));
    assert_eq!(names(&events).last(), Some(&"done"));
    let step = &events[0].data["step"];
    assert_eq!(step["tool"], "get_page");
    assert_eq!(step["label"], "The Gilded Goose");
    assert_eq!(step["link"], json!({"kind": "page", "id": goose}));
    assert_eq!(answer(&events), "Found it.");
    let done = &events.last().unwrap().data["message"];
    assert_eq!(done["role"], "assistant");
    assert_eq!(done["text"], "Found it.");
    assert_eq!(done["status"], "complete");

    let detail = w.app().transcript(w.a(), None, conversation).await;
    assert_eq!(detail["conversation"]["title"], "Who runs the Goose?");
    assert_eq!(detail["answering"], false);
    let roles: Vec<&str> = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["user", "step", "assistant"]);
    assert_eq!(detail["messages"][0]["text"], "Who runs the Goose?");
    assert_eq!(
        detail["messages"][1]["step"]["link"],
        json!({"kind": "page", "id": goose})
    );
    let list = body_json(w.app().chat_list(w.a(), None).await).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert_eq!(list["items"][0]["title"], "Who runs the Goose?");

    // The second turn carries the history and nothing of the first turn's tools.
    w.app().say(w.a(), None, conversation, "And the map?").await;
    let requests = model.requests();
    assert_eq!(requests.len(), 4);
    let second = &requests[2];
    assert_eq!(second.system, SYSTEM_PROMPT);
    assert_eq!(
        second.messages,
        vec![
            ModelMessage::User("Who runs the Goose?".to_owned()),
            ModelMessage::Assistant {
                text: "Found it.".to_owned(),
                tool_calls: vec![]
            },
            ModelMessage::User("And the map?".to_owned()),
        ]
    );
    // The first turn's own second round had the tool result, as it should.
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| matches!(m, ModelMessage::Tool { .. }))
    );
}

/// The parts of the stored assistant message of a transcript, as (type, text, link id).
fn answer_parts(detail: &Value) -> Vec<(String, String, Option<String>)> {
    let message = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "assistant")
        .unwrap();
    message["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| {
            (
                part["type"].as_str().unwrap().to_owned(),
                part["text"].as_str().unwrap().to_owned(),
                part["link"]["id"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

#[tokio::test]
async fn words_before_a_lookup_are_not_the_answer_and_named_pages_link_while_visible() {
    let w = wiki(says("x")).await;
    let (goose, vault, b_only, map) = (w.goose, w.vault, w.b_only, w.map);
    // What the owner saw (ADR-160): a line in another language before the lookup, then an answer
    // with a made-up web address for the page.
    let model = Arc::new(ScriptedModel::new(move |_, round| match round {
        0 => vec![
            Beat::text("คณะกรรมการทำความค้นหาในวิกิ"),
            Beat::call("get_page", json!({"pageId": goose})),
        ],
        _ => vec![Beat::text(format!(
            "Ask at [[The Gilded Goose|page:{goose}]] ([more](https://example.com/page/{goose})), not \
             [[Vault|page:{vault}]] or [B](/p/{b_only}). See [The Coast](map:{map}) and \
             [the rules](https://rules.example.org/x)."
        ))],
    }));
    w.app().state.chat.use_provider(model.clone());
    let conversation = w.app().new_conversation(w.a(), None).await;
    let events = w.app().say(w.a(), None, conversation, "Where is it?").await;
    // The words before the lookup streamed, then the step, then the answer.
    assert_eq!(names(&events)[..2], ["delta", "step"], "{:?}", names(&events));
    let done = &events.last().unwrap().data["message"];
    let plain = "Ask at The Gilded Goose (more), not Vault or B. See The Coast and the rules \
                 (https://rules.example.org/x).";
    assert_eq!(done["text"], plain);
    assert!(
        !done.to_string().contains(&goose.to_string()),
        "the done event links nothing"
    );
    // They went back to the model with its call, but they are not stored.
    assert!(model.requests()[1].messages.iter().any(|m| matches!(
        m,
        ModelMessage::Assistant { text, .. } if text.contains("คณะ")
    )));
    let rows = messages_of(w.app(), conversation).await;
    assert!(rows.iter().all(|(_, _, text)| !text.contains("คณะ")), "{rows:?}");

    // Read back: what A can see links, the rest is words with no id and no made-up address.
    let detail = w.app().transcript(w.a(), None, conversation).await;
    let goose_id = Some(goose.to_string());
    let link = |text: &str, id: &Option<String>| ("link".to_owned(), text.to_owned(), id.clone());
    let words = |text: &str| ("text".to_owned(), text.to_owned(), None);
    assert_eq!(
        answer_parts(&detail),
        vec![
            words("Ask at "),
            link("The Gilded Goose", &goose_id),
            words(" ("),
            link("more", &goose_id),
            words("), not Vault or B. See "),
            link("The Coast", &Some(map.to_string())),
            words(" and the rules (https://rules.example.org/x)."),
        ]
    );
    let answer = detail["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(answer["text"], plain);
    let json = detail.to_string();
    for hidden in [vault, b_only] {
        assert!(!json.contains(&hidden.to_string()), "{json}");
    }
    assert!(!json.contains("example.com"), "{json}");
    assert!(!json.contains("คณะ"), "{json}");

    // Hidden later, the page is words again in the old answer.
    let response =
        w.cw.world
            .update_page(goose, json!({"audience": dm_only()}))
            .await;
    assert_eq!(response.status(), StatusCode::OK);
    let detail = w.app().transcript(w.a(), None, conversation).await;
    assert!(!detail.to_string().contains(&goose.to_string()));
    assert_eq!(
        answer_parts(&detail)
            .iter()
            .filter(|(kind, ..)| kind == "link")
            .count(),
        1,
        "only the map still links"
    );
}

#[tokio::test]
async fn an_answer_written_before_the_last_lookup_is_kept() {
    let w = wiki(says("x")).await;
    let goose = w.goose;
    w.app()
        .state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(move |_, round| match round {
            0 => vec![
                Beat::text("The Goose is a tavern."),
                Beat::call("get_page", json!({"pageId": goose})),
            ],
            _ => vec![],
        })));
    let conversation = w.app().new_conversation(w.a(), None).await;
    let events = w.app().say(w.a(), None, conversation, "What is the Goose?").await;
    assert_eq!(names(&events).last(), Some(&"done"), "{:?}", names(&events));
    assert_eq!(
        events.last().unwrap().data["message"]["text"],
        "The Goose is a tavern."
    );
}

#[tokio::test]
async fn a_map_lookup_makes_a_map_step() {
    let w = wiki(says("x")).await;
    let map = w.map;
    let model = Arc::new(ScriptedModel::new(move |_, round| match round {
        0 => vec![Beat::call("get_map", json!({"mapId": map}))],
        _ => vec![Beat::text("A coast.")],
    }));
    w.app().state.chat.use_provider(model);
    let conversation = w.app().new_conversation(w.a(), None).await;
    let events = w.app().say(w.a(), None, conversation, "Show the coast").await;
    assert_eq!(events[0].data["step"]["link"], json!({"kind": "map", "id": map}));
    assert_eq!(events[0].data["step"]["label"], "The Coast");
}

// ---- who can reach a conversation ---------------------------------------------------------------

#[tokio::test]
async fn only_the_owner_reaches_a_conversation_everyone_else_gets_the_same_404() {
    let w = wiki(says("Hello.")).await;
    let conversation = w.app().new_conversation(w.a(), None).await;
    w.app().say(w.a(), None, conversation, "mine").await;
    let before = w.app().snapshot().await;
    let missing = Uuid::now_v7();

    for who in [w.b(), w.dm()] {
        let probes: [(Method, String, Option<Value>); 4] = [
            (Method::GET, "{}".to_owned(), None),
            (Method::DELETE, "{}".to_owned(), None),
            (
                Method::POST,
                "{}/messages".to_owned(),
                Some(json!({"message": "hi"})),
            ),
            (Method::POST, "{}/stop".to_owned(), None),
        ];
        for (method, tail, body) in probes {
            let theirs = format!(
                "/api/v1/chat/conversations/{}",
                tail.replace("{}", &conversation.to_string())
            );
            let nothing = format!(
                "/api/v1/chat/conversations/{}",
                tail.replace("{}", &missing.to_string())
            );
            let a = w
                .app()
                .call(method.clone(), &theirs, Some(&who.cookie), body.clone())
                .await;
            let b = w
                .app()
                .call(method.clone(), &nothing, Some(&who.cookie), body)
                .await;
            assert_eq!(a.status(), StatusCode::NOT_FOUND, "{method} {tail}");
            assert_eq!(b.status(), StatusCode::NOT_FOUND);
            assert_eq!(body_bytes(a).await, body_bytes(b).await, "{method} {tail}");
        }
        let list = body_json(w.app().chat_list(who, None).await).await;
        assert_eq!(list, json!({"items": []}));
    }
    // Anonymous callers are not signed in.
    let response = w
        .app()
        .call(
            Method::GET,
            &format!("/api/v1/chat/conversations/{conversation}"),
            None,
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(before, w.app().snapshot().await, "a refused request changed data");
    // The owner still has it all.
    assert_eq!(
        w.app().transcript(w.a(), None, conversation).await["messages"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

// ---- view-as ------------------------------------------------------------------------------------

#[tokio::test]
async fn a_conversation_belongs_to_the_view_it_started_under() {
    let w = wiki(says("Hello.")).await;
    let (a, b) = (w.a().id, w.b().id);
    let own = w.app().new_conversation(w.dm(), None).await;
    let as_a = w.app().new_conversation(w.dm(), Some(a)).await;
    w.app().say(w.dm(), None, own, "own view").await;
    w.app().say(w.dm(), Some(a), as_a, "as a").await;

    let titles = |list: Value| -> Vec<String> {
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["title"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        titles(body_json(w.app().chat_list(w.dm(), None).await).await),
        ["own view"]
    );
    assert_eq!(
        titles(body_json(w.app().chat_list(w.dm(), Some(a)).await).await),
        ["as a"]
    );
    assert!(titles(body_json(w.app().chat_list(w.dm(), Some(b)).await).await).is_empty());

    for (view, id) in [(None, as_a), (Some(a), own), (Some(b), as_a), (Some(b), own)] {
        assert_eq!(
            w.app().chat_get(w.dm(), view, id).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            w.app().send_chat(w.dm(), view, id, "hi").await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            w.app().chat_delete(w.dm(), view, id).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            w.app().chat_stop(w.dm(), view, id).await.status(),
            StatusCode::NOT_FOUND
        );
    }
    // The player A never sees the DM's conversations, bound to them or not.
    assert_eq!(
        body_json(w.app().chat_list(w.a(), None).await).await,
        json!({"items": []})
    );
}

#[tokio::test]
async fn under_view_as_the_model_gets_that_players_tools_and_results_only() {
    let w = wiki(says("x")).await;
    let (b_only, a_id) = (w.b_only, w.a().id);
    let model = Arc::new(ScriptedModel::new(move |_, round| match round {
        // The model tries to steer the call into another view: the loop strips the argument.
        0 => vec![Beat::call("get_page", json!({"pageId": b_only, "viewAs": a_id}))],
        _ => vec![Beat::text("ok")],
    }));
    w.app().state.chat.use_provider(model.clone());

    // As themselves, the DM reads B's letter.
    let own = w.app().new_conversation(w.dm(), None).await;
    let events = w.app().say(w.dm(), None, own, "read it").await;
    assert_eq!(events[0].data["step"]["label"], "Letter for B");
    // Viewing as A, the same call finds nothing and the step says nothing about the page.
    let as_a = w.app().new_conversation(w.dm(), Some(a_id)).await;
    let events = w.app().say(w.dm(), Some(a_id), as_a, "read it").await;
    assert_eq!(events[0].data["step"], json!({"tool": "get_page"}));

    let requests = model.requests();
    assert!(tool_results(&requests[1])[0].contains("B-SECRET"));
    let as_a_results = tool_results(&requests[3]);
    assert!(as_a_results[0].starts_with("Not found"), "{as_a_results:?}");
    assert!(!as_a_results.iter().any(|r| r.contains("B-SECRET")));
    // The DM in their own view is offered the write tools too (ADR-150); viewing as a player, the
    // read tools only. Neither ever advertises `viewAs`.
    for request in &requests {
        let mut tool_names: Vec<&str> = request.tools.iter().map(|t| t.name.as_str()).collect();
        tool_names.sort_unstable();
        if request.system == DM_SYSTEM_PROMPT {
            assert_eq!(tool_names, DM_TOOLS);
        } else {
            assert_eq!(request.system, SYSTEM_PROMPT);
            assert_eq!(tool_names, READ_TOOLS);
        }
        assert!(
            request
                .tools
                .iter()
                .all(|t| !t.parameters.to_string().contains("viewAs"))
        );
    }
    assert_eq!(requests[0].system, DM_SYSTEM_PROMPT);
    assert_eq!(requests[2].system, SYSTEM_PROMPT);
    assert_eq!(requests[2].tools, requests[3].tools);
}

#[tokio::test]
async fn the_chat_writes_work_under_view_as_and_wiki_writes_stay_refused() {
    let w = wiki(says("Fine.")).await;
    let a = w.a().id;
    let conversation = w.app().new_conversation(w.dm(), Some(a)).await;
    let events = w.app().say(w.dm(), Some(a), conversation, "hello").await;
    assert_eq!(names(&events).last(), Some(&"done"));
    assert_eq!(
        w.app().chat_stop(w.dm(), Some(a), conversation).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.app().chat_delete(w.dm(), Some(a), conversation).await.status(),
        StatusCode::NO_CONTENT
    );

    let before = w.app().snapshot().await;
    let goose = w.goose;
    let attempts: Vec<(Method, String, Option<Value>)> = vec![
        (Method::POST, "/api/v1/pages".into(), Some(json!({"title": "x"}))),
        (
            Method::PATCH,
            format!("/api/v1/pages/{goose}"),
            Some(json!({"title": "x", "version": 1})),
        ),
        (Method::DELETE, format!("/api/v1/pages/{goose}"), None),
        (Method::POST, "/api/v1/relations".into(), Some(json!({}))),
        (
            Method::POST,
            "/api/v1/account/agent-tokens".into(),
            Some(json!({})),
        ),
        (Method::POST, format!("/api/v1/users/{a}/deactivate"), None),
        (Method::POST, "/api/v1/chat/status".into(), None),
        (
            Method::POST,
            "/api/v1/chat/conversations/x/messages/../../pages".into(),
            Some(json!({})),
        ),
        (
            Method::PATCH,
            format!("/api/v1/chat/conversations/{}", Uuid::now_v7()),
            Some(json!({})),
        ),
    ];
    for (method, uri, body) in attempts {
        let response = w
            .app()
            .call_viewing_as(method.clone(), &uri, Some(&w.dm().cookie), &a.to_string(), body)
            .await;
        assert_error(response, StatusCode::FORBIDDEN, "view_as_read_only").await;
    }
    assert_eq!(before, w.app().snapshot().await);
    // A player sending the header is refused, chat route or not.
    let response = w
        .app()
        .call_viewing_as(
            Method::POST,
            "/api/v1/chat/conversations",
            Some(&w.a().cookie),
            &w.b().id.to_string(),
            None,
        )
        .await;
    assert_error(response, StatusCode::BAD_REQUEST, "view_as_not_allowed").await;
}

// ---- tools --------------------------------------------------------------------------------------

#[tokio::test]
async fn players_and_view_as_are_offered_exactly_the_read_tools_and_write_calls_do_nothing() {
    let w = wiki(says("x")).await;
    let goose = w.goose;
    let model = Arc::new(ScriptedModel::new(move |_, round| match round {
        0 => vec![
            Beat::call(
                "create_page",
                json!({"universeId": Uuid::now_v7(), "title": "Evil"}),
            ),
            Beat::call(
                "set_audience",
                json!({"pageId": goose, "audience": {"kind": "dm"}}),
            ),
            Beat::call(
                "update_page",
                json!({"pageId": goose, "title": "Changed", "version": 1}),
            ),
            Beat::call("get_page", "not an object".into()),
        ],
        _ => vec![Beat::text("Done.")],
    }));
    w.app().state.chat.use_provider(model.clone());
    let before = wiki_rows(w.app()).await;
    for (who, view) in [(w.a().clone(), None), (w.dm().clone(), Some(w.a().id))] {
        let conversation = w.app().new_conversation(&who, view).await;
        let events = w.app().say(&who, view, conversation, "change things").await;
        let steps: Vec<&SseEvent> = events.iter().filter(|e| e.is("step")).collect();
        assert_eq!(steps.len(), 4);
        for step in &steps[..3] {
            assert_eq!(step.data["step"], json!({"tool": "unknown"}));
        }
        let transcript = w.app().transcript(&who, view, conversation).await;
        assert!(!transcript.to_string().contains("create_page"));
    }
    assert_eq!(
        before,
        wiki_rows(w.app()).await,
        "a chat turn changed wiki content"
    );

    let requests = model.requests();
    for request in requests.iter().filter(|r| !r.tools.is_empty()) {
        let mut found: Vec<&str> = request.tools.iter().map(|t| t.name.as_str()).collect();
        found.sort_unstable();
        assert_eq!(found, READ_TOOLS);
    }
    let results = tool_results(&requests[1]);
    assert_eq!(&results[..3], ["Unknown tool.", "Unknown tool.", "Unknown tool."]);
    assert_eq!(results[3], "Invalid arguments.");
}

#[tokio::test]
async fn a_tool_the_model_was_not_offered_never_runs_whoever_asks() {
    let w = wiki(says("x")).await;
    let vault = w.vault;
    // Every registry tool outside the offered list: DM-only reads, write tools, and more.
    let tried: Vec<&'static str> = loreforge_server::agent::tool_defs()
        .iter()
        .map(|tool| tool.name)
        .filter(|name| !READ_TOOLS.contains(name))
        .collect();
    assert!(
        tried.contains(&"list_revisions"),
        "the registry no longer has a DM-only read tool to try"
    );
    let calls = tried.clone();
    let model = Arc::new(ScriptedModel::new(move |_, round| match round {
        0 => calls
            .iter()
            .map(|name| {
                Beat::call(
                    *name,
                    json!({"pageId": vault, "universeId": Uuid::now_v7(), "title": "Evil"}),
                )
            })
            .collect(),
        _ => vec![Beat::text("Done.")],
    }));
    w.app().state.chat.use_provider(model.clone());
    w.app().state.chat.set_limits(ChatLimits {
        max_tool_calls: 64,
        ..ChatLimits::default()
    });
    let before = wiki_rows(w.app()).await;
    // (The DM in their own view is offered every tool there is; see chat_writes.rs.)
    for (who, view) in [
        (w.a().clone(), None),
        (w.b().clone(), None),
        (w.dm().clone(), Some(w.a().id)),
    ] {
        let first = model.requests().len();
        let conversation = w.app().new_conversation(&who, view).await;
        let events = w.app().say(&who, view, conversation, "try everything").await;
        assert!(events.iter().any(|e| e.is("done")), "{:?}", names(&events));
        let requests = model.requests();
        let results = tool_results(&requests[first + 1]);
        assert_eq!(results.len(), tried.len());
        assert!(
            results.iter().all(|text| text == "Unknown tool."),
            "a tool outside the offered list answered: {results:?}"
        );
        for step in events.iter().filter(|e| e.is("step")) {
            assert_eq!(step.data["step"], json!({"tool": "unknown"}));
        }
    }
    assert_eq!(before, wiki_rows(w.app()).await);
}

#[tokio::test]
async fn the_tool_call_cap_ends_the_tools_and_forces_an_answer() {
    let w = wiki(says("x")).await;
    // Many rounds, one call each.
    let model = Arc::new(ScriptedModel::new(|request, _| {
        if request.tools.is_empty() {
            vec![Beat::text("Enough.")]
        } else {
            vec![Beat::call("whoami", json!({}))]
        }
    }));
    w.app().state.chat.use_provider(model.clone());
    w.app().state.chat.set_limits(ChatLimits {
        max_tool_calls: 3,
        ..ChatLimits::default()
    });
    let conversation = w.app().new_conversation(w.a(), None).await;
    let events = w.app().say(w.a(), None, conversation, "go").await;
    assert_eq!(events.iter().filter(|e| e.is("step")).count(), 3);
    assert_eq!(answer(&events), "Enough.");
    let requests = model.requests();
    assert_eq!(requests.len(), 4);
    assert!(requests[..3].iter().all(|r| !r.tools.is_empty()));
    assert!(requests[3].tools.is_empty());

    // Five calls in one round: the last two are not run and make no step.
    let model = Arc::new(ScriptedModel::new(|request, _| {
        if request.tools.is_empty() {
            vec![Beat::text("Enough.")]
        } else {
            (0..5).map(|_| Beat::call("whoami", json!({}))).collect()
        }
    }));
    w.app().state.chat.use_provider(model.clone());
    let conversation = w.app().new_conversation(w.a(), None).await;
    let events = w.app().say(w.a(), None, conversation, "go").await;
    assert_eq!(events.iter().filter(|e| e.is("step")).count(), 3);
    let results = tool_results(&model.requests()[1]);
    assert_eq!(results.len(), 5);
    assert_eq!(
        results[3],
        "Tool limit reached. Answer with what you already have."
    );
    assert_eq!(results[4], results[3]);
}

#[tokio::test]
async fn long_tool_results_are_shortened_and_a_turn_has_a_text_budget() {
    let w = wiki(says("x")).await;
    let universe = w.app().get_as("/api/v1/universes", &w.dm().cookie).await;
    let universe = body_json(universe).await[0]["id"]
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let long =
        w.cw.world
            .page(
                universe,
                "Long one",
                everyone(),
                doc(vec![paragraph(&"word ".repeat(400))]),
                None,
            )
            .await;
    let model = Arc::new(ScriptedModel::new(move |_, round| match round {
        0 => (0..4)
            .map(|_| Beat::call("get_page", json!({"pageId": long})))
            .collect(),
        _ => vec![Beat::text("Read.")],
    }));
    w.app().state.chat.use_provider(model.clone());
    w.app().state.chat.set_limits(ChatLimits {
        num_ctx: 300,
        ..ChatLimits::default()
    });
    let conversation = w.app().new_conversation(w.a(), None).await;
    w.app().say(w.a(), None, conversation, "read").await;
    let results = tool_results(&model.requests()[1]);
    assert_eq!(results.len(), 4);
    assert!(results[0].ends_with("[Result shortened.]"), "{}", results[0]);
    assert!(results[0].chars().count() < 340);
    assert_eq!(results[3], "Result omitted: too much text already read.");
}

// ---- steps and history --------------------------------------------------------------------------

#[tokio::test]
async fn a_hidden_page_and_a_missing_one_make_the_same_step_and_the_same_result() {
    let w = wiki(says("x")).await;
    let (vault, missing) = (w.vault, Uuid::now_v7());
    let model = Arc::new(ScriptedModel::new(move |request, round| match round {
        0 => {
            let target = if last_user(request) == "hidden" {
                vault
            } else {
                missing
            };
            vec![Beat::call("get_page", json!({"pageId": target}))]
        }
        _ => vec![Beat::text("Nothing.")],
    }));
    w.app().state.chat.use_provider(model.clone());
    let mut steps = Vec::new();
    for text in ["hidden", "missing"] {
        let conversation = w.app().new_conversation(w.a(), None).await;
        let events = w.app().say(w.a(), None, conversation, text).await;
        steps.push(events[0].data["step"].clone());
    }
    assert_eq!(steps[0], json!({"tool": "get_page"}));
    assert_eq!(steps[0], steps[1]);
    let requests = model.requests();
    assert_eq!(tool_results(&requests[1]), tool_results(&requests[3]));
}

#[tokio::test]
async fn a_step_keeps_its_label_but_loses_its_link_when_the_page_goes_away() {
    let w = wiki(says("x")).await;
    let (goose, map) = (w.goose, w.map);
    let model = Arc::new(ScriptedModel::new(move |request, round| match round {
        0 => vec![
            Beat::call("get_page", json!({"pageId": goose})),
            Beat::call("get_map", json!({"mapId": map})),
        ],
        _ => {
            let _ = request;
            vec![Beat::text("ok")]
        }
    }));
    w.app().state.chat.use_provider(model);
    let conversation = w.app().new_conversation(w.a(), None).await;
    w.app().say(w.a(), None, conversation, "look").await;
    let linked = |detail: &Value| -> Vec<bool> {
        detail["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "step")
            .map(|m| !m["step"]["link"].is_null())
            .collect()
    };
    let detail = w.app().transcript(w.a(), None, conversation).await;
    assert_eq!(linked(&detail), [true, true]);

    // Hidden now: the label stays (the person saw it), the link goes.
    let response =
        w.cw.world
            .update_page(goose, json!({"audience": dm_only()}))
            .await;
    assert_eq!(response.status(), StatusCode::OK);
    let detail = w.app().transcript(w.a(), None, conversation).await;
    assert_eq!(linked(&detail), [false, true]);
    assert_eq!(detail["messages"][1]["step"]["label"], "The Gilded Goose");
    // The DM, who can see it, still gets the link.
    let dm_conversation = w.app().new_conversation(w.dm(), None).await;
    w.app().say(w.dm(), None, dm_conversation, "look").await;
    let response = w
        .app()
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{goose}"),
            Some(&w.dm().cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let detail = w.app().transcript(w.dm(), None, dm_conversation).await;
    assert_eq!(linked(&detail), [false, true], "a trashed page has no link");
    // The map goes the same way.
    let response = w
        .app()
        .call(
            Method::DELETE,
            &format!("/api/v1/maps/{map}"),
            Some(&w.dm().cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let detail = w.app().transcript(w.dm(), None, dm_conversation).await;
    assert_eq!(linked(&detail), [false, false]);
}

// ---- one answer at a time, and the queue --------------------------------------------------------

/// A model that holds the turn of whoever wrote `held` until the notify fires.
fn holds(held: &'static str, release: Arc<Notify>) -> ScriptedModel {
    ScriptedModel::new(move |request, _| {
        if last_user(request) == held {
            vec![
                Beat::text("working"),
                Beat::Wait(release.clone()),
                Beat::text(" done"),
            ]
        } else {
            vec![Beat::text("quick")]
        }
    })
}

#[tokio::test]
async fn a_second_send_while_an_answer_is_written_is_refused_and_stores_nothing() {
    let w = wiki(says("x")).await;
    let release = Arc::new(Notify::new());
    w.app()
        .state
        .chat
        .use_provider(Arc::new(holds("slow", release.clone())));
    let first = w.app().new_conversation(w.dm(), None).await;
    let second = w.app().new_conversation(w.dm(), Some(w.a().id)).await;
    let third = w.app().new_conversation(w.dm(), None).await;

    let response = w.app().send_chat(w.dm(), None, first, "slow").await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut reader = EventReader::new(response);
    assert_eq!(reader.next().await.unwrap().name, "delta");
    assert_eq!(
        body_json(w.app().chat_get(w.dm(), None, first).await).await["answering"],
        true
    );

    let before = w.app().snapshot().await;
    for (view, id) in [(None, first), (None, third), (Some(w.a().id), second)] {
        let response = w.app().send_chat(w.dm(), view, id, "again").await;
        assert_error(response, StatusCode::CONFLICT, "chat_turn_in_progress").await;
    }
    assert_eq!(
        before,
        w.app().snapshot().await,
        "a refused send stored something"
    );
    // Someone else is not held up by it (with a second slot).
    w.app().state.chat.set_limits(ChatLimits {
        concurrent_turns: 2,
        ..ChatLimits::default()
    });
    let other = w.app().new_conversation(w.b(), None).await;
    assert_eq!(
        names(&w.app().say(w.b(), None, other, "hello").await).last(),
        Some(&"done")
    );

    release.notify_one();
    let events = reader.rest().await;
    assert_eq!(names(&events).last(), Some(&"done"));
    assert_eq!(
        body_json(w.app().chat_get(w.dm(), None, first).await).await["answering"],
        false
    );
    assert_eq!(
        names(&w.app().say(w.dm(), None, third, "after").await).last(),
        Some(&"done")
    );
}

#[tokio::test]
async fn people_queue_first_in_first_out_and_hear_where_they_stand() {
    let w = wiki(says("x")).await;
    let (na, nb, nc) = (
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
    );
    let (xa, xb, xc) = (na.clone(), nb.clone(), nc.clone());
    let model = Arc::new(ScriptedModel::new(move |request, _| {
        let notify = match last_user(request).as_str() {
            "from a" => xa.clone(),
            "from b" => xb.clone(),
            _ => xc.clone(),
        };
        vec![Beat::text("hi"), Beat::Wait(notify)]
    }));
    w.app().state.chat.use_provider(model.clone());
    let (ca, cb, cc) = (
        w.app().new_conversation(w.a(), None).await,
        w.app().new_conversation(w.b(), None).await,
        w.app().new_conversation(w.dm(), None).await,
    );
    let mut reader_a = EventReader::new(w.app().send_chat(w.a(), None, ca, "from a").await);
    assert_eq!(
        reader_a.next().await.unwrap().name,
        "delta",
        "A has the slot, no waiting"
    );
    let mut reader_b = EventReader::new(w.app().send_chat(w.b(), None, cb, "from b").await);
    let waiting = reader_b.next().await.unwrap();
    // B is a player, told only that they wait (S15); the DM hears where they stand.
    assert_eq!(
        (waiting.name.as_str(), waiting.data["position"].clone()),
        ("waiting", json!(0))
    );
    let mut reader_c = EventReader::new(w.app().send_chat(w.dm(), None, cc, "from c").await);
    let waiting = reader_c.next().await.unwrap();
    assert_eq!(
        (waiting.name.as_str(), waiting.data["position"].clone()),
        ("waiting", json!(2))
    );
    assert_eq!(model.requests().len(), 1, "only A has reached the model");

    na.notify_one();
    assert_eq!(names(&reader_a.rest().await).last(), Some(&"done"));
    // B has the slot now and holds it; C moves up to the front of the line.
    assert_eq!(reader_b.next().await.unwrap().name, "delta");
    let moved = reader_c.next().await.unwrap();
    assert_eq!(
        (moved.name.as_str(), moved.data["position"].clone()),
        ("waiting", json!(1))
    );
    nb.notify_one();
    assert_eq!(names(&reader_b.rest().await).last(), Some(&"done"));
    assert_eq!(reader_c.next().await.unwrap().name, "delta");
    nc.notify_one();
    assert_eq!(names(&reader_c.rest().await).last(), Some(&"done"));
    let order: Vec<String> = model.requests().iter().map(last_user).collect();
    assert_eq!(order, ["from a", "from b", "from c"]);
}

/// A player hears only that they wait, never how many turns are ahead: that count would show
/// whether the DM, or another player, is using the assistant (INV-4, S15).
#[tokio::test]
async fn a_players_waiting_event_does_not_show_other_peoples_turns() {
    let w = wiki(says("x")).await;
    let (n_dm, n_a, n_b) = (
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
    );
    let (x_dm, x_a, x_b) = (n_dm.clone(), n_a.clone(), n_b.clone());
    let model = Arc::new(ScriptedModel::new(move |request, _| {
        let notify = match last_user(request).as_str() {
            "from dm" => x_dm.clone(),
            "from a" => x_a.clone(),
            _ => x_b.clone(),
        };
        vec![Beat::text("hi"), Beat::Wait(notify)]
    }));
    w.app().state.chat.use_provider(model);
    let (cd, ca, cb) = (
        w.app().new_conversation(w.dm(), None).await,
        w.app().new_conversation(w.a(), None).await,
        w.app().new_conversation(w.b(), None).await,
    );
    let mut rd = EventReader::new(w.app().send_chat(w.dm(), None, cd, "from dm").await);
    assert_eq!(rd.next().await.unwrap().name, "delta");
    let mut ra = EventReader::new(w.app().send_chat(w.a(), None, ca, "from a").await);
    let first = ra.next().await.unwrap();
    assert_eq!(first.name, "waiting");
    let mut rb = EventReader::new(w.app().send_chat(w.b(), None, cb, "from b").await);
    let second = rb.next().await.unwrap();
    assert_eq!(second.name, "waiting");
    // One turn runs and another waits ahead of B, yet both players are told the same thing:
    // that they wait, with no place in line.
    assert_eq!(first.data, second.data);
    assert_eq!(second.data["position"], json!(0));
    n_dm.notify_one();
    n_a.notify_one();
    n_b.notify_one();
    assert_eq!(names(&rd.rest().await).last(), Some(&"done"));
    assert_eq!(names(&ra.rest().await).last(), Some(&"done"));
    assert_eq!(names(&rb.rest().await).last(), Some(&"done"));
}

/// Players can't starve the DM by lining up: only one player's turn stands in the model queue,
/// so the DM's turn gets the slot before the second waiting player's (S15).
#[tokio::test]
async fn a_dm_turn_goes_before_the_second_player_in_line() {
    let w = wiki(says("x")).await;
    let c = w.app().invite_player(w.dm(), "casey", "Casey").await;
    let n_dm = Arc::new(Notify::new());
    let others = Arc::new(Notify::new());
    let (x_dm, x_other) = (n_dm.clone(), others.clone());
    let model = Arc::new(ScriptedModel::new(move |request, _| {
        let notify = if last_user(request) == "from dm" {
            x_dm.clone()
        } else {
            x_other.clone()
        };
        vec![Beat::text("hi"), Beat::Wait(notify)]
    }));
    w.app().state.chat.use_provider(model.clone());
    let (cd, ca, cb, cc) = (
        w.app().new_conversation(w.dm(), None).await,
        w.app().new_conversation(w.a(), None).await,
        w.app().new_conversation(w.b(), None).await,
        w.app().new_conversation(&c, None).await,
    );
    // A runs; B and C line up behind, then the DM.
    let mut ra = EventReader::new(w.app().send_chat(w.a(), None, ca, "from a").await);
    assert_eq!(ra.next().await.unwrap().name, "delta");
    let mut rb = EventReader::new(w.app().send_chat(w.b(), None, cb, "from b").await);
    assert_eq!(rb.next().await.unwrap().name, "waiting");
    let mut rc = EventReader::new(w.app().send_chat(&c, None, cc, "from c").await);
    assert_eq!(rc.next().await.unwrap().name, "waiting");
    let mut rd = EventReader::new(w.app().send_chat(w.dm(), None, cd, "from dm").await);
    assert_eq!(rd.next().await.unwrap().name, "waiting");
    others.notify_one();
    assert_eq!(names(&ra.rest().await).last(), Some(&"done"));
    // B had the gate: B runs next. Then the DM, ahead of C, who has waited longer.
    assert_eq!(rb.next().await.unwrap().name, "delta");
    others.notify_one();
    assert_eq!(names(&rb.rest().await).last(), Some(&"done"));
    assert_eq!(rd.next().await.unwrap().name, "delta");
    n_dm.notify_one();
    assert_eq!(names(&rd.rest().await).last(), Some(&"done"));
    assert_eq!(rc.next().await.unwrap().name, "delta");
    others.notify_one();
    assert_eq!(names(&rc.rest().await).last(), Some(&"done"));
    let order: Vec<String> = model.requests().iter().map(last_user).collect();
    assert_eq!(order, ["from a", "from b", "from dm", "from c"]);
}

#[tokio::test]
async fn with_two_slots_two_people_run_together_and_a_third_waits() {
    let w = wiki(says("x")).await;
    let release = Arc::new(Notify::new());
    let held = release.clone();
    w.app()
        .state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(move |request, _| {
            if last_user(request) == "third" {
                vec![Beat::text("quick")]
            } else {
                vec![Beat::text("hi"), Beat::Wait(held.clone())]
            }
        })));
    w.app().state.chat.set_limits(ChatLimits {
        concurrent_turns: 2,
        ..ChatLimits::default()
    });
    let (ca, cb, cd) = (
        w.app().new_conversation(w.a(), None).await,
        w.app().new_conversation(w.b(), None).await,
        w.app().new_conversation(w.dm(), None).await,
    );
    let mut ra = EventReader::new(w.app().send_chat(w.a(), None, ca, "first").await);
    let mut rb = EventReader::new(w.app().send_chat(w.b(), None, cb, "second").await);
    assert_eq!(ra.next().await.unwrap().name, "delta");
    assert_eq!(rb.next().await.unwrap().name, "delta");
    let mut rd = EventReader::new(w.app().send_chat(w.dm(), None, cd, "third").await);
    assert_eq!(rd.next().await.unwrap().name, "waiting");
    release.notify_waiters();
    release.notify_one();
    release.notify_one();
    assert_eq!(names(&ra.rest().await).last(), Some(&"done"));
    assert_eq!(names(&rb.rest().await).last(), Some(&"done"));
    assert_eq!(names(&rd.rest().await).last(), Some(&"done"));
}

#[tokio::test]
async fn waiting_too_long_for_a_slot_ends_with_busy() {
    let w = wiki(says("x")).await;
    let release = Arc::new(Notify::new());
    w.app()
        .state
        .chat
        .use_provider(Arc::new(holds("slow", release.clone())));
    w.app().state.chat.set_limits(ChatLimits {
        queue_wait: Duration::from_millis(400),
        ..ChatLimits::default()
    });
    let (ca, cb) = (
        w.app().new_conversation(w.a(), None).await,
        w.app().new_conversation(w.b(), None).await,
    );
    let mut ra = EventReader::new(w.app().send_chat(w.a(), None, ca, "slow").await);
    assert_eq!(ra.next().await.unwrap().name, "delta");
    let events = w.app().say(w.b(), None, cb, "me too").await;
    assert_eq!(names(&events), ["waiting", "error"]);
    assert_eq!(events[1].data["error"]["code"], "busy");
    assert_eq!(
        messages_of(w.app(), cb).await.len(),
        1,
        "only the question was stored"
    );
    release.notify_one();
    ra.rest().await;
}

// ---- how a turn ends ----------------------------------------------------------------------------

#[tokio::test]
async fn running_out_of_time_stores_the_partial_answer_as_interrupted_and_frees_the_slot() {
    let w = wiki(says("x")).await;
    w.app()
        .state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(|request, _| {
            if last_user(request) == "slow" {
                vec![Beat::text("partial"), Beat::Wait(Arc::new(Notify::new()))]
            } else {
                vec![Beat::text("fine")]
            }
        })));
    w.app().state.chat.set_limits(ChatLimits {
        turn_budget: Duration::from_millis(300),
        ..ChatLimits::default()
    });
    let conversation = w.app().new_conversation(w.a(), None).await;
    let events = w.app().say(w.a(), None, conversation, "slow").await;
    assert_eq!(names(&events), ["delta", "error"]);
    assert_eq!(events[1].data["error"]["code"], "chat_timeout");
    assert_eq!(
        messages_of(w.app(), conversation).await,
        [
            ("user".to_owned(), "complete".to_owned(), "slow".to_owned()),
            (
                "assistant".to_owned(),
                "interrupted".to_owned(),
                "partial".to_owned()
            ),
        ]
    );
    let events = w.app().say(w.a(), None, conversation, "quick").await;
    assert_eq!(names(&events).last(), Some(&"done"));
}

#[tokio::test]
async fn leaving_does_not_stop_the_answer_which_is_there_when_the_person_comes_back() {
    let w = wiki(says("x")).await;
    let release = Arc::new(Notify::new());
    let model = Arc::new(holds("slow", release.clone()));
    w.app().state.chat.use_provider(model.clone());
    let conversation = w.app().new_conversation(w.a(), None).await;
    let response = w.app().send_chat(w.a(), None, conversation, "slow").await;
    let mut reader = EventReader::new(response);
    assert_eq!(reader.next().await.unwrap().name, "delta");
    drop(reader); // the phone goes to sleep
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        body_json(w.app().chat_get(w.a(), None, conversation).await).await["answering"],
        true
    );
    assert_error(
        w.app().send_chat(w.a(), None, conversation, "more").await,
        StatusCode::CONFLICT,
        "chat_turn_in_progress",
    )
    .await;
    release.notify_one();
    eventually("the answer is stored", || async {
        let rows = messages_of(w.app(), conversation).await;
        rows.len() == 2 && rows[1].1 == "complete"
    })
    .await;
    assert_eq!(model.dropped(), 0, "the model call was not cancelled");
    let detail = w.app().transcript(w.a(), None, conversation).await;
    assert_eq!(detail["messages"][1]["text"], "working done");
    assert_eq!(detail["answering"], false);
    // The slot is free again.
    assert_eq!(
        names(&w.app().say(w.a(), None, conversation, "next").await).last(),
        Some(&"done")
    );
}

#[tokio::test]
async fn stop_ends_the_answer_and_keeps_what_was_written() {
    let w = wiki(says("x")).await;
    let model = Arc::new(holds("slow", Arc::new(Notify::new())));
    w.app().state.chat.use_provider(model.clone());
    let conversation = w.app().new_conversation(w.a(), None).await;
    let mut reader = EventReader::new(w.app().send_chat(w.a(), None, conversation, "slow").await);
    assert_eq!(reader.next().await.unwrap().name, "delta");
    assert_eq!(
        w.app().chat_stop(w.a(), None, conversation).await.status(),
        StatusCode::NO_CONTENT
    );
    let rest = reader.rest().await;
    assert_eq!(names(&rest), ["done"]);
    assert_eq!(rest[0].data["message"]["status"], "interrupted");
    assert_eq!(rest[0].data["message"]["text"], "working");
    assert_eq!(model.dropped(), 1);
    assert_eq!(
        messages_of(w.app(), conversation).await[1],
        (
            "assistant".to_owned(),
            "interrupted".to_owned(),
            "working".to_owned()
        )
    );
    // Stopping when nothing runs is not an error.
    assert_eq!(
        w.app().chat_stop(w.a(), None, conversation).await.status(),
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn deleting_a_conversation_during_its_answer_cancels_it_and_leaves_nothing() {
    let w = wiki(says("x")).await;
    let model = Arc::new(holds("slow", Arc::new(Notify::new())));
    w.app().state.chat.use_provider(model.clone());
    let conversation = w.app().new_conversation(w.a(), None).await;
    let mut reader = EventReader::new(w.app().send_chat(w.a(), None, conversation, "slow").await);
    assert_eq!(reader.next().await.unwrap().name, "delta");
    assert_eq!(
        w.app().chat_delete(w.a(), None, conversation).await.status(),
        StatusCode::NO_CONTENT
    );
    assert!(reader.rest().await.iter().all(|e| !e.is("error")));
    eventually("the slot is free", || async {
        !w.app().state.chat.in_flight().is_running(w.a().id, conversation)
    })
    .await;
    assert_eq!(model.dropped(), 1);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM messages")
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn shutting_down_ends_the_stream_with_unavailable() {
    let w = wiki(says("x")).await;
    w.app()
        .state
        .chat
        .use_provider(Arc::new(holds("slow", Arc::new(Notify::new()))));
    let conversation = w.app().new_conversation(w.a(), None).await;
    let mut reader = EventReader::new(w.app().send_chat(w.a(), None, conversation, "slow").await);
    assert_eq!(reader.next().await.unwrap().name, "delta");
    w.app().state.shutdown.cancel();
    let rest = reader.rest().await;
    assert_eq!(names(&rest), ["error"]);
    assert_eq!(rest[0].data["error"]["code"], "chat_unavailable");
    assert_eq!(messages_of(w.app(), conversation).await[1].1, "interrupted");
}

#[tokio::test]
async fn model_failures_end_with_a_generic_error_and_keep_what_exists() {
    let w = wiki(says("x")).await;
    let conversation = w.app().new_conversation(w.a(), None).await;

    // Fails before any output.
    w.app()
        .state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(|_, _| {
            vec![Beat::Fail(ModelError::Unreachable)]
        })));
    let events = w.app().say(w.a(), None, conversation, "one").await;
    assert_eq!(names(&events), ["error"]);
    assert_eq!(events[0].data["error"]["code"], "chat_model_failed");
    assert_eq!(
        events[0].data["error"]["message"],
        "The assistant could not answer. Try again."
    );
    assert_eq!(messages_of(w.app(), conversation).await.len(), 1);

    // Cut off after some text.
    w.app()
        .state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(|_, _| {
            vec![Beat::text("half an"), Beat::Truncate]
        })));
    let events = w.app().say(w.a(), None, conversation, "two").await;
    assert_eq!(names(&events), ["delta", "error"]);
    let rows = messages_of(w.app(), conversation).await;
    assert_eq!(
        rows.last().unwrap(),
        &(
            "assistant".to_owned(),
            "interrupted".to_owned(),
            "half an".to_owned()
        )
    );

    // Says nothing at all.
    w.app()
        .state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(|_, _| vec![])));
    let events = w.app().say(w.a(), None, conversation, "three").await;
    assert_eq!(names(&events), ["error"]);
    assert_eq!(events[0].data["error"]["code"], "chat_model_failed");
    assert_eq!(messages_of(w.app(), conversation).await.last().unwrap().0, "user");
}

// ---- limits -------------------------------------------------------------------------------------

#[tokio::test]
async fn messages_are_checked_before_anything_is_stored() {
    let w = wiki(says("ok")).await;
    let conversation = w.app().new_conversation(w.a(), None).await;
    let url = format!("/api/v1/chat/conversations/{conversation}/messages");
    for text in ["a".repeat(2000), "é".repeat(2000)] {
        let events = w.app().say(w.a(), None, conversation, &text).await;
        assert_eq!(names(&events).last(), Some(&"done"));
    }
    let before = messages_of(w.app(), conversation).await.len();
    for text in ["a".repeat(2001), "é".repeat(2001)] {
        let response = w.app().send_chat(w.a(), None, conversation, &text).await;
        assert_error(
            response,
            StatusCode::UNPROCESSABLE_ENTITY,
            "chat_message_too_long",
        )
        .await;
    }
    for body in [json!({"message": ""}), json!({"message": " \n\t "})] {
        let response = w
            .app()
            .call(Method::POST, &url, Some(&w.a().cookie), Some(body))
            .await;
        assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_body").await;
    }
    for body in [
        json!({}),
        json!({"message": "hi", "extra": 1}),
        json!({"message": 5}),
    ] {
        let response = w
            .app()
            .call(Method::POST, &url, Some(&w.a().cookie), Some(body))
            .await;
        assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_body").await;
    }
    assert_eq!(messages_of(w.app(), conversation).await.len(), before);
}

#[tokio::test]
async fn the_rate_limit_counts_the_account_not_the_player_viewed_as() {
    use governor::Quota;
    use loreforge_server::auth::limits::RateLimitConfig;
    use std::num::NonZeroU32;
    let app = TestApp::with_options(common::Options {
        rate_limits: RateLimitConfig {
            per_chat: Quota::per_hour(NonZeroU32::new(1).unwrap()).allow_burst(NonZeroU32::new(3).unwrap()),
            ..RateLimitConfig::relaxed()
        },
        ..common::Options::default()
    })
    .await;
    let dm = app.setup_dm("gamemaster").await;
    let a = app.invite_player(&dm, "player-a", "Player A").await;
    app.state.chat.use_provider(Arc::new(says("ok")));
    // The DM spends the bucket partly as themself, partly as A.
    app.new_conversation(&dm, None).await;
    app.new_conversation(&dm, Some(a.id)).await;
    app.new_conversation(&dm, None).await;
    let response = app
        .call_viewing_as(
            Method::POST,
            "/api/v1/chat/conversations",
            Some(&dm.cookie),
            &a.id.to_string(),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(header(&response, "retry-after").is_some());
    // A has a bucket of their own.
    assert_eq!(
        app.post("/api/v1/chat/conversations", Some(&a.cookie), json!({}))
            .await
            .status(),
        StatusCode::CREATED
    );
}

// ---- transport ----------------------------------------------------------------------------------

#[tokio::test]
async fn the_stream_is_plain_uncached_server_sent_events() {
    let w = wiki(says("Hello.")).await;
    let conversation = w.app().new_conversation(w.a(), None).await;
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/chat/conversations/{conversation}/messages"))
        .header("origin", common::ORIGIN)
        .header("cookie", &w.a().cookie)
        .header("content-type", "application/json")
        .header("accept-encoding", "gzip, br")
        .body(Body::from(json!({"message": "hi"}).to_string()))
        .unwrap();
    let response = w.app().send(request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header(&response, "content-type"),
        Some("text/event-stream; charset=utf-8")
    );
    assert_eq!(header(&response, "cache-control"), Some("no-store"));
    assert_eq!(header(&response, "x-accel-buffering"), Some("no"));
    assert!(header(&response, "content-encoding").is_none());
    assert!(header(&response, "etag").is_none());
    let events = collect(response).await;
    assert_eq!(names(&events), ["delta", "done"]);
    assert_eq!(
        events[0].raw,
        "event: delta\ndata: {\"type\":\"delta\",\"text\":\"Hello.\"}"
    );
}

#[tokio::test]
async fn sending_needs_the_same_origin_header_and_stores_nothing_without_it() {
    let w = wiki(says("Hello.")).await;
    let conversation = w.app().new_conversation(w.a(), None).await;
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/chat/conversations/{conversation}/messages"))
        .header("cookie", &w.a().cookie)
        .header("content-type", "application/json")
        .body(Body::from(json!({"message": "hi"}).to_string()))
        .unwrap();
    assert_error(
        w.app().send(request).await,
        StatusCode::FORBIDDEN,
        "csrf_rejected",
    )
    .await;
    assert!(messages_of(w.app(), conversation).await.is_empty());
}

// ---- lifecycle ----------------------------------------------------------------------------------

async fn conversation_count(app: &TestApp, owner: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM conversations WHERE user_id = ?")
        .bind(owner)
        .fetch_one(&app.db.reader)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_dm_who_is_demoted_loses_their_chats_and_nobody_else_does() {
    let w = wiki(says("ok")).await;
    // A becomes a second DM, chats (own view and as B), and is then demoted.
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
    w.app().say(w.a(), None, own, "dm text").await;
    w.app().new_conversation(w.a(), Some(w.b().id)).await;
    let kept_dm = w.app().new_conversation(w.dm(), None).await;
    let players = w.app().new_conversation(w.b(), None).await;
    w.app().say(w.b(), None, players, "player text").await;
    assert_eq!(conversation_count(w.app(), w.a().id).await, 2);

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
    assert_eq!(conversation_count(w.app(), w.a().id).await, 0);
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM messages WHERE conversation_id = ?")
        .bind(own)
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
    assert_eq!(conversation_count(w.app(), w.dm().id).await, 1);
    assert_eq!(conversation_count(w.app(), w.b().id).await, 1);
    let _ = (kept_dm, players);
}

#[tokio::test]
async fn deactivating_promoting_or_reactivating_keeps_chats() {
    let w = wiki(says("ok")).await;
    let in_a = w.app().new_conversation(w.a(), None).await;
    w.app().say(w.a(), None, in_a, "my chat").await;
    let as_b = w.app().new_conversation(w.dm(), Some(w.b().id)).await;
    w.app().say(w.dm(), Some(w.b().id), as_b, "as b").await;

    for action in ["deactivate", "reactivate"] {
        let response = w
            .app()
            .call(
                Method::POST,
                &format!("/api/v1/users/{}/{action}", w.a().id),
                Some(&w.dm().cookie),
                None,
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK, "{action}");
        assert_eq!(conversation_count(w.app(), w.a().id).await, 1, "{action}");
    }
    // After reactivation their chats are still theirs; their old session is gone, so sign in.
    let a = Actor::from_sign_in(w.app().login("player-a", common::PASSWORD).await, "player-a").await;
    let detail = w.app().transcript(&a, None, in_a).await;
    assert_eq!(detail["messages"][0]["text"], "my chat");

    // A player who is deactivated cannot be viewed as, and the DM's chat bound to them waits.
    w.app()
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/deactivate", w.b().id),
            Some(&w.dm().cookie),
            None,
        )
        .await;
    assert_eq!(
        w.app().chat_get(w.dm(), Some(w.b().id), as_b).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        w.app().chat_get(w.dm(), None, as_b).await.status(),
        StatusCode::NOT_FOUND
    );
    w.app()
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/reactivate", w.b().id),
            Some(&w.dm().cookie),
            None,
        )
        .await;
    assert_eq!(
        w.app().chat_get(w.dm(), Some(w.b().id), as_b).await.status(),
        StatusCode::OK
    );

    // Promotion keeps their own chats.
    w.app()
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", w.a().id),
            Some(&w.dm().cookie),
            None,
        )
        .await;
    assert_eq!(conversation_count(w.app(), w.a().id).await, 1);
}

#[tokio::test]
async fn a_conversation_takes_its_messages_along_and_the_export_leaves_chats_out() {
    let w = wiki(says("An answer with MARKER-ANSWER.")).await;
    let conversation = w.app().new_conversation(w.a(), None).await;
    w.app()
        .say(w.a(), None, conversation, "A question with MARKER-QUESTION")
        .await;
    let export = w.app().get_as("/api/v1/admin/export", &w.dm().cookie).await;
    assert_eq!(export.status(), StatusCode::OK);
    let text = String::from_utf8(body_bytes(export).await).unwrap();
    assert!(
        text.contains("The Gilded Goose"),
        "positive control: the export holds the wiki"
    );
    assert!(!text.contains("MARKER-"));
    let parsed: Value = serde_json::from_str(&text).unwrap();
    let keys = parsed.to_string();
    assert!(!keys.contains("\"conversations\"") && !keys.contains("\"messages\""));

    assert_eq!(
        w.app().chat_delete(w.a(), None, conversation).await.status(),
        StatusCode::NO_CONTENT
    );
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM messages")
        .fetch_one(&w.app().db.reader)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn a_backup_restores_the_chats_to_their_owner() {
    use loreforge_server::backup;
    let w = wiki(says("Saved answer.")).await;
    let conversation = w.app().new_conversation(w.a(), None).await;
    w.app().say(w.a(), None, conversation, "Saved question").await;
    let archive = body_bytes(w.app().get_as("/api/v1/admin/backup", &w.dm().cookie).await).await;
    let target = tempfile::tempdir().unwrap();
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &archive).unwrap();
    backup::restore(file.path(), target.path()).await.unwrap();
    let restored = TestApp::with_env(&[("DATA_DIR", target.path().to_str().unwrap())]).await;
    let a = Actor::from_sign_in(restored.login("player-a", common::PASSWORD).await, "player-a").await;
    let detail = restored.transcript(&a, None, conversation).await;
    assert_eq!(detail["messages"][0]["text"], "Saved question");
    assert_eq!(detail["messages"][1]["text"], "Saved answer.");
    let b = Actor::from_sign_in(restored.login("player-b", common::PASSWORD).await, "player-b").await;
    assert_eq!(
        restored.chat_get(&b, None, conversation).await.status(),
        StatusCode::NOT_FOUND
    );
}

// ---- a turn stops reading when its account loses what it runs with ------------------------------

/// Says "start", waits, then reads the page and answers with what it read.
fn reads_after_waiting(page: Uuid, release: Arc<Notify>) -> ScriptedModel {
    ScriptedModel::new(move |request, round| match round {
        0 => vec![
            Beat::text("start"),
            Beat::Wait(release.clone()),
            Beat::call("get_page", json!({"pageId": page})),
        ],
        _ => vec![Beat::text(format!("read: {}", tool_results(request).join(" | ")))],
    })
}

/// Starts a turn as `who` (viewing as `view`), waits for its first delta, runs `revoke`, lets the
/// model go on and returns everything the stream carried afterwards.
async fn revoke_during_a_turn<F, Fut>(
    w: &Wiki,
    who: &Actor,
    view: Option<Uuid>,
    page: Uuid,
    revoke: F,
) -> Vec<SseEvent>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let release = Arc::new(Notify::new());
    w.app()
        .state
        .chat
        .use_provider(Arc::new(reads_after_waiting(page, release.clone())));
    let conversation = w.app().new_conversation(who, view).await;
    let mut reader = EventReader::new(w.app().send_chat(who, view, conversation, "go").await);
    assert_eq!(reader.next().await.unwrap().name, "delta");
    revoke().await;
    release.notify_one();
    let rest = reader.rest().await;
    eventually("the person's slot is free", || async {
        !w.app().state.chat.in_flight().is_running(who.id, conversation)
    })
    .await;
    rest
}

fn assert_nothing_read(events: &[SseEvent]) {
    for event in events {
        let text = event.data.to_string();
        assert!(
            !text.contains("VAULT-SECRET"),
            "DM-only text reached the stream: {text}"
        );
        assert!(
            !event.is("step") && !event.is("done") && !event.is("error"),
            "an event after the revocation: {}",
            event.name
        );
    }
}

#[tokio::test]
async fn a_dm_demoted_during_a_turn_reads_nothing_more() {
    let w = wiki(says("x")).await;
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
    let rest = revoke_during_a_turn(&w, w.a(), None, w.vault, || async {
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
    })
    .await;
    assert_nothing_read(&rest);
}

#[tokio::test]
async fn a_dm_who_signs_out_during_a_turn_reads_nothing_more() {
    let w = wiki(says("x")).await;
    let rest = revoke_during_a_turn(&w, w.dm(), None, w.vault, || async {
        let response = w
            .app()
            .call(
                Method::POST,
                "/api/v1/auth/logout-everywhere",
                Some(&w.dm().cookie),
                None,
            )
            .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    })
    .await;
    assert_nothing_read(&rest);
}

#[tokio::test]
async fn a_player_viewed_as_who_is_deactivated_during_a_turn_is_not_read_as() {
    let w = wiki(says("x")).await;
    let rest = revoke_during_a_turn(&w, w.dm(), Some(w.a().id), w.goose, || async {
        let response = w
            .app()
            .call(
                Method::POST,
                &format!("/api/v1/users/{}/deactivate", w.a().id),
                Some(&w.dm().cookie),
                None,
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
    })
    .await;
    assert!(
        rest.iter()
            .all(|e| !e.is("step") && !e.is("done") && !e.is("error")),
        "the stream went on for a gone player: {:?}",
        names(&rest)
    );
}

// ---- a stalled client, and the cap on what a person keeps -----------------------------------------

#[tokio::test]
async fn a_client_that_stopped_reading_does_not_hold_up_stop() {
    let w = wiki(says("x")).await;
    // Far more events than the stream's buffer holds, then a wait.
    let release = Arc::new(Notify::new());
    let gate = release.clone();
    w.app()
        .state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(move |_, _| {
            let mut beats: Vec<Beat> = (0..200).map(|i| Beat::text(format!("w{i} "))).collect();
            beats.push(Beat::Wait(gate.clone()));
            beats
        })));
    let conversation = w.app().new_conversation(w.a(), None).await;
    // Never read: the response body is held, not polled.
    let response = w.app().send_chat(w.a(), None, conversation, "go").await;
    eventually("the buffer is full and the turn waits on the client", || async {
        w.app().state.chat.in_flight().is_running(w.a().id, conversation)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        w.app().chat_stop(w.a(), None, conversation).await.status(),
        StatusCode::NO_CONTENT
    );
    // Well inside the 30 s a stalled send used to take.
    eventually("Stop frees the slot", || async {
        !w.app().state.chat.in_flight().is_running(w.a().id, conversation)
    })
    .await;
    drop(response);
}

#[tokio::test]
async fn creating_conversations_keeps_the_list_whole_and_drops_the_oldest() {
    let w = wiki(says("x")).await;
    let cap = loreforge_server::repo::chat::MAX_CONVERSATIONS;
    let mut tx = w.app().db.write().await.unwrap();
    let mut oldest = None;
    for i in 0..cap {
        let id = Uuid::now_v7();
        oldest.get_or_insert(id);
        loreforge_server::repo::chat::insert_conversation(&mut tx, id, w.a().id, None, 1_000 + i)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    assert_eq!(conversation_count(w.app(), w.a().id).await, cap);
    let created = w.app().new_conversation(w.a(), None).await;
    assert_eq!(conversation_count(w.app(), w.a().id).await, cap);
    let list = body_json(w.app().chat_list(w.a(), None).await).await;
    let ids: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&created.to_string().as_str()));
    assert!(
        !ids.contains(&oldest.unwrap().to_string().as_str()),
        "the oldest stays"
    );
}

// ---- second review: slots, shutdown, eviction, role changes ---------------------------------------

#[tokio::test]
async fn the_slot_is_free_once_the_answer_is_stored_even_if_the_client_stopped_reading() {
    let w = wiki(says("x")).await;
    // Exactly as many events as the stream's buffer holds, so only the last one has to wait.
    w.app()
        .state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(|_, _| {
            (0..32).map(|i| Beat::text(format!("w{i} "))).collect()
        })));
    let conversation = w.app().new_conversation(w.a(), None).await;
    // Never read: the response body is held, not polled.
    let response = w.app().send_chat(w.a(), None, conversation, "go").await;
    eventually("the answer is stored", || async {
        messages_of(w.app(), conversation).await.len() == 2
    })
    .await;
    eventually("the slot is free while the last event waits", || async {
        !w.app().state.chat.in_flight().is_running(w.a().id, conversation)
    })
    .await;
    assert_eq!(
        body_json(w.app().chat_get(w.a(), None, conversation).await).await["answering"],
        false
    );
    drop(response);
}

#[tokio::test]
async fn a_turn_whose_client_left_stores_its_answer_before_the_shutdown_ends() {
    let w = wiki(says("x")).await;
    w.app()
        .state
        .chat
        .use_provider(Arc::new(holds("slow", Arc::new(Notify::new()))));
    let conversation = w.app().new_conversation(w.a(), None).await;
    let mut reader = EventReader::new(w.app().send_chat(w.a(), None, conversation, "slow").await);
    assert_eq!(reader.next().await.unwrap().name, "delta");
    drop(reader);
    w.app().state.shutdown.cancel();
    w.app().state.chat.finish_turns(Duration::from_secs(5)).await;
    // No waiting: what the server does next is close the database.
    let rows = messages_of(w.app(), conversation).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[1].1, "interrupted");
}

#[tokio::test]
async fn making_room_for_a_conversation_stops_the_answer_running_in_the_one_that_goes() {
    let w = wiki(says("x")).await;
    w.app()
        .state
        .chat
        .use_provider(Arc::new(holds("slow", Arc::new(Notify::new()))));
    let running = w.app().new_conversation(w.a(), None).await;
    let mut reader = EventReader::new(w.app().send_chat(w.a(), None, running, "slow").await);
    assert_eq!(reader.next().await.unwrap().name, "delta");
    // The rest of a full list is newer than the running one.
    let cap = loreforge_server::repo::chat::MAX_CONVERSATIONS;
    let mut tx = w.app().db.write().await.unwrap();
    for i in 0..cap - 1 {
        loreforge_server::repo::chat::insert_conversation(
            &mut tx,
            Uuid::now_v7(),
            w.a().id,
            None,
            9_000_000_000_000 + i,
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    w.app().new_conversation(w.a(), None).await;
    eventually("the person's slot is free", || async {
        !w.app().state.chat.in_flight().is_running(w.a().id, running)
    })
    .await;
    drop(reader);
    assert_eq!(
        w.app().chat_get(w.a(), None, running).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn promoting_a_player_or_deactivating_the_one_viewed_stops_their_running_turns() {
    let w = wiki(says("x")).await;
    w.app()
        .state
        .chat
        .use_provider(Arc::new(holds("slow", Arc::new(Notify::new()))));
    let post = |action: &'static str, id: Uuid| {
        let w = &w;
        async move {
            let response = w
                .app()
                .call(
                    Method::POST,
                    &format!("/api/v1/users/{id}/{action}"),
                    Some(&w.dm().cookie),
                    None,
                )
                .await;
            assert_eq!(response.status(), StatusCode::OK, "{action}");
        }
    };
    // A player's own answer, then their promotion.
    let own = w.app().new_conversation(w.a(), None).await;
    let mut reader = EventReader::new(w.app().send_chat(w.a(), None, own, "slow").await);
    assert_eq!(reader.next().await.unwrap().name, "delta");
    post("promote", w.a().id).await;
    eventually("the promoted player's turn ends", || async {
        !w.app().state.chat.in_flight().is_running(w.a().id, own)
    })
    .await;
    drop(reader);
    // A DM's answer as a player, then that player's deactivation.
    let viewed = w.app().new_conversation(w.dm(), Some(w.b().id)).await;
    let mut reader = EventReader::new(w.app().send_chat(w.dm(), Some(w.b().id), viewed, "slow").await);
    assert_eq!(reader.next().await.unwrap().name, "delta");
    post("deactivate", w.b().id).await;
    eventually("the DM's turn as the player ends", || async {
        !w.app().state.chat.in_flight().is_running(w.dm().id, viewed)
    })
    .await;
    drop(reader);
}

#[tokio::test]
async fn a_prompt_that_filled_the_context_is_not_presented_as_a_complete_answer() {
    let w = wiki(says("x")).await;
    w.app()
        .state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(|request, _| {
            if last_user(request) == "full" {
                vec![Beat::text("Guess."), Beat::Finish { prompt_tokens: 16380 }]
            } else {
                vec![Beat::text("Fine."), Beat::Finish { prompt_tokens: 2000 }]
            }
        })));
    let conversation = w.app().new_conversation(w.a(), None).await;
    let events = w.app().say(w.a(), None, conversation, "full").await;
    assert_eq!(names(&events), ["delta", "error"]);
    assert_eq!(events[1].data["error"]["code"], "chat_model_failed");
    assert_eq!(messages_of(w.app(), conversation).await[1].1, "interrupted");
    let events = w.app().say(w.a(), None, conversation, "small").await;
    assert_eq!(names(&events).last(), Some(&"done"));
}

#[tokio::test]
async fn the_prompt_budget_counts_the_system_prompt_and_the_tool_schemas() {
    let w = wiki(says("x")).await;
    let universe = w.app().get_as("/api/v1/universes", &w.dm().cookie).await;
    let universe = body_json(universe).await[0]["id"]
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let long =
        w.cw.world
            .page(
                universe,
                "Very long",
                everyone(),
                doc(vec![paragraph(&"word ".repeat(4000))]),
                None,
            )
            .await;
    let model = Arc::new(ScriptedModel::new(move |_, round| match round {
        0 => (0..6)
            .map(|_| Beat::call("get_page", json!({"pageId": long})))
            .collect(),
        _ => vec![Beat::text("Read.")],
    }));
    w.app().state.chat.use_provider(model.clone());
    w.app().state.chat.set_limits(ChatLimits {
        max_tool_calls: 8,
        ..ChatLimits::default()
    });
    let conversation = w.app().new_conversation(w.a(), None).await;
    w.app().say(w.a(), None, conversation, &"q".repeat(1500)).await;
    let requests = model.requests();
    let last = requests.last().unwrap();
    let sent: usize = last
        .messages
        .iter()
        .map(|message| match message {
            ModelMessage::User(text) | ModelMessage::Tool { content: text, .. } => text.chars().count(),
            ModelMessage::Assistant { text, .. } => text.chars().count(),
        })
        .sum();
    let fixed: usize = last.system.chars().count()
        + last
            .tools
            .iter()
            .map(|t| t.name.len() + t.description.len() + t.parameters.to_string().len())
            .sum::<usize>();
    let num_ctx = ChatLimits::default().num_ctx as usize;
    // Three characters a token, three quarters of the context for the prompt.
    assert!(
        sent + fixed <= num_ctx * 3 / 4 * 3,
        "the prompt can overflow the context: {sent} + {fixed} characters"
    );
}

#[cfg(not(feature = "rag"))]
#[tokio::test]
async fn a_base_build_chat_never_offers_sourcebooks() {
    let w = wiki(says("ok")).await;
    let c = w.app().new_conversation(w.dm(), None).await;
    w.app().say(w.dm(), None, c, "hello").await;
    let request = w.cw.model.requests().remove(0);
    let names: Vec<String> = request.tools.iter().map(|t| t.name.clone()).collect();
    assert_eq!(names.len(), 28);
    for tool in ["lookup_rules", "get_rules_entity", "ask_sourcebooks"] {
        assert!(!names.iter().any(|n| n == tool));
    }
    assert_eq!(request.system, loreforge_domain::chat::DM_SYSTEM_PROMPT);
}

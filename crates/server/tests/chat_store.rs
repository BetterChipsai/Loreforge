//! The assistant chat's foundations (ADR-149): the conversation store, the tool subject the chat's
//! step lines come from, the scripted test model and the chat state on the application.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{TestApp, World, dm_only, doc, everyone, only, paragraph};
use futures_util::StreamExt;
use loreforge_domain::accounts::Role;
use loreforge_domain::agents::{AgentScopes, AgentToolSet};
use loreforge_domain::chat::{MessageRole, MessageStatus, StepTarget};
use loreforge_server::agent::{AgentActor, SubjectKind, ToolError, call_tool};
use loreforge_server::chat::ChatLimits;
use loreforge_server::chat::fake::{Beat, ScriptedModel};
use loreforge_server::chat::provider::{
    ChatProvider, ModelError, ModelEvent, ModelMessage, ModelRequest, ModelToolCall,
};
use loreforge_server::repo::audience::ViewerKey;
use loreforge_server::repo::chat::{self, NewStep};
use serde_json::{Map, Value, json};
use uuid::Uuid;

fn actor(id: Uuid, role: Role) -> AgentActor {
    AgentActor {
        token_id: Uuid::nil(),
        user_id: id,
        role,
        tool_set: AgentToolSet::Full,
        scopes: AgentScopes::read_only(),
        channel: loreforge_server::agent::Channel::Token,
    }
}

fn args(value: Value) -> Option<Map<String, Value>> {
    value.as_object().cloned()
}

// ---- the store ----------------------------------------------------------------------------------

#[tokio::test]
async fn a_conversation_is_found_only_by_its_owner_under_its_own_view() {
    let world = World::new().await;
    let pool = &world.app.db;
    let (id, now) = (Uuid::now_v7(), 1_000);
    let mut tx = pool.write().await.unwrap();
    chat::insert_conversation(&mut tx, id, world.a.id, None, now)
        .await
        .unwrap();
    let as_player = Uuid::now_v7();
    chat::insert_conversation(&mut tx, as_player, world.dm.id, Some(world.a.id), now + 1)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let reader = &pool.reader;
    assert!(
        chat::find_conversation(reader, world.a.id, None, id)
            .await
            .unwrap()
            .is_some()
    );
    // Another account (the DM included) and another view find nothing.
    assert!(
        chat::find_conversation(reader, world.dm.id, None, id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        chat::find_conversation(reader, world.b.id, None, id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        chat::find_conversation(reader, world.a.id, Some(world.b.id), id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        chat::find_conversation(reader, world.dm.id, Some(world.a.id), as_player)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        chat::find_conversation(reader, world.dm.id, None, as_player)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        chat::find_conversation(reader, world.dm.id, Some(world.b.id), as_player)
            .await
            .unwrap()
            .is_none()
    );

    let own = chat::list_conversations(reader, world.dm.id, None).await.unwrap();
    assert!(own.is_empty());
    let viewed = chat::list_conversations(reader, world.dm.id, Some(world.a.id))
        .await
        .unwrap();
    assert_eq!(viewed.len(), 1);
    assert_eq!(viewed[0].id, as_player);
    assert_eq!(
        chat::list_conversations(reader, world.b.id, None)
            .await
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
async fn messages_get_ordered_rows_a_title_and_a_turn_stores_steps_then_the_answer() {
    let world = World::new().await;
    let pool = &world.app.db;
    let conversation = Uuid::now_v7();
    let page = Uuid::now_v7();
    let mut tx = pool.write().await.unwrap();
    chat::insert_conversation(&mut tx, conversation, world.a.id, None, 10)
        .await
        .unwrap();
    let first = chat::insert_user_message(&mut tx, conversation, "  Who rules\nthe north? ", 20)
        .await
        .unwrap();
    assert_eq!(first.seq, 1);
    let stored = chat::insert_turn_rows(
        &mut tx,
        conversation,
        &[
            NewStep {
                tool: "get_page".to_owned(),
                label: Some("Aldric".to_owned()),
                target: Some((StepTarget::Page, page)),
                card: None,
            },
            NewStep {
                tool: "search".to_owned(),
                label: None,
                target: None,
                card: None,
            },
        ],
        "The baron.",
        MessageStatus::Complete,
        30,
    )
    .await
    .unwrap()
    .expect("the conversation exists");
    assert_eq!(stored.assistant.as_ref().map(|row| row.seq), Some(4));
    // A second message does not rename the conversation.
    chat::insert_user_message(&mut tx, conversation, "And the south?", 40)
        .await
        .unwrap();
    // A turn with no text stores its steps and no answer.
    let interrupted = chat::insert_turn_rows(&mut tx, conversation, &[], "", MessageStatus::Interrupted, 50)
        .await
        .unwrap()
        .unwrap();
    assert!(interrupted.assistant.is_none());
    tx.commit().await.unwrap();

    let row = chat::find_conversation(&pool.reader, world.a.id, None, conversation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.title, "Who rules", "named after the first line");
    assert_eq!(row.updated_at, 50);

    let rows = chat::list_messages(&pool.reader, conversation).await.unwrap();
    let records: Vec<_> = rows.into_iter().map(|row| row.record(0).unwrap()).collect();
    let roles: Vec<_> = records.iter().map(|record| record.role).collect();
    assert_eq!(
        roles,
        [
            MessageRole::User,
            MessageRole::Step,
            MessageRole::Step,
            MessageRole::Assistant,
            MessageRole::User
        ]
    );
    let step = records[1].step.as_ref().unwrap();
    assert_eq!(step.tool, "get_page");
    assert_eq!(step.label.as_deref(), Some("Aldric"));
    assert_eq!(step.target, Some((StepTarget::Page, page)));
    assert_eq!(records[2].step.as_ref().unwrap().target, None);
    assert_eq!(records[3].text, "The baron.");
    assert_eq!(records[3].status, MessageStatus::Complete);
}

#[tokio::test]
async fn storing_a_turn_for_a_deleted_conversation_stores_nothing() {
    let world = World::new().await;
    let conversation = Uuid::now_v7();
    let mut tx = world.app.db.write().await.unwrap();
    chat::insert_conversation(&mut tx, conversation, world.a.id, None, 1)
        .await
        .unwrap();
    assert!(
        !chat::delete_conversation(&mut tx, world.b.id, None, conversation)
            .await
            .unwrap()
    );
    assert!(
        !chat::delete_conversation(&mut tx, world.a.id, Some(world.b.id), conversation)
            .await
            .unwrap()
    );
    assert!(
        chat::delete_conversation(&mut tx, world.a.id, None, conversation)
            .await
            .unwrap()
    );
    let stored = chat::insert_turn_rows(
        &mut tx,
        conversation,
        &[],
        "Late answer",
        MessageStatus::Interrupted,
        2,
    )
    .await
    .unwrap();
    assert!(stored.is_none());
    tx.commit().await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM messages")
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn deleting_an_account_or_a_conversation_takes_the_messages_along() {
    let world = World::new().await;
    // An account nothing else refers to, so the row can go.
    let leaver = Uuid::now_v7();
    let mut tx = world.app.db.write().await.unwrap();
    loreforge_server::repo::users::insert(&mut tx, leaver, "leaver", "Leaver", Role::Player, 1)
        .await
        .unwrap();
    let (keep, gone, other) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    for (id, owner) in [(keep, world.a.id), (gone, leaver), (other, leaver)] {
        chat::insert_conversation(&mut tx, id, owner, None, 1)
            .await
            .unwrap();
        chat::insert_user_message(&mut tx, id, "hello", 2).await.unwrap();
    }
    tx.commit().await.unwrap();

    // There is no account deletion yet: the foreign key's cascade is what a future one relies on.
    let mut tx = world.app.db.write().await.unwrap();
    sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(leaver)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let rows: Vec<(Vec<u8>,)> = sqlx::query_as("SELECT id FROM conversations")
        .fetch_all(&world.app.db.reader)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    let messages: i64 = sqlx::query_scalar("SELECT count(*) FROM messages")
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap();
    assert_eq!(messages, 1);
}

#[tokio::test]
async fn a_dm_who_stops_being_one_can_have_every_conversation_removed() {
    let world = World::new().await;
    let mut tx = world.app.db.write().await.unwrap();
    for bound in [None, Some(world.a.id)] {
        let id = Uuid::now_v7();
        chat::insert_conversation(&mut tx, id, world.dm.id, bound, 1)
            .await
            .unwrap();
        chat::insert_user_message(&mut tx, id, "private", 2)
            .await
            .unwrap();
    }
    let player_chat = Uuid::now_v7();
    chat::insert_conversation(&mut tx, player_chat, world.a.id, None, 1)
        .await
        .unwrap();
    assert_eq!(chat::delete_for_user(&mut tx, world.dm.id).await.unwrap(), 2);
    tx.commit().await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM conversations")
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap();
    assert_eq!(left, 1);
}

#[tokio::test]
async fn the_tables_refuse_rows_that_break_their_rules() {
    let world = World::new().await;
    let conversation = Uuid::now_v7();
    let mut tx = world.app.db.write().await.unwrap();
    chat::insert_conversation(&mut tx, conversation, world.a.id, None, 1)
        .await
        .unwrap();
    for (role, tool, kind, target) in [
        ("step", None, None::<&str>, None::<Uuid>),
        ("user", Some("search"), None, None),
        ("step", Some("search"), Some("page"), None),
        ("step", Some("search"), Some("galaxy"), Some(Uuid::now_v7())),
        ("wizard", None, None, None),
    ] {
        let result = sqlx::query(
            "INSERT INTO messages (id, conversation_id, seq, role, tool, target_kind, target_id, created_at)
             VALUES (?, ?, 99, ?, ?, ?, ?, 1)",
        )
        .bind(Uuid::now_v7())
        .bind(conversation)
        .bind(role)
        .bind(tool)
        .bind(kind)
        .bind(target)
        .execute(&mut *tx)
        .await;
        assert!(result.is_err(), "{role} {tool:?} {kind:?} {target:?}");
    }
    // The same sequence number twice in one conversation.
    chat::insert_user_message(&mut tx, conversation, "one", 2)
        .await
        .unwrap();
    let duplicate = sqlx::query(
        "INSERT INTO messages (id, conversation_id, seq, role, created_at) VALUES (?, ?, 1, 'user', 1)",
    )
    .bind(Uuid::now_v7())
    .bind(conversation)
    .execute(&mut *tx)
    .await;
    assert!(duplicate.is_err());
}

#[tokio::test]
async fn visibility_of_step_targets_follows_the_live_audience() {
    let world = World::new().await;
    let universe = world.universe("Realm", everyone()).await;
    let open = world
        .page(universe, "Open", everyone(), doc(vec![paragraph("x")]), None)
        .await;
    let secret = world
        .page(universe, "Secret", dm_only(), doc(vec![paragraph("x")]), None)
        .await;
    let for_a = world
        .page(
            universe,
            "For A",
            only(&[world.a.id]),
            doc(vec![paragraph("x")]),
            None,
        )
        .await;
    let map = world.map(universe, "Map", everyone()).await;
    let dm_map = world.map(universe, "DM map", dm_only()).await;
    let hidden_universe = world.universe("Hidden realm", dm_only()).await;
    let in_hidden = world
        .page(hidden_universe, "In hidden", everyone(), doc(vec![]), None)
        .await;

    let reader = &world.app.db.reader;
    let ids = [open, secret, for_a, in_hidden, Uuid::now_v7()];
    let seen =
        |who: &common::Actor| ViewerKey::of(&loreforge_domain::viewer::Viewer::new(who.id, Role::Player));
    let pages_a = chat::visible_page_ids(reader, &seen(&world.a), &ids)
        .await
        .unwrap();
    assert_eq!(pages_a, [open, for_a].into_iter().collect());
    let pages_b = chat::visible_page_ids(reader, &seen(&world.b), &ids)
        .await
        .unwrap();
    assert_eq!(pages_b, [open].into_iter().collect());
    let dm = ViewerKey::of(&loreforge_domain::viewer::Viewer::new(world.dm.id, Role::Dm));
    let pages_dm = chat::visible_page_ids(reader, &dm, &ids).await.unwrap();
    assert_eq!(pages_dm, [open, secret, for_a, in_hidden].into_iter().collect());
    assert!(chat::visible_page_ids(reader, &dm, &[]).await.unwrap().is_empty());

    let maps = [map, dm_map, Uuid::now_v7()];
    assert_eq!(
        chat::visible_map_ids(reader, &seen(&world.a), &maps)
            .await
            .unwrap(),
        [map].into_iter().collect()
    );
    assert_eq!(
        chat::visible_map_ids(reader, &dm, &maps).await.unwrap(),
        [map, dm_map].into_iter().collect()
    );

    // Narrowing applies at once: a trashed page is no longer visible, even to the DM.
    let trashed = world
        .app
        .call(
            axum::http::Method::DELETE,
            &format!("/api/v1/pages/{open}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert!(trashed.status().is_success(), "{}", trashed.status());
    assert!(
        !chat::visible_page_ids(reader, &dm, &[open])
            .await
            .unwrap()
            .contains(&open)
    );
}

// ---- the tool subject ---------------------------------------------------------------------------

#[tokio::test]
async fn only_get_page_and_get_map_name_a_subject_built_from_the_projection() {
    let world = World::new().await;
    let universe = world.universe("Realm", everyone()).await;
    let open = world
        .page(
            universe,
            "The Gilded Goose",
            everyone(),
            doc(vec![paragraph("An inn.")]),
            None,
        )
        .await;
    let secret = world
        .page(
            universe,
            "Secret keep",
            dm_only(),
            doc(vec![paragraph("x")]),
            None,
        )
        .await;
    let map = world.map(universe, "Realm map", everyone()).await;
    let dm_map = world.map(universe, "Hidden map", dm_only()).await;
    let player = actor(world.a.id, Role::Player);
    let state = &world.app.state;

    let output = call_tool(state, &player, "get_page", args(json!({"pageId": open})))
        .await
        .unwrap();
    let subject = output.subject().expect("get_page names its page");
    assert_eq!(subject.kind(), SubjectKind::Page);
    assert_eq!((subject.id(), subject.label()), (open, "The Gilded Goose"));
    let json_format = call_tool(
        state,
        &player,
        "get_page",
        args(json!({"pageId": open, "format": "json"})),
    )
    .await
    .unwrap();
    assert_eq!(json_format.subject().map(|s| s.id()), Some(open));

    let output = call_tool(state, &player, "get_map", args(json!({"mapId": map})))
        .await
        .unwrap();
    let subject = output.subject().expect("get_map names its map");
    assert_eq!(subject.kind(), SubjectKind::Map);
    assert_eq!((subject.id(), subject.label()), (map, "Realm map"));

    // A hidden object and a missing one fail the same way, with no subject to carry.
    for (tool, key, hidden) in [("get_page", "pageId", secret), ("get_map", "mapId", dm_map)] {
        let hidden_error = call_tool(state, &player, tool, args(json!({key: hidden})))
            .await
            .unwrap_err();
        let missing_error = call_tool(state, &player, tool, args(json!({key: Uuid::now_v7()})))
            .await
            .unwrap_err();
        assert_eq!(hidden_error, ToolError::NotFound);
        assert_eq!(hidden_error, missing_error);
    }

    // No other read tool has a subject.
    for (tool, arguments) in [
        ("whoami", json!({})),
        ("list_universes", json!({})),
        ("search", json!({"query": "goose"})),
        ("list_pages", json!({"universeId": universe})),
        ("list_maps", json!({"universeId": universe})),
        ("get_page_tree", json!({"universeId": universe})),
        ("whats_new", json!({})),
        ("describe_kind", json!({"kind": "character"})),
    ] {
        let output = call_tool(state, &player, tool, args(arguments)).await;
        if let Ok(output) = output {
            assert!(output.subject().is_none(), "{tool}");
        }
    }
}

// ---- the scripted model -------------------------------------------------------------------------

fn request(messages: Vec<ModelMessage>) -> ModelRequest {
    ModelRequest {
        system: String::new(),
        messages,
        tools: Vec::new(),
    }
}

async fn drain(model: &ScriptedModel, request: ModelRequest) -> (Vec<ModelEvent>, Option<ModelError>) {
    let mut stream = match model.stream(request).await {
        Ok(stream) => stream,
        Err(err) => return (Vec::new(), Some(err)),
    };
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => events.push(event),
            Err(err) => return (events, Some(err)),
        }
    }
    (events, None)
}

#[tokio::test]
async fn the_scripted_model_follows_its_script_and_records_requests() {
    let model = ScriptedModel::new(|_, round| match round {
        0 => vec![Beat::text("Looking."), Beat::call("whoami", json!({}))],
        _ => vec![Beat::text("Found it."), Beat::text("")],
    });
    let first = request(vec![ModelMessage::User("hi".to_owned())]);
    let (events, error) = drain(&model, first.clone()).await;
    assert_eq!(error, None);
    assert_eq!(
        events,
        vec![
            ModelEvent::Text("Looking.".to_owned()),
            ModelEvent::ToolCall(ModelToolCall {
                id: None,
                name: "whoami".to_owned(),
                arguments: json!({})
            }),
            ModelEvent::Done { usage: None },
        ]
    );
    let second = request(vec![
        ModelMessage::User("old".to_owned()),
        ModelMessage::Assistant {
            text: "old answer".to_owned(),
            tool_calls: Vec::new(),
        },
        ModelMessage::User("hi".to_owned()),
        ModelMessage::Assistant {
            text: "Looking.".to_owned(),
            tool_calls: Vec::new(),
        },
        ModelMessage::Tool {
            call_id: None,
            name: "whoami".to_owned(),
            content: "me".to_owned(),
        },
    ]);
    let (events, _) = drain(&model, second.clone()).await;
    assert_eq!(
        events,
        vec![
            ModelEvent::Text("Found it.".to_owned()),
            ModelEvent::Done { usage: None }
        ]
    );
    assert_eq!(model.requests(), vec![first, second]);
    assert_eq!(model.dropped(), 0);
}

#[tokio::test]
async fn the_scripted_model_can_fail_truncate_wait_and_notice_cancellation() {
    let failing = ScriptedModel::new(|_, _| vec![Beat::text("Some"), Beat::Fail(ModelError::Upstream)]);
    let (events, error) = drain(&failing, request(vec![])).await;
    assert_eq!(events, vec![ModelEvent::Text("Some".to_owned())]);
    assert_eq!(error, Some(ModelError::Upstream));

    let truncated = ScriptedModel::new(|_, _| vec![Beat::text("Some"), Beat::Truncate]);
    let (events, error) = drain(&truncated, request(vec![])).await;
    assert_eq!((events.len(), error), (1, None), "ends without Done");

    let gate = Arc::new(tokio::sync::Notify::new());
    let waiting = {
        let gate = Arc::clone(&gate);
        ScriptedModel::new(move |_, _| {
            vec![
                Beat::Wait(Arc::clone(&gate)),
                Beat::Sleep(Duration::from_millis(1)),
                Beat::text("Go"),
            ]
        })
    };
    let mut stream = waiting.stream(request(vec![])).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(50), stream.next())
            .await
            .is_err(),
        "held open until released"
    );
    drop(stream);
    assert_eq!(waiting.dropped(), 1, "a stream dropped mid-way is counted");
    let mut stream = waiting.stream(request(vec![])).await.unwrap();
    gate.notify_one();
    assert_eq!(
        stream.next().await.unwrap().unwrap(),
        ModelEvent::Text("Go".to_owned())
    );
}

#[tokio::test]
async fn echo_tools_calls_then_answers_with_what_it_was_sent() {
    let model = ScriptedModel::echo_tools(vec![("search".to_owned(), json!({"query": "x"}))]);
    let (events, _) = drain(&model, request(vec![ModelMessage::User("hi".to_owned())])).await;
    assert!(matches!(&events[0], ModelEvent::ToolCall(call) if call.name == "search"));
    let (events, _) = drain(
        &model,
        request(vec![
            ModelMessage::User("hi".to_owned()),
            ModelMessage::Assistant {
                text: String::new(),
                tool_calls: Vec::new(),
            },
            ModelMessage::Tool {
                call_id: None,
                name: "search".to_owned(),
                content: "first".to_owned(),
            },
            ModelMessage::Tool {
                call_id: None,
                name: "get_page".to_owned(),
                content: "second".to_owned(),
            },
        ]),
    )
    .await;
    assert_eq!(events[0], ModelEvent::Text("first\n---\nsecond".to_owned()));
}

// ---- the chat on the application ----------------------------------------------------------------

#[tokio::test]
async fn the_chat_is_unavailable_until_a_model_is_set_up() {
    let app = TestApp::new().await;
    assert!(!app.state.chat.available());
    assert!(app.state.config.assistant.is_none());
    assert_eq!(app.state.chat.provider().kind(), "none");
    let (_, error) = drain_provider(&app.state.chat.provider()).await;
    assert_eq!(error, Some(ModelError::Unreachable));

    app.state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(|_, _| vec![])));
    assert!(app.state.chat.available());
    assert_eq!(app.state.chat.provider().kind(), "scripted");
}

async fn drain_provider(provider: &Arc<dyn ChatProvider>) -> (Vec<ModelEvent>, Option<ModelError>) {
    match provider.stream(request(vec![])).await {
        Ok(_) => (Vec::new(), None),
        Err(err) => (Vec::new(), Some(err)),
    }
}

#[tokio::test]
async fn ollama_url_turns_the_chat_on_with_its_settings() {
    let app = TestApp::with_env(&[
        ("OLLAMA_URL", "http://127.0.0.1:1"),
        ("ASSISTANT_CONCURRENCY", "3"),
        ("ASSISTANT_TURN_TIMEOUT_SECS", "42"),
        ("ASSISTANT_MAX_TOOL_CALLS", "5"),
        ("ASSISTANT_NUM_CTX", "12288"),
    ])
    .await;
    let chat = &app.state.chat;
    assert!(chat.available());
    assert_eq!(chat.provider().kind(), "ollama");
    let limits = chat.limits();
    assert_eq!(
        (
            limits.concurrent_turns,
            limits.turn_budget,
            limits.max_tool_calls,
            limits.num_ctx
        ),
        (3, Duration::from_secs(42), 5, 12_288)
    );
    assert_eq!(chat.model_slots().available_permits(), 3);
    // Configured but unreachable: a round fails as unreachable, naming nothing.
    let (_, error) = drain_provider(&chat.provider()).await;
    assert_eq!(error, Some(ModelError::Unreachable));
    assert!(!format!("{chat:?}").contains("127.0.0.1"));
}

#[tokio::test]
async fn limits_can_be_replaced_for_tests() {
    let app = TestApp::new().await;
    let chat = &app.state.chat;
    assert_eq!(chat.limits(), ChatLimits::default());
    let before = chat.generation();
    chat.set_limits(ChatLimits {
        concurrent_turns: 2,
        turn_budget: Duration::from_millis(200),
        ..ChatLimits::default()
    });
    assert_eq!(chat.model_slots().available_permits(), 2);
    assert_eq!(chat.limits().turn_budget, Duration::from_millis(200));
    assert!(chat.generation() > before);
}

#[tokio::test]
async fn a_conversation_keeps_only_the_messages_that_can_be_read_back() {
    let world = World::new().await;
    let pool = &world.app.db;
    let conversation = Uuid::now_v7();
    let mut tx = pool.write().await.unwrap();
    chat::insert_conversation(&mut tx, conversation, world.a.id, None, 1)
        .await
        .unwrap();
    for i in 0..(chat::MAX_MESSAGES + 120) {
        chat::insert_user_message(&mut tx, conversation, &format!("m{i}"), 10 + i)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM messages WHERE conversation_id = ?")
        .bind(conversation)
        .fetch_one(&pool.reader)
        .await
        .unwrap();
    assert!(total <= chat::MAX_MESSAGES, "{total} rows kept");
    let rows = chat::list_messages(&pool.reader, conversation).await.unwrap();
    assert_eq!(
        rows.last().unwrap().text,
        format!("m{}", chat::MAX_MESSAGES + 119)
    );
}

#[cfg(feature = "rag")]
#[tokio::test]
async fn own_view_conversation_ids_skips_view_as_chats() {
    let world = World::new().await;
    let own = Uuid::now_v7();
    let viewed = Uuid::now_v7();
    let mut tx = world.app.db.write().await.unwrap();
    chat::insert_conversation(&mut tx, own, world.dm.id, None, 1)
        .await
        .unwrap();
    chat::insert_conversation(&mut tx, viewed, world.dm.id, Some(world.a.id), 1)
        .await
        .unwrap();
    let ids = chat::own_view_conversation_ids(&mut tx, world.dm.id)
        .await
        .unwrap();
    assert_eq!(ids, vec![own]);
    assert!(
        chat::own_view_conversation_ids(&mut tx, world.a.id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[cfg(feature = "rag")]
#[tokio::test]
async fn an_action_row_never_loads_its_call_into_a_message() {
    let world = World::new().await;
    let conversation = Uuid::now_v7();
    let mut tx = world.app.db.write().await.unwrap();
    chat::insert_conversation(&mut tx, conversation, world.dm.id, None, 1)
        .await
        .unwrap();
    let card = chat::NewCard {
        tool: "trash_page".to_owned(),
        description: "Trash".to_owned(),
        label: None,
        target: None,
        content_json: r#"{"v":1,"tool":"trash_page","arguments":{"SENTINEL":1}}"#.to_owned(),
        expires_at: 10_000,
    };
    chat::insert_card(&mut tx, conversation, &[], &card, 5)
        .await
        .unwrap()
        .unwrap();
    let step = NewStep {
        tool: "lookup_rules".to_owned(),
        label: None,
        target: None,
        card: chat::card_json(&json!({"kind": "statblock", "text": "x"})),
    };
    chat::insert_step(&mut tx, conversation, &step, 6).await.unwrap();
    tx.commit().await.unwrap();
    let rows = chat::list_messages(&world.app.db.reader, conversation)
        .await
        .unwrap();
    let action = rows.iter().find(|row| row.role == "action").unwrap();
    assert!(action.content_json.is_none());
    let step = rows.iter().find(|row| row.role == "step").unwrap();
    assert!(step.content_json.as_deref().unwrap().contains(r#""v":1"#));
}

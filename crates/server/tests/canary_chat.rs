//! Leak canary for the assistant chat (ADR-149). The scripted model makes every read-tool call of
//! the MCP sweep, with every planted id, argument and format, as each of five actors (the DM, each
//! player, the DM viewing as each player), and answers with an echo of every result. Then
//! everything that could carry a sentinel is scanned: what the model was sent, the stream, the
//! stored rows, the history endpoint and the list. None may hold a sentinel its actor is not
//! entitled to.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::http::StatusCode;
use common::canary::{Fixture, Who};
use common::canary_chat::{
    BATCH, batches, chat_calls, chat_dm_tool_names, chat_tool_names, model_input, registry_read_tools,
    results_this_turn, sweeping_model,
};
use common::canary_mcp::{Sweep, WriteTargets, requests};
use common::chat::{EventReader, SseEvent};
use common::{Actor, body_bytes, body_json, dm_only};
use loreforge_domain::accounts::Role;
use loreforge_domain::chat::{DM_SYSTEM_PROMPT, SYSTEM_PROMPT};
use loreforge_server::agent;
use loreforge_server::chat::ChatLimits;
use loreforge_server::chat::fake::{Beat, ScriptedModel};
use loreforge_server::chat::provider::{ModelMessage, ModelRequest};
use serde_json::{Value, json};
use tokio::sync::Notify;
use uuid::Uuid;

/// Everything one actor's sweep produced, lowercased, by where it was found.
#[derive(Default)]
struct Found {
    /// What the model was sent: system prompt, messages, tool lists, tool results.
    model_input: String,
    stream: String,
    stored: String,
    history: String,
    list: String,
    /// The conversations the sweep made.
    conversations: Vec<Uuid>,
    /// The first conversations as the history endpoint showed them when they were made: a person
    /// keeps only a list window of conversations, so the oldest are gone by the end of the sweep.
    early_details: Vec<Value>,
}

impl Found {
    fn scans(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("model input".to_owned(), self.model_input.clone()),
            ("stream".to_owned(), self.stream.clone()),
            ("stored rows".to_owned(), self.stored.clone()),
            ("history endpoint".to_owned(), self.history.clone()),
            ("conversation list".to_owned(), self.list.clone()),
        ])
    }

    fn all(&self) -> String {
        [
            &self.model_input,
            &self.stream,
            &self.stored,
            &self.history,
            &self.list,
        ]
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join("\n")
    }
}

struct Chatter<'a> {
    label: &'static str,
    actor: &'a Actor,
    view_as: Option<Uuid>,
    /// Who the sweep reads as: `None` is a DM in their own view.
    who: Option<Who>,
}

fn chatters(fixture: &Fixture) -> Vec<Chatter<'_>> {
    let world = &fixture.world;
    vec![
        Chatter {
            label: "dm",
            actor: &world.dm,
            view_as: None,
            who: None,
        },
        Chatter {
            label: "a",
            actor: &world.a,
            view_as: None,
            who: Some(Who::PlayerA),
        },
        Chatter {
            label: "b",
            actor: &world.b,
            view_as: None,
            who: Some(Who::PlayerB),
        },
        Chatter {
            label: "dm as a",
            actor: &world.dm,
            view_as: Some(world.a.id),
            who: Some(Who::PlayerA),
        },
        Chatter {
            label: "dm as b",
            actor: &world.dm,
            view_as: Some(world.b.id),
            who: Some(Who::PlayerB),
        },
    ]
}

fn limits() -> ChatLimits {
    ChatLimits {
        concurrent_turns: 1,
        max_tool_calls: BATCH,
        num_ctx: 131_072,
        turn_budget: std::time::Duration::from_secs(600),
        ..ChatLimits::default()
    }
}

/// Runs the whole sweep as one chatter: a conversation per batch.
async fn sweep_as(
    fixture: &Fixture,
    model: &Arc<ScriptedModel>,
    chatter: &Chatter<'_>,
    turns: usize,
) -> Found {
    let app = &fixture.world.app;
    let first_request = model.requests().len();
    let mut found = Found::default();
    for turn in 0..turns {
        let conversation = app.new_conversation(chatter.actor, chatter.view_as).await;
        found.conversations.push(conversation);
        let response = app
            .send_chat(
                chatter.actor,
                chatter.view_as,
                conversation,
                &format!("batch {turn}"),
            )
            .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{} batch {turn}",
            chatter.label
        );
        let events: Vec<SseEvent> = common::chat::collect(response).await;
        assert_eq!(
            events.last().map(|e| e.name.as_str()),
            Some("done"),
            "{} batch {turn}: {:?}",
            chatter.label,
            events.last().map(|e| e.data.to_string())
        );
        for event in &events {
            found.stream.push_str(&event.raw.to_lowercase());
            found.stream.push('\n');
        }
        let detail = body_bytes(app.chat_get(chatter.actor, chatter.view_as, conversation).await).await;
        if turn < 40 {
            found.early_details.push(serde_json::from_slice(&detail).unwrap());
        }
        found
            .history
            .push_str(&String::from_utf8_lossy(&detail).to_lowercase());
        found.history.push('\n');
    }
    for request in &model.requests()[first_request..] {
        found.model_input.push_str(&model_input(request));
        found.model_input.push('\n');
    }
    let list = body_bytes(app.chat_list(chatter.actor, chatter.view_as).await).await;
    found.list = String::from_utf8_lossy(&list).to_lowercase();
    // The stored rows, straight from the database.
    let rows: Vec<(String, String, Option<String>, String)> = sqlx::query_as(
        "SELECT m.text, m.role, m.label, c.title FROM messages m JOIN conversations c ON c.id = m.conversation_id \
         WHERE c.user_id = ? AND c.bound_viewer IS ?",
    )
    .bind(chatter.actor.id)
    .bind(chatter.view_as)
    .fetch_all(&app.db.reader)
    .await
    .unwrap();
    for (text, role, label, title) in rows {
        found
            .stored
            .push_str(&format!("{text}|{role}|{}|{title}\n", label.unwrap_or_default()).to_lowercase());
    }
    found
}

/// The sentinels REST shows `cookie` for the objects the read tools serve.
async fn rest_sentinels(fixture: &Fixture, actor: &Actor, who: Option<Who>) -> BTreeSet<String> {
    const SHARED: &[&str] = &[
        "getPage",
        "getPageTree",
        "listPages",
        "searchPages",
        "listUniverses",
        "getMap",
        "listMaps",
        "getHome",
    ];
    let mut found = BTreeSet::new();
    for (operation, uri) in fixture.get_requests() {
        if !SHARED.contains(&operation.as_str()) {
            continue;
        }
        let response = fixture.request(&uri, Some(&actor.cookie), None, None).await;
        let body = String::from_utf8_lossy(&body_bytes(response).await).to_lowercase();
        for secret in &fixture.secrets {
            let entitled = match who {
                None => {
                    !fixture.one_time.contains(&secret.value)
                        && !fixture.hidden_from_dms.contains(&secret.value)
                }
                Some(who) => secret.entitled.contains(&who),
            };
            if entitled && body.contains(&secret.value) {
                found.insert(secret.value.clone());
            }
        }
    }
    found
}

#[tokio::test]
async fn nothing_the_viewer_may_not_see_reaches_the_model_the_stream_or_the_transcript() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    let calls = chat_calls(&fixture.mcp_requests(), world.b.id);
    let turns = batches(&calls);
    eprintln!("chat sweep: {} calls, {turns} turns per actor", calls.len());
    let model = Arc::new(sweeping_model(calls));
    world.app.state.chat.use_provider(model.clone());
    world.app.state.chat.set_limits(limits());

    let mut systems = BTreeSet::new();
    let mut tool_lists = BTreeSet::new();
    let mut owned: Vec<(&'static str, Uuid, Uuid)> = Vec::new();
    for chatter in chatters(&fixture) {
        let first = model.requests().len();
        let found = sweep_as(&fixture, &model, &chatter, turns).await;
        let requests = model.requests();
        for request in &requests[first..] {
            let expected_system = if chatter.view_as.is_none() && chatter.who.is_none() {
                DM_SYSTEM_PROMPT
            } else {
                SYSTEM_PROMPT
            };
            assert_eq!(request.system, expected_system, "{}", chatter.label);
            let mut offered: Vec<String> = request.tools.iter().map(|t| t.name.clone()).collect();
            offered.sort();
            if !offered.is_empty() {
                let expected_tools: Vec<String> = if chatter.who.is_none() {
                    chat_dm_tool_names().into_iter().collect()
                } else {
                    chat_tool_names(Role::Player).into_iter().collect()
                };
                assert_eq!(offered, expected_tools, "{}", chatter.label);
            }
            systems.insert(request.system.clone());
            if !request.tools.is_empty() {
                tool_lists.insert(format!("{:?}", request.tools));
            }
        }

        // Positive control: the sweep reached real content.
        let expected = match chatter.view_as {
            // The DM as a player sees what that player sees.
            Some(_) => {
                rest_sentinels(
                    &fixture,
                    if chatter.who == Some(Who::PlayerA) {
                        &world.a
                    } else {
                        &world.b
                    },
                    chatter.who,
                )
                .await
            }
            None => rest_sentinels(&fixture, chatter.actor, chatter.who).await,
        };
        assert!(!expected.is_empty(), "{}: REST shows no sentinel", chatter.label);
        if chatter.who.is_some() {
            assert!(
                expected.len() > 5,
                "{}: only {} sentinels",
                chatter.label,
                expected.len()
            );
        }
        let everything = found.all();
        let missing: Vec<&String> = expected
            .iter()
            .filter(|v| !everything.contains(v.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "{}: the chat never showed {missing:?}",
            chatter.label
        );

        // The leak scan, over every place the text goes.
        let scans = found.scans();
        match chatter.who {
            Some(who) => {
                let leaks = fixture.leaks(who, &scans);
                assert!(leaks.is_empty(), "{}: {leaks:#?}", chatter.label);
            }
            None => {
                for (place, text) in &scans {
                    for value in fixture.hidden_from_dms.iter().chain(&fixture.one_time) {
                        assert!(!text.contains(value.as_str()), "dm: {place} holds {value}");
                    }
                }
            }
        }
        // And no hidden id or title either, for a player: every id the fixture planted that the
        // player may not read is a sentinel too (hidden ids are planted in `secrets`).
        for scan in scans.values() {
            assert!(!scan.contains("not a real"), "unexpected marker");
        }

        // Step lines in history: a link only to something the actor can open, labelled with its
        // title, and a label only when there is a link (nothing was narrowed since). The answers
        // (which echo every tool result, page links included) link only what the actor can open
        // too (ADR-160).
        let mut checked = 0;
        let mut answer_links = 0;
        for detail in &found.early_details {
            for message in detail["messages"].as_array().unwrap() {
                let parts = message["parts"].as_array().into_iter().flatten();
                let links: Vec<(&Value, Option<&Value>)> = parts
                    .filter(|part| part["type"] == "link")
                    .map(|part| (&part["link"], None))
                    .chain(
                        message["step"]
                            .is_object()
                            .then(|| (&message["step"]["link"], Some(&message["step"]["label"]))),
                    )
                    .collect();
                for (link, label) in links {
                    if let Some(label) = label {
                        assert_eq!(link.is_null(), label.is_null(), "{}: {message}", chatter.label);
                    } else {
                        answer_links += 1;
                    }
                    if let Some(id) = link["id"].as_str() {
                        let kind = link["kind"].as_str().unwrap();
                        let path = if kind == "page" { "pages" } else { "maps" };
                        let response = world
                            .app
                            .call(
                                axum::http::Method::GET,
                                &format!("/api/v1/{path}/{id}"),
                                Some(&chatter.actor.cookie),
                                None,
                            )
                            .await;
                        let response = if let Some(view) = chatter.view_as {
                            world
                                .app
                                .call_viewing_as(
                                    axum::http::Method::GET,
                                    &format!("/api/v1/{path}/{id}"),
                                    Some(&chatter.actor.cookie),
                                    &view.to_string(),
                                    None,
                                )
                                .await
                        } else {
                            response
                        };
                        assert_eq!(
                            response.status(),
                            StatusCode::OK,
                            "{}: link {id} is not readable",
                            chatter.label
                        );
                        let view = body_json(response).await;
                        if let Some(label) = label {
                            assert_eq!(&view["title"], label, "{}: label is the title", chatter.label);
                        }
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 0, "{}: no linked step was checked", chatter.label);
        assert!(answer_links > 0, "{}: no answer linked a page", chatter.label);
        owned.push((
            chatter.label,
            chatter.actor.id,
            found.conversations[found.conversations.len() - 1],
        ));
    }

    // Nothing viewer- or content-dependent is sent besides tool results.
    // Players and the DM viewing as one get the read-only prompt and tools; only the DM's own view
    // gets the DM prompt and the write tools (ADR-150).
    assert_eq!(
        systems,
        BTreeSet::from([SYSTEM_PROMPT.to_owned(), DM_SYSTEM_PROMPT.to_owned()])
    );
    assert_eq!(
        tool_lists.len(),
        2,
        "the tool lists: one for players and view-as, one for the DM's own view"
    );

    // A conversation of someone else is a 404 for everyone, whoever else they are viewing as.
    let players = [(&world.a, "a"), (&world.b, "b")];
    for (actor, label) in players {
        let own = owned.iter().find(|(l, ..)| *l == label).unwrap().2;
        let other = if label == "a" { &world.b } else { &world.a };
        assert_eq!(
            world.app.chat_get(other, None, own).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            world.app.chat_get(&world.dm, None, own).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            world.app.chat_get(&world.dm, Some(actor.id), own).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            world.app.chat_delete(&world.dm, None, own).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            world
                .app
                .send_chat(&world.dm, Some(actor.id), own, "hello")
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    let dm_own = owned.iter().find(|(l, ..)| *l == "dm").unwrap().2;
    for actor in [&world.a, &world.b] {
        assert_eq!(
            world.app.chat_get(actor, None, dm_own).await.status(),
            StatusCode::NOT_FOUND
        );
    }
}

/// A page the DM takes back between two tool rounds of one turn is not read in the second round:
/// every call queries the live projection, and nothing a turn read is cached or reused (INV-4).
#[tokio::test]
async fn hiding_a_page_between_two_tool_rounds_of_one_turn_hides_it_from_the_second_read() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    let page = fixture.ids.page_open;
    let release = Arc::new(Notify::new());
    let gate = release.clone();
    world
        .app
        .state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(move |request, round| match round {
            0 => vec![Beat::call("get_page", json!({"pageId": page}))],
            1 => vec![
                Beat::text("mid"),
                Beat::Wait(gate.clone()),
                Beat::call("get_page", json!({"pageId": page})),
            ],
            _ => vec![Beat::text(format!(
                "RESULTS{}",
                results_this_turn(request).join("\n---\n")
            ))],
        })));
    world.app.state.chat.set_limits(limits());
    let conversation = world.app.new_conversation(&world.a, None).await;
    let mut reader = EventReader::new(world.app.send_chat(&world.a, None, conversation, "go").await);
    loop {
        let event = reader.next().await.unwrap();
        if event.is("delta") {
            break;
        }
    }
    // The first read happened; the DM takes the page back before the second.
    let response = world.update_page(page, json!({"audience": dm_only()})).await;
    assert_eq!(response.status(), StatusCode::OK);
    release.notify_one();
    let rest = reader.rest().await;
    let answer = common::chat::answer(&rest);
    let results: Vec<&str> = answer.split("RESULTS").nth(1).unwrap().split("\n---\n").collect();
    assert_eq!(results.len(), 2, "{answer}");
    let first = results[0].to_lowercase();
    let tokens: Vec<&str> = first
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| word.starts_with("zq") && word.ends_with("zq"))
        .collect();
    assert!(!tokens.is_empty(), "the first read carried the page's sentinels");
    let second = results[1].to_lowercase();
    assert!(second.starts_with("not found"), "{second}");
    assert!(tokens.iter().all(|t| !second.contains(t)));
    // The step of the second read keeps its label at most and carries no link.
    let detail = world.app.transcript(&world.a, None, conversation).await;
    let steps: Vec<&Value> = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "step")
        .collect();
    assert_eq!(steps.len(), 2);
    assert!(steps[1]["step"]["link"].is_null(), "{}", steps[1]);
}

#[tokio::test]
async fn hiding_a_page_stops_retrieval_at_once_but_earlier_answers_stay_in_history() {
    let fixture = Fixture::new().await;
    let world = &fixture.world;
    let page = fixture.ids.page_open;
    let model = Arc::new(ScriptedModel::new(move |request, round| match round {
        0 => vec![Beat::call("get_page", json!({"pageId": page}))],
        _ => vec![Beat::text(results_this_turn(request).join("\n---\n"))],
    }));
    world.app.state.chat.use_provider(model.clone());
    world.app.state.chat.set_limits(limits());
    let conversation = world.app.new_conversation(&world.a, None).await;
    let first = world.app.say(&world.a, None, conversation, "one").await;
    let echoed = common::chat::answer(&first).to_lowercase();
    let tokens: Vec<&str> = echoed
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| word.starts_with("zq") && word.ends_with("zq"))
        .collect();
    assert!(!tokens.is_empty(), "the page carries sentinels A may read");

    // The DM takes the page back.
    let response = world.update_page(page, json!({"audience": dm_only()})).await;
    assert_eq!(response.status(), StatusCode::OK);
    let second = world.app.say(&world.a, None, conversation, "two").await;
    assert!(
        common::chat::answer(&second)
            .to_lowercase()
            .starts_with("not found")
    );
    let requests = model.requests();
    let turn_two: Vec<&ModelRequest> = requests[2..].iter().collect();
    for request in &turn_two {
        for message in &request.messages {
            if let ModelMessage::Tool { content, .. } = message {
                let content = content.to_lowercase();
                assert!(
                    tokens.iter().all(|t| !content.contains(t)),
                    "a tool result still carried the page"
                );
            }
        }
    }
    // The earlier answer, which A already received, is history for the model (ADR-149).
    let history = format!("{:?}", turn_two[0].messages).to_lowercase();
    assert!(tokens.iter().any(|t| history.contains(t)));
    // New retrieval stopped at once; the old step keeps its label and loses its link.
    let detail = world.app.transcript(&world.a, None, conversation).await;
    let step = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "step")
        .unwrap();
    assert!(step["step"]["link"].is_null());
    assert!(step["step"]["label"].is_string());
}

// ---- the guard ----------------------------------------------------------------------------------

#[test]
fn the_chat_canary_calls_every_read_tool() {
    let one = Uuid::now_v7();
    let sweep = Sweep {
        ids: vec![one],
        seeds: vec![one],
        universes: vec![one],
        terms: vec!["zq".to_owned()],
        filters: vec!["npc".to_owned()],
        write: WriteTargets {
            dm_universe: one,
            dm_page: one,
            open_page: one,
        },
    };
    let calls = {
        let mcp = requests(&sweep);
        chat_calls(&mcp, one)
    };
    let called: BTreeSet<String> = calls.iter().map(|(name, _)| name.clone()).collect();

    // What the chat offers is exactly the registry's read tools, for a DM and for a player.
    let registry = registry_read_tools();
    for role in [Role::Dm, Role::Player] {
        assert_eq!(
            chat_tool_names(role),
            registry,
            "{role:?}: the chat's tools are the read tools"
        );
    }
    let missing: Vec<&String> = registry.difference(&called).collect();
    assert!(missing.is_empty(), "the chat canary never calls {missing:?}");
    assert_eq!(called, registry, "the canary calls only tools the chat offers");

    // Nothing that writes or is DM-only is offered.
    for def in agent::tool_defs() {
        if def.writes() || def.dm_only || def.scope != loreforge_domain::agents::AgentScope::Read {
            assert!(
                !registry.contains(def.name),
                "{} must not be a chat tool",
                def.name
            );
        }
    }

    // Every argument, and every option of an enumerated one, is passed at least once.
    let mut problems = Vec::new();
    for def in agent::tool_defs()
        .iter()
        .filter(|def| registry.contains(def.name))
    {
        let schema = def.input_schema(Role::Player);
        let properties = schema["properties"].as_object().unwrap();
        let tool_calls: Vec<&Value> = calls
            .iter()
            .filter(|(name, _)| name == def.name)
            .map(|(_, args)| args)
            .collect();
        for (name, property) in properties {
            let used: Vec<&Value> = tool_calls.iter().filter_map(|call| call.get(name)).collect();
            if used.is_empty() {
                problems.push(format!("{}: never passes {name}", def.name));
                continue;
            }
            let options = property
                .get("enum")
                .or_else(|| property["items"].get("enum"))
                .and_then(Value::as_array);
            for option in options.into_iter().flatten() {
                let seen = used
                    .iter()
                    .any(|value| *value == option || value.as_array().is_some_and(|a| a.contains(option)));
                if !seen {
                    problems.push(format!("{}: never passes {name} = {option}", def.name));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

/// A stored step card (ADR-154) is for the DM's own view only. A step row holding a card sentinel
/// must not reach a player or a DM viewing as one, in any build, through the transcript or the
/// list. A future change to `project_step` that drops its write grant fails here.
#[tokio::test]
async fn a_stored_card_sentinel_never_reaches_a_player_or_a_dm_viewing_as_one() {
    use loreforge_server::repo::chat::{self as store, NewStep};
    let world = common::World::new().await;
    world
        .app
        .state
        .chat
        .use_provider(Arc::new(ScriptedModel::new(|_, _| vec![Beat::text("ok")])));
    let sentinel = "CARD-SENTINEL-4f1e";
    let mut conversations = Vec::new();
    for (who, view) in [(&world.a, None), (&world.dm, Some(world.a.id)), (&world.dm, None)] {
        let id = world.app.new_conversation(who, view).await;
        let mut tx = world.app.db.write().await.unwrap();
        let step = NewStep {
            tool: "lookup_rules".to_owned(),
            label: None,
            target: None,
            card: Some(format!(r#"{{"v":1,"text":"{sentinel}"}}"#)),
        };
        store::insert_step(&mut tx, id, &step, 5).await.unwrap();
        tx.commit().await.unwrap();
        conversations.push((who, view, id));
    }
    for (who, view, id) in &conversations {
        let mut seen = String::from_utf8_lossy(&body_bytes(world.app.chat_get(who, *view, *id).await).await)
            .into_owned();
        let events = world.app.say(who, *view, *id, "hello").await;
        seen.push_str(&events.iter().map(|e| e.raw.clone()).collect::<String>());
        seen.push_str(&String::from_utf8_lossy(
            &body_bytes(world.app.chat_list(who, *view).await).await,
        ));
        let own_dm_view = view.is_none() && who.id == world.dm.id;
        assert_eq!(
            seen.contains(sentinel),
            own_dm_view && cfg!(feature = "rag"),
            "{} {view:?}: {seen}",
            who.id
        );
    }
}

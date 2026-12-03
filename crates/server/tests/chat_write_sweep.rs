//! The chat's write sweep (ADR-150): the same write requests as the MCP write sweep
//! (`canary_mcp::write_requests`) are driven through the DM's chat. Every call the tool layer
//! refuses for lack of the publish scope becomes exactly one confirmation card and changes
//! nothing; confirming it has the effect a publisher's call has. Calls that need no publish scope
//! run as they do for a write-only token.
//!
//! Two worlds are built the same way and walked in the same order. The reference world calls the
//! tool layer directly, first as a writer and, when that is refused, as a publisher (what a click
//! does). The chat world sends each request through the scripted chat and clicks every card.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use common::canary::Fixture;
use common::canary_mcp::write_requests;
use common::chat::{card_ids, wiki_state};
use loreforge_domain::accounts::Role;
use loreforge_domain::agents::{AgentScope, AgentScopes, AgentToolSet};
use loreforge_domain::chat::WAITING_TEXT;
use loreforge_server::agent::{self, AgentActor, Channel};
use loreforge_server::chat::ChatLimits;
use loreforge_server::chat::fake::{Beat, ScriptedModel};
use loreforge_server::chat::provider::ModelMessage;
use serde_json::{Map, Value, json};
use uuid::Uuid;

/// One request of the sweep that stands on its own: no id of something an earlier request made.
struct Call {
    tool: String,
    args: Map<String, Value>,
}

fn substitute(value: &mut Value, maps: &[(&'static str, Uuid)]) -> bool {
    match value {
        Value::String(text) if text.starts_with('$') => match maps.iter().find(|(key, _)| key == text) {
            Some((_, id)) => {
                *text = id.to_string();
                true
            }
            None => false,
        },
        Value::Array(items) => items.iter_mut().all(|item| substitute(item, maps)),
        Value::Object(map) => map.values_mut().all(|item| substitute(item, maps)),
        _ => true,
    }
}

fn calls(fixture: &Fixture, maps: &[(&'static str, Uuid)]) -> Vec<Call> {
    write_requests(&fixture.mcp_sweep())
        .into_iter()
        .filter_map(|request| {
            let tool = request.tool.clone()?;
            let mut args = request.params["arguments"].clone();
            substitute(&mut args, maps).then_some(Call {
                tool,
                args: args.as_object()?.clone(),
            })
        })
        .collect()
}

/// The current `version` where the sweep sent -1; `None` when what it names is gone.
async fn with_version(fixture: &Fixture, call: &Call) -> Option<Map<String, Value>> {
    let mut args = call.args.clone();
    if args.get("version") == Some(&json!(-1)) {
        let pool = &fixture.world.app.db.reader;
        let current: Option<i64> = if let Some(id) = args.get("pageId").and_then(Value::as_str) {
            sqlx::query_scalar("SELECT version FROM pages WHERE id = ?")
                .bind(id.parse::<Uuid>().ok()?)
                .fetch_optional(pool)
                .await
                .unwrap()
        } else if let Some(id) = args.get("relationId").and_then(Value::as_str) {
            sqlx::query_scalar("SELECT version FROM relations WHERE id = ?")
                .bind(id.parse::<Uuid>().ok()?)
                .fetch_optional(pool)
                .await
                .unwrap()
        } else {
            None
        };
        args.insert("version".to_owned(), json!(current?));
    }
    Some(args)
}

async fn session_of(fixture: &Fixture) -> [u8; 32] {
    let hash: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM sessions WHERE user_id = ?")
        .bind(fixture.world.dm.id)
        .fetch_one(&fixture.world.app.db.reader)
        .await
        .unwrap();
    hash.try_into().unwrap()
}

fn actor(fixture: &Fixture, session: [u8; 32], scope: AgentScope) -> AgentActor {
    AgentActor {
        token_id: Uuid::nil(),
        user_id: fixture.world.dm.id,
        role: Role::Dm,
        tool_set: AgentToolSet::Full,
        scopes: AgentScopes::normalize(&[scope]),
        channel: Channel::Assistant { session },
    }
}

/// What the reference world saw for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reference {
    tool: String,
    /// The writer's call was refused for want of the publish scope.
    refused: bool,
    /// What a publisher's call did, for a refused one: whether it worked.
    published_ok: Option<bool>,
}

/// The markers the MCP sweep's refusals carry in their text.
fn says_publish(text: &str) -> bool {
    text.contains("publish scope") || text.contains("Players can already see")
}

async fn reference_run() -> Vec<(Reference, Value)> {
    let fixture = Fixture::new().await;
    let maps = fixture.mcp_write_maps().await;
    let session = session_of(&fixture).await;
    let (writer, publisher) = (
        actor(&fixture, session, AgentScope::Write),
        actor(&fixture, session, AgentScope::Publish),
    );
    let mut out = Vec::new();
    for call in calls(&fixture, &maps) {
        let Some(args) = with_version(&fixture, &call).await else {
            continue;
        };
        let result =
            agent::call_tool(&fixture.world.app.state, &writer, &call.tool, Some(args.clone())).await;
        let mut reference = Reference {
            tool: call.tool.clone(),
            refused: false,
            published_ok: None,
        };
        if let Err(err) = &result {
            // The typed refusal and the MCP sweep's text agree on every request.
            assert_eq!(
                err.is_publish_refusal(),
                says_publish(&err.to_string()),
                "{} {:?}: {err}",
                call.tool,
                args
            );
            if err.is_publish_refusal() {
                reference.refused = true;
                let mut args = args.clone();
                if call.tool == "restore_revision" {
                    args.insert("confirmWidening".to_owned(), json!(true));
                }
                let published =
                    agent::call_tool(&fixture.world.app.state, &publisher, &call.tool, Some(args)).await;
                reference.published_ok = Some(published.is_ok());
            }
        }
        let mut shown = Value::Object(args);
        shown["tool"] = json!(call.tool);
        out.push((reference, shown));
    }
    out
}

#[tokio::test]
async fn every_refused_write_of_the_sweep_becomes_one_card_that_confirms_like_a_publish() {
    let reference = reference_run().await;
    let carded: BTreeSet<&str> = reference
        .iter()
        .filter(|(r, _)| r.refused)
        .map(|(r, _)| r.tool.as_str())
        .collect();
    eprintln!(
        "{} requests, {} refused",
        reference.len(),
        reference.iter().filter(|(r, _)| r.refused).count()
    );
    // The standalone requests reach these refusing tools; relations and sheets are covered by
    // chat_writes.rs.
    for tool in ["create_page", "update_page", "update_pin", "update_area"] {
        assert!(
            carded.contains(tool),
            "no request of {tool} was refused: {carded:?}"
        );
    }

    let fixture = Fixture::new().await;
    let app = &fixture.world.app;
    type Queued = Option<(String, Map<String, Value>)>;
    let queue: Arc<Mutex<Queued>> = Arc::default();
    let shared = Arc::clone(&queue);
    let model = Arc::new(ScriptedModel::new(move |_, round| {
        if round == 0
            && let Some((name, args)) = shared.lock().unwrap().take()
        {
            return vec![Beat::call(name, Value::Object(args))];
        }
        vec![Beat::text("Done.")]
    }));
    app.state.chat.use_provider(model.clone());
    app.state.chat.set_limits(ChatLimits::default());
    let maps = fixture.mcp_write_maps().await;
    let dm = &fixture.world.dm;
    let mut index = 0;
    let mut cards = 0;
    for call in calls(&fixture, &maps) {
        let Some(args) = with_version(&fixture, &call).await else {
            continue;
        };
        let (expected, shown) = &reference[index];
        index += 1;
        assert_eq!(expected.tool, call.tool);
        assert_eq!(shown["tool"], json!(call.tool));
        let conversation = app.new_conversation(dm, None).await;
        *queue.lock().unwrap() = Some((call.tool.clone(), args.clone()));
        let before = wiki_state(app).await;
        let events = app.say(dm, None, conversation, "go").await;
        let ids = card_ids(&events);
        let label = format!("{} {args:?}", call.tool);
        if expected.refused {
            cards += 1;
            assert_eq!(ids.len(), 1, "{label}: {:?}", common::chat::names(&events));
            assert_eq!(
                wiki_state(app).await,
                before,
                "{label}: the call changed the wiki"
            );
            let requests = model.requests();
            let result = requests
                .last()
                .unwrap()
                .messages
                .iter()
                .rev()
                .find_map(|m| match m {
                    ModelMessage::Tool { content, .. } => Some(content.clone()),
                    _ => None,
                })
                .unwrap();
            assert_eq!(result, WAITING_TEXT, "{label}");
            let card = events.iter().find(|e| e.is("confirm")).unwrap();
            let text = card.raw.to_lowercase();
            assert!(
                !text.contains("zqagent"),
                "{label}: the card holds model text: {text}"
            );
            assert!(!card.raw.contains("arguments"));
            // Confirming has the effect of the publisher's call.
            let response = app.chat_confirm(dm, None, conversation, ids[0]).await;
            assert_eq!(response.status(), axum::http::StatusCode::OK, "{label}");
            let body = common::body_json(response).await;
            let confirmed = body["confirm"]["state"] == "confirmed";
            assert_eq!(Some(confirmed), expected.published_ok, "{label}: {body}");
        } else {
            assert!(ids.is_empty(), "{label}: a card for a call that needs none");
        }
    }
    assert_eq!(index, reference.len());
    assert!(cards > 5, "{cards} cards");
}

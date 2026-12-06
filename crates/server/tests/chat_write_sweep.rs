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
use common::canary_mcp::{publish_requests, write_requests};
use common::chat::card_ids;
use common::mcp::rpc;
use loreforge_domain::accounts::Role;
use loreforge_domain::agents::{AgentScope, AgentScopes, AgentToolSet};
use loreforge_domain::chat::WAITING_TEXT;
use loreforge_server::agent::{self, AgentActor, Channel};
use loreforge_server::chat::ChatLimits;
use loreforge_server::chat::fake::{Beat, ScriptedModel};
use loreforge_server::chat::provider::ModelMessage;
use serde_json::{Map, Value, json};
use uuid::Uuid;

/// `text` with every id (a 32-digit hex run or a hyphenated UUID) replaced by `<id>`, so two worlds
/// built the same way compare equal.
fn mask_ids(text: &str) -> String {
    let text = mask_times(text);
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let hyphenated = i + 36 <= chars.len() && {
            let window: String = chars[i..i + 36].iter().collect();
            window.char_indices().all(|(at, c)| match at {
                8 | 13 | 18 | 23 => c == '-',
                _ => c.is_ascii_hexdigit(),
            })
        };
        let prior_hex = i > 0 && chars[i - 1].is_ascii_hexdigit();
        let plain = !hyphenated
            && !prior_hex
            && i + 32 <= chars.len()
            && chars[i..i + 32].iter().all(char::is_ascii_hexdigit)
            && !chars.get(i + 32).is_some_and(char::is_ascii_hexdigit);
        if hyphenated {
            out.push_str("<id>");
            i += 36;
        } else if plain {
            out.push_str("<id>");
            i += 32;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// `text` with every RFC 3339 time (`2026-12-03T05:49:55.443Z`) replaced by `<time>`.
fn mask_times(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let shaped = i + 20 <= chars.len() && {
            let head: String = chars[i..i + 20].iter().collect();
            head.char_indices().all(|(at, c)| match at {
                4 | 7 => c == '-',
                10 => c == 'T',
                13 | 16 => c == ':',
                19 => c == '.' || c == 'Z',
                _ => c.is_ascii_digit(),
            })
        };
        if shaped {
            let mut end = i + 19;
            if chars[end] == '.' {
                end += 1;
                while end < chars.len() && chars[end].is_ascii_digit() {
                    end += 1;
                }
            }
            if chars.get(end) == Some(&'Z') {
                end += 1;
            }
            out.push_str("<time>");
            i = end;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Everything the writes change, as text with ids masked and in a fixed order: pages with their
/// sheets and bodies, relations with their notes, maps and their parts, with every audience.
async fn masked_state(app: &common::TestApp) -> Vec<String> {
    let mut rows = Vec::new();
    for query in [
        "SELECT title || '|' || coalesce(summary, '') || '|' || body || '|' || coalesce(sheet, '') || '|' || version || '|' || audience_kind || coalesce(audience_players, '') || '|' || (deleted_at IS NOT NULL) || '|' || coalesce(hex(parent_id), '') || '|' || kind FROM pages",
        "SELECT name || '|' || audience_kind || coalesce(audience_players, '') FROM universes",
        "SELECT hex(source_page_id) || '|' || hex(target_page_id) || '|' || kind || '|' || coalesce(descriptor, '') || '|' || notes || '|' || version || '|' || audience_kind || coalesce(audience_players, '') FROM relations",
        "SELECT title || '|' || audience_kind || coalesce(audience_players, '') FROM maps",
        "SELECT name || '|' || audience_kind || coalesce(audience_players, '') FROM map_layers",
        "SELECT name || '|' || audience_kind || coalesce(audience_players, '') FROM pin_groups",
        "SELECT x || '|' || y || '|' || label || '|' || coalesce(description, '') || '|' || audience_kind || coalesce(audience_players, '') FROM pins",
        "SELECT label || '|' || audience_kind || coalesce(audience_players, '') FROM map_areas",
        "SELECT hex(page_id) || '|' || hex(tag_id) FROM page_tags",
        "SELECT coalesce(hex(via_token_id), '') || '|' || snapshot FROM page_revisions",
    ] {
        let found: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_all(&app.db.reader)
            .await
            .unwrap();
        rows.extend(found.iter().map(|row| mask_ids(row)));
    }
    rows.sort();
    rows
}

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
    /// The writer's call worked (it changed the wiki, or was a read).
    ok: bool,
    /// What the wiki holds after the request, ids masked.
    state: Vec<String>,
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
            ok: result.is_ok(),
            state: Vec::new(),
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
        reference.state = masked_state(&fixture.world.app).await;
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
    let mut changed_without_card = 0;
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
        let before = masked_state(app).await;
        let events = app.say(dm, None, conversation, "go").await;
        let ids = card_ids(&events);
        let label = format!("{} {args:?}", call.tool);
        if expected.refused {
            cards += 1;
            assert_eq!(ids.len(), 1, "{label}: {:?}", common::chat::names(&events));
            assert_eq!(
                masked_state(app).await,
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
            // Model words may appear only in the card's excerpt of what the click would write.
            let full = card.raw.to_lowercase();
            let text = full.split("it would write:").next().unwrap_or_default();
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
            if expected.ok && !matches!(call.tool.as_str(), "list_revisions" | "list_still_hidden") {
                // It ran without a card (DM-only content): the change is really in the database.
                if masked_state(app).await != before {
                    changed_without_card += 1;
                }
            }
        }
        // Whichever way it went, the wiki holds what the reference world holds.
        app.drain().await;
        assert_eq!(
            masked_state(app).await,
            expected.state,
            "{label}: the wiki differs from the tool layer's"
        );
    }
    assert_eq!(index, reference.len());
    assert!(cards > 5, "{cards} cards");
    assert!(
        changed_without_card > 20,
        "{changed_without_card} writes that ran without a card"
    );
}

// ---- every write tool that can refuse, on objects players can see --------------------------------

/// A chat on `fixture` that makes the queued call in the first round of a turn.
type Queued = Arc<Mutex<Option<(String, Map<String, Value>)>>>;

fn chat_on(fixture: &Fixture) -> (Arc<ScriptedModel>, Queued) {
    let queue: Queued = Arc::default();
    let shared = Arc::clone(&queue);
    let model = Arc::new(ScriptedModel::new(move |_, round| {
        if round == 0
            && let Some((name, args)) = shared.lock().unwrap().take()
        {
            return vec![Beat::call(name, Value::Object(args))];
        }
        vec![Beat::text("Done.")]
    }));
    fixture.world.app.state.chat.use_provider(model.clone());
    fixture.world.app.state.chat.set_limits(ChatLimits::default());
    (model, queue)
}

/// What players see of the pages and maps in `paths`, as the two players, ids masked.
async fn player_view(fixture: &Fixture, paths: &[String]) -> String {
    let mut out = String::new();
    for cookie in [&fixture.world.a.cookie, &fixture.world.b.cookie] {
        for path in paths {
            let response = fixture.world.app.get_as(path, cookie).await;
            out.push_str(&format!("{} ", response.status()));
            out.push_str(&String::from_utf8_lossy(&common::body_bytes(response).await));
            out.push('\n');
        }
    }
    mask_ids(&out)
}

/// Objects players can see, one for each write tool that can be refused for them.
async fn live_world(fixture: &Fixture) -> (Vec<(&'static str, Uuid)>, Vec<String>) {
    use common::{doc, everyone, paragraph};
    let world = &fixture.world;
    let universe = fixture.ids.universe_open;
    let page = |title: &'static str| world.page(universe, title, everyone(), doc(vec![paragraph("x")]), None);
    let (edit, trash, tagged, restore) = (
        page("Live edit").await,
        page("Live trash").await,
        page("Live tagged").await,
        page("Live restore").await,
    );
    let sheeted = world
        .typed_page(universe, "site", "Live site", everyone(), json!({}), None)
        .await;
    let (end_a, end_b, end_c) = (
        page("Live end a").await,
        page("Live end b").await,
        page("Live end c").await,
    );
    let relation = |from: Uuid, to: Uuid| {
        world.relation(
            json!({"sourcePageId": from, "targetPageId": to, "kind": "friendOf", "audience": everyone()}),
        )
    };
    let (update_rel, delete_rel) = (relation(end_a, end_b).await, relation(end_b, end_c).await);
    // A page with two revisions, so that restoring the first changes what players read.
    let rev1 = common::body_json(
        world
            .app
            .get_as(&format!("/api/v1/pages/{restore}/revisions"), &world.dm.cookie)
            .await,
    )
    .await[0]["id"]
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    sqlx::query(
        "UPDATE page_revisions SET updated_at = updated_at - 3600000, created_at = created_at - 3600000",
    )
    .execute(&world.app.db.writer)
    .await
    .unwrap();
    let response = world
        .update_page(restore, json!({"body": doc(vec![paragraph("second")])}))
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let mut maps = world_maps(fixture).await;
    maps.extend([
        ("$universe", universe),
        ("$edit", edit),
        ("$trash", trash),
        ("$tagged", tagged),
        ("$restore", restore),
        ("$rev1", rev1),
        ("$sheeted", sheeted),
        ("$update_rel", update_rel),
        ("$delete_rel", delete_rel),
        ("$end_a", end_a),
        ("$end_b", end_b),
        ("$end_c", end_c),
    ]);
    let mut paths: Vec<String> = [edit, trash, tagged, restore, sheeted, end_a, end_b, end_c]
        .iter()
        .map(|id| format!("/api/v1/pages/{id}"))
        .collect();
    for (key, id) in &maps {
        if *key == "$openmap" {
            paths.push(format!("/api/v1/maps/{id}"));
        }
    }
    paths.push("/api/v1/search?q=live&mode=full&limit=50".to_owned());
    paths.push("/api/v1/tags".to_owned());
    (maps, paths)
}

async fn world_maps(fixture: &Fixture) -> Vec<(&'static str, Uuid)> {
    fixture.mcp_write_maps().await
}

/// The calls on `live_world`, each a refusal for a write token, bar the last few that need none.
fn live_calls() -> Vec<(&'static str, Value, bool)> {
    let secret = ":::secret{audience=\"all players\"}\nzqlivesecretzq\n:::";
    vec![
        (
            "update_page",
            json!({"pageId": "$edit", "version": -1, "title": "Live renamed"}),
            true,
        ),
        (
            "set_sheet_fields",
            json!({"pageId": "$sheeted", "version": -1,
                   "fields": [{"group": "quickFacts", "field": "population", "value": "40"}]}),
            true,
        ),
        (
            "set_tags",
            json!({"pageId": "$tagged", "version": -1, "add": ["zqsharedtagzq"]}),
            true,
        ),
        ("trash_page", json!({"pageId": "$trash"}), true),
        (
            "update_relation",
            json!({"relationId": "$update_rel", "version": -1, "descriptor": "old friends"}),
            true,
        ),
        ("delete_relation", json!({"relationId": "$delete_rel"}), true),
        (
            "restore_revision",
            json!({"pageId": "$restore", "revisionId": "$rev1", "version": -1}),
            true,
        ),
        (
            "update_pin",
            json!({"pinId": "$openpin", "label": "Live pin moved"}),
            true,
        ),
        (
            "update_area",
            json!({"areaId": "$openarea", "label": "Live area moved"}),
            true,
        ),
        (
            "create_page",
            json!({"universeId": "$universe", "kind": "generic", "title": "Live shown", "body": secret}),
            true,
        ),
        // These need no card: DM-only content, or only a read.
        (
            "create_page",
            json!({"universeId": "$universe", "kind": "generic", "title": "Live quiet"}),
            false,
        ),
        (
            "create_relation",
            json!({"sourcePageId": "$end_a", "targetPageId": "$end_c", "kind": "friendOf"}),
            false,
        ),
        (
            "create_pin",
            json!({"mapId": "$openmap", "x": 40, "y": 40, "label": "Live new pin"}),
            false,
        ),
        (
            "create_area",
            json!({"mapId": "$openmap", "label": "Live new area",
                   "shape": {"kind": "circle", "x": 150, "y": 150, "radius": 10}}),
            false,
        ),
        ("list_revisions", json!({"pageId": "$edit"}), false),
        ("list_still_hidden", json!({"pageId": "$edit"}), false),
    ]
}

#[tokio::test]
async fn every_write_tool_that_can_refuse_still_makes_a_card_on_what_players_see() {
    let required: BTreeSet<&str> = [
        "update_page",
        "set_sheet_fields",
        "set_tags",
        "trash_page",
        "update_relation",
        "delete_relation",
        "restore_revision",
        "update_pin",
        "update_area",
        "create_page",
    ]
    .into_iter()
    .collect();

    // The reference world: the tool layer as a writer and, when refused, as a publisher.
    let reference = Fixture::new().await;
    let (ref_maps, ref_paths) = live_world(&reference).await;
    let session = session_of(&reference).await;
    let (writer, publisher) = (
        actor(&reference, session, AgentScope::Write),
        actor(&reference, session, AgentScope::Publish),
    );
    let mut expected: Vec<(bool, bool, Vec<String>, String)> = Vec::new();
    for (tool, args, must_refuse) in live_calls() {
        let mut call = Call {
            tool: tool.to_owned(),
            args: args.as_object().unwrap().clone(),
        };
        for value in call.args.values_mut() {
            assert!(substitute(value, &ref_maps), "{tool}");
        }
        let args = with_version(&reference, &call).await.unwrap();
        let result = agent::call_tool(&reference.world.app.state, &writer, tool, Some(args.clone())).await;
        let refused = result
            .as_ref()
            .err()
            .is_some_and(agent::ToolError::is_publish_refusal);
        assert_eq!(refused, must_refuse, "{tool}: {result:?}");
        if let Err(err) = &result
            && !refused
        {
            panic!("{tool} failed for another reason: {err}");
        }
        let mut published = true;
        if refused {
            let mut args = args.clone();
            if tool == "restore_revision" {
                args.insert("confirmWidening".to_owned(), json!(true));
            }
            published = agent::call_tool(&reference.world.app.state, &publisher, tool, Some(args))
                .await
                .is_ok();
        }
        call.args = args;
        reference.world.app.drain().await;
        expected.push((
            refused,
            published,
            masked_state(&reference.world.app).await,
            player_view(&reference, &ref_paths).await,
        ));
    }

    // The chat world, built the same way.
    let chat = Fixture::new().await;
    let (maps, paths) = live_world(&chat).await;
    let (model, queue) = chat_on(&chat);
    let app = &chat.world.app;
    let dm = &chat.world.dm;
    let mut carded: BTreeSet<&str> = BTreeSet::new();
    for ((tool, args, _), (refused, published, state, view)) in live_calls().into_iter().zip(expected) {
        let mut call = Call {
            tool: tool.to_owned(),
            args: args.as_object().unwrap().clone(),
        };
        for value in call.args.values_mut() {
            assert!(substitute(value, &maps), "{tool}");
        }
        let args = with_version(&chat, &call).await.unwrap();
        let conversation = app.new_conversation(dm, None).await;
        *queue.lock().unwrap() = Some((tool.to_owned(), args.clone()));
        let before = (masked_state(app).await, player_view(&chat, &paths).await);
        let events = app.say(dm, None, conversation, "go").await;
        let ids = card_ids(&events);
        if refused {
            assert_eq!(
                ids.len(),
                1,
                "{tool} no longer becomes a card: {:?}",
                common::chat::names(&events)
            );
            carded.insert(tool);
            // Until the click nothing changed, for the wiki or for what players see.
            assert_eq!(
                masked_state(app).await,
                before.0,
                "{tool}: changed before the click"
            );
            assert_eq!(
                player_view(&chat, &paths).await,
                before.1,
                "{tool}: players saw it before the click"
            );
            let requests = model.requests();
            let told = requests
                .last()
                .unwrap()
                .messages
                .iter()
                .rev()
                .find_map(|m| match m {
                    ModelMessage::Tool { content, .. } => Some(content.clone()),
                    _ => None,
                });
            assert_eq!(told.as_deref(), Some(WAITING_TEXT), "{tool}");
            let response = app.chat_confirm(dm, None, conversation, ids[0]).await;
            assert_eq!(response.status(), axum::http::StatusCode::OK, "{tool}");
            let body = common::body_json(response).await;
            assert_eq!(
                body["confirm"]["state"] == "confirmed",
                published,
                "{tool}: {body}"
            );
        } else {
            assert!(ids.is_empty(), "{tool}: a card for a call that needs none");
            if !matches!(tool, "list_revisions" | "list_still_hidden") {
                assert_ne!(
                    masked_state(app).await,
                    before.0,
                    "{tool} ran without a card but changed nothing"
                );
            }
        }
        app.drain().await;
        assert_eq!(
            masked_state(app).await,
            state,
            "{tool}: the wiki differs from the tool layer's"
        );
        assert_eq!(
            player_view(&chat, &paths).await,
            view,
            "{tool}: players see something else"
        );
    }
    assert_eq!(carded, required, "the tools whose refusals became cards");
}

// ---- set_audience, every target --------------------------------------------------------------------

async fn publish_view(fixture: &Fixture, objects: &common::canary_mcp::PublishObjects) -> String {
    let mut paths: Vec<String> = objects
        .pages
        .iter()
        .map(|id| format!("/api/v1/pages/{id}"))
        .collect();
    paths.push(format!("/api/v1/maps/{}", objects.map));
    paths.push("/api/v1/search?q=zqagent&mode=full&limit=50".to_owned());
    player_view(fixture, &paths).await
}

#[tokio::test]
async fn every_set_audience_target_becomes_a_card_that_confirms_like_a_publish_token() {
    let reference = Fixture::new().await;
    let ref_objects = reference.publish_objects().await;
    let chat = Fixture::new().await;
    let objects = chat.publish_objects().await;
    let (model, queue) = chat_on(&chat);
    let app = &chat.world.app;
    let dm = &chat.world.dm;
    let mut targets: BTreeSet<String> = BTreeSet::new();
    let mut cards = 0;
    for request in publish_requests()
        .into_iter()
        .filter(|request| request.tool.as_deref() == Some("set_audience"))
    {
        // The same call through MCP with a publish-scope token.
        let wanted = reference
            .publish_request(request.clone(), &ref_objects.created)
            .await;
        let (_, answer) = rpc(
            &reference.world.app,
            Some(&reference.agent_tokens.dm_publish),
            wanted.method,
            wanted.params.clone(),
        )
        .await;
        let refused = answer.get("error").is_some() || answer["result"]["isError"] == json!(true);
        let nothing = !refused && answer.to_string().contains("nothing changed");
        reference.world.app.drain().await;

        let request = chat.publish_request(request, &objects.created).await;
        let args = request.params["arguments"].as_object().unwrap().clone();
        let label = format!("{args:?}");
        // One pin or area per card: a call for several is made once for each.
        let several = ["pinIds", "areaIds"].into_iter().find(|key| {
            args.get(*key)
                .and_then(Value::as_array)
                .is_some_and(|ids| ids.len() > 1)
        });
        let calls: Vec<Map<String, Value>> = match several {
            Some(key) if !refused => args[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| {
                    let mut one = args.clone();
                    one.insert(key.to_owned(), json!([id]));
                    one
                })
                .collect(),
            _ => vec![args.clone()],
        };
        for args in calls {
            let conversation = app.new_conversation(dm, None).await;
            *queue.lock().unwrap() = Some(("set_audience".to_owned(), args.clone()));
            let before = (masked_state(app).await, publish_view(&chat, &objects).await);
            let events = app.say(dm, None, conversation, "go").await;
            let ids = card_ids(&events);
            if refused || nothing {
                assert!(
                    ids.is_empty(),
                    "{label}: a card for a call that cannot change anything"
                );
                assert_eq!(masked_state(app).await, before.0, "{label}");
                continue;
            }
            if several.is_none() {
                assert_eq!(
                    ids.len(),
                    1,
                    "{label} is no card: {:?}",
                    common::chat::names(&events)
                );
            }
            if ids.is_empty() {
                // One of several parts that changes nothing by itself.
                continue;
            }
            cards += 1;
            targets.insert(args["target"].as_str().unwrap().to_owned());
            // Until the click: no change to the wiki and nothing new for the players.
            assert_eq!(
                masked_state(app).await,
                before.0,
                "{label}: changed before the click"
            );
            assert_eq!(
                publish_view(&chat, &objects).await,
                before.1,
                "{label}: players saw it early"
            );
            let requests = model.requests();
            let told = requests
                .last()
                .unwrap()
                .messages
                .iter()
                .rev()
                .find_map(|m| match m {
                    ModelMessage::Tool { content, .. } => Some(content.clone()),
                    _ => None,
                });
            assert_eq!(told.as_deref(), Some(WAITING_TEXT), "{label}");
            let response = app.chat_confirm(dm, None, conversation, ids[0]).await;
            assert_eq!(response.status(), axum::http::StatusCode::OK, "{label}");
            let body = common::body_json(response).await;
            assert_eq!(body["confirm"]["state"], "confirmed", "{label}: {body}");
            app.drain().await;
        }
        // After the click, the players see what the publish token's call showed them, and the
        // wiki holds the same.
        assert_eq!(
            masked_state(app).await,
            masked_state(&reference.world.app).await,
            "{label}: the wiki differs from the publish token's"
        );
        assert_eq!(
            publish_view(&chat, &objects).await,
            publish_view(&reference, &ref_objects).await,
            "{label}: players see something else than after the publish token's call"
        );
    }
    let expected: BTreeSet<String> = [
        "page",
        "section",
        "field",
        "secretBlock",
        "relation",
        "relationNote",
        "map",
        "layer",
        "pinGroup",
        "pin",
        "area",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(targets, expected, "the targets that became cards");
    assert!(cards >= 20, "{cards} cards");
}

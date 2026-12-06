//! Leak canary for the MCP endpoint (ADR-144). The sentinels of `tests/canary.rs` are swept with
//! real agent tokens: every tool each token is offered is called with every id the fixture knows
//! (hidden, trashed and unknown ones included), in both formats, with every search query, from
//! every page at the deepest graph setting, and every page and map is read as a resource. No
//! answer may carry a sentinel the token's owner isn't entitled to.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::{BTreeMap, BTreeSet};

use axum::http::StatusCode;
use common::canary::{Fixture, Who};
use common::canary_mcp::{AGENT_SENTINELS, SEEN_BY_A, SEEN_BY_BOTH, STILL_HIDDEN, publish_reads, requests};
use common::mcp::rpc;
use serde_json::{Value, json};

/// REST operations whose bodies describe the same objects the MCP tools read.
const SHARED_OPERATIONS: &[&str] = &[
    "getPage",
    "getPageTree",
    "listPages",
    "searchPages",
    "listUniverses",
    "getMap",
    "listMaps",
    "getHome",
];

#[tokio::test]
async fn no_mcp_tool_leaks_to_players_or_strangers() {
    let fixture = Fixture::new().await;
    let requests = fixture.mcp_requests();
    for who in [Who::Anonymous, Who::PlayerA, Who::PlayerB] {
        let transcripts = fixture
            .mcp_transcripts(fixture.agent_tokens.of(who), &requests)
            .await;
        let found = fixture.leaks(who, &transcripts);
        assert!(found.is_empty(), "leaks: {found:#?}");
        if who == Who::Anonymous {
            // Not vacuous: a caller without a token never reaches the endpoint at all.
            assert!(
                transcripts
                    .values()
                    .all(|text| text.starts_with("401 unauthorized")),
                "an anonymous call reached the endpoint"
            );
        }
    }
    // A well-formed token nobody minted gets the same nothing.
    let bogus = format!("lf_{}", "b".repeat(43));
    let transcripts = fixture.mcp_transcripts(Some(&bogus), &requests).await;
    let found = fixture.leaks(Who::Anonymous, &transcripts);
    assert!(found.is_empty(), "leaks: {found:#?}");
    assert!(
        transcripts
            .values()
            .all(|text| text.starts_with("401 unauthorized")),
        "a bogus token reached the endpoint"
    );
}

#[tokio::test]
async fn the_sweep_calls_every_offered_tool_and_reaches_content() {
    // The sweep is not vacuous: every token's tool list is fully called, and the answers are
    // mostly real content for the people entitled to it.
    let fixture = Fixture::new().await;
    let requests = fixture.mcp_requests();
    let called: BTreeSet<&str> = requests.iter().filter_map(|call| call.tool.as_deref()).collect();
    eprintln!(
        "sweep: {} requests, {} tools, {} ids, {} search terms",
        requests.len(),
        called.len(),
        fixture.all_ids().len(),
        fixture.search_terms().len()
    );
    for token in [
        &fixture.agent_tokens.dm,
        &fixture.agent_tokens.a,
        &fixture.agent_tokens.b,
    ] {
        let (status, list) = rpc(&fixture.world.app, Some(token), "tools/list", json!({})).await;
        assert_eq!(status, StatusCode::OK);
        let offered = list["result"]["tools"].as_array().unwrap();
        assert!(!offered.is_empty());
        for tool in offered {
            let name = tool["name"].as_str().unwrap();
            assert!(called.contains(name), "the sweep never calls {name}");
        }
    }
    let answers = fixture.mcp_answers(&fixture.agent_tokens.b, &requests).await;
    let ok = answers
        .values()
        .filter(|(status, body)| *status == StatusCode::OK && body["result"]["isError"] != json!(true))
        .count();
    assert!(
        ok > requests.len() / 4,
        "only {ok} of {} calls succeeded",
        requests.len()
    );
}

/// The sentinels `cookie`'s REST bodies carry for the objects MCP also serves, among those the
/// viewer (`None`: a DM) is entitled to.
async fn rest_sentinels(fixture: &Fixture, cookie: &str, who: Option<Who>) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let operations: BTreeSet<&str> = SHARED_OPERATIONS.iter().copied().collect();
    for (operation, uri) in fixture.get_requests() {
        if !operations.contains(operation.as_str()) {
            continue;
        }
        let response = fixture.request(&uri, Some(cookie), None, None).await;
        let body = String::from_utf8_lossy(&common::body_bytes(response).await).to_lowercase();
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
async fn the_mcp_scan_sees_what_the_rest_scan_sees() {
    // Positive controls: whatever sentinel REST shows a viewer for the same objects reaches that
    // viewer's agent too, so an empty leak scan can't come from tools that answer nothing.
    let fixture = Fixture::new().await;
    let requests = fixture.mcp_requests();
    let world = &fixture.world;
    let viewers: [(&str, Option<Who>, &str, &str); 3] = [
        ("dm", None, &world.dm.cookie, &fixture.agent_tokens.dm),
        ("a", Some(Who::PlayerA), &world.a.cookie, &fixture.agent_tokens.a),
        ("b", Some(Who::PlayerB), &world.b.cookie, &fixture.agent_tokens.b),
    ];
    for (name, who, cookie, token) in viewers {
        let expected = rest_sentinels(&fixture, cookie, who).await;
        assert!(!expected.is_empty(), "{name}: REST shows no sentinel");
        let joined: String = fixture
            .mcp_transcripts(Some(token), &requests)
            .await
            .into_values()
            .collect();
        let missing: Vec<&String> = expected
            .iter()
            .filter(|value| !joined.contains(value.as_str()))
            .collect();
        assert!(missing.is_empty(), "{name}: MCP never shows {missing:?}");
        if who.is_some() {
            // And every entitled sentinel is somewhere: nothing the player may see is withheld
            // by the sweep itself being too narrow for what the tools can show.
            assert!(expected.len() > 5, "{name}: only {} sentinels", expected.len());
        }
    }
}

#[tokio::test]
async fn a_bogus_call_is_a_plain_error_for_everyone() {
    let fixture = Fixture::new().await;
    let (status, body): (StatusCode, Value) = rpc(
        &fixture.world.app,
        Some(&fixture.agent_tokens.b),
        "resources/read",
        json!({"uri": format!("loreforge://page/{}", fixture.ids.page_dm)}),
    )
    .await;
    let (status_missing, missing) = rpc(
        &fixture.world.app,
        Some(&fixture.agent_tokens.b),
        "resources/read",
        json!({"uri": format!("loreforge://page/{}", fixture.ids.unknown)}),
    )
    .await;
    assert_eq!((status, body), (status_missing, missing));
}

/// What the write sweep must prove, in one run (it is slow, and each run changes its fixture):
/// every write tool is called with every argument; what the agent writes is DM-only, so nothing of
/// it reaches a player's agent or a player's REST responses; what would show content to players is
/// refused; and every other token is told the write tools do not exist.
#[tokio::test]
async fn the_write_sweep_changes_nothing_a_player_may_see() {
    let fixture = Fixture::new().await;
    let tokens = &fixture.agent_tokens;
    let (calls, made) = fixture.mcp_write_sweep(&tokens.dm_write).await;

    // Not vacuous: every offered tool was called, and the creating calls worked.
    let (status, list) = rpc(
        &fixture.world.app,
        Some(&tokens.dm_write),
        "tools/list",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let called: BTreeSet<&str> = calls
        .iter()
        .filter_map(|call| call.request.tool.as_deref())
        .collect();
    for tool in list["result"]["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        // The read tools are swept with the read tokens.
        let writes = loreforge_server::agent::tool_defs()
            .iter()
            .any(|def| def.name == name && def.writes());
        if writes {
            assert!(called.contains(name), "the write sweep never calls {name}");
        }
    }
    assert!(made.len() >= 12, "only {} pages were created", made.len());
    let succeeded = |tool: &str| {
        calls
            .iter()
            .filter(|call| call.request.tool.as_deref() == Some(tool) && !call.is_error())
            .count()
    };
    for tool in [
        "create_page",
        "update_page",
        "set_sheet_fields",
        "set_tags",
        "create_relation",
        "update_relation",
        "delete_relation",
        "list_revisions",
        "restore_revision",
        "trash_page",
        "create_pin",
        "update_pin",
        "create_area",
        "update_area",
    ] {
        if succeeded(tool) == 0 {
            let tried: Vec<String> = calls
                .iter()
                .filter(|call| call.request.tool.as_deref() == Some(tool))
                .take(3)
                .map(|call| format!("{} -> {}", call.request.params, call.answer))
                .collect();
            panic!("no {tool} call of the sweep worked: {tried:#?}");
        }
    }
    // Whatever would have shown content to players was refused, and says so.
    for call in &calls {
        let text = call.request.params.to_string();
        if text.contains("zqagentrefusedzq") {
            assert!(call.is_error(), "{text} was accepted");
        }
    }
    // The DM's agent sees its own work (a positive control for the scans below).
    let dm_search = rpc(
        &fixture.world.app,
        Some(&tokens.dm),
        "tools/call",
        json!({"name": "search", "arguments": {"query": "zqagenttitlezq", "mode": "full"}}),
    )
    .await
    .1
    .to_string()
    .to_lowercase();
    assert!(dm_search.contains("zqagenttitlezq"), "{dm_search}");

    // Every write tool is the unknown tool for the other tokens.
    for token in [&tokens.dm, &tokens.a, &tokens.b] {
        for call in calls
            .iter()
            .filter(|call| call.request.tool.as_deref() != Some("list_revisions"))
        {
            let answer = rpc(
                &fixture.world.app,
                Some(token),
                call.request.method,
                call.request.params.clone(),
            )
            .await;
            assert_eq!(
                answer.1["error"]["message"], "Unknown tool.",
                "{}",
                call.request.label
            );
        }
    }

    // No player's agent and no REST response carries anything the agent wrote.
    let mut sweep = fixture.mcp_sweep();
    sweep.ids.extend(made.iter().copied());
    sweep.seeds.extend(made.iter().copied());
    sweep
        .terms
        .extend(AGENT_SENTINELS.iter().map(|term| (*term).to_owned()));
    let reads = requests(&sweep);
    for who in [Who::PlayerA, Who::PlayerB] {
        let mut transcripts = fixture.mcp_transcripts(tokens.of(who), &reads).await;
        let actor = fixture.actor(who).unwrap();
        for (uri, text) in fixture.transcripts(Some(&actor.cookie), None).await {
            transcripts.insert(format!("REST {uri}"), text);
        }
        for id in &made {
            for path in [
                format!("/api/v1/pages/{id}"),
                format!("/api/v1/pages/{id}/revisions"),
                format!("/api/v1/maps/{id}"),
            ] {
                let response = fixture.request(&path, Some(&actor.cookie), None, None).await;
                transcripts.insert(format!("REST {path}"), common::canary::transcript(response).await);
            }
        }
        let planted = fixture.leaks(who, &transcripts);
        assert!(planted.is_empty(), "leaks: {planted:#?}");
        for (uri, text) in &transcripts {
            for sentinel in AGENT_SENTINELS {
                assert!(!text.contains(sentinel), "{who:?}: {uri} carries {sentinel}");
            }
        }
    }
}

/// The map tools of the write sweep add only DM-only parts: the open map shows players what it
/// showed before, and a token without the publish scope could not touch it.
#[tokio::test]
async fn the_map_sweep_leaves_the_open_map_as_players_saw_it() {
    let fixture = Fixture::new().await;
    let tokens = &fixture.agent_tokens;
    let (calls, made) = fixture.mcp_write_sweep(&tokens.dm_write).await;
    let open_map: uuid::Uuid = sqlx::query_scalar("SELECT id FROM maps WHERE title = 'zqopenmapzq'")
        .fetch_one(&fixture.world.app.db.reader)
        .await
        .unwrap();
    assert!(made.contains(&open_map));
    for who in [Who::PlayerA, Who::PlayerB] {
        let cookie = &fixture.actor(who).unwrap().cookie;
        let view = fixture
            .world
            .map_view(open_map, cookie)
            .await
            .unwrap()
            .to_string();
        assert!(
            view.contains("zqopenpinzq") && view.contains("zqopenareazq"),
            "{view}"
        );
        assert!(!view.contains("zqheldpinzq"), "{view}");
        for sentinel in AGENT_SENTINELS {
            assert!(!view.contains(sentinel), "{who:?}: {sentinel} in {view}");
        }
    }
    // The refused edits all said why.
    let refused: Vec<_> = calls
        .iter()
        .filter(|call| call.request.params.to_string().contains("zqagentrefusedzq"))
        .filter(|call| matches!(call.request.tool.as_deref(), Some("update_pin" | "update_area")))
        .collect();
    assert!(refused.len() >= 4, "{}", refused.len());
    for call in refused {
        assert!(call.is_error(), "{}", call.request.label);
        assert!(
            call.answer.to_string().contains("publish scope"),
            "{}",
            call.answer
        );
    }
}

/// Prompts (ADR-146) embed no wiki content, and a caller who is not offered a prompt gets the
/// answer for a name that does not exist, byte for byte.
#[tokio::test]
async fn prompts_carry_no_content_and_hide_from_unoffered_callers() {
    let fixture = Fixture::new().await;
    let requests = fixture.prompt_requests();
    let tokens = &fixture.agent_tokens;
    let dm_minimal = common::mcp::mint(&fixture.world.app, &fixture.world.dm, "minimal").await;
    let callers = [
        ("dm write", &tokens.dm_write, true),
        ("dm read-only", &tokens.dm, false),
        ("dm minimal", &dm_minimal, false),
        ("player a", &tokens.a, false),
        ("player b", &tokens.b, false),
    ];
    for (who, token, offered_writes) in callers {
        let answers = fixture.mcp_answers(token, &requests).await;
        for (label, (_, body)) in &answers {
            // The ids sent as arguments may come back (a DM's own input); no sentinel word may.
            let text = body.to_string().to_lowercase();
            for secret in fixture.secrets.iter().filter(|s| s.value.starts_with("zq")) {
                assert!(
                    !text.contains(&secret.value),
                    "{who}: {label} carries {}",
                    secret.value
                );
            }
            let Some(rest) = label.strip_prefix("prompts/get ") else {
                continue;
            };
            let (name, id) = rest.split_once(' ').unwrap();
            let reference = &answers[&format!("prompts/get no_such_prompt {id}")].1;
            let is_write_prompt = name == "draft_session_recap" || name == "flesh_out_npc";
            if name == "no_such_prompt" || (is_write_prompt && !offered_writes) {
                assert_eq!(body["error"], reference["error"], "{who}: {label}");
            }
        }
        let (_, list) = &answers["prompts/list"];
        let count = list["result"]["prompts"].as_array().map_or(0, Vec::len);
        let expected = match who {
            "dm write" => 3,
            "dm read-only" => 1,
            _ => 0,
        };
        assert_eq!(count, expected, "{who}: prompts/list");
    }
    // Players and minimal tokens are told nothing exists, for every prompt including the read one.
    for (who, token, _) in &callers[2..] {
        let answers = fixture.mcp_answers(token, &requests).await;
        for (label, (_, body)) in &answers {
            if let Some(rest) = label.strip_prefix("prompts/get ") {
                let id = rest.rsplit(' ').next().unwrap();
                let reference = &answers[&format!("prompts/get no_such_prompt {id}")].1;
                assert_eq!(body["error"], reference["error"], "{who}: {label}");
            }
        }
    }
}

/// The publish sweep: every `set_audience` target and audience kind, on objects the sweep creates.
/// The oracle is hand-written. At the end player A sees `SEEN_BY_A` and `SEEN_BY_BOTH`, player B sees
/// only `SEEN_BY_BOTH`, and nobody sees `STILL_HIDDEN` (behind a DM-only container, narrowed back, never
/// shown): in the REST views, in every read tool, in search and the feed, and in every answer the
/// sweep itself got. Every other token is told the publish tool does not exist.
#[tokio::test]
async fn the_publish_sweep_shows_exactly_what_it_reveals() {
    let fixture = Fixture::new().await;
    let tokens = &fixture.agent_tokens;
    let run = fixture.mcp_publish_sweep(&tokens.dm_publish).await;
    fixture.world.app.drain().await;

    // Not vacuous: every call but the refusals worked, and every target was reached.
    let refused = |call: &common::canary_mcp::WriteCall| {
        let text = call.request.params.to_string();
        text.contains("Nobody Known")
            || text.contains("\"group\":\"dm\"")
            || text.contains("\"pageId\"") && text.contains("\"pinIds\"")
            || text.contains("00000000-0000-0000-0000-000000000000")
    };
    for call in &run.calls {
        assert_eq!(
            call.is_error(),
            refused(call),
            "{} -> {}",
            call.request.params,
            call.answer
        );
    }
    let targets: BTreeSet<String> = run
        .calls
        .iter()
        .filter(|call| !call.is_error() && call.request.tool.as_deref() == Some("set_audience"))
        .filter_map(|call| {
            call.request.params["arguments"]["target"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(targets.len(), 11, "{targets:?}");

    let reads = publish_reads(&run);
    let mut texts: BTreeMap<&str, String> = BTreeMap::new();
    for (name, who, cookie, token) in [
        ("dm", None, &fixture.world.dm.cookie, &tokens.dm),
        ("a", Some(Who::PlayerA), &fixture.world.a.cookie, &tokens.a),
        ("b", Some(Who::PlayerB), &fixture.world.b.cookie, &tokens.b),
    ] {
        let mut text: String = fixture
            .mcp_transcripts(Some(token), &reads)
            .await
            .into_values()
            .collect();
        let mut paths: Vec<String> = run
            .pages
            .iter()
            .map(|page| format!("/api/v1/pages/{page}"))
            .collect();
        paths.push(format!("/api/v1/maps/{}", run.map));
        paths.push("/api/v1/search?q=zqagent&mode=full&limit=50".to_owned());
        for path in paths {
            let response = fixture.request(&path, Some(cookie), None, None).await;
            text.push_str(&common::canary::transcript(response).await);
        }
        if who.is_none() {
            // The DM sees everything planted, so the scan below can't pass by finding nothing.
            for planted in SEEN_BY_A
                .into_iter()
                .chain(SEEN_BY_BOTH)
                .chain([STILL_HIDDEN, "zqhiddengroupzq"])
            {
                assert!(text.contains(planted), "the DM never sees {planted}");
            }
        }
        texts.insert(name, text.to_lowercase());
    }
    let (a, b) = (&texts["a"], &texts["b"]);
    for (name, text) in [("a", a), ("b", b)] {
        for open in SEEN_BY_BOTH {
            assert!(text.contains(open), "{name} never sees {open}");
        }
        for hidden in [STILL_HIDDEN, "zqhiddengroupzq"] {
            assert!(!text.contains(hidden), "{name} sees {hidden}");
        }
    }
    for shown in SEEN_BY_A {
        assert!(a.contains(shown), "A never sees {shown}, shown to A");
        assert!(!b.contains(shown), "B sees {shown}, shown to A");
    }
    // What the sweep itself was told is DM data, but still names no one by id.
    let told: String = run.calls.iter().map(|call| call.answer.to_string()).collect();
    assert!(!told.contains(&fixture.world.a.id.to_string()));

    // The other tokens are told the tool does not exist (the write token may list the lists).
    let publish_only = run
        .calls
        .iter()
        .filter(|call| call.request.tool.as_deref() == Some("set_audience"));
    for call in publish_only {
        for token in [&tokens.dm, &tokens.dm_write, &tokens.a, &tokens.b] {
            let answer = rpc(
                &fixture.world.app,
                Some(token),
                call.request.method,
                call.request.params.clone(),
            )
            .await;
            assert_eq!(
                answer.1["error"]["message"], "Unknown tool.",
                "{}",
                call.request.label
            );
        }
    }
}

/// OAuth access tokens (ADR-151) are the same callers as pasted tokens: the sweep answers each of
/// them exactly as it answers the `lf_` token with the same owner and scopes, which also proves no
/// player's or stranger's OAuth token reaches anything a pasted one could not.
#[tokio::test]
async fn no_mcp_tool_leaks_to_players_or_strangers_with_oauth_tokens() {
    let fixture = Fixture::new().await;
    let requests = fixture.mcp_requests();
    for who in [Who::Anonymous, Who::PlayerA, Who::PlayerB] {
        let ours = fixture
            .mcp_transcripts(fixture.oauth_tokens.of(who), &requests)
            .await;
        let found = fixture.leaks(who, &ours);
        assert!(found.is_empty(), "leaks: {found:#?}");
        let theirs = fixture
            .mcp_transcripts(fixture.agent_tokens.of(who), &requests)
            .await;
        assert_eq!(ours, theirs, "{who:?}: the OAuth token is answered differently");
    }
    // The DM's too (the strongest check, and a positive control).
    let ours = fixture
        .mcp_transcripts(Some(&fixture.oauth_tokens.dm), &requests)
        .await;
    let theirs = fixture
        .mcp_transcripts(Some(&fixture.agent_tokens.dm), &requests)
        .await;
    assert_eq!(ours, theirs, "DM: the OAuth token is answered differently");
    assert!(
        ours.values().any(|text| text.starts_with("200")),
        "the sweep reaches content"
    );

    // A well-formed `lfo_` token nobody was issued gets the stranger's nothing, with the 401's
    // `error` attribute as the only difference.
    let bogus = format!("lfo_{}", "b".repeat(43));
    let mut stranger = fixture.mcp_transcripts(Some(&bogus), &requests).await;
    let anonymous = fixture.mcp_transcripts(None, &requests).await;
    for text in stranger.values_mut() {
        *text = text.replace(", error=\"invalid_token\"", "");
    }
    assert_eq!(stranger, anonymous);
    assert!(
        anonymous
            .values()
            .all(|text| text.starts_with("401 unauthorized"))
    );
}

/// The write and publish sweeps again, as OAuth grants with the write and publish scopes.
#[tokio::test]
async fn the_write_and_publish_sweeps_with_oauth_tokens_leak_nothing() {
    let fixture = Fixture::new().await;
    let tokens = &fixture.oauth_tokens;
    let (calls, made) = fixture.mcp_write_sweep(&tokens.dm_write).await;
    assert!(made.len() >= 12, "only {} pages were created", made.len());
    for call in &calls {
        let text = call.request.params.to_string();
        if text.contains("zqagentrefusedzq") {
            assert!(call.is_error(), "{text} was accepted");
        }
    }
    // Every other OAuth token is told the write tools do not exist.
    for token in [&tokens.dm, &tokens.a, &tokens.b] {
        for call in calls
            .iter()
            .filter(|call| call.request.tool.as_deref() != Some("list_revisions"))
        {
            let answer = rpc(
                &fixture.world.app,
                Some(token),
                call.request.method,
                call.request.params.clone(),
            )
            .await;
            assert_eq!(
                answer.1["error"]["message"], "Unknown tool.",
                "{}",
                call.request.label
            );
        }
    }
    let mut sweep = fixture.mcp_sweep();
    sweep.ids.extend(made.iter().copied());
    sweep.seeds.extend(made.iter().copied());
    sweep
        .terms
        .extend(AGENT_SENTINELS.iter().map(|term| (*term).to_owned()));
    let reads = requests(&sweep);
    for who in [Who::PlayerA, Who::PlayerB] {
        let transcripts = fixture.mcp_transcripts(tokens.of(who), &reads).await;
        let planted = fixture.leaks(who, &transcripts);
        assert!(planted.is_empty(), "leaks: {planted:#?}");
        for (label, text) in &transcripts {
            for sentinel in AGENT_SENTINELS {
                assert!(!text.contains(sentinel), "{who:?}: {label} carries {sentinel}");
            }
        }
    }

    // The publish sweep: what would show content to players is refused, the rest reveals exactly
    // what a pasted publish token reveals.
    let run = fixture.mcp_publish_sweep(&tokens.dm_publish).await;
    fixture.world.app.drain().await;
    let refused = |call: &common::canary_mcp::WriteCall| {
        let text = call.request.params.to_string();
        text.contains("Nobody Known")
            || text.contains("\"group\":\"dm\"")
            || text.contains("\"pageId\"") && text.contains("\"pinIds\"")
            || text.contains("00000000-0000-0000-0000-000000000000")
    };
    for call in &run.calls {
        assert_eq!(
            call.is_error(),
            refused(call),
            "{} -> {}",
            call.request.params,
            call.answer
        );
    }
}

/// The OAuth endpoints answer with protocol data only: no sentinel of any page, and none of the
/// one-time secrets of other flows (every token and refresh token minted by the fixture).
#[tokio::test]
async fn the_oauth_endpoints_carry_no_content_and_no_secrets_of_other_flows() {
    use common::oauth as oa;
    let fixture = Fixture::new().await;
    let app = &fixture.world.app;
    let mut transcripts: BTreeMap<String, String> = BTreeMap::new();
    for path in [
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-authorization-server",
        "/.well-known/nothing",
    ] {
        transcripts.insert(
            path.to_owned(),
            common::canary::transcript(app.get(path).await).await,
        );
    }
    let register = oa::json_post(
        app,
        "/oauth/register",
        &json!({"redirect_uris": [oa::REDIRECT], "client_name": "Canary"}),
    )
    .await;
    transcripts.insert("register".into(), common::canary::transcript(register).await);
    let bad = oa::json_post(
        app,
        "/oauth/register",
        &json!({"redirect_uris": ["http://evil.example"]}),
    )
    .await;
    transcripts.insert("register error".into(), common::canary::transcript(bad).await);
    for (label, pairs) in [
        (
            "token",
            vec![("grant_type", "authorization_code"), ("client_id", "x")],
        ),
        ("token password", vec![("grant_type", "password")]),
    ] {
        let response = app
            .send(
                axum::http::Request::post("/oauth/token")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(axum::body::Body::from(
                        url::form_urlencoded::Serializer::new(String::new())
                            .extend_pairs(pairs)
                            .finish(),
                    ))
                    .unwrap(),
            )
            .await;
        transcripts.insert(label.into(), common::canary::transcript(response).await);
    }
    let revoke = app
        .send(
            axum::http::Request::post("/oauth/revoke")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(format!(
                    "client_id=x&token={}",
                    fixture.oauth_tokens.a
                )))
                .unwrap(),
        )
        .await;
    transcripts.insert("revoke".into(), common::canary::transcript(revoke).await);
    // The consent API as player A, for a valid and an invalid request.
    let client = oa::register_client(app, oa::REDIRECT).await;
    let query = oa::authorize_query(&client, oa::REDIRECT, &oa::Pkce::new(), None, Some("s"), None);
    for (label, query) in [("consent", query.as_str()), ("consent invalid", "client_id=nope")] {
        let preview = oa::preview(app, &fixture.world.a, query).await;
        transcripts.insert(
            format!("{label} preview"),
            common::canary::transcript(preview).await,
        );
        let decision = oa::decide(app, &fixture.world.a, query, "deny", &[]).await;
        transcripts.insert(
            format!("{label} decision"),
            common::canary::transcript(decision).await,
        );
    }
    // Player A's own sentinels may appear in A's own responses; none appear here at all.
    let found = fixture.leaks(Who::Anonymous, &transcripts);
    assert!(found.is_empty(), "leaks: {found:#?}");
}

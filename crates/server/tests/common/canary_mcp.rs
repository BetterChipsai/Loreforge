//! The leak canary for the MCP endpoint (ADR-144): the sweep of requests every agent token is
//! tried with, and the machinery to run it against a [`Fixture`] as the DM, each player and a
//! caller without a valid token.
//!
//! The sweep is written out tool by tool, so a tool added to the registry without a line here
//! fails `tests/canary_guard.rs` until someone decides how to plant and probe it.

#![allow(dead_code, clippy::unwrap_used)]

use std::collections::BTreeMap;

use axum::http::StatusCode;
use loreforge_domain::pages::PageKind;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use futures_util::{StreamExt, stream};

use super::canary::{Fixture, transcript};
use super::mcp::{request, rpc, rpc_body};

/// Requests of a sweep in flight at once. They only read, so their order doesn't matter, and the
/// database work of several runs on SQLite's own threads at the same time.
const IN_FLIGHT: usize = 8;

/// One JSON-RPC request of the sweep.
#[derive(Debug, Clone)]
pub struct McpRequest {
    /// Unique and readable: the method, the tool and its arguments.
    pub label: String,
    pub method: &'static str,
    pub params: Value,
    /// The tool a `tools/call` runs.
    pub tool: Option<String>,
}

impl McpRequest {
    fn tool(name: &str, arguments: Value) -> Self {
        Self {
            label: format!("tools/call {name} {arguments}"),
            method: "tools/call",
            params: json!({"name": name, "arguments": arguments}),
            tool: Some(name.to_owned()),
        }
    }

    fn resource(uri: &str) -> Self {
        Self {
            label: format!("resources/read {uri}"),
            method: "resources/read",
            params: json!({"uri": uri}),
            tool: None,
        }
    }

    fn plain(method: &'static str) -> Self {
        Self {
            label: method.to_owned(),
            method,
            params: json!({}),
            tool: None,
        }
    }

    /// The arguments of a tool call.
    pub fn arguments(&self) -> Option<&Map<String, Value>> {
        self.params["arguments"].as_object()
    }

    /// The same call as a DM reading as `player`.
    pub fn viewing_as(&self, player: Uuid) -> Self {
        let mut copy = self.clone();
        copy.params["arguments"]["viewAs"] = json!(player.to_string());
        copy.label = format!("{} viewAs {player}", self.label);
        copy
    }
}

/// What the sweep ranges over: every id a parameter could take, hidden or not, the seed pages that
/// connections are searched between, the universes, and the queries and filters worth trying.
#[derive(Debug, Clone)]
pub struct Sweep {
    pub ids: Vec<Uuid>,
    pub seeds: Vec<Uuid>,
    pub universes: Vec<Uuid>,
    pub terms: Vec<String>,
    /// Values worth trying as `type` and `status` filters.
    pub filters: Vec<String>,
    /// What the write sweep changes (ADR-146).
    pub write: WriteTargets,
}

/// Where the write sweep may write. Agent text is only ever written to DM-only places: pages it
/// creates itself and pages in a DM-only universe. Attempts on visible pages must be refused.
#[derive(Debug, Clone)]
pub struct WriteTargets {
    pub dm_universe: Uuid,
    pub dm_page: Uuid,
    /// A page players can see: the sweep tries to widen it and expects refusals.
    pub open_page: Uuid,
}

/// Text the write sweep puts into the wiki. Everything written lands in DM-only places, so none of
/// it may ever reach a player (the sweep checks every one, in every transcript).
pub const AGENT_SENTINELS: &[&str] = &[
    "zqagenttitlezq",
    "zqagentsummaryzq",
    "zqagentbodyzq",
    "zqagentsecretzq",
    "zqagentnotezq",
    "zqagenttagzq",
    "zqagentfieldzq",
    "zqagentrefusedzq",
    "zqagentlabelzq",
];

const FORMATS: [&str; 2] = ["markdown", "json"];

/// Agent writes need DM tokens that may write; every other token is told the tools do not exist.
const WRITE_TOOL_NAMES: [&str; 10] = [
    "create_page",
    "update_page",
    "set_sheet_fields",
    "set_tags",
    "trash_page",
    "create_relation",
    "update_relation",
    "delete_relation",
    "list_revisions",
    "restore_revision",
];
const EDGE_TYPES: [&str; 4] = ["relation", "mention", "parent", "map"];

/// Every request of the sweep. Each tool is called with every relevant id, in every format.
pub fn requests(sweep: &Sweep) -> Vec<McpRequest> {
    let mut all = vec![
        McpRequest::plain("initialize"),
        McpRequest::plain("tools/list"),
        McpRequest::plain("resources/list"),
        McpRequest::plain("resources/templates/list"),
        McpRequest::tool("whoami", json!({})),
        McpRequest::tool("list_universes", json!({})),
    ];
    for format in FORMATS {
        all.push(McpRequest::tool("whats_new", json!({"format": format})));
        for kind in PageKind::ALL {
            all.push(McpRequest::tool(
                "describe_kind",
                json!({"kind": kind.as_str(), "format": format}),
            ));
        }
    }

    // Everything that takes an id gets every id there is: pages, maps, universes, assets, users,
    // revisions, invites and one that names nothing.
    for id in &sweep.ids {
        let id = id.to_string();
        for format in FORMATS {
            all.push(McpRequest::tool(
                "get_page",
                json!({"pageId": id, "format": format}),
            ));
            all.push(McpRequest::tool(
                "get_map",
                json!({"mapId": id, "format": format}),
            ));
            all.push(McpRequest::tool(
                "get_page_tree",
                json!({"universeId": id, "format": format}),
            ));
            all.push(McpRequest::tool(
                "list_pages",
                json!({"universeId": id, "format": format}),
            ));
            all.push(McpRequest::tool(
                "list_maps",
                json!({"universeId": id, "format": format}),
            ));
            all.push(McpRequest::tool(
                "explore_links",
                json!({"pageId": id, "depth": 3, "limit": 200, "format": format}),
            ));
        }
        all.push(McpRequest::tool(
            "get_page",
            json!({"pageId": id, "sections": ["Overview", "Relations", "Secrets"]}),
        ));
        all.push(McpRequest::tool("explore_links", json!({"pageId": id})));
        // DM tokens may read a page's history; to anyone else the tool does not exist.
        all.push(McpRequest::tool(
            "list_revisions",
            json!({"pageId": id, "limit": 50}),
        ));
        all.push(McpRequest::resource(&format!("loreforge://page/{id}")));
        all.push(McpRequest::resource(&format!("loreforge://map/{id}")));
    }
    for uri in [
        "loreforge://page/not-an-id",
        "loreforge://map/",
        "loreforge://other/1",
        "page/1",
        "",
    ] {
        all.push(McpRequest::resource(uri));
    }

    // Link graphs: from each seed along every kind of edge on its own.
    for seed in &sweep.seeds {
        let seed = seed.to_string();
        for edge in EDGE_TYPES {
            all.push(McpRequest::tool(
                "explore_links",
                json!({"pageId": seed, "depth": 3, "limit": 200, "edgeTypes": [edge]}),
            ));
        }
        all.push(McpRequest::tool(
            "explore_links",
            json!({"pageId": seed, "depth": 1, "limit": 1, "edgeTypes": EDGE_TYPES}),
        ));
    }
    // Connections between every ordered pair of seed pages, as deep as allowed.
    for from in &sweep.seeds {
        for to in &sweep.seeds {
            for format in FORMATS {
                all.push(McpRequest::tool(
                    "find_connection",
                    json!({"fromPageId": from.to_string(), "toPageId": to.to_string(),
                           "maxDepth": 4, "format": format}),
                ));
            }
            all.push(McpRequest::tool(
                "find_connection",
                json!({"fromPageId": from.to_string(), "toPageId": to.to_string(),
                       "maxDepth": 2, "edgeTypes": EDGE_TYPES}),
            ));
            all.push(McpRequest::tool(
                "find_connection",
                json!({"fromPageId": from.to_string(), "toPageId": to.to_string(),
                       "edgeTypes": ["relation"]}),
            ));
        }
    }

    // Filtered lists of every universe: every kind, every planted type or status, and tags.
    for universe in &sweep.universes {
        let universe = universe.to_string();
        for kind in PageKind::ALL {
            all.push(McpRequest::tool(
                "list_pages",
                json!({"universeId": universe, "kind": kind.as_str()}),
            ));
        }
        for value in &sweep.filters {
            all.push(McpRequest::tool(
                "list_pages",
                json!({"universeId": universe, "type": value}),
            ));
            all.push(McpRequest::tool(
                "list_pages",
                json!({"universeId": universe, "status": value, "format": "json"}),
            ));
        }
        for tag in ["lore", "zqdmtagzq", "zqsharedtagzq", "no such tag"] {
            all.push(McpRequest::tool(
                "list_pages",
                json!({"universeId": universe, "tag": tag}),
            ));
        }
        for term in ["zq", "a", ""] {
            for mode in ["titles", "full"] {
                all.push(McpRequest::tool(
                    "search",
                    json!({"query": term, "mode": mode, "universeId": universe, "kind": "generic", "limit": 50}),
                ));
            }
        }
    }

    // Search with every query, as a title search and as a full-text one, once the derive queue
    // has run.
    for term in &sweep.terms {
        for mode in ["titles", "full"] {
            all.push(McpRequest::tool(
                "search",
                json!({"query": term, "mode": mode, "limit": 50}),
            ));
        }
        all.push(McpRequest::tool("search", json!({"query": term, "limit": 1})));
    }
    for kind in PageKind::ALL {
        all.push(McpRequest::tool(
            "search",
            json!({"query": "zq", "mode": "full", "kind": kind.as_str()}),
        ));
    }
    // The model's mistakes: wrong ids, wrong types, unknown tools, unknown arguments.
    for (name, arguments) in [
        ("get_page", json!({"pageId": "not-an-id"})),
        ("get_page", json!({})),
        ("get_map", json!({"mapId": 5})),
        ("search", json!({"query": "zq", "limit": 0})),
        ("search", json!({"query": "zq", "universeId": "x"})),
        (
            "explore_links",
            json!({"pageId": Uuid::nil().to_string(), "depth": 9}),
        ),
        ("whoami", json!({"extra": true})),
        ("not_a_tool", json!({})),
        ("delete_page", json!({})),
        (
            "list_revisions",
            json!({"pageId": Uuid::nil().to_string(), "limit": 0}),
        ),
    ] {
        all.push(McpRequest::tool(name, arguments));
    }
    // Write tools are offered to no token this sweep uses: each is the same unknown tool.
    for name in WRITE_TOOL_NAMES {
        all.push(McpRequest::tool(
            name,
            json!({"pageId": sweep.write.open_page.to_string(), "version": 1}),
        ));
    }
    all
}

impl Fixture {
    /// What the sweep ranges over in this world.
    pub fn mcp_sweep(&self) -> Sweep {
        let ids = &self.ids;
        let mut seeds = vec![
            ids.page_open,
            ids.page_dm,
            ids.page_a,
            ids.page_child,
            ids.page_trashed,
            ids.page_in_dm_universe,
            ids.page_in_a_universe,
            ids.unknown,
        ];
        seeds.extend(ids.session_pages.iter().copied());
        Sweep {
            ids: self.all_ids(),
            seeds,
            universes: vec![ids.universe_open, ids.universe_a, ids.universe_dm, ids.unknown],
            terms: self.search_terms().into_iter().collect(),
            filters: self.filter_queries.clone(),
            write: WriteTargets {
                dm_universe: ids.universe_dm,
                dm_page: ids.page_dm,
                open_page: ids.page_open,
            },
        }
    }

    pub fn mcp_requests(&self) -> Vec<McpRequest> {
        requests(&self.mcp_sweep())
    }

    /// The transcript (status line, headers and body, lowercased) of every request as the holder
    /// of `token`.
    pub async fn mcp_transcripts(
        &self,
        token: Option<&str>,
        requests: &[McpRequest],
    ) -> BTreeMap<String, String> {
        stream::iter(requests)
            .map(|call| async move {
                let response = self
                    .world
                    .app
                    .send(request(token, &rpc_body(call.method, call.params.clone())))
                    .await;
                (call.label.clone(), transcript(response).await)
            })
            .buffer_unordered(IN_FLIGHT)
            .collect()
            .await
    }

    /// The JSON-RPC answer to every request as the holder of `token`.
    pub async fn mcp_answers(
        &self,
        token: &str,
        requests: &[McpRequest],
    ) -> BTreeMap<String, (StatusCode, Value)> {
        stream::iter(requests)
            .map(|call| async move {
                let answer = rpc(&self.world.app, Some(token), call.method, call.params.clone()).await;
                (call.label.clone(), answer)
            })
            .buffer_unordered(IN_FLIGHT)
            .collect()
            .await
    }
}

/// A placeholder in a write call: the id of the page the sweep last created of that kind
/// (`$generic`, `$site`, ...), of its child page (`$child`), of the last relation it created
/// (`$relation`) or the oldest revision of such a page (`$revision:generic`).
const NO_ID: &str = "00000000-0000-0000-0000-000000000000";

/// The write sweep: every write tool with every argument and every option, with agent sentinels in
/// every text. Calls run one after the other (`Fixture::mcp_write_sweep`) because they depend on
/// each other: a `version` of -1 is replaced by the current one, placeholders by created ids.
pub fn write_requests(sweep: &Sweep) -> Vec<McpRequest> {
    let write = &sweep.write;
    let (universe, dm_page, open_page) = (
        write.dm_universe.to_string(),
        write.dm_page.to_string(),
        write.open_page.to_string(),
    );
    let doc = |text: &str| json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]});
    let body = "zqagentbodyzq prose with a [[Label|page:00000000-0000-0000-0000-000000000000]] link.\n\n:::secret{audience=\"dm\" label=\"zqagentlabelzq\"}\nzqagentsecretzq\n:::\n";
    let mut all = Vec::new();

    // Creates: every kind, in both formats; a child page; everything starts DM-only.
    for kind in PageKind::ALL {
        for format in FORMATS {
            all.push(McpRequest::tool(
                "create_page",
                json!({"universeId": universe, "kind": kind.as_str(),
                       "title": format!("zqagenttitlezq {} {format}", kind.as_str()),
                       "summary": "zqagentsummaryzq", "body": body,
                       "tags": ["zqagenttagzq"], "format": format}),
            ));
        }
    }
    all.push(McpRequest::tool(
        "create_page",
        json!({"universeId": universe, "kind": "generic", "title": "zqagenttitlezq child",
               "parentId": "$generic", "bodyJson": doc("zqagentbodyzq json")}),
    ));
    all.push(McpRequest::tool(
        "create_page",
        json!({"universeId": universe, "kind": "site", "title": "zqagenttitlezq sheeted",
               "sheetFields": [
                   {"group": "quickFacts", "field": "population", "value": "zqagentfieldzq"},
                   {"group": "common", "field": "history", "value": body}]}),
    ));
    // Content that would show itself to players is refused, and nothing is created.
    for refused in [
        ":::secret{audience=\"all players\"}\nzqagentrefusedzq\n:::",
        ":::secret{audience=\"players: Player A\"}\nzqagentrefusedzq\n:::",
        ":::secret{audience=\"players: Nobody Known\"}\nzqagentrefusedzq\n:::",
    ] {
        all.push(McpRequest::tool(
            "create_page",
            json!({"universeId": universe, "kind": "generic", "title": "zqagentrefusedzq", "body": refused}),
        ));
    }

    // Updates: the agent's own pages and a hidden fixture page; refused on a visible one.
    for format in FORMATS {
        all.push(McpRequest::tool(
            "update_page",
            json!({"pageId": "$generic", "version": -1, "title": "zqagenttitlezq renamed",
                   "summary": "zqagentsummaryzq again", "body": body, "format": format}),
        ));
    }
    all.push(McpRequest::tool(
        "update_page",
        json!({"pageId": "$generic", "version": -1, "bodyJson": doc("zqagentbodyzq exact"), "summary": null}),
    ));
    all.push(McpRequest::tool(
        "update_page",
        json!({"pageId": "$child", "version": -1, "parentId": "$region"}),
    ));
    all.push(McpRequest::tool(
        "update_page",
        json!({"pageId": "$child", "version": -1, "parentId": null}),
    ));
    all.push(McpRequest::tool(
        "update_page",
        json!({"pageId": dm_page, "version": -1, "body": body}),
    ));
    all.push(McpRequest::tool(
        "update_page",
        json!({"pageId": open_page, "version": -1,
               "body": ":::secret{audience=\"all players\"}\nzqagentrefusedzq\n:::"}),
    ));

    // Sheets and tags.
    for format in FORMATS {
        all.push(McpRequest::tool(
            "set_sheet_fields",
            json!({"pageId": "$site", "version": -1, "format": format, "fields": [
                {"group": "quickFacts", "field": "population", "value": "zqagentfieldzq"},
                {"group": "common", "field": "history", "value": body},
                {"group": "dm", "field": "dmNotes", "value": {"json": doc("zqagentfieldzq notes")}}]}),
        ));
    }
    all.push(McpRequest::tool(
        "set_sheet_fields",
        json!({"pageId": "$site", "version": -1, "fields": [
            {"group": "quickFacts", "field": "population", "value": null},
            {"group": "common", "field": "history"}]}),
    ));
    for format in FORMATS {
        all.push(McpRequest::tool(
            "set_tags",
            json!({"pageId": "$generic", "version": -1, "add": ["zqagenttagzq two"], "remove": ["zqagenttagzq"], "format": format}),
        ));
    }
    all.push(McpRequest::tool(
        "set_tags",
        json!({"pageId": "$generic", "version": -1, "set": ["zqagenttagzq", "lore"]}),
    ));
    all.push(McpRequest::tool(
        "set_tags",
        json!({"pageId": open_page, "version": -1, "add": ["lore", "zqagenttagzq"]}),
    ));

    // Relations: every kind, with every argument; most are refused by the shape rules.
    for meta in loreforge_domain::relations::CATALOGUE {
        let kind = serde_json::to_value(meta.kind).unwrap();
        // Only custom relations carry labels of their own.
        let custom = meta.kind == loreforge_domain::relations::RelationKind::Custom;
        let mut create = json!({"sourcePageId": "$character", "targetPageId": "$generic", "kind": kind,
                   "descriptor": "zqagentnotezq", "attitudeForward": 2, "attitudeBackward": -1,
                   "since": {"sortKey": 1, "display": "zqagentnotezq since"},
                   "until": {"sortKey": 9, "display": "zqagentnotezq until"},
                   "notes": {"nicknames": "zqagentnotezq", "reason": "zqagentnotezq",
                             "commonalities": "zqagentnotezq", "acquaintances": "zqagentnotezq",
                             "legalStatus": "zqagentnotezq", "sharedSecrets": "zqagentnotezq"}});
        let mut update = json!({"relationId": "$relation", "version": -1, "kind": kind,
                   "sourcePageId": "$character", "descriptor": "zqagentnotezq", "attitudeForward": 1,
                   "attitudeBackward": null,
                   "since": {"sortKey": 2, "display": "zqagentnotezq since"}, "until": null,
                   "notes": {"reason": "zqagentnotezq", "sharedSecrets": null}});
        if custom {
            create["customLabel"] = json!("zqagentlabelzq");
            create["customInverse"] = json!("zqagentlabelzq back");
            update["customLabel"] = json!("zqagentlabelzq");
            update["customInverse"] = json!(null);
        }
        all.push(McpRequest::tool("create_relation", create));
        all.push(McpRequest::tool("update_relation", update));
    }
    all.push(McpRequest::tool(
        "delete_relation",
        json!({"relationId": "$relation", "version": -1}),
    ));
    all.push(McpRequest::tool(
        "delete_relation",
        json!({"relationId": "$relation"}),
    ));

    // History and restores.
    all.push(McpRequest::tool(
        "list_revisions",
        json!({"pageId": "$generic", "limit": 5}),
    ));
    all.push(McpRequest::tool("list_revisions", json!({"pageId": dm_page})));
    for format in FORMATS {
        for confirm in [false, true] {
            all.push(McpRequest::tool(
                "restore_revision",
                json!({"pageId": "$generic", "revisionId": "$revision:generic", "version": -1,
                       "confirmWidening": confirm, "format": format}),
            ));
        }
    }
    all.push(McpRequest::tool(
        "restore_revision",
        json!({"pageId": open_page, "revisionId": NO_ID, "version": -1}),
    ));

    // Trash last.
    all.push(McpRequest::tool("trash_page", json!({"pageId": "$sessionLog"})));
    all.push(McpRequest::tool("trash_page", json!({"pageId": "$region"})));
    all.push(McpRequest::tool("trash_page", json!({"pageId": NO_ID})));
    all
}

/// One call of the write sweep and what came back.
#[derive(Debug)]
pub struct WriteCall {
    pub request: McpRequest,
    pub status: StatusCode,
    pub answer: Value,
}

impl WriteCall {
    pub fn is_error(&self) -> bool {
        self.answer.get("error").is_some() || self.answer["result"]["isError"] == json!(true)
    }
}

fn fill(value: &mut Value, created: &BTreeMap<String, String>) {
    match value {
        Value::String(text) if text.starts_with('$') => {
            if let Some(id) = created.get(text.as_str()) {
                *text = id.clone();
            } else if !text.contains(' ') && text.len() < 32 {
                *text = NO_ID.to_owned();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| fill(item, created)),
        Value::Object(map) => map.values_mut().for_each(|item| fill(item, created)),
        _ => {}
    }
}

impl Fixture {
    /// Runs the write sweep as the holder of `token`, one call at a time, and returns every call
    /// with its answer and the ids of the pages and relations it created.
    pub async fn mcp_write_sweep(&self, token: &str) -> (Vec<WriteCall>, Vec<Uuid>) {
        let pool = &self.world.app.db.reader;
        let mut created: BTreeMap<String, String> = BTreeMap::new();
        let mut made = Vec::new();
        let mut calls = Vec::new();
        for request in write_requests(&self.mcp_sweep()) {
            let mut request = request;
            let tool = request.tool.clone().unwrap();
            // Revisions of a created page: the oldest one.
            if let Some(Value::String(text)) = request.params["arguments"].get("revisionId").cloned()
                && let Some(kind) = text.strip_prefix("$revision:")
                && let Some(page) = created.get(&format!("${kind}"))
            {
                let page: Uuid = page.parse().unwrap();
                let revision: Option<Uuid> =
                    sqlx::query_scalar("SELECT id FROM page_revisions WHERE page_id = ? ORDER BY id LIMIT 1")
                        .bind(page)
                        .fetch_optional(pool)
                        .await
                        .unwrap();
                created.insert(
                    text.clone(),
                    revision.map_or(NO_ID.to_owned(), |id| id.to_string()),
                );
            }
            fill(&mut request.params["arguments"], &created);
            if request.params["arguments"]["version"] == json!(-1) {
                let arguments = &request.params["arguments"];
                let current: Option<i64> = if let Some(id) = arguments["pageId"].as_str() {
                    sqlx::query_scalar("SELECT version FROM pages WHERE id = ?")
                        .bind(id.parse::<Uuid>().unwrap())
                        .fetch_optional(pool)
                        .await
                        .unwrap()
                } else if let Some(id) = arguments["relationId"].as_str() {
                    sqlx::query_scalar("SELECT version FROM relations WHERE id = ?")
                        .bind(id.parse::<Uuid>().unwrap())
                        .fetch_optional(pool)
                        .await
                        .unwrap()
                } else {
                    None
                };
                request.params["arguments"]["version"] = json!(current.unwrap_or(1));
            }
            let (status, answer) = rpc(
                &self.world.app,
                Some(token),
                request.method,
                request.params.clone(),
            )
            .await;
            let id = answer["result"]["structuredContent"]["id"]
                .as_str()
                .filter(|_| answer["result"]["isError"] != json!(true))
                .map(str::to_owned);
            if let Some(id) = id {
                let arguments = &request.params["arguments"];
                match tool.as_str() {
                    "create_page" => {
                        let key = if arguments.get("parentId").is_some() {
                            "$child".to_owned()
                        } else {
                            format!("${}", arguments["kind"].as_str().unwrap())
                        };
                        created.insert(key, id.clone());
                        made.push(id.parse().unwrap());
                    }
                    "create_relation" => {
                        created.insert("$relation".to_owned(), id);
                    }
                    _ => {}
                }
            }
            calls.push(WriteCall {
                request,
                status,
                answer,
            });
        }
        (calls, made)
    }
}

impl Fixture {
    /// Every prompt request the prompt sweep makes: the list, and each prompt (and a name that
    /// does not exist) with every argument it takes set to each id the fixture knows.
    pub fn prompt_requests(&self) -> Vec<McpRequest> {
        let mut all = vec![McpRequest::plain("prompts/list")];
        let mut names: Vec<&str> = loreforge_server::agent::prompts::prompt_defs()
            .iter()
            .map(|def| def.name)
            .collect();
        names.push("no_such_prompt");
        for name in names {
            let defs = loreforge_server::agent::prompts::prompt_defs();
            let args = defs
                .iter()
                .find(|def| def.name == name)
                .map_or(&[][..], |def| def.arguments);
            for id in self.all_ids() {
                let arguments: Map<String, Value> = args
                    .iter()
                    .map(|arg| (arg.name.to_owned(), Value::String(id.to_string())))
                    .collect();
                all.push(McpRequest {
                    label: format!("prompts/get {name} {id}"),
                    method: "prompts/get",
                    params: json!({"name": name, "arguments": arguments}),
                    tool: None,
                });
            }
        }
        all
    }
}

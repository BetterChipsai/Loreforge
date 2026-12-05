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
}

const FORMATS: [&str; 2] = ["markdown", "json"];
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
    ] {
        all.push(McpRequest::tool(name, arguments));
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

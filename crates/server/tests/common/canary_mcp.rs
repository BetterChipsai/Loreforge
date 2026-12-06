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
    "zqagentpinzq",
    "zqagentareazq",
    "zqagentpindesczq",
];

const FORMATS: [&str; 2] = ["markdown", "json"];

/// Agent writes need DM tokens that may write; every other token is told the tools do not exist.
const WRITE_TOOL_NAMES: [&str; 16] = [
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
    "create_pin",
    "update_pin",
    "create_area",
    "update_area",
    "list_still_hidden",
    "set_audience",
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

    // Map tools (ADR-148). Everything they add is DM-only; parts players can see are refused.
    let pin_description = "zqagentpindesczq with **bold**, *italic*, [a link](https://example.com) and [[zqagentlabelzq|page:$PAGE]].".replace("$PAGE", &dm_page);
    for (index, icon) in loreforge_domain::maps::PinIcon::ALL.iter().enumerate() {
        let mut args = json!({"mapId": "$dmmap", "x": 10 + index, "y": 20, "label": format!("zqagentpinzq {}", icon.key()), "icon": icon.key()});
        if index == 0 {
            args["showLabel"] = json!(false);
            args["description"] = json!(pin_description);
            args["link"] = json!({"page": dm_page});
            args["floorId"] = json!("$floor");
            args["groupId"] = json!("$dmgroup");
        }
        all.push(McpRequest::tool("create_pin", args));
    }
    for color in loreforge_domain::maps::PinColor::ALL {
        all.push(McpRequest::tool(
            "create_pin",
            json!({"mapId": "$dmmap", "x": 5, "y": 5, "label": format!("zqagentpinzq {}", color.key()), "color": color.key(),
                   "showLabel": true, "description": {"json": doc("zqagentpindesczq json")}, "link": {"map": "$openmap"}}),
        ));
    }
    // Refused: bad descriptions, positions, references and a map without an image.
    for (extra, label) in [
        (json!({"description": "## zqagentpindesczq heading"}), "heading"),
        (
            json!({"description": ":::secret{audience=\"all players\"}\nzqagentpindesczq\n:::"}),
            "secret",
        ),
        (json!({"x": 100000}), "off the map"),
        (json!({"floorId": "$overlay"}), "overlay"),
        (json!({"groupId": NO_ID}), "no group"),
        (json!({"link": {"page": NO_ID}}), "no page"),
        (json!({"mapId": "$barrenmap"}), "no image"),
        (json!({"mapId": NO_ID}), "no map"),
    ] {
        let mut args =
            json!({"mapId": "$dmmap", "x": 5, "y": 5, "label": format!("zqagentpinzq refused {label}")});
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        all.push(McpRequest::tool("create_pin", args));
    }
    all.push(McpRequest::tool(
        "create_pin",
        json!({"mapId": "$openmap", "x": 40, "y": 40, "label": "zqagentpinzq in an open group", "groupId": "$opengroup"}),
    ));
    all.push(McpRequest::tool(
        "create_pin",
        json!({"mapId": "$dmmap", "x": 30, "y": 30, "label": "zqagentpinzq last"}),
    ));
    for shape in [
        json!({"kind": "polygon", "points": [{"x": 1, "y": 1}, {"x": 60, "y": 1}, {"x": 30, "y": 50}]}),
        json!({"kind": "rectangle", "x": 5, "y": 5, "width": 30, "height": 20}),
        json!({"kind": "circle", "x": 100, "y": 100, "radius": 15}),
    ] {
        all.push(McpRequest::tool(
            "create_area",
            json!({"mapId": "$dmmap", "shape": shape, "label": "zqagentareazq shape", "showLabel": false,
                   "description": pin_description, "link": {"page": dm_page}, "floorId": "$floor", "groupId": "$dmgroup"}),
        ));
    }
    for color in loreforge_domain::maps::PinColor::ALL {
        all.push(McpRequest::tool(
            "create_area",
            json!({"mapId": "$openmap", "shape": {"kind": "circle", "x": 200, "y": 100, "radius": 9},
                   "label": format!("zqagentareazq {}", color.key()), "color": color.key(), "groupId": "$opengroup"}),
        ));
    }
    all.push(McpRequest::tool(
        "create_area",
        json!({"mapId": "$dmmap", "label": "zqagentareazq refused",
               "shape": {"kind": "polygon", "points": [{"x": 1, "y": 1}, {"x": 2, "y": 2}]}}),
    ));
    all.push(McpRequest::tool(
        "create_area",
        json!({"mapId": "$barrenmap", "label": "zqagentareazq no image",
               "shape": {"kind": "circle", "x": 5, "y": 5, "radius": 2}}),
    ));
    all.push(McpRequest::tool(
        "create_area",
        json!({"mapId": "$dmmap", "label": "zqagentareazq last",
               "shape": {"kind": "circle", "x": 150, "y": 150, "radius": 10}}),
    ));
    // Updates: the agent's own DM-only parts.
    for icon in loreforge_domain::maps::PinIcon::ALL {
        all.push(McpRequest::tool(
            "update_pin",
            json!({"pinId": "$pin", "icon": icon.key()}),
        ));
    }
    for color in loreforge_domain::maps::PinColor::ALL {
        all.push(McpRequest::tool(
            "update_pin",
            json!({"pinId": "$pin", "color": color.key()}),
        ));
        all.push(McpRequest::tool(
            "update_area",
            json!({"areaId": "$area", "color": color.key()}),
        ));
    }
    all.push(McpRequest::tool(
        "update_pin",
        json!({"pinId": "$pin", "x": 12, "y": 14, "label": "zqagentpinzq moved", "showLabel": false,
               "description": pin_description, "link": {"page": dm_page}, "floorId": "$floor", "groupId": "$dmgroup"}),
    ));
    all.push(McpRequest::tool(
        "update_pin",
        json!({"pinId": "$pin", "icon": null, "color": null, "description": null, "link": null, "floorId": null, "groupId": null}),
    ));
    all.push(McpRequest::tool("update_pin", json!({"pinId": "$pin"})));
    all.push(McpRequest::tool(
        "update_pin",
        json!({"pinId": "$pin", "x": -3, "label": "zqagentpinzq off"}),
    ));
    all.push(McpRequest::tool(
        "update_area",
        json!({"areaId": "$area", "shape": {"kind": "rectangle", "x": 2, "y": 2, "width": 10, "height": 10},
               "label": "zqagentareazq moved", "showLabel": true, "description": pin_description,
               "link": {"map": "$openmap"}, "floorId": "$floor", "groupId": "$dmgroup"}),
    ));
    all.push(McpRequest::tool(
        "update_area",
        json!({"areaId": "$area", "color": null, "description": null, "link": null, "floorId": null, "groupId": null}),
    ));
    all.push(McpRequest::tool(
        "update_area",
        json!({"areaId": "$area", "shape": {"kind": "polygon", "points": [{"x": 1, "y": 1}]}}),
    ));
    // Parts players see can't be changed, or moved to where they would be shown.
    for args in [
        json!({"pinId": "$openpin", "label": "zqagentrefusedzq"}),
        json!({"pinId": "$openpin", "x": 77}),
        json!({"pinId": "$openpin", "description": "zqagentrefusedzq"}),
        json!({"pinId": "$openpin", "icon": null, "groupId": "$openheldgroup"}),
        json!({"pinId": "$heldpin", "label": "zqagentrefusedzq", "groupId": "$opengroup"}),
    ] {
        all.push(McpRequest::tool("update_pin", args));
    }
    for args in [
        json!({"areaId": "$openarea", "label": "zqagentrefusedzq"}),
        json!({"areaId": "$openarea", "shape": {"kind": "circle", "x": 60, "y": 60, "radius": 5}}),
        json!({"areaId": "$openarea", "color": null, "groupId": "$openheldgroup"}),
    ] {
        all.push(McpRequest::tool("update_area", args));
    }
    all.push(McpRequest::tool(
        "update_pin",
        json!({"pinId": NO_ID, "label": "zqagentpinzq"}),
    ));
    all.push(McpRequest::tool(
        "update_area",
        json!({"areaId": NO_ID, "label": "zqagentareazq"}),
    ));

    // The still-hidden lists: a page, a map that is not there, both formats.
    for format in FORMATS {
        all.push(McpRequest::tool(
            "list_still_hidden",
            json!({"pageId": "$generic", "format": format}),
        ));
        all.push(McpRequest::tool(
            "list_still_hidden",
            json!({"mapId": "$map", "format": format}),
        ));
    }
    all.push(McpRequest::tool("list_still_hidden", json!({"pageId": dm_page})));
    all.push(McpRequest::tool(
        "list_still_hidden",
        json!({"pageId": open_page}),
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

/// The maps the map tools of the write sweep work on, with the ids behind the sweep's placeholders:
/// `$dmmap` (DM-only, with a DM-only group `$dmgroup`, a floor and an overlay), `$openmap` (players
/// see it, `$openpin` and `$openarea`; `$heldpin` is shown but sits in the DM-only `$openheldgroup`;
/// `$opengroup` is shown) and `$barrenmap` (no image).
async fn map_fixture_ids(world: &super::World, universe: Uuid) -> Vec<(&'static str, Uuid)> {
    use super::{dm_only, everyone};
    let dm_map = world.map(universe, "zqdmmapzq", dm_only()).await;
    world.map_image(dm_map, 300, 200, 11).await;
    let dm_group = world
        .map_part(dm_map, "groups", json!({"name": "zqdmgroupzq"}))
        .await;
    let floor = world
        .map_part(dm_map, "layers", json!({"kind": "floor", "name": "zqfloorzq"}))
        .await;
    let overlay = world
        .map_part(
            dm_map,
            "layers",
            json!({"kind": "overlay", "name": "zqoverlayzq"}),
        )
        .await;
    let open_map = world.map(universe, "zqopenmapzq", everyone()).await;
    world.map_image(open_map, 300, 200, 12).await;
    let open_group = world
        .map_part(
            open_map,
            "groups",
            json!({"name": "zqopengroupzq", "audience": everyone()}),
        )
        .await;
    let held_group = world
        .map_part(open_map, "groups", json!({"name": "zqheldgroupzq"}))
        .await;
    let open_pin = world
        .map_part(
            open_map,
            "pins",
            json!({"x": 20, "y": 20, "label": "zqopenpinzq", "audience": everyone()}),
        )
        .await;
    let held_pin = world
        .map_part(
            open_map,
            "pins",
            json!({"x": 25, "y": 25, "label": "zqheldpinzq", "audience": everyone(), "groupId": held_group}),
        )
        .await;
    let open_area = world
        .map_part(
            open_map,
            "areas",
            json!({"shape": {"kind": "circle", "x": 80, "y": 80, "radius": 9}, "label": "zqopenareazq", "audience": everyone()}),
        )
        .await;
    let barren = world.map(universe, "zqbarrenmapzq", dm_only()).await;
    vec![
        ("$dmmap", dm_map),
        ("$dmgroup", dm_group),
        ("$floor", floor),
        ("$overlay", overlay),
        ("$openmap", open_map),
        ("$opengroup", open_group),
        ("$openheldgroup", held_group),
        ("$openpin", open_pin),
        ("$heldpin", held_pin),
        ("$openarea", open_area),
        ("$barrenmap", barren),
    ]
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
        let maps = self.mcp_write_maps().await;
        self.mcp_write_sweep_on(token, &maps).await
    }

    /// Creates the maps the map tools of the write sweep work on (see `map_fixture_ids`). Call it
    /// before a "before" snapshot of what players see, and pass it to `mcp_write_sweep_on`.
    pub async fn mcp_write_maps(&self) -> Vec<(&'static str, Uuid)> {
        map_fixture_ids(&self.world, self.ids.universe_open).await
    }

    /// The write sweep on maps made by `mcp_write_maps`.
    pub async fn mcp_write_sweep_on(
        &self,
        token: &str,
        maps: &[(&'static str, Uuid)],
    ) -> (Vec<WriteCall>, Vec<Uuid>) {
        let pool = &self.world.app.db.reader;
        let mut created: BTreeMap<String, String> = BTreeMap::new();
        let mut made = Vec::new();
        let mut calls = Vec::new();
        // The maps the map tools work on: a DM-only one the agent may fill, an open one with parts
        // players see (and one held back by a DM-only group), and one with no image.
        for (key, id) in maps {
            created.insert((*key).to_owned(), id.to_string());
            made.push(*id);
        }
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
                    "create_pin" if arguments["mapId"] == created["$dmmap"] => {
                        created.insert("$pin".to_owned(), id);
                    }
                    "create_area" if arguments["mapId"] == created["$dmmap"] => {
                        created.insert("$area".to_owned(), id);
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

// ---- the publish sweep (ADR-148) -------------------------------------------------------------

/// Text the publish sweep plants, one sentinel per object it reveals so that a target whose
/// write silently did nothing is caught: each of `SEEN_BY_A` ends up visible to player A only,
/// each of `SEEN_BY_BOTH` to both players, and `STILL_HIDDEN` to nobody: it sits behind a DM-only
/// container, is narrowed back or is never shown.
pub const R_PAGE: &str = "zqagentrpagezq";
pub const R_BLOCK: &str = "zqagentrblockzq";
pub const R_NOTE: &str = "zqagentrnotezq";
pub const R_AREA: &str = "zqagentrareazq";
pub const R_MAPBLOCK: &str = "zqagentrmapblockzq";
pub const SEEN_BY_A: [&str; 5] = [R_PAGE, R_BLOCK, R_NOTE, R_AREA, R_MAPBLOCK];
pub const O_MAP: &str = "zqagentomapzq";
pub const O_GROUP: &str = "zqagentogroupzq";
pub const O_LAYER: &str = "zqagentolayerzq";
pub const O_PIN: &str = "zqagentopinzq";
pub const O_RELATION: &str = "zqagentorelationzq";
pub const O_FIELD: &str = "zqagentofieldzq";
pub const SEEN_BY_BOTH: [&str; 6] = [O_MAP, O_GROUP, O_LAYER, O_PIN, O_RELATION, O_FIELD];
pub const STILL_HIDDEN: &str = "zqagentstillzq";

/// Every `set_audience` target, every audience kind and `inherit`, in an order where each call
/// builds on the last (`Fixture::mcp_publish_sweep` creates the objects behind the placeholders).
/// Ends with what each person may see: see `SEEN_BY_A`, `SEEN_BY_BOTH` and `STILL_HIDDEN`.
pub fn publish_requests() -> Vec<McpRequest> {
    let a = json!({"kind": "players", "players": ["Player A"]});
    let by_username = json!({"kind": "players", "players": ["PLAYER-A"]});
    let all = json!({"kind": "allPlayers"});
    let dm = json!({"kind": "dm"});
    let set = |args: Value| McpRequest::tool("set_audience", args);
    let mut calls = vec![
        // Refused before anything is written: unknown names, a foreign id, the DM group.
        set(json!({"target": "page", "pageId": "$gate", "version": -1,
                   "audience": {"kind": "players", "players": ["Nobody Known zqagentstillzq"]}})),
        set(json!({"target": "pin", "pinIds": ["$pin"], "pageId": "$gate", "audience": all})),
        set(json!({"target": "section", "pageId": "$char", "version": -1, "group": "dm", "audience": all})),
        set(
            json!({"target": "field", "pageId": "$char", "version": -1, "group": "dm", "field": "secrets", "audience": all}),
        ),
        // A page: shown to A, to everyone, back to nobody, then to A for good.
        set(json!({"target": "page", "pageId": "$gate", "version": -1, "audience": a})),
        set(json!({"target": "page", "pageId": "$gate", "version": -1, "audience": all})),
        set(json!({"target": "page", "pageId": "$gate", "version": -1, "audience": dm})),
        set(json!({"target": "page", "pageId": "$gate", "version": -1, "audience": by_username})),
        // Its secret blocks: one shown and hidden again, one left shown to A.
        set(
            json!({"target": "secretBlock", "pageId": "$gate", "version": -1, "secretBlockId": "$block1", "audience": a}),
        ),
        set(
            json!({"target": "secretBlock", "pageId": "$gate", "version": -1, "secretBlockId": "$block1", "audience": dm}),
        ),
        set(
            json!({"target": "secretBlock", "pageId": "$gate", "version": -1, "secretBlockId": "$block2", "audience": a}),
        ),
        // A sheet: a field shown inside a DM-only section stays hidden; the section is shown; a
        // field is hidden and made to follow its section again.
        set(
            json!({"target": "field", "pageId": "$char", "version": -1, "group": "personality",
                   "field": "motivation", "audience": all}),
        ),
        set(
            json!({"target": "section", "pageId": "$char", "version": -1, "group": "appearance", "audience": all}),
        ),
        set(
            json!({"target": "field", "pageId": "$char", "version": -1, "group": "appearance",
                   "field": "physicalCondition", "audience": dm}),
        ),
        set(
            json!({"target": "field", "pageId": "$char", "version": -1, "group": "appearance",
                   "field": "physicalCondition", "inherit": true}),
        ),
        set(
            json!({"target": "section", "pageId": "$char", "version": -1, "group": "appearance", "inherit": true}),
        ),
        set(
            json!({"target": "secretBlock", "pageId": "$char", "version": -1, "secretBlockId": "$fieldblock", "audience": all}),
        ),
        set(
            json!({"target": "secretBlock", "pageId": "$char", "version": -1, "secretBlockId": "$fieldblock", "audience": dm}),
        ),
        // A relation and its notes.
        set(json!({"target": "relation", "relationId": "$rel", "version": -1, "audience": all})),
        set(
            json!({"target": "relationNote", "relationId": "$rel", "version": -1, "note": "reason", "audience": a}),
        ),
        set(
            json!({"target": "relationNote", "relationId": "$rel", "version": -1, "note": "sharedSecrets", "audience": dm}),
        ),
        // A map: what sits behind a DM-only container stays hidden until the container is shown.
        set(json!({"target": "pin", "pinIds": ["$pin2"], "audience": all})),
        set(json!({"target": "pin", "pinIds": ["$pin", "$pin3"], "audience": all})),
        set(json!({"target": "pin", "pinIds": ["$pin3"], "audience": dm})),
        set(json!({"target": "pin", "pinIds": ["$pin", "$nopin"], "audience": dm})),
        set(json!({"target": "area", "areaIds": ["$area"], "audience": a})),
        set(json!({"target": "pinGroup", "pinGroupId": "$group", "audience": all})),
        set(json!({"target": "layer", "layerId": "$layer", "audience": all})),
        set(json!({"target": "secretBlock", "mapId": "$map", "secretBlockId": "$mapblock", "audience": a})),
        set(json!({"target": "map", "mapId": "$map", "audience": all})),
    ];
    for page in ["$gate", "$char"] {
        for format in FORMATS {
            calls.push(McpRequest::tool(
                "list_still_hidden",
                json!({"pageId": page, "format": format}),
            ));
        }
    }
    for format in FORMATS {
        calls.push(McpRequest::tool(
            "list_still_hidden",
            json!({"mapId": "$map", "format": format}),
        ));
    }
    calls
}

/// The objects the publish sweep changes, created by the DM through the API and DM-only, with the
/// ids behind the sweep's placeholders.
pub struct PublishRun {
    pub calls: Vec<WriteCall>,
    pub pages: Vec<Uuid>,
    pub map: Uuid,
}

/// The objects behind the placeholders of `publish_requests`, made by `Fixture::publish_objects`.
pub struct PublishObjects {
    pub created: BTreeMap<String, String>,
    pub pages: Vec<Uuid>,
    pub map: Uuid,
}

impl Fixture {
    /// Runs the publish sweep as the holder of `token` (a DM token with the publish scope).
    pub async fn mcp_publish_sweep(&self, token: &str) -> PublishRun {
        let objects = self.publish_objects().await;
        let mut calls = Vec::new();
        for request in publish_requests() {
            let request = self.publish_request(request, &objects.created).await;
            let (status, answer) = rpc(
                &self.world.app,
                Some(token),
                request.method,
                request.params.clone(),
            )
            .await;
            calls.push(WriteCall {
                request,
                status,
                answer,
            });
        }
        PublishRun {
            calls,
            pages: objects.pages,
            map: objects.map,
        }
    }

    /// The request with its placeholders filled and a `version` of -1 replaced by the current one.
    pub async fn publish_request(
        &self,
        mut request: McpRequest,
        created: &BTreeMap<String, String>,
    ) -> McpRequest {
        let pool = &self.world.app.db.reader;
        fill(&mut request.params["arguments"], created);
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
        request
    }

    /// Creates the objects the publish sweep changes (DM-only, through the API).
    pub async fn publish_objects(&self) -> PublishObjects {
        use super::{dm_only, doc, everyone, paragraph, secret};
        let world = &self.world;
        let universe = world.universe("zqagentpublishzq", everyone()).await;
        let gate = world
            .page(
                universe,
                "Gate",
                dm_only(),
                doc(vec![
                    paragraph(R_PAGE),
                    secret(dm_only(), STILL_HIDDEN),
                    secret(dm_only(), R_BLOCK),
                ]),
                None,
            )
            .await;
        let sheet = json!({
            "appearance": {"audience": dm_only(), "physicalCondition": {"value": doc(vec![
                paragraph(O_FIELD), secret(dm_only(), STILL_HIDDEN)])}},
            "personality": {"audience": dm_only(), "motivation": {"value": doc(vec![paragraph(STILL_HIDDEN)]), "audience": dm_only()}},
        });
        let character = world
            .typed_page(universe, "character", "Mira", everyone(), sheet, None)
            .await;
        let friend = world
            .typed_page(universe, "character", "Tobin", everyone(), json!({}), None)
            .await;
        let relation = world
            .relation(
                json!({"sourcePageId": character, "targetPageId": friend, "kind": "friendOf",
                "descriptor": O_RELATION, "audience": dm_only(),
                "notes": {"reason": {"value": R_NOTE, "audience": dm_only()},
                          "sharedSecrets": {"value": STILL_HIDDEN, "audience": dm_only()}}}),
            )
            .await;
        let map = world
            .map_with(
                json!({"universeId": universe, "title": "Vale", "audience": dm_only(),
                "description": doc(vec![paragraph(O_MAP), secret(dm_only(), R_MAPBLOCK)])}),
            )
            .await;
        world.map_image(map, 300, 200, 7).await;
        let group = world.map_part(map, "groups", json!({"name": O_GROUP})).await;
        let hidden_group = world
            .map_part(map, "groups", json!({"name": "zqhiddengroupzq"}))
            .await;
        let layer = world
            .map_part(map, "layers", json!({"kind": "overlay", "name": O_LAYER}))
            .await;
        let pin = world
            .map_part(map, "pins", json!({"x": 5, "y": 5, "label": O_PIN}))
            .await;
        let pin2 = world
            .map_part(
                map,
                "pins",
                json!({"x": 6, "y": 6, "label": STILL_HIDDEN, "groupId": hidden_group}),
            )
            .await;
        let pin3 = world
            .map_part(map, "pins", json!({"x": 7, "y": 7, "label": STILL_HIDDEN}))
            .await;
        let area = world
            .map_part(
                map,
                "areas",
                json!({"shape": {"kind": "circle", "x": 50, "y": 50, "radius": 9}, "label": R_AREA}),
            )
            .await;
        let block_of = |view: Value, index: usize| -> String {
            view["dm"]["secretBlocks"][index]["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let gate_view = world.view(gate, &world.dm.cookie).await.unwrap();
        let character_view = world.view(character, &world.dm.cookie).await.unwrap();
        let map_view = world.map_view(map, &world.dm.cookie).await.unwrap();
        let created: BTreeMap<String, String> = [
            ("$gate", gate.to_string()),
            ("$char", character.to_string()),
            ("$rel", relation.to_string()),
            ("$map", map.to_string()),
            ("$group", group.to_string()),
            ("$layer", layer.to_string()),
            ("$pin", pin.to_string()),
            ("$pin2", pin2.to_string()),
            ("$pin3", pin3.to_string()),
            ("$area", area.to_string()),
            ("$block1", block_of(gate_view.clone(), 0)),
            ("$block2", block_of(gate_view, 1)),
            ("$fieldblock", block_of(character_view, 0)),
            ("$mapblock", block_of(map_view, 0)),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
        PublishObjects {
            created,
            pages: vec![gate, character, friend],
            map,
        }
    }
}

/// What a player's agent reads of the publish sweep's objects.
pub fn publish_reads(run: &PublishRun) -> Vec<McpRequest> {
    let mut reads = vec![
        McpRequest::tool("search", json!({"query": "zqagent", "mode": "full"})),
        McpRequest::tool("get_map", json!({"mapId": run.map.to_string(), "format": "json"})),
        McpRequest::tool("get_map", json!({"mapId": run.map.to_string()})),
        McpRequest::tool("whats_new", json!({})),
    ];
    for page in &run.pages {
        for format in FORMATS {
            reads.push(McpRequest::tool(
                "get_page",
                json!({"pageId": page.to_string(), "format": format}),
            ));
        }
        reads.push(McpRequest::tool(
            "explore_links",
            json!({"pageId": page.to_string(), "depth": 3}),
        ));
    }
    reads
}

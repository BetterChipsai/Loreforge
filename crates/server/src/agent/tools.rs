//! The read tools: their definitions (what a model is told) and their implementations.

use loreforge_domain::accounts::{Role, project_me};
use loreforge_domain::agents::AgentScope;
use loreforge_domain::graph::{EdgeFilter, EdgeKind, connection_markdown, graph_markdown};
use loreforge_domain::home::home_markdown;
use loreforge_domain::kinds::{describe_kind, kind_markdown};
use loreforge_domain::maps::{map_list_markdown, map_markdown};
use loreforge_domain::pages::{
    PageKind, page_list_markdown, page_markdown_with, search_markdown, tree_markdown, universes_markdown,
};
use loreforge_domain::richtext::MarkdownOptions;
use loreforge_domain::viewer::Viewer;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;
use uuid::Uuid;

use super::{AgentActor, SubjectKind, ToolError, ToolOutput, ToolSubject};
use crate::app::AppState;
use crate::repo::users;
use crate::services::accounts::load_user;
use crate::services::catalog::{
    self, PageListParams, SEARCH_DEFAULT_LIMIT, SEARCH_MAX_LIMIT, SearchMode, SearchParams,
};
use crate::services::content::page_view;
use crate::services::{graph, home, maps};

/// Hints for clients; every tool here only reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolAnnotations {
    pub read_only: bool,
    pub idempotent: bool,
    pub destructive: bool,
    pub open_world: bool,
}

const READ_ONLY: ToolAnnotations = ToolAnnotations {
    read_only: true,
    idempotent: true,
    destructive: false,
    open_world: false,
};

/// One tool as offered to a model.
#[derive(Debug, Clone, Copy)]
pub struct ToolDef {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub annotations: ToolAnnotations,
    /// Part of the minimal tool set, for small models.
    pub minimal: bool,
    /// Offered to DMs only.
    pub dm_only: bool,
    /// The scope a token needs for this tool (ADR-146). Everything above `read` is also DM-only.
    pub scope: AgentScope,
    /// Takes a `viewAs` argument: reads as another player. Write tools never do.
    pub view_as: bool,
    pub(super) schema: fn() -> Value,
}

impl ToolDef {
    /// The JSON Schema of the arguments. `viewAs` is only described to DMs, who alone may use it.
    pub fn input_schema(&self, role: Role) -> Value {
        let mut schema = (self.schema)();
        if role == Role::Dm
            && self.view_as
            && let Some(Value::Object(properties)) = schema.get_mut("properties")
        {
            properties.insert(
                "viewAs".to_owned(),
                json!({
                    "type": "string",
                    "description": "Read as this player instead of as yourself: the id of an active player. Shows exactly what that player sees."
                }),
            );
        }
        schema
    }

    /// Whether the tool changes the wiki.
    pub fn writes(&self) -> bool {
        self.scope != AgentScope::Read
    }
}

const EXPLORE_MAX_DEPTH: u8 = 3;
const EXPLORE_DEFAULT_DEPTH: u8 = 2;
const EXPLORE_MAX_LIMIT: u8 = 200;
const EXPLORE_DEFAULT_LIMIT: u8 = 60;
const CONNECTION_MAX_DEPTH: u8 = 4;
const CONNECTION_DEFAULT_DEPTH: u8 = 3;

fn format_schema() -> Value {
    json!({
        "type": "string",
        "enum": ["markdown", "json"],
        "description": "markdown (default) is easiest to read; json is the raw structure."
    })
}

const READ_TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "whoami",
        title: "Who am I",
        description: "Shows which account you act as, its role (dm or player) and which tools you have. You can only read what that account can see.",
        annotations: READ_ONLY,
        minimal: false,
        dm_only: false,
        scope: AgentScope::Read,
        view_as: false,
        schema: || json!({"type": "object", "properties": {}, "additionalProperties": false}),
    },
    ToolDef {
        name: "list_universes",
        title: "List universes",
        description: "Lists the universes (campaign worlds) you can see, with their ids and home pages. Start here to find where to search.",
        annotations: READ_ONLY,
        minimal: false,
        dm_only: false,
        scope: AgentScope::Read,
        view_as: true,
        schema: || json!({"type": "object", "properties": {}, "additionalProperties": false}),
    },
    ToolDef {
        name: "get_page",
        title: "Get a page",
        description: "Reads one wiki page by id: its text, facts, relations and links to other pages. Page links look like [[Label|page:<id>]]; pass that id to get_page to follow them. To edit a page's text with update_page, send back what is under its '## Overview' heading.",
        annotations: READ_ONLY,
        minimal: true,
        dm_only: false,
        scope: AgentScope::Read,
        view_as: true,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "pageId": {"type": "string", "description": "The page id (a UUID)."},
                    "format": {
                        "type": "string",
                        "enum": ["markdown", "json"],
                        "description": "markdown (default) is easiest to read; json is the raw structure."
                    },
                    "sections": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Markdown only: return just these sections, for example [\"Overview\", \"Relations\"]. The title is always included."
                    }
                },
                "required": ["pageId"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "search",
        title: "Search pages",
        description: "Finds pages by title, or by title and text with mode full. Returns a numbered list of [[Title|page:<id>]] (kind) with a snippet. Use get_page with an id to read one.",
        annotations: READ_ONLY,
        minimal: true,
        dm_only: false,
        scope: AgentScope::Read,
        view_as: true,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "What to look for. Case and accents are ignored."},
                    "mode": {
                        "type": "string",
                        "enum": ["titles", "full"],
                        "description": "titles (default) matches page titles; full also searches page text and shows snippets."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["generic", "character", "region", "site", "sessionLog"],
                        "description": "Only pages of this kind."
                    },
                    "universeId": {"type": "string", "description": "Only pages of this universe (a UUID from list_universes)."},
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": SEARCH_MAX_LIMIT,
                        "description": "How many results at most (default 20)."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "get_page_tree",
        title: "Get the page tree",
        description: "Shows every page of a universe as an indented tree of [[Title|page:<id>]] (kind). Good for an overview of how the world is organised.",
        annotations: READ_ONLY,
        minimal: false,
        dm_only: false,
        scope: AgentScope::Read,
        view_as: true,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "universeId": {"type": "string", "description": "The universe id (a UUID from list_universes)."},
                    "format": format_schema()
                },
                "required": ["universeId"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "list_pages",
        title: "List pages",
        description: "Lists the pages of a universe with their quick facts (for example a character's status). Narrow it with kind, type, status or tag.",
        annotations: READ_ONLY,
        minimal: false,
        dm_only: false,
        scope: AgentScope::Read,
        view_as: true,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "universeId": {"type": "string", "description": "The universe id (a UUID from list_universes)."},
                    "kind": {
                        "type": "string",
                        "enum": ["generic", "character", "region", "site", "sessionLog"],
                        "description": "Only pages of this kind."
                    },
                    "type": {"type": "string", "description": "Only pages of this type (characters, regions, sites), for example npc."},
                    "status": {"type": "string", "description": "Only pages with this status (characters, sites), for example alive."},
                    "tag": {"type": "string", "description": "Only pages with this tag."},
                    "format": format_schema()
                },
                "required": ["universeId"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "list_maps",
        title: "List maps",
        description: "Lists the maps of a universe with their ids. Use get_map with an id to read one.",
        annotations: READ_ONLY,
        minimal: false,
        dm_only: false,
        scope: AgentScope::Read,
        view_as: true,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "universeId": {"type": "string", "description": "The universe id (a UUID from list_universes)."},
                    "format": format_schema()
                },
                "required": ["universeId"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "get_map",
        title: "Get a map",
        description: "Reads one map by id: its description, layers, pin groups and pins, with links to the pages they point to.",
        annotations: READ_ONLY,
        minimal: false,
        dm_only: false,
        scope: AgentScope::Read,
        view_as: true,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "mapId": {"type": "string", "description": "The map id (a UUID from list_maps)."},
                    "format": format_schema()
                },
                "required": ["mapId"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "whats_new",
        title: "What is new",
        description: "Shows what changed for you: new or changed pages since your last visit, the latest session recap, your character and the universes. Reading it marks nothing as read.",
        annotations: READ_ONLY,
        minimal: true,
        dm_only: false,
        scope: AgentScope::Read,
        view_as: true,
        schema: || {
            json!({
                "type": "object",
                "properties": {"format": format_schema()},
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "describe_kind",
        title: "Describe a page kind",
        description: "Explains the fields of a page kind (character, region, site, sessionLog or generic): sections, field names, types, options and which pages it may sit under.",
        annotations: READ_ONLY,
        minimal: false,
        dm_only: false,
        scope: AgentScope::Read,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["generic", "character", "region", "site", "sessionLog"],
                        "description": "The page kind."
                    },
                    "format": format_schema()
                },
                "required": ["kind"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "explore_links",
        title: "Explore links",
        description: "Shows the pages and maps connected to a page: relations, mentions, parents and children, and maps. Use it to see who and what is near a page. Follow a node with get_page or get_map.",
        annotations: READ_ONLY,
        minimal: true,
        dm_only: false,
        scope: AgentScope::Read,
        view_as: true,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "pageId": {"type": "string", "description": "The page to start from (a UUID)."},
                    "depth": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": EXPLORE_MAX_DEPTH,
                        "description": "How many links away to look (default 2)."
                    },
                    "edgeTypes": {
                        "type": "array",
                        "items": {"type": "string", "enum": ["relation", "mention", "parent", "map"]},
                        "description": "Only follow these kinds of link (default: all)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": EXPLORE_MAX_LIMIT,
                        "description": "How many nodes at most, nearest first (default 60)."
                    },
                    "format": format_schema()
                },
                "required": ["pageId"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "find_connection",
        title: "Find a connection",
        description: "Finds how two pages are connected: the shortest chains of links between them, for example a character, a friend, a city. Says so when there is none.",
        annotations: READ_ONLY,
        minimal: false,
        dm_only: false,
        scope: AgentScope::Read,
        view_as: true,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "fromPageId": {"type": "string", "description": "The first page (a UUID)."},
                    "toPageId": {"type": "string", "description": "The second page (a UUID)."},
                    "maxDepth": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": CONNECTION_MAX_DEPTH,
                        "description": "The longest chain of links to look for (default 3)."
                    },
                    "edgeTypes": {
                        "type": "array",
                        "items": {"type": "string", "enum": ["relation", "mention", "parent", "map"]},
                        "description": "Only follow these kinds of link (default: all)."
                    },
                    "format": format_schema()
                },
                "required": ["fromPageId", "toPageId"],
                "additionalProperties": false
            })
        },
    },
];

/// Every tool that exists: the read tools, then the write tools.
static TOOLS: LazyLock<Vec<ToolDef>> = LazyLock::new(|| {
    READ_TOOLS
        .iter()
        .chain(super::writes::WRITE_TOOLS)
        .chain(super::map_tools::MAP_TOOLS)
        .chain(super::publish::PUBLISH_TOOLS)
        .copied()
        .collect()
});

/// Every tool that exists.
pub fn tool_defs() -> &'static [ToolDef] {
    &TOOLS
}

/// The tools this actor is offered: DM-only tools are hidden from players, and a minimal token
/// gets the minimal set.
pub fn tools_for(actor: &AgentActor) -> impl Iterator<Item = &'static ToolDef> {
    let actor = actor.clone();
    TOOLS.iter().filter(move |tool| offered(tool, &actor))
}

/// Whether `tool` exists for `actor`: the same answer for the tool list and for a call, so a tool a
/// token may not use is indistinguishable from one that does not exist.
pub(super) fn offered(tool: &ToolDef, actor: &AgentActor) -> bool {
    (!tool.dm_only || actor.is_dm())
        && actor.scopes.has(tool.scope)
        && (tool.scope == AgentScope::Read || actor.is_dm())
        && (actor.tool_set == loreforge_domain::agents::AgentToolSet::Full || tool.minimal)
}

/// Every tool this actor is offered right now: the core tools, then (DMs, while Sourcebooks is
/// usable) the module's. Read on every request (ADR-154).
#[cfg_attr(not(feature = "rag"), allow(unused_variables))]
pub async fn tools_offered(state: &AppState, actor: &AgentActor) -> Vec<&'static ToolDef> {
    #[cfg_attr(not(feature = "rag"), allow(unused_mut))]
    let mut tools: Vec<&'static ToolDef> = tools_for(actor).collect();
    #[cfg(feature = "rag")]
    tools.extend(super::sourcebooks::offered(state, actor).await);
    tools
}

/// Runs a tool as `actor`. A tool the actor is not offered is indistinguishable from one that does
/// not exist.
pub async fn call_tool(
    state: &AppState,
    actor: &AgentActor,
    name: &str,
    arguments: Option<Map<String, Value>>,
) -> Result<ToolOutput, ToolError> {
    call_tool_in(state, actor, &super::CallContext::default(), name, arguments).await
}

/// [`call_tool`] with extra context (the chat's conversation).
#[cfg_attr(not(feature = "rag"), allow(unused_variables))]
pub async fn call_tool_in(
    state: &AppState,
    actor: &AgentActor,
    ctx: &super::CallContext,
    name: &str,
    arguments: Option<Map<String, Value>>,
) -> Result<ToolOutput, ToolError> {
    let Some(tool) = TOOLS.iter().find(|tool| tool.name == name) else {
        #[cfg(feature = "rag")]
        if super::sourcebooks::is_module_tool(name) {
            return super::sourcebooks::call(
                state,
                actor,
                ctx,
                name,
                Value::Object(arguments.unwrap_or_default()),
            )
            .await;
        }
        return Err(ToolError::UnknownTool);
    };
    if !offered(tool, actor) {
        return Err(ToolError::UnknownTool);
    }
    let arguments = Value::Object(arguments.unwrap_or_default());
    match tool.name {
        "whoami" => {
            parse::<NoArgs>(arguments)?;
            whoami(state, actor).await
        }
        "list_universes" => list_universes(state, actor, parse(arguments)?).await,
        "get_page" => get_page(state, actor, parse(arguments)?).await,
        "search" => search(state, actor, parse(arguments)?).await,
        "get_page_tree" => get_page_tree(state, actor, parse(arguments)?).await,
        "list_pages" => list_pages(state, actor, parse(arguments)?).await,
        "list_maps" => list_maps(state, actor, parse(arguments)?).await,
        "get_map" => get_map(state, actor, parse(arguments)?).await,
        "whats_new" => whats_new(state, actor, parse(arguments)?).await,
        "describe_kind" => describe(parse(arguments)?),
        "explore_links" => explore_links(state, actor, parse(arguments)?).await,
        "find_connection" => find_connection(state, actor, parse(arguments)?).await,
        "set_audience" | "list_still_hidden" => super::publish::call(state, actor, name, arguments).await,
        "create_pin" | "update_pin" | "create_area" | "update_area" => {
            super::map_tools::call(state, actor, name, arguments).await
        }
        name => super::writes::call(state, actor, name, arguments).await,
    }
}

pub(super) fn parse<T: DeserializeOwned>(arguments: Value) -> Result<T, ToolError> {
    serde_json::from_value(arguments)
        .map_err(|err| ToolError::InvalidArgs(format!("Invalid arguments: {err}.")))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

/// The viewer a read happens as: the token's owner, or (DMs only) an active player.
async fn viewer_for(
    state: &AppState,
    actor: &AgentActor,
    view_as: Option<Uuid>,
) -> Result<Viewer, ToolError> {
    let Some(player) = view_as else {
        return Ok(actor.viewer());
    };
    if !actor.is_dm() {
        return Err(ToolError::InvalidArgs(
            "viewAs is only available to DMs.".to_owned(),
        ));
    }
    if !users::is_active_player(&state.db.reader, player).await? {
        return Err(ToolError::InvalidArgs(
            "viewAs must be the id of an active player.".to_owned(),
        ));
    }
    Ok(Viewer::new(player, Role::Player))
}

async fn whoami(state: &AppState, actor: &AgentActor) -> Result<ToolOutput, ToolError> {
    let user = load_user(&state.db.reader, actor.user_id)
        .await?
        .ok_or(ToolError::Internal)?;
    let me = project_me(&actor.viewer(), &user).map_err(|_| ToolError::Internal)?;
    let tool_set = actor.tool_set.as_str();
    Ok(ToolOutput::from_rendered_with_data("me", &me, |me| {
        let me = me.get();
        format!(
            "You act as {} (username {}), role {}. Tool set: {tool_set}.\n",
            me.display_name,
            me.username,
            me.role.as_str()
        )
    })?
    .with_field("toolSet", json!(tool_set)))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListUniversesArgs {
    view_as: Option<Uuid>,
}

async fn list_universes(
    state: &AppState,
    actor: &AgentActor,
    args: ListUniversesArgs,
) -> Result<ToolOutput, ToolError> {
    let viewer = viewer_for(state, actor, args.view_as).await?;
    let mut conn = state.db.reader.acquire().await?;
    let universes = catalog::universe_list(&mut conn, &viewer).await?;
    ToolOutput::from_rendered_with_data("universes", &universes, universes_markdown)
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum PageFormat {
    #[default]
    Markdown,
    Json,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GetPageArgs {
    page_id: Uuid,
    #[serde(default)]
    format: PageFormat,
    sections: Option<Vec<String>>,
    view_as: Option<Uuid>,
}

async fn get_page(state: &AppState, actor: &AgentActor, args: GetPageArgs) -> Result<ToolOutput, ToolError> {
    let viewer = viewer_for(state, actor, args.view_as).await?;
    let mut tx = state.db.reader.begin().await?;
    let view = page_view(&mut tx, &viewer, args.page_id).await?;
    let subject = ToolSubject::new(SubjectKind::Page, view.get().id, &view.get().title);
    let output = match args.format {
        PageFormat::Json => ToolOutput::from_projected(&view)?,
        PageFormat::Markdown => {
            // Player names label the audience of a DM's secret blocks; nobody else gets them.
            let names = if viewer.is_dm() {
                users::display_names(&mut *tx).await?
            } else {
                Default::default()
            };
            let lookup = |id: Uuid| names.get(&id).cloned();
            // A DM's agent that may write gets the ids of secret blocks, so an edit can hand them
            // back; nobody else's output carries them.
            let options = MarkdownOptions {
                secret_ids: viewer.is_dm() && actor.scopes.has(AgentScope::Write),
            };
            ToolOutput::from_rendered(&view, |view| {
                page_markdown_with(view, &lookup, args.sections.as_deref(), &options)
            })
        }
    };
    Ok(output.with_subject(subject))
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SearchModeArg {
    #[default]
    Titles,
    Full,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchArgs {
    query: String,
    #[serde(default)]
    mode: SearchModeArg,
    kind: Option<PageKind>,
    universe_id: Option<Uuid>,
    limit: Option<u8>,
    view_as: Option<Uuid>,
}

async fn search(state: &AppState, actor: &AgentActor, args: SearchArgs) -> Result<ToolOutput, ToolError> {
    let viewer = viewer_for(state, actor, args.view_as).await?;
    if let Some(limit) = args.limit
        && !(1..=SEARCH_MAX_LIMIT).contains(&limit)
    {
        return Err(ToolError::InvalidArgs(format!(
            "limit must be between 1 and {SEARCH_MAX_LIMIT} (default {SEARCH_DEFAULT_LIMIT})."
        )));
    }
    let params = SearchParams {
        query: args.query,
        mode: match args.mode {
            SearchModeArg::Titles => SearchMode::Titles,
            SearchModeArg::Full => SearchMode::Full,
        },
        kind: args.kind,
        universe: args.universe_id,
        limit: args.limit,
    };
    let mut tx = state.db.reader.begin().await?;
    let hits = catalog::search(&mut tx, &viewer, &params).await?;
    Ok(ToolOutput::from_rendered(&hits, search_markdown))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UniverseArgs {
    universe_id: Uuid,
    #[serde(default)]
    format: PageFormat,
    view_as: Option<Uuid>,
}

async fn get_page_tree(
    state: &AppState,
    actor: &AgentActor,
    args: UniverseArgs,
) -> Result<ToolOutput, ToolError> {
    let viewer = viewer_for(state, actor, args.view_as).await?;
    let mut conn = state.db.reader.acquire().await?;
    let tree = catalog::page_tree(&mut conn, &viewer, args.universe_id).await?;
    match args.format {
        PageFormat::Json => ToolOutput::from_projected(&tree),
        PageFormat::Markdown => Ok(ToolOutput::from_rendered(&tree, tree_markdown)),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListPagesArgs {
    universe_id: Uuid,
    kind: Option<PageKind>,
    #[serde(rename = "type")]
    type_: Option<String>,
    status: Option<String>,
    tag: Option<String>,
    #[serde(default)]
    format: PageFormat,
    view_as: Option<Uuid>,
}

async fn list_pages(
    state: &AppState,
    actor: &AgentActor,
    args: ListPagesArgs,
) -> Result<ToolOutput, ToolError> {
    let viewer = viewer_for(state, actor, args.view_as).await?;
    let params = PageListParams {
        kind: args.kind,
        type_: args.type_,
        status: args.status,
        tag: args.tag,
    };
    let mut conn = state.db.reader.acquire().await?;
    let pages = catalog::page_list(&mut conn, &viewer, args.universe_id, params).await?;
    match args.format {
        PageFormat::Json => ToolOutput::from_projected(&pages),
        PageFormat::Markdown => Ok(ToolOutput::from_rendered(&pages, page_list_markdown)),
    }
}

async fn list_maps(
    state: &AppState,
    actor: &AgentActor,
    args: UniverseArgs,
) -> Result<ToolOutput, ToolError> {
    let viewer = viewer_for(state, actor, args.view_as).await?;
    let mut conn = state.db.reader.acquire().await?;
    let list = maps::map_list(&mut conn, &viewer, args.universe_id).await?;
    match args.format {
        PageFormat::Json => ToolOutput::from_projected(&list),
        PageFormat::Markdown => Ok(ToolOutput::from_rendered(&list, map_list_markdown)),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GetMapArgs {
    map_id: Uuid,
    #[serde(default)]
    format: PageFormat,
    view_as: Option<Uuid>,
}

async fn get_map(state: &AppState, actor: &AgentActor, args: GetMapArgs) -> Result<ToolOutput, ToolError> {
    let viewer = viewer_for(state, actor, args.view_as).await?;
    let mut tx = state.db.reader.begin().await?;
    let view = maps::map_view(&mut tx, &state.map_jobs, &viewer, args.map_id).await?;
    let subject = ToolSubject::new(SubjectKind::Map, view.get().id, &view.get().title);
    let output = match args.format {
        PageFormat::Json => ToolOutput::from_projected(&view)?,
        PageFormat::Markdown => {
            let names = if viewer.is_dm() {
                users::display_names(&mut *tx).await?
            } else {
                Default::default()
            };
            let lookup = |id: Uuid| names.get(&id).cloned();
            ToolOutput::from_rendered(&view, |view| map_markdown(view, &lookup))
        }
    };
    Ok(output.with_subject(subject))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WhatsNewArgs {
    #[serde(default)]
    format: PageFormat,
    view_as: Option<Uuid>,
}

async fn whats_new(
    state: &AppState,
    actor: &AgentActor,
    args: WhatsNewArgs,
) -> Result<ToolOutput, ToolError> {
    let viewer = viewer_for(state, actor, args.view_as).await?;
    let mut conn = state.db.reader.acquire().await?;
    let home = home::home_view(&mut conn, &viewer).await?;
    match args.format {
        PageFormat::Json => ToolOutput::from_projected(&home),
        PageFormat::Markdown => Ok(ToolOutput::from_rendered(&home, home_markdown)),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DescribeKindArgs {
    kind: PageKind,
    #[serde(default)]
    format: PageFormat,
}

fn describe(args: DescribeKindArgs) -> Result<ToolOutput, ToolError> {
    let description = describe_kind(args.kind);
    match args.format {
        PageFormat::Json => ToolOutput::from_projected(&description),
        PageFormat::Markdown => Ok(ToolOutput::from_rendered(&description, kind_markdown)),
    }
}

/// The Markdown of a page (`loreforge://page/<id>`) or map (`loreforge://map/<id>`) for the token's
/// own user, exactly what `get_page` or `get_map` give. A malformed, unknown, hidden or missing
/// resource is the same [`ToolError::NotFound`] (INV-4).
pub async fn read_resource(state: &AppState, actor: &AgentActor, uri: &str) -> Result<ToolOutput, ToolError> {
    let (kind, id) = uri
        .strip_prefix("loreforge://")
        .and_then(|rest| rest.split_once('/'))
        .ok_or(ToolError::NotFound)?;
    let id = Uuid::parse_str(id).map_err(|_| ToolError::NotFound)?;
    match kind {
        "page" => {
            get_page(
                state,
                actor,
                GetPageArgs {
                    page_id: id,
                    format: PageFormat::Markdown,
                    sections: None,
                    view_as: None,
                },
            )
            .await
        }
        "map" => {
            get_map(
                state,
                actor,
                GetMapArgs {
                    map_id: id,
                    format: PageFormat::Markdown,
                    view_as: None,
                },
            )
            .await
        }
        _ => Err(ToolError::NotFound),
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum EdgeTypeArg {
    Relation,
    Mention,
    Parent,
    Map,
}

fn edge_filter(types: Option<Vec<EdgeTypeArg>>) -> EdgeFilter {
    match types {
        None => EdgeFilter::default(),
        Some(types) => EdgeFilter::new(types.into_iter().map(|kind| match kind {
            EdgeTypeArg::Relation => EdgeKind::Relation,
            EdgeTypeArg::Mention => EdgeKind::Mention,
            EdgeTypeArg::Parent => EdgeKind::Parent,
            EdgeTypeArg::Map => EdgeKind::Map,
        })),
    }
}

fn bounded(name: &str, value: Option<u8>, default: u8, max: u8) -> Result<u8, ToolError> {
    let value = value.unwrap_or(default);
    if (1..=max).contains(&value) {
        Ok(value)
    } else {
        Err(ToolError::InvalidArgs(format!(
            "{name} must be between 1 and {max} (default {default})."
        )))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExploreArgs {
    page_id: Uuid,
    depth: Option<u8>,
    edge_types: Option<Vec<EdgeTypeArg>>,
    limit: Option<u8>,
    #[serde(default)]
    format: PageFormat,
    view_as: Option<Uuid>,
}

async fn explore_links(
    state: &AppState,
    actor: &AgentActor,
    args: ExploreArgs,
) -> Result<ToolOutput, ToolError> {
    let depth = bounded("depth", args.depth, EXPLORE_DEFAULT_DEPTH, EXPLORE_MAX_DEPTH)?;
    let limit = bounded("limit", args.limit, EXPLORE_DEFAULT_LIMIT, EXPLORE_MAX_LIMIT)?;
    let viewer = viewer_for(state, actor, args.view_as).await?;
    let mut tx = state.db.reader.begin().await?;
    let view = graph::explore(
        &mut tx,
        &state.map_jobs,
        &viewer,
        args.page_id,
        depth,
        edge_filter(args.edge_types),
        usize::from(limit),
    )
    .await?;
    match args.format {
        PageFormat::Json => ToolOutput::from_projected(&view),
        PageFormat::Markdown => ToolOutput::from_rendered_with_data("graph", &view, graph_markdown),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConnectionArgs {
    from_page_id: Uuid,
    to_page_id: Uuid,
    max_depth: Option<u8>,
    edge_types: Option<Vec<EdgeTypeArg>>,
    #[serde(default)]
    format: PageFormat,
    view_as: Option<Uuid>,
}

async fn find_connection(
    state: &AppState,
    actor: &AgentActor,
    args: ConnectionArgs,
) -> Result<ToolOutput, ToolError> {
    let depth = bounded(
        "maxDepth",
        args.max_depth,
        CONNECTION_DEFAULT_DEPTH,
        CONNECTION_MAX_DEPTH,
    )?;
    let viewer = viewer_for(state, actor, args.view_as).await?;
    let mut tx = state.db.reader.begin().await?;
    let view = graph::connection(
        &mut tx,
        &state.map_jobs,
        &viewer,
        args.from_page_id,
        args.to_page_id,
        depth,
        edge_filter(args.edge_types),
    )
    .await?;
    match args.format {
        PageFormat::Json => ToolOutput::from_projected(&view),
        PageFormat::Markdown => ToolOutput::from_rendered_with_data("connection", &view, connection_markdown),
    }
}

#[cfg(test)]
mod tests {
    use loreforge_domain::agents::AgentToolSet;

    use super::*;

    fn actor(role: Role) -> AgentActor {
        AgentActor {
            token_id: Uuid::nil(),
            user_id: Uuid::nil(),
            role,
            tool_set: AgentToolSet::Full,
            scopes: loreforge_domain::agents::AgentScopes::read_only(),
            channel: crate::agent::Channel::Token,
        }
    }

    #[test]
    fn dm_only_tools_are_offered_to_dms_alone() {
        let mut tool = tool_defs()[0];
        tool.dm_only = true;
        assert!(offered(&tool, &actor(Role::Dm)));
        assert!(!offered(&tool, &actor(Role::Player)));
        tool.dm_only = false;
        assert!(offered(&tool, &actor(Role::Player)));
    }
}

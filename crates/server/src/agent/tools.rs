//! The read tools: their definitions (what a model is told) and their implementations.

use loreforge_domain::accounts::{Role, project_me};
use loreforge_domain::pages::{PageKind, page_markdown, search_markdown, universes_markdown};
use loreforge_domain::viewer::Viewer;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{AgentActor, ToolError, ToolOutput};
use crate::app::AppState;
use crate::repo::users;
use crate::services::accounts::load_user;
use crate::services::catalog::{self, SEARCH_DEFAULT_LIMIT, SEARCH_MAX_LIMIT, SearchMode, SearchParams};
use crate::services::content::page_view;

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
    schema: fn() -> Value,
}

impl ToolDef {
    /// The JSON Schema of the arguments. `viewAs` is only described to DMs, who alone may use it.
    pub fn input_schema(&self, role: Role) -> Value {
        let mut schema = (self.schema)();
        if role == Role::Dm
            && self.takes_view_as()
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

    fn takes_view_as(&self) -> bool {
        self.name != "whoami"
    }
}

const TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "whoami",
        title: "Who am I",
        description: "Shows which account you act as, its role (dm or player) and which tools you have. You can only read what that account can see.",
        annotations: READ_ONLY,
        minimal: false,
        dm_only: false,
        schema: || json!({"type": "object", "properties": {}, "additionalProperties": false}),
    },
    ToolDef {
        name: "list_universes",
        title: "List universes",
        description: "Lists the universes (campaign worlds) you can see, with their ids and home pages. Start here to find where to search.",
        annotations: READ_ONLY,
        minimal: false,
        dm_only: false,
        schema: || json!({"type": "object", "properties": {}, "additionalProperties": false}),
    },
    ToolDef {
        name: "get_page",
        title: "Get a page",
        description: "Reads one wiki page by id: its text, facts, relations and links to other pages. Page links look like [[Label|page:<id>]]; pass that id to get_page to follow them.",
        annotations: READ_ONLY,
        minimal: true,
        dm_only: false,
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
];

/// Every tool that exists.
pub fn tool_defs() -> &'static [ToolDef] {
    TOOLS
}

/// The tools this actor is offered: DM-only tools are hidden from players, and a minimal token
/// gets the minimal set.
pub fn tools_for(actor: &AgentActor) -> impl Iterator<Item = &'static ToolDef> {
    let actor = actor.clone();
    TOOLS.iter().filter(move |tool| offered(tool, &actor))
}

fn offered(tool: &ToolDef, actor: &AgentActor) -> bool {
    (!tool.dm_only || actor.is_dm())
        && (actor.tool_set == loreforge_domain::agents::AgentToolSet::Full || tool.minimal)
}

/// Runs a tool as `actor`. A tool the actor is not offered is indistinguishable from one that does
/// not exist.
pub async fn call_tool(
    state: &AppState,
    actor: &AgentActor,
    name: &str,
    arguments: Option<Map<String, Value>>,
) -> Result<ToolOutput, ToolError> {
    let tool = TOOLS
        .iter()
        .find(|tool| tool.name == name)
        .filter(|tool| offered(tool, actor))
        .ok_or(ToolError::UnknownTool)?;
    let arguments = Value::Object(arguments.unwrap_or_default());
    match tool.name {
        "whoami" => {
            parse::<NoArgs>(arguments)?;
            whoami(state, actor).await
        }
        "list_universes" => list_universes(state, actor, parse(arguments)?).await,
        "get_page" => get_page(state, actor, parse(arguments)?).await,
        "search" => search(state, actor, parse(arguments)?).await,
        _ => Err(ToolError::UnknownTool),
    }
}

fn parse<T: DeserializeOwned>(arguments: Value) -> Result<T, ToolError> {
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
enum PageFormat {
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
    match args.format {
        PageFormat::Json => ToolOutput::from_projected(&view),
        PageFormat::Markdown => {
            // Player names label the audience of a DM's secret blocks; nobody else gets them.
            let names = if viewer.is_dm() {
                users::display_names(&mut *tx).await?
            } else {
                Default::default()
            };
            let lookup = |id: Uuid| names.get(&id).cloned();
            Ok(ToolOutput::from_rendered(&view, |view| {
                page_markdown(view, &lookup, args.sections.as_deref())
            }))
        }
    }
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

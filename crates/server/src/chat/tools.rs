//! The tools the built-in chat offers a model, per view (ADR-149, ADR-150).
//!
//! In the DM's own view the model may also change the wiki; everywhere else (players, and a DM
//! viewing as a player) it reads only. This is the one place that decides it: the turn loop and
//! the canary tests both ask [`offered`], so they cannot drift.
//!
//! The model's actor never holds the publish scope. The one actor that does is made by
//! [`publish_actor`] for the confirm handler (a DM's click) and for the dry run that describes a
//! `set_audience` call on a card; the model never sees either.

use loreforge_domain::accounts::Role;
use loreforge_domain::agents::{AgentScope, AgentScopes, AgentToolSet};
use loreforge_domain::chat::ChatCapability;
use serde_json::Value;
use uuid::Uuid;

use crate::agent::{self, AgentActor, Channel, ToolDef};
use crate::app::AppState;

/// The tool whose every call becomes a confirmation card.
pub const SET_AUDIENCE: &str = "set_audience";

/// The actor a turn's tool calls run as. Read only for a read-only chat; in the DM's own view it
/// writes in the DM's session (re-checked under the write lock on every write) with write
/// rights and never publish.
pub fn model_actor(capability: ChatCapability, user_id: Uuid, role: Role, session: [u8; 32]) -> AgentActor {
    match capability {
        ChatCapability::ReadOnly => AgentActor {
            token_id: Uuid::nil(),
            user_id,
            role,
            tool_set: AgentToolSet::Full,
            scopes: AgentScopes::read_only(),
            channel: Channel::Token,
        },
        ChatCapability::Writes => AgentActor {
            token_id: Uuid::nil(),
            user_id,
            role: Role::Dm,
            tool_set: AgentToolSet::Full,
            scopes: AgentScopes::normalize(&[AgentScope::Write]),
            channel: Channel::Assistant { session },
        },
    }
}

/// The actor that may publish: for the confirm click and the dry run of a card, never the model.
pub fn publish_actor(user_id: Uuid, session: [u8; 32]) -> AgentActor {
    AgentActor {
        token_id: Uuid::nil(),
        user_id,
        role: Role::Dm,
        tool_set: AgentToolSet::Full,
        scopes: AgentScopes::normalize(&[AgentScope::Publish]),
        channel: Channel::Assistant { session },
    }
}

/// The tools a chat with this capability offers, which are also the only ones it may run.
pub fn offered(capability: ChatCapability, user_id: Uuid, role: Role) -> Vec<&'static ToolDef> {
    match capability {
        ChatCapability::ReadOnly => {
            let actor = model_actor(capability, user_id, role, [0; 32]);
            agent::tools_for(&actor)
                .filter(|tool| tool.scope == AgentScope::Read && !tool.dm_only)
                .collect()
        }
        // The list is made with a throwaway actor that could publish, only to include
        // `set_audience`; whether a call may publish is decided elsewhere.
        ChatCapability::Writes => agent::tools_for(&publish_actor(user_id, [0; 32])).collect(),
    }
}

/// The tools offered now: [`offered`] plus, in the DM's own view while Sourcebooks is usable, its
/// three read tools (ADR-154). Read-only chats (players, a DM viewing as one) never get them.
/// `withhold_modules` leaves them out whatever the capability: the cloud model is not sent
/// rulebook text unless a DM allowed it (ADR-155).
#[cfg_attr(not(feature = "rag"), allow(unused_variables))]
pub async fn offered_now(
    state: &AppState,
    capability: ChatCapability,
    user_id: Uuid,
    role: Role,
    withhold_modules: bool,
) -> Vec<&'static ToolDef> {
    #[cfg_attr(not(feature = "rag"), allow(unused_mut))]
    let mut tools = offered(capability, user_id, role);
    #[cfg(feature = "rag")]
    if capability == ChatCapability::Writes && !withhold_modules {
        tools.extend(agent::tools_offered_module(state, &publish_actor(user_id, [0; 32])).await);
    }
    tools
}

/// What the model is told a tool does: short, because 28 full descriptions would crowd the small
/// context of a local model. The MCP descriptions are unchanged; this is chat only. A tool with no
/// entry keeps its full description.
pub fn chat_description(tool: &ToolDef) -> &'static str {
    match tool.name {
        "whoami" => "Shows which account you act as.",
        "list_universes" => "Lists the universes with their ids.",
        "get_page" => {
            "Reads one page by id. To edit its text with update_page, send the text under '## Overview'."
        }
        "search" => "Finds pages by title (mode full: also text). Returns ids to use with get_page.",
        "get_page_tree" => "Shows a universe's pages as an indented tree.",
        "list_pages" => "Lists a universe's pages with quick facts; narrow by kind, type, status or tag.",
        "list_maps" => "Lists a universe's maps with ids.",
        "get_map" => "Reads one map: layers, pin groups, pins and areas.",
        "whats_new" => "Shows what changed recently.",
        "describe_kind" => "Explains the sheet fields of a page kind.",
        "explore_links" => "Shows the pages linked from or to a page.",
        "find_connection" => "Finds how two pages are connected.",
        "create_page" => "Creates a page. It starts hidden from players.",
        "update_page" => "Changes a page's title, summary, text or parent. Send the version you read.",
        "set_sheet_fields" => "Sets sheet facts on a page. Send the version you read.",
        "set_tags" => "Adds, removes or sets a page's tags. Send the version you read.",
        "trash_page" => "Moves a page to the trash.",
        "create_relation" => "Creates a relation between two pages. It starts hidden from players.",
        "update_relation" => "Changes a relation. Send the version you read.",
        "delete_relation" => "Deletes a relation.",
        "list_revisions" => "Lists a page's earlier revisions.",
        "restore_revision" => "Restores an earlier revision of a page. Send the version you read.",
        "create_pin" => "Adds a pin to a map. It starts hidden from players.",
        "update_pin" => "Changes a map pin.",
        "create_area" => "Adds an area to a map. It starts hidden from players.",
        "update_area" => "Changes a map area.",
        "list_still_hidden" => "Lists what players still cannot see on a page or map.",
        "set_audience" => "Changes who can see something. The DM must confirm it on a card.",
        "lookup_rules" => "Looks up a rules entry by name.",
        "get_rules_entity" => "Reads a rules entry by id.",
        "ask_sourcebooks" => "Asks the rulebook model; slow, use when lookup_rules is not enough.",
        _ => tool.description,
    }
}

/// Enums longer than this are left out of the chat's schemas: the tool still checks the value and
/// names the valid ones in its error.
const LONG_ENUM: usize = 8;

/// The argument schema as the chat sends it: the tool's own without the long property
/// descriptions, bounds, `additionalProperties` and long enums. The short description and the
/// property names carry what the model needs; the tool validates everything again.
pub fn chat_schema(tool: &ToolDef) -> Value {
    let full = tool.input_schema(Role::Player);
    let mut schema = full.clone();
    simplify(&mut schema);
    // The few properties a model cannot guess keep a short, exact description, and a long enum
    // that names the choices stays whole.
    for (key, text) in guidance(tool.name) {
        if let Some(property) = schema.pointer_mut(&format!("/properties/{key}")) {
            property["description"] = Value::from(*text);
        }
    }
    for key in KEEP_ENUM
        .iter()
        .filter(|(name, _)| *name == tool.name)
        .map(|(_, key)| key)
    {
        if let Some(values) = full.pointer(&format!("/properties/{key}/enum"))
            && let Some(property) = schema.pointer_mut(&format!("/properties/{key}"))
        {
            property["enum"] = values.clone();
        }
    }
    schema
}

/// Properties whose long enum the chat keeps: the model has to name one of them.
const KEEP_ENUM: [(&str, &str); 1] = [(SET_AUDIENCE, "target")];

/// Short descriptions that stay in the chat's schemas, for the tools whose arguments the model
/// cannot work out from their names: which ids go with which target, the shape of an audience,
/// the format of a page's text.
fn guidance(tool: &str) -> &'static [(&'static str, &'static str)] {
    match tool {
        SET_AUDIENCE => &[
            (
                "target",
                "What to change, with the ids it needs. page: pageId, version. section: also group. field: also group, field. secretBlock: secretBlockId with pageId and version, or with mapId. relation: relationId, version. relationNote: also note. map: mapId. layer: layerId. pinGroup: pinGroupId. pin: pinIds. area: areaIds.",
            ),
            (
                "audience",
                "Who may see it: kind dm (only the DM), allPlayers, or players with a players list of display names.",
            ),
            (
                "inherit",
                "Only for section and field, instead of audience: true follows the container.",
            ),
            ("version", "The page or relation version you read."),
            ("pinIds", "Pins of one map."),
            ("areaIds", "Areas of one map."),
        ],
        "lookup_rules" => &[("q", "Name, or name and field."), ("pick", "Candidate number.")],
        "update_page" => &[
            ("version", "The page version you read."),
            (
                "body",
                "The whole new text, not a change, in Markdown: ## headings, lists, **bold**, [text](https://...) links. Keep :::secret fences as you read them.",
            ),
            ("summary", "null removes the summary."),
            (
                "parentId",
                "Move the page under this page; null moves it to the top level.",
            ),
        ],
        _ => &[],
    }
}

fn simplify(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for key in [
                "description",
                "additionalProperties",
                "minLength",
                "maxLength",
                "minItems",
                "maxItems",
                "minimum",
                "maximum",
            ] {
                // A property literally named like one of these is a key of `properties`, which is
                // visited below as a map of schemas, not as a schema.
                map.remove(key);
            }
            if map
                .get("enum")
                .and_then(Value::as_array)
                .is_some_and(|values| values.len() > LONG_ENUM)
            {
                map.remove("enum");
            }
            for (key, inner) in map.iter_mut() {
                if key == "properties" {
                    if let Value::Object(properties) = inner {
                        for property in properties.values_mut() {
                            simplify(property);
                        }
                    }
                } else {
                    simplify(inner);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(simplify),
        _ => {}
    }
}

/// The characters the tool list takes in every round of a turn.
pub fn tool_chars(tools: &[&'static ToolDef]) -> usize {
    tools
        .iter()
        .map(|tool| tool.name.len() + chat_description(tool).len() + chat_schema(tool).to_string().len())
        .sum()
}

/// The characters the DM's fixed prompt takes in every round: the system prompt and every tool,
/// counted as `turn` counts them.
pub fn dm_prompt_chars() -> usize {
    let tools = offered(ChatCapability::Writes, Uuid::nil(), Role::Dm);
    loreforge_domain::chat::DM_SYSTEM_PROMPT.chars().count() + tool_chars(&tools)
}

/// The characters Sourcebooks adds to every round: its prompt paragraph and its three tools.
#[cfg(feature = "rag")]
pub fn sourcebooks_prompt_chars() -> usize {
    let tools: Vec<&'static ToolDef> = agent::module_tool_defs().iter().collect();
    loreforge_domain::chat::SOURCEBOOKS_PROMPT.chars().count() + tool_chars(&tools)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const WRITE_TOOLS: [&str; 16] = [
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

    fn names(tools: &[&'static ToolDef]) -> BTreeSet<&'static str> {
        tools.iter().map(|tool| tool.name).collect()
    }

    #[test]
    fn the_dm_own_view_offers_the_read_tools_and_the_write_tools() {
        let reads = offered(ChatCapability::ReadOnly, Uuid::nil(), Role::Dm);
        assert_eq!(reads.len(), 12);
        assert!(
            reads
                .iter()
                .all(|tool| tool.scope == AgentScope::Read && !tool.dm_only)
        );
        let writes = offered(ChatCapability::Writes, Uuid::nil(), Role::Dm);
        let expected: BTreeSet<&str> = names(&reads).into_iter().chain(WRITE_TOOLS).collect();
        assert_eq!(names(&writes), expected);
        assert_eq!(writes.len(), 28);
        // A player, or a DM viewing as one, never gets more than the read tools.
        assert_eq!(
            names(&offered(ChatCapability::ReadOnly, Uuid::nil(), Role::Player)),
            names(&reads)
        );
    }

    #[test]
    fn the_model_never_holds_the_publish_scope() {
        let actor = model_actor(ChatCapability::Writes, Uuid::nil(), Role::Dm, [7; 32]);
        assert!(actor.scopes.has(AgentScope::Write));
        assert!(!actor.scopes.has(AgentScope::Publish));
        assert!(matches!(actor.channel, Channel::Assistant { session } if session == [7; 32]));
        let read = model_actor(ChatCapability::ReadOnly, Uuid::nil(), Role::Player, [7; 32]);
        assert!(!read.scopes.has(AgentScope::Write));
        assert_eq!(read.channel, Channel::Token);
        assert!(
            publish_actor(Uuid::nil(), [7; 32])
                .scopes
                .has(AgentScope::Publish)
        );
    }

    #[test]
    fn no_chat_schema_advertises_view_as() {
        for tool in offered(ChatCapability::Writes, Uuid::nil(), Role::Dm) {
            assert!(!chat_schema(tool).to_string().contains("viewAs"), "{}", tool.name);
        }
    }

    /// The DM's tool list must leave the context to the conversation: at most 30% of the default
    /// context, at the 3 characters per token the turn budgets with (ADR-150).
    #[test]
    fn the_dm_tool_list_fits_in_a_third_of_the_default_context() {
        let tools = offered(ChatCapability::Writes, Uuid::nil(), Role::Dm);
        let chars = tool_chars(&tools);
        let budget = crate::config::DEFAULT_ASSISTANT_NUM_CTX as usize * 3 * 30 / 100;
        assert!(chars <= budget, "{chars} characters of tools, at most {budget}");
        // The system prompt takes some more.
        let prompt = loreforge_domain::chat::DM_SYSTEM_PROMPT.chars().count();
        assert!(chars + prompt <= budget + 1500, "{chars} + {prompt}");
    }

    /// The schemas of the two tools with hard arguments keep what the model needs to fill them.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_chat_schema_of_set_audience_names_every_target_and_the_audience_values() {
        let tool = offered(ChatCapability::Writes, Uuid::nil(), Role::Dm)
            .into_iter()
            .find(|tool| tool.name == SET_AUDIENCE)
            .unwrap();
        let full = tool.input_schema(Role::Player);
        let wanted = full["properties"]["target"]["enum"].as_array().unwrap().clone();
        assert!(wanted.len() > LONG_ENUM, "the case this guards: a long enum");
        let chat = chat_schema(tool);
        assert_eq!(chat["properties"]["target"]["enum"].as_array().unwrap(), &wanted);
        let text = chat.to_string();
        for kind in ["dm", "allPlayers", "players"] {
            assert!(
                chat["properties"]["audience"]["properties"]["kind"]["enum"]
                    .as_array()
                    .unwrap()
                    .contains(&Value::from(kind)),
                "{kind}"
            );
        }
        // Which id goes with which target, and the audience shape.
        for word in [
            "pageId",
            "secretBlockId",
            "relationId",
            "layerId",
            "pinGroupId",
            "pinIds",
            "areaIds",
            "display names",
        ] {
            assert!(
                chat["properties"]["target"]["description"]
                    .as_str()
                    .unwrap()
                    .contains(word)
                    || chat["properties"]["audience"]["description"]
                        .as_str()
                        .unwrap()
                        .contains(word),
                "{word}"
            );
        }
        assert!(text.len() < 2500, "short: {}", text.len());
        let update = offered(ChatCapability::Writes, Uuid::nil(), Role::Dm)
            .into_iter()
            .find(|tool| tool.name == "update_page")
            .unwrap();
        let body = chat_schema(update)["properties"]["body"]["description"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(body.contains("whole new text") && body.contains("Markdown"));
    }

    #[test]
    fn the_smallest_context_holds_the_dm_prompt_with_room_for_the_conversation() {
        let min = crate::config::MIN_ASSISTANT_NUM_CTX as usize;
        let fixed = dm_prompt_chars();
        let allowed = crate::chat::prompt_chars(min);
        assert!(
            fixed + crate::chat::MIN_ROOM_CHARS <= allowed,
            "the DM prompt takes {fixed} of the {allowed} characters a context of {min} tokens allows; \
             history and tool results need {} more. Shorten the tools or raise MIN_ASSISTANT_NUM_CTX.",
            crate::chat::MIN_ROOM_CHARS
        );
    }

    #[cfg(feature = "rag")]
    #[test]
    fn the_smallest_context_holds_the_dm_prompt_and_sourcebooks() {
        let min = crate::config::MIN_ASSISTANT_NUM_CTX as usize;
        let fixed = dm_prompt_chars();
        let extra = sourcebooks_prompt_chars();
        let allowed = crate::chat::prompt_chars(min);
        assert!(extra <= 1200, "Sourcebooks adds {extra} characters, at most 1200");
        assert!(
            fixed + extra + crate::chat::MIN_ROOM_CHARS <= allowed,
            "the DM prompt takes {fixed} and Sourcebooks {extra} of the {allowed} characters a context of \
             {min} tokens allows; history and tool results need {} more.",
            crate::chat::MIN_ROOM_CHARS
        );
    }

    #[cfg(feature = "rag")]
    #[test]
    fn the_tool_list_with_sourcebooks_fits_the_context() {
        let tools = offered(ChatCapability::Writes, Uuid::nil(), Role::Dm);
        let chars = tool_chars(&tools) + {
            let module: Vec<&'static ToolDef> = agent::module_tool_defs().iter().collect();
            tool_chars(&module)
        };
        let budget = crate::config::DEFAULT_ASSISTANT_NUM_CTX as usize * 3 * 30 / 100;
        assert!(chars <= budget, "{chars} characters of tools, at most {budget}");
    }

    #[cfg(feature = "rag")]
    #[test]
    fn module_tools_have_chat_descriptions_and_no_view_as() {
        for tool in agent::module_tool_defs() {
            assert_ne!(chat_description(tool), tool.description, "{}", tool.name);
            assert!(!chat_schema(tool).to_string().contains("viewAs"));
        }
    }
}

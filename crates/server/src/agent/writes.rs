//! The write tools (ADR-146): what a DM's agent may change, and how. Everything an agent creates
//! starts DM-only (INV-6): no tool takes an audience, an image or a `viewAs`. Content goes through
//! the same services as the REST API (`crate::services::{pages, relations}`) in one write
//! transaction opened by `begin_agent_write`, which re-checks token, owner role and scope under the
//! write lock. A change a token without the `publish` scope would make visible to players is
//! refused (`needs_publish_scope`).

use loreforge_domain::agents::AgentScope;
use loreforge_domain::audience::Audience;
use loreforge_domain::dates::InWorldDate;
use loreforge_domain::pages::{
    MentionStatus, PageKind, Title, page_markdown_with, parse_summary, project_revisions,
};
use loreforge_domain::relations::{RelationContent, RelationKind, RelationNotes};
use loreforge_domain::richtext::MarkdownOptions;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::SqliteConnection;
use uuid::Uuid;

use super::tools::{PageFormat, ToolAnnotations, ToolDef, parse};
use super::{AgentActor, Channel, SubjectKind, ToolError, ToolOutput, ToolSubject};
use crate::app::AppState;
use crate::http::ApiError;
use crate::http::json::double_option;
use crate::repo::{revisions, users};
use crate::services::accounts::{begin_agent_write, begin_assistant_write};
use crate::services::actor::WriteActor;
use crate::services::content::{load_page, page_view, snapshot_of};
use crate::services::page_edit::{self, FieldInput, RichInput, TagOp, player_names, resolve_doc};
use crate::services::pages::{self, NewPage, PagePatch};
use crate::services::relations::{self as rel, NewRelation, RelationPatch};

const MAX_FIELD_PATCHES: usize = 100;
/// The most text, in bytes, that one `set_sheet_fields` call may send across all its fields: one
/// field's worth. Parsing and merging run under the write lock, so this bounds how long a call
/// can hold it.
const MAX_FIELD_TEXT_BYTES: usize = 256 * 1024;
const REVISIONS_DEFAULT_LIMIT: usize = 20;
const REVISIONS_MAX_LIMIT: usize = 50;

const WRITE_ADD: ToolAnnotations = ToolAnnotations {
    read_only: false,
    idempotent: false,
    destructive: false,
    open_world: false,
};
const WRITE_EDIT: ToolAnnotations = WRITE_ADD;
const WRITE_DESTRUCTIVE: ToolAnnotations = ToolAnnotations {
    read_only: false,
    idempotent: true,
    destructive: true,
    open_world: false,
};
/// Overwrites the current content, which restoring again undoes.
const WRITE_OVERWRITE: ToolAnnotations = ToolAnnotations {
    read_only: false,
    idempotent: false,
    destructive: true,
    open_world: false,
};
const READ_HISTORY: ToolAnnotations = ToolAnnotations {
    read_only: true,
    idempotent: true,
    destructive: false,
    open_world: false,
};

const KINDS: [&str; 5] = ["generic", "character", "region", "site", "sessionLog"];

const MARKDOWN_NOTE: &str = "Lore Markdown: ## to #### headings, lists, tables, **bold**, *italic*, ++underline++, ==highlight==, [text](https://...), [[Label|page:<id>]] page links, and DM-only notes as a :::secret{audience=\"dm\" label=\"...\"} fence closed by a line with :::. No HTML or code blocks.";

fn format_schema() -> Value {
    json!({"type": "string", "enum": ["markdown", "json"], "description": "How the changed page is returned (default markdown)."})
}

fn relation_kinds() -> Vec<Value> {
    loreforge_domain::relations::CATALOGUE
        .iter()
        .filter_map(|meta| serde_json::to_value(meta.kind).ok())
        .collect()
}

fn notes_schema() -> Value {
    json!({
        "type": "object",
        "description": "Plain-text notes (up to 4000 characters each). They start hidden from players; null clears one.",
        "properties": {
            "nicknames": {"type": ["string", "null"]},
            "reason": {"type": ["string", "null"]},
            "commonalities": {"type": ["string", "null"]},
            "acquaintances": {"type": ["string", "null"]},
            "legalStatus": {"type": ["string", "null"]},
            "sharedSecrets": {"type": ["string", "null"]}
        },
        "additionalProperties": false
    })
}

fn date_schema() -> Value {
    json!({
        "type": ["object", "null"],
        "description": "An in-world date: {\"sortKey\": <integer that orders dates>, \"display\": \"3rd of Mirtul, 1492 DR\"}. null clears it.",
        "properties": {"sortKey": {"type": "integer"}, "display": {"type": "string"}},
        "required": ["sortKey", "display"],
        "additionalProperties": false
    })
}

/// The write tools, in the order they are offered, after the read tools.
pub(super) const WRITE_TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "create_page",
        title: "Create a page",
        description: "Creates a page. It starts DM-only: no player can see it until the DM publishes it; you cannot publish. Give the text as Lore Markdown in body (or an exact document in bodyJson). Use describe_kind for the fields of a kind, and search first so you do not duplicate a page.",
        annotations: WRITE_ADD,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "universeId": {"type": "string", "description": "The universe id (a UUID from list_universes)."},
                    "kind": {"type": "string", "enum": KINDS, "description": "The page kind."},
                    "title": {"type": "string", "description": "The page title."},
                    "parentId": {"type": "string", "description": "A page to file this one under (a UUID); must be allowed for the kind (describe_kind)."},
                    "summary": {"type": "string", "description": "One or two sentences, shown in previews."},
                    "body": {"type": "string", "description": format!("The page text. {MARKDOWN_NOTE}")},
                    "bodyJson": {"type": "object", "description": "The page text as an exact TipTap document, instead of body."},
                    "sheetFields": {
                        "type": "array",
                        "maxItems": MAX_FIELD_PATCHES,
                        "description": "Facts of the kind's sheet, by section (group) and field key from describe_kind.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "group": {"type": "string"},
                                "field": {"type": "string"},
                                "value": {"description": "The value in the field's type (describe_kind): a string for text, a number, {\"key\": \"<option>\"} for a choice, a list of strings for lists; rich-text fields take Lore Markdown (a string) or {\"json\": <document>}."}
                            },
                            "required": ["group", "field", "value"],
                            "additionalProperties": false
                        }
                    },
                    "tags": {"type": "array", "items": {"type": "string"}, "description": "Tags; new ones are created hidden from players."},
                    "format": format_schema()
                },
                "required": ["universeId", "kind", "title"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "update_page",
        title: "Update a page",
        description: "Changes a page's title, summary, text or place in the tree. Without the publish scope you can't change what players can already read on a page they see (title, summary, parent, tags, text, fields); DM-only secret blocks and fields stay editable. Send the version you read; if the page changed meanwhile you get the current version, so re-read it with get_page and retry. To edit the text, send the whole text under the page's '## Overview' heading (without the heading) as body; keep secret-block fences as you read them, id attribute included, so their audience stays. You cannot change who may see a page, and you cannot show a secret block to more players without a token that may publish. Audience, tags and sheet fields have their own tools.",
        annotations: WRITE_EDIT,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "pageId": {"type": "string", "description": "The page id (a UUID)."},
                    "version": {"type": "integer", "description": "The page version you read (the Version in its DM info)."},
                    "title": {"type": "string"},
                    "summary": {"type": ["string", "null"], "description": "null removes the summary."},
                    "body": {"type": "string", "description": format!("The whole new text. {MARKDOWN_NOTE}")},
                    "bodyJson": {"type": "object", "description": "The whole new text as an exact TipTap document, instead of body."},
                    "parentId": {"type": ["string", "null"], "description": "Move the page under this page; null moves it to the top level."},
                    "format": format_schema()
                },
                "required": ["pageId", "version"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "set_sheet_fields",
        title: "Set sheet fields",
        description: "Sets or clears facts on a page's sheet (a character's status, a site's type, ...). Use describe_kind for the section (group) and field keys. Only values change; who can see a field does not. Without the publish scope only fields no player can see (such as the DM group) can change on a page players see. Send the version you read. At most 100 fields per call, saved as one change.",
        annotations: WRITE_EDIT,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "pageId": {"type": "string", "description": "The page id (a UUID)."},
                    "version": {"type": "integer", "description": "The page version you read."},
                    "fields": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_FIELD_PATCHES,
                        "items": {
                            "type": "object",
                            "properties": {
                                "group": {"type": "string"},
                                "field": {"type": "string"},
                                "value": {"description": "The value in the field's type (describe_kind): a string for text, a number, {\"key\": \"<option>\"} for a choice, a list of strings for lists; omit or null to clear. Rich-text fields take Lore Markdown (a string) or {\"json\": <document>}."}
                            },
                            "required": ["group", "field"],
                            "additionalProperties": false
                        }
                    },
                    "format": format_schema()
                },
                "required": ["pageId", "version", "fields"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "set_tags",
        title: "Set tags",
        description: "Changes a page's tags: add and remove names, or set the whole list. New tags are created hidden from players. Adding a tag players can already see to a page they can see needs a token that may publish. Send the version you read.",
        annotations: WRITE_EDIT,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "pageId": {"type": "string", "description": "The page id (a UUID)."},
                    "version": {"type": "integer", "description": "The page version you read."},
                    "add": {"type": "array", "items": {"type": "string"}, "description": "Tags to add (1 to 40 characters each)."},
                    "remove": {"type": "array", "items": {"type": "string"}, "description": "Tags to remove."},
                    "set": {"type": "array", "items": {"type": "string"}, "description": "The complete tag list, instead of add and remove."},
                    "format": format_schema()
                },
                "required": ["pageId", "version"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "trash_page",
        title: "Move a page to the trash",
        description: "Moves a page to the trash, hiding it from everyone. A DM can restore it from the trash in the app; you cannot purge it.",
        annotations: WRITE_DESTRUCTIVE,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {"pageId": {"type": "string", "description": "The page id (a UUID)."}},
                "required": ["pageId"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "create_relation",
        title: "Create a relation",
        description: "Links two pages with a relation (for example friendOf, memberOf, bornIn); describe_kind and the page's Relations section show what exists. The relation starts DM-only. Relations are not part of a page's revision history, so a change here cannot be undone with restore_revision.",
        annotations: WRITE_ADD,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "sourcePageId": {"type": "string", "description": "The page the relation is read from (\"A is the friend of B\": A)."},
                    "targetPageId": {"type": "string", "description": "The other page."},
                    "kind": {"type": "string", "enum": relation_kinds()},
                    "customLabel": {"type": "string", "description": "Kind custom only: the label read from the source."},
                    "customInverse": {"type": "string", "description": "Kind custom only: the label read from the target."},
                    "descriptor": {"type": "string", "description": "Free text such as \"older brother\"."},
                    "attitudeForward": {"type": "integer", "minimum": -3, "maximum": 3, "description": "The source's attitude toward the target."},
                    "attitudeBackward": {"type": "integer", "minimum": -3, "maximum": 3, "description": "The target's attitude toward the source."},
                    "since": date_schema(),
                    "until": date_schema(),
                    "notes": notes_schema()
                },
                "required": ["sourcePageId", "targetPageId", "kind"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "update_relation",
        title: "Update a relation",
        description: "Changes a relation: its kind, direction (sourcePageId names the page it is read from), descriptor, attitudes, dates or notes. Send the relation's version; on a conflict you get the current one. null clears a value. Who can see the relation does not change. Without the publish scope, a relation players can already see only accepts changes to its DM-only notes. Not part of any page's revision history.",
        annotations: WRITE_EDIT,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "relationId": {"type": "string", "description": "The relation id (a UUID)."},
                    "version": {"type": "integer", "description": "The relation's version (dm.version in its view)."},
                    "kind": {"type": "string", "enum": relation_kinds()},
                    "sourcePageId": {"type": "string", "description": "Read the relation from this one of its two pages."},
                    "customLabel": {"type": ["string", "null"]},
                    "customInverse": {"type": ["string", "null"]},
                    "descriptor": {"type": ["string", "null"]},
                    "attitudeForward": {"type": ["integer", "null"], "minimum": -3, "maximum": 3},
                    "attitudeBackward": {"type": ["integer", "null"], "minimum": -3, "maximum": 3},
                    "since": date_schema(),
                    "until": date_schema(),
                    "notes": notes_schema()
                },
                "required": ["relationId", "version"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "delete_relation",
        title: "Delete a relation",
        description: "Deletes a relation from both pages. This cannot be undone: relations are not kept in revision history. Pass the version you read to be sure it did not change.",
        annotations: WRITE_DESTRUCTIVE,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "relationId": {"type": "string", "description": "The relation id (a UUID)."},
                    "version": {"type": "integer", "description": "The relation's version; the delete is refused if it changed."}
                },
                "required": ["relationId"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "list_revisions",
        title: "List a page's revisions",
        description: "Lists a page's saved revisions, newest first, with who made each (changes by an agent show the token's name as viaTokenName). Use it to review what an agent changed.",
        annotations: READ_HISTORY,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Read,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "pageId": {"type": "string", "description": "The page id (a UUID)."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": REVISIONS_MAX_LIMIT, "description": "How many revisions at most (default 20)."}
                },
                "required": ["pageId"],
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "restore_revision",
        title: "Restore a revision",
        description: "Puts a page's title, summary, text, sheet and tags back to an earlier revision (a new revision is saved, so restoring again undoes it). Send the page version you read. A restore that would show content to players that is hidden now, or change what players can read on a page they see, is refused unless the token may publish and confirmWidening is true.",
        annotations: WRITE_OVERWRITE,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "pageId": {"type": "string", "description": "The page id (a UUID)."},
                    "revisionId": {"type": "string", "description": "The revision id (from list_revisions)."},
                    "version": {"type": "integer", "description": "The page version you read."},
                    "confirmWidening": {"type": "boolean", "description": "Only for tokens that may publish: confirm that restoring may show hidden content to players."},
                    "format": format_schema()
                },
                "required": ["pageId", "revisionId", "version"],
                "additionalProperties": false
            })
        },
    },
];

/// Runs a write tool. `name` is one of [`WRITE_TOOLS`].
pub(super) async fn call(
    state: &AppState,
    actor: &AgentActor,
    name: &str,
    arguments: Value,
) -> Result<ToolOutput, ToolError> {
    match name {
        "create_page" => create_page(state, actor, parse(arguments)?).await,
        "update_page" => update_page(state, actor, parse(arguments)?).await,
        "set_sheet_fields" => set_sheet_fields(state, actor, parse(arguments)?).await,
        "set_tags" => set_tags(state, actor, parse(arguments)?).await,
        "trash_page" => trash_page(state, actor, parse(arguments)?).await,
        "create_relation" => create_relation(state, actor, parse(arguments)?).await,
        "update_relation" => update_relation(state, actor, parse(arguments)?).await,
        "delete_relation" => delete_relation(state, actor, parse(arguments)?).await,
        "list_revisions" => list_revisions(state, actor, parse(arguments)?).await,
        "restore_revision" => restore_revision(state, actor, parse(arguments)?).await,
        _ => Err(ToolError::UnknownTool),
    }
}

pub(super) type Tx = sqlx::Transaction<'static, sqlx::Sqlite>;

/// The write transaction, with the token re-checked under the write lock. Anything but a live DM
/// token holding `need` is the answer for a tool that does not exist.
pub(super) async fn begin(
    state: &AppState,
    actor: &AgentActor,
    need: AgentScope,
) -> Result<(Tx, WriteActor), ToolError> {
    match actor.channel {
        Channel::Token => {
            let Some((tx, token, scopes)) = begin_agent_write(state, actor, need).await? else {
                return Err(ToolError::UnknownTool);
            };
            // The scopes as they are under the lock, not as the request started with.
            let mut live = actor.clone();
            live.scopes = scopes;
            Ok((tx, WriteActor::token(&live, token.name)))
        }
        Channel::Assistant { session } => {
            let Some((tx, _)) = begin_assistant_write(state, actor, &session, need).await? else {
                return Err(ToolError::UnknownTool);
            };
            Ok((tx, WriteActor::assistant(actor)))
        }
    }
}

/// An error from a page write; a stale version carries the current one.
pub(super) async fn page_error(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    id: Uuid,
    err: ApiError,
) -> ToolError {
    if err.code() == "version_conflict"
        && let Ok(Some(page)) = load_page(conn, &actor.viewer(), id).await
    {
        return ToolError::VersionConflict {
            current_version: page.version,
        };
    }
    err.into()
}

fn body_input(body: Option<String>, body_json: Option<Value>) -> Result<Option<RichInput>, ToolError> {
    match (body, body_json) {
        (Some(_), Some(_)) => Err(ToolError::InvalidArgs(
            "Send either body (Lore Markdown) or bodyJson, not both.".to_owned(),
        )),
        (Some(markdown), None) => Ok(Some(RichInput::Markdown(markdown))),
        (None, Some(json)) => Ok(Some(RichInput::Json(json))),
        (None, None) => Ok(None),
    }
}

fn fields_of(raw: Vec<FieldArg>) -> Result<Vec<FieldInput>, ToolError> {
    if raw.len() > MAX_FIELD_PATCHES {
        return Err(ToolError::InvalidArgs(format!(
            "At most {MAX_FIELD_PATCHES} fields per call."
        )));
    }
    let text: usize = raw
        .iter()
        .filter_map(|field| field.value.as_ref())
        .map(|value| match value {
            Value::String(text) => text.len(),
            Value::Object(_) => value.to_string().len(),
            _ => 0,
        })
        .sum();
    if text > MAX_FIELD_TEXT_BYTES {
        return Err(ToolError::InvalidArgs(format!(
            "fields: at most {} KiB of text per call across all fields. Send the rest in another call.",
            MAX_FIELD_TEXT_BYTES / 1024
        )));
    }
    Ok(raw
        .into_iter()
        .map(|field| FieldInput {
            group: field.group,
            field: field.field,
            value: field.value,
        })
        .collect())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FieldArg {
    group: String,
    field: String,
    #[serde(default)]
    value: Option<Value>,
}

/// The changed page, read back as the DM, with what the agent should know about it.
async fn page_output(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    id: Uuid,
    format: PageFormat,
    revision_changed: bool,
) -> Result<ToolOutput, ToolError> {
    let view = page_view(tx, &actor.viewer(), id).await?;
    let subject = ToolSubject::new(SubjectKind::Page, view.get().id, &view.get().title);
    let (live, unresolved): (bool, Vec<String>) = view.get().dm.as_ref().map_or((false, Vec::new()), |dm| {
        (
            dm.effective_audience != Audience::Dm,
            dm.mentions
                .iter()
                .filter(|mention| matches!(mention.status, MentionStatus::Missing | MentionStatus::Deleted))
                .map(|mention| mention.page_id.to_string())
                .collect(),
        )
    });
    let mut out = match format {
        PageFormat::Json => ToolOutput::from_projected(&view)?,
        PageFormat::Markdown => {
            let names = users::display_names(&mut *tx).await?;
            let lookup = |player: Uuid| names.get(&player).cloned();
            ToolOutput::from_rendered_with_data("page", &view, |view| {
                page_markdown_with(view, &lookup, None, &MarkdownOptions { secret_ids: true })
            })?
        }
    };
    if revision_changed && let Some(latest) = revisions::latest(&mut *tx, id).await? {
        out = out.with_field("createdRevision", json!(latest.id));
    }
    Ok(out
        .with_field("liveForPlayers", json!(live))
        .with_field("unresolvedMentions", json!(unresolved))
        .with_subject(subject))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreatePageArgs {
    universe_id: Uuid,
    kind: PageKind,
    title: String,
    parent_id: Option<Uuid>,
    summary: Option<String>,
    body: Option<String>,
    body_json: Option<Value>,
    sheet_fields: Option<Vec<FieldArg>>,
    tags: Option<Vec<String>>,
    #[serde(default)]
    format: PageFormat,
}

async fn create_page(
    state: &AppState,
    actor: &AgentActor,
    args: CreatePageArgs,
) -> Result<ToolOutput, ToolError> {
    let title = Title::parse(&args.title).map_err(ApiError::from)?;
    let summary = parse_summary(args.summary.as_deref()).map_err(ApiError::from)?;
    let input = body_input(args.body, args.body_json)?;
    let fields = fields_of(args.sheet_fields.unwrap_or_default())?;
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    let names = player_names(&mut tx).await?;
    let body = match input {
        Some(input) => resolve_doc(&writer, None, input, &names, "body").await?,
        None => Default::default(),
    };
    let sheet = page_edit::new_sheet(&writer, args.kind, fields, &names).await?;
    let now = state.clock.now_ms();
    let id = pages::create_page(
        &mut tx,
        &writer,
        now,
        NewPage {
            universe_id: args.universe_id,
            kind: args.kind,
            title,
            summary,
            image: None,
            parent_id: args.parent_id,
            body,
            // INV-6: agents never publish.
            audience: Audience::Dm,
            tags: args.tags,
            sheet,
        },
    )
    .await?;
    let out = page_output(&mut tx, &writer, id, args.format, true).await?;
    tx.commit().await?;
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdatePageArgs {
    page_id: Uuid,
    version: i64,
    title: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    summary: Option<Option<String>>,
    body: Option<String>,
    body_json: Option<Value>,
    #[serde(default, deserialize_with = "double_option")]
    parent_id: Option<Option<Uuid>>,
    #[serde(default)]
    format: PageFormat,
}

async fn update_page(
    state: &AppState,
    actor: &AgentActor,
    args: UpdatePageArgs,
) -> Result<ToolOutput, ToolError> {
    let title = args
        .title
        .as_deref()
        .map(Title::parse)
        .transpose()
        .map_err(ApiError::from)?;
    let summary = args
        .summary
        .map(|summary| parse_summary(summary.as_deref()))
        .transpose()
        .map_err(ApiError::from)?;
    let input = body_input(args.body, args.body_json)?;
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    let page = load_page(&mut tx, &writer.viewer(), args.page_id)
        .await?
        .ok_or(ToolError::NotFound)?;
    if page.version != args.version {
        return Err(ToolError::VersionConflict {
            current_version: page.version,
        });
    }
    let before = snapshot_of(&page);
    let body = match input {
        Some(input) => {
            let names = player_names(&mut tx).await?;
            Some(resolve_doc(&writer, Some(&page.body), input, &names, "body").await?)
        }
        None => None,
    };
    let patch = PagePatch {
        title,
        summary,
        body,
        parent_id: args.parent_id,
        ..PagePatch::default()
    };
    if let Err(err) = pages::update_page(
        &mut tx,
        &writer,
        state.clock.now_ms(),
        args.page_id,
        args.version,
        patch,
    )
    .await
    {
        return Err(page_error(&mut tx, &writer, args.page_id, err).await);
    }
    let changed = changed_since(&mut tx, &writer, args.page_id, &before).await?;
    let out = page_output(&mut tx, &writer, args.page_id, args.format, changed).await?;
    tx.commit().await?;
    state.derive.wake();
    Ok(out)
}

/// Whether the page's saved content differs from `before`.
async fn changed_since(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    id: Uuid,
    before: &loreforge_domain::pages::RevisionSnapshot,
) -> Result<bool, ToolError> {
    let page = load_page(conn, &actor.viewer(), id)
        .await?
        .ok_or(ToolError::NotFound)?;
    Ok(snapshot_of(&page) != *before)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetSheetFieldsArgs {
    page_id: Uuid,
    version: i64,
    fields: Vec<FieldArg>,
    #[serde(default)]
    format: PageFormat,
}

async fn set_sheet_fields(
    state: &AppState,
    actor: &AgentActor,
    args: SetSheetFieldsArgs,
) -> Result<ToolOutput, ToolError> {
    if args.fields.is_empty() {
        return Err(ToolError::InvalidArgs("Send at least one field.".to_owned()));
    }
    let fields = fields_of(args.fields)?;
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    let page = load_page(&mut tx, &writer.viewer(), args.page_id)
        .await?
        .ok_or(ToolError::NotFound)?;
    if page.version != args.version {
        return Err(ToolError::VersionConflict {
            current_version: page.version,
        });
    }
    let before = snapshot_of(&page);
    page_edit::set_sheet_fields(
        &mut tx,
        &writer,
        state.clock.now_ms(),
        args.page_id,
        args.version,
        fields,
    )
    .await?;
    let changed = changed_since(&mut tx, &writer, args.page_id, &before).await?;
    let out = page_output(&mut tx, &writer, args.page_id, args.format, changed).await?;
    tx.commit().await?;
    state.derive.wake();
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetTagsArgs {
    page_id: Uuid,
    version: i64,
    add: Option<Vec<String>>,
    remove: Option<Vec<String>>,
    set: Option<Vec<String>>,
    #[serde(default)]
    format: PageFormat,
}

async fn set_tags(state: &AppState, actor: &AgentActor, args: SetTagsArgs) -> Result<ToolOutput, ToolError> {
    let op = match (args.set, args.add, args.remove) {
        (Some(set), None, None) => TagOp::Set(set),
        (Some(_), _, _) => {
            return Err(ToolError::InvalidArgs(
                "Send either set, or add and remove.".to_owned(),
            ));
        }
        (None, add, remove) => TagOp::Change {
            add: add.unwrap_or_default(),
            remove: remove.unwrap_or_default(),
        },
    };
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    let page = load_page(&mut tx, &writer.viewer(), args.page_id)
        .await?
        .ok_or(ToolError::NotFound)?;
    if page.version != args.version {
        return Err(ToolError::VersionConflict {
            current_version: page.version,
        });
    }
    let before = snapshot_of(&page);
    page_edit::set_tags(
        &mut tx,
        &writer,
        state.clock.now_ms(),
        args.page_id,
        args.version,
        op,
    )
    .await?;
    let changed = changed_since(&mut tx, &writer, args.page_id, &before).await?;
    let out = page_output(&mut tx, &writer, args.page_id, args.format, changed).await?;
    tx.commit().await?;
    state.derive.wake();
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PageIdArgs {
    page_id: Uuid,
}

/// Why a call that takes something away from players is refused without `publish`.
fn take_away_message(what: &str, act: &str, channel: &Channel) -> String {
    let needs = match channel {
        Channel::Assistant { .. } => "the DM's confirmation",
        Channel::Token => "a token with the publish scope",
    };
    format!("Players can already see this {what}. {act} takes it away from them, so it needs {needs}.")
}

async fn trash_page(state: &AppState, actor: &AgentActor, args: PageIdArgs) -> Result<ToolOutput, ToolError> {
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    // A page players can read goes away only with `publish` (ADR-146), or in the DM's chat on the
    // DM's click (ADR-150).
    if !writer.can_widen && pages::is_live_for_players(&mut tx, &writer, args.page_id).await? {
        return Err(ToolError::PublishRefusal {
            message: take_away_message("page", "Moving it to the trash", &actor.channel),
        });
    }
    pages::trash_page(&mut tx, &writer, state.clock.now_ms(), args.page_id).await?;
    tx.commit().await?;
    state.derive.wake();
    Ok(ToolOutput::ack(
        "Page moved to the trash. A DM can restore it from the trash.",
    ))
}

/// Notes as an agent sends them: plain text per slot, null clears.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NotesArg {
    #[serde(default, deserialize_with = "double_option")]
    nicknames: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    reason: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    commonalities: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    acquaintances: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    legal_status: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    shared_secrets: Option<Option<String>>,
}

impl NotesArg {
    /// The stored notes with these values set. A slot whose text an agent writes, new or
    /// replaced, whatever audience it kept, gets a DM-only one whatever the relation's audience, so revealing the relation later never
    /// shows an unreviewed note.
    fn apply(self, stored: &RelationNotes) -> Result<RelationNotes, ToolError> {
        let mut data = serde_json::to_value(stored).unwrap_or(Value::Null);
        let Some(root) = data.as_object_mut() else {
            return Err(ToolError::Internal);
        };
        let dm = serde_json::to_value(Audience::Dm).map_err(|_| ToolError::Internal)?;
        for (key, value) in [
            ("nicknames", self.nicknames),
            ("reason", self.reason),
            ("commonalities", self.commonalities),
            ("acquaintances", self.acquaintances),
            ("legalStatus", self.legal_status),
            ("sharedSecrets", self.shared_secrets),
        ] {
            let Some(value) = value else { continue };
            let slot = root
                .entry(key.to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            let Some(slot) = slot.as_object_mut() else {
                return Err(ToolError::Internal);
            };
            match value {
                Some(text) => {
                    slot.insert("value".to_owned(), Value::String(text));
                    slot.insert("audience".to_owned(), dm.clone());
                }
                None => {
                    slot.remove("value");
                }
            }
        }
        serde_json::from_value(data).map_err(|_| {
            ToolError::InvalidArgs("notes: a note is plain text of up to 4000 characters.".to_owned())
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateRelationArgs {
    source_page_id: Uuid,
    target_page_id: Uuid,
    kind: RelationKind,
    custom_label: Option<String>,
    custom_inverse: Option<String>,
    descriptor: Option<String>,
    attitude_forward: Option<i8>,
    attitude_backward: Option<i8>,
    since: Option<InWorldDate>,
    until: Option<InWorldDate>,
    notes: Option<NotesArg>,
}

async fn create_relation(
    state: &AppState,
    actor: &AgentActor,
    args: CreateRelationArgs,
) -> Result<ToolOutput, ToolError> {
    let notes = args.notes.unwrap_or_default().apply(&RelationNotes::default())?;
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    let id = rel::create_relation(
        &mut tx,
        &writer,
        state.clock.now_ms(),
        state.clock.now_ms(),
        NewRelation {
            source: args.source_page_id,
            target: args.target_page_id,
            kind: args.kind,
            content: RelationContent {
                custom_label: args.custom_label,
                custom_inverse: args.custom_inverse,
                descriptor: args.descriptor,
                attitude_forward: args.attitude_forward,
                attitude_backward: args.attitude_backward,
                since: args.since,
                until: args.until,
                notes,
            },
            // INV-6: agents never publish.
            audience: Audience::Dm,
        },
    )
    .await?;
    let view = rel::relation_view(&mut tx, &writer.viewer(), id).await?;
    let out = ToolOutput::from_projected(&view)?;
    let out = with_source_subject(&mut tx, &writer, id, out).await?;
    tx.commit().await?;
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateRelationArgs {
    relation_id: Uuid,
    version: i64,
    kind: Option<RelationKind>,
    source_page_id: Option<Uuid>,
    #[serde(default, deserialize_with = "double_option")]
    custom_label: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    custom_inverse: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    descriptor: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    attitude_forward: Option<Option<i8>>,
    #[serde(default, deserialize_with = "double_option")]
    attitude_backward: Option<Option<i8>>,
    #[serde(default, deserialize_with = "double_option")]
    since: Option<Option<InWorldDate>>,
    #[serde(default, deserialize_with = "double_option")]
    until: Option<Option<InWorldDate>>,
    notes: Option<NotesArg>,
}

/// Marks a relation write's result as about the page the relation is read from, by the title the DM
/// sees, so the chat's step line links it.
async fn with_source_subject(
    conn: &mut SqliteConnection,
    writer: &WriteActor,
    relation: Uuid,
    out: ToolOutput,
) -> Result<ToolOutput, ToolError> {
    let source = rel::find_live(&mut *conn, relation)
        .await
        .map_err(ToolError::from)?
        .record
        .source;
    let Some(page) = load_page(conn, &writer.viewer(), source).await? else {
        return Ok(out);
    };
    Ok(out.with_subject(ToolSubject::new(SubjectKind::Page, page.id, &page.title)))
}

/// An error from a relation write; a stale version carries the current one.
async fn relation_error(conn: &mut SqliteConnection, id: Uuid, err: ApiError) -> ToolError {
    if err.code() == "version_conflict"
        && let Ok(candidate) = rel::find_live(conn, id).await
    {
        return ToolError::VersionConflict {
            current_version: candidate.record.version,
        };
    }
    err.into()
}

async fn update_relation(
    state: &AppState,
    actor: &AgentActor,
    args: UpdateRelationArgs,
) -> Result<ToolOutput, ToolError> {
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    let stored = rel::find_live(&mut tx, args.relation_id)
        .await
        .map_err(ToolError::from)?
        .record;
    if stored.version != args.version {
        return Err(ToolError::VersionConflict {
            current_version: stored.version,
        });
    }
    let notes = args
        .notes
        .map(|notes| notes.apply(&stored.content.notes))
        .transpose()?;
    let now = state.clock.now_ms();
    let patch = RelationPatch {
        kind: args.kind,
        source: args.source_page_id,
        custom_label: args.custom_label,
        custom_inverse: args.custom_inverse,
        descriptor: args.descriptor,
        attitude_forward: args.attitude_forward,
        attitude_backward: args.attitude_backward,
        since: args.since,
        until: args.until,
        notes,
        // No tool changes who sees a relation.
        audience: None,
    };
    if let Err(err) =
        rel::update_relation(&mut tx, &writer, now, now, args.relation_id, args.version, patch).await
    {
        return Err(relation_error(&mut tx, args.relation_id, err).await);
    }
    let view = rel::relation_view(&mut tx, &writer.viewer(), args.relation_id).await?;
    let out = ToolOutput::from_projected(&view)?;
    let out = with_source_subject(&mut tx, &writer, args.relation_id, out).await?;
    tx.commit().await?;
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeleteRelationArgs {
    relation_id: Uuid,
    version: Option<i64>,
}

async fn delete_relation(
    state: &AppState,
    actor: &AgentActor,
    args: DeleteRelationArgs,
) -> Result<ToolOutput, ToolError> {
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    let stored = rel::find_live(&mut tx, args.relation_id)
        .await
        .map_err(ToolError::from)?
        .record;
    if args.version.is_some_and(|version| version != stored.version) {
        return Err(ToolError::VersionConflict {
            current_version: stored.version,
        });
    }
    if !writer.can_widen && rel::is_live_for_players(&mut tx, args.relation_id).await? {
        return Err(ToolError::PublishRefusal {
            message: take_away_message("relation", "Deleting it", &actor.channel),
        });
    }
    rel::delete_relation(&mut tx, &writer, state.clock.now_ms(), args.relation_id).await?;
    tx.commit().await?;
    Ok(ToolOutput::ack("Relation deleted."))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListRevisionsArgs {
    page_id: Uuid,
    limit: Option<usize>,
}

async fn list_revisions(
    state: &AppState,
    actor: &AgentActor,
    args: ListRevisionsArgs,
) -> Result<ToolOutput, ToolError> {
    let limit = args.limit.unwrap_or(REVISIONS_DEFAULT_LIMIT);
    if !(1..=REVISIONS_MAX_LIMIT).contains(&limit) {
        return Err(ToolError::InvalidArgs(format!(
            "limit must be between 1 and {REVISIONS_MAX_LIMIT} (default {REVISIONS_DEFAULT_LIMIT})."
        )));
    }
    let viewer = actor.viewer();
    let mut tx = state.db.reader.begin().await?;
    load_page(&mut tx, &viewer, args.page_id)
        .await?
        .ok_or(ToolError::NotFound)?;
    let mut records = revisions::list(&mut *tx, args.page_id)
        .await?
        .into_iter()
        .map(revisions::RevisionRow::into_record)
        .collect::<Result<Vec<_>, _>>()?;
    records.truncate(limit);
    let projected = project_revisions(&viewer, &records).map_err(|_| ToolError::NotFound)?;
    ToolOutput::from_projected_under("revisions", &projected)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RestoreRevisionArgs {
    page_id: Uuid,
    revision_id: Uuid,
    version: i64,
    #[serde(default)]
    confirm_widening: bool,
    #[serde(default)]
    format: PageFormat,
}

async fn restore_revision(
    state: &AppState,
    actor: &AgentActor,
    args: RestoreRevisionArgs,
) -> Result<ToolOutput, ToolError> {
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    let page = load_page(&mut tx, &writer.viewer(), args.page_id)
        .await?
        .ok_or(ToolError::NotFound)?;
    if page.version != args.version {
        return Err(ToolError::VersionConflict {
            current_version: page.version,
        });
    }
    if let Err(err) = pages::restore_revision(
        &mut tx,
        &writer,
        state.clock.now_ms(),
        args.page_id,
        args.revision_id,
        args.version,
        args.confirm_widening,
    )
    .await
    {
        return Err(page_error(&mut tx, &writer, args.page_id, err).await);
    }
    let out = page_output(&mut tx, &writer, args.page_id, args.format, true).await?;
    tx.commit().await?;
    state.derive.wake();
    Ok(out)
}

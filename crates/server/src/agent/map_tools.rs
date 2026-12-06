//! The map tools (ADR-148): pins and areas on a map that already has its image. Everything an agent
//! adds starts DM-only (INV-6): no map tool takes an audience, an image or a `viewAs`, and no map
//! tool changes who sees anything. A token without the `publish` scope also can't touch a pin or an
//! area some player sees, nor move one into a container that would show it
//! (`services::maps`, the live-part rule). Maps have no revisions: the trace of a write is the map's
//! `updated_by` (the token's owner) and a log line naming the token and the tool.

use loreforge_domain::agents::AgentScope;
use loreforge_domain::audience::Audience;
use loreforge_domain::maps::{
    AreaShape, PartRef, PinColor, PinIcon, PinLink, map_part_markdown, parse_pin_label, project_area_part,
    project_pin_part,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::tools::{ToolAnnotations, ToolDef, parse};
use super::writes::begin;
use super::{AgentActor, SubjectKind, ToolError, ToolOutput, ToolSubject};
use crate::app::AppState;
use crate::http::ApiError;
use crate::http::json::double_option;
use crate::repo::users;
use crate::services::maps::{self as maps, AreaPatch, DescriptionInput, NewArea, NewPin, PinPatch};
use crate::services::page_edit::{PlayerNames, RichInput, player_names, resolve_pin_description};

const MAP_ADD: ToolAnnotations = ToolAnnotations {
    read_only: false,
    idempotent: false,
    destructive: false,
    open_world: false,
};
const MAP_EDIT: ToolAnnotations = MAP_ADD;

const DESCRIPTION_NOTE: &str = "Short Lore Markdown: paragraphs, **bold**, *italic*, [text](https://...) links and [[Label|page:<id>]] page links. No headings, lists, tables, code, images or secret blocks. Or {\"json\": <exact document>}.";
const LINK_NOTE: &str =
    "Where a click leads: {\"page\": \"<page id>\"} or {\"map\": \"<another map's id>\"}.";

fn icon_keys() -> Vec<&'static str> {
    PinIcon::ALL.iter().map(|icon| icon.key()).collect()
}

fn color_keys() -> Vec<&'static str> {
    PinColor::ALL.iter().map(|color| color.key()).collect()
}

fn shape_schema() -> Value {
    json!({
        "type": "object",
        "description": "The outline in base-image pixels, origin top-left, entirely on the image: a polygon (3 to 500 corners), a rectangle (top-left corner and size) or a circle (centre and radius).",
        "oneOf": [
            {
                "properties": {
                    "kind": {"const": "polygon"},
                    "points": {
                        "type": "array",
                        "minItems": 3,
                        "maxItems": 500,
                        "items": {
                            "type": "object",
                            "properties": {"x": {"type": "number"}, "y": {"type": "number"}},
                            "required": ["x", "y"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["kind", "points"],
                "additionalProperties": false
            },
            {
                "properties": {
                    "kind": {"const": "rectangle"},
                    "x": {"type": "number"},
                    "y": {"type": "number"},
                    "width": {"type": "number"},
                    "height": {"type": "number"}
                },
                "required": ["kind", "x", "y", "width", "height"],
                "additionalProperties": false
            },
            {
                "properties": {
                    "kind": {"const": "circle"},
                    "x": {"type": "number"},
                    "y": {"type": "number"},
                    "radius": {"type": "number"}
                },
                "required": ["kind", "x", "y", "radius"],
                "additionalProperties": false
            }
        ]
    })
}

fn link_schema(nullable: bool) -> Value {
    json!({
        "type": if nullable { json!(["object", "null"]) } else { json!("object") },
        "description": LINK_NOTE,
        "properties": {
            "page": {"type": "string"},
            "map": {"type": "string"}
        },
        "additionalProperties": false
    })
}

/// The properties pins and areas share; `nullable` ones can be cleared by an update with null.
fn part_properties(nullable: bool, with_icon: bool) -> serde_json::Map<String, Value> {
    let maybe = |ty: &str| if nullable { json!([ty, "null"]) } else { json!(ty) };
    let mut properties = serde_json::Map::new();
    properties.insert(
        "label".to_owned(),
        json!({"type": "string", "minLength": 1, "maxLength": 100, "description": "The name shown on the map (one line, up to 100 characters)."}),
    );
    properties.insert(
        "showLabel".to_owned(),
        json!({"type": "boolean", "description": "Whether the label is written next to it (default true)."}),
    );
    if with_icon {
        properties.insert(
            "icon".to_owned(),
            json!({"type": maybe("string"), "enum": with_null(icon_keys(), nullable), "description": "The pin's icon; without one, its group's or the default."}),
        );
    }
    properties.insert(
        "color".to_owned(),
        json!({"type": maybe("string"), "enum": with_null(color_keys(), nullable), "description": "Its colour; without one, its group's or the default."}),
    );
    properties.insert(
        "description".to_owned(),
        json!({"type": if nullable { json!(["string", "object", "null"]) } else { json!(["string", "object"]) }, "description": DESCRIPTION_NOTE}),
    );
    properties.insert("link".to_owned(), link_schema(nullable));
    properties.insert(
        "floorId".to_owned(),
        json!({"type": maybe("string"), "description": "A floor of this map (not an overlay) it sits on; get_map lists their ids. Without one it sits on the base image."}),
    );
    properties.insert(
        "groupId".to_owned(),
        json!({"type": maybe("string"), "description": "A pin group of this map; get_map lists their ids."}),
    );
    properties
}

fn with_null(keys: Vec<&'static str>, nullable: bool) -> Vec<Value> {
    let mut out: Vec<Value> = keys.into_iter().map(Value::from).collect();
    if nullable {
        out.push(Value::Null);
    }
    out
}

fn object(properties: serde_json::Map<String, Value>, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

fn with(
    mut properties: serde_json::Map<String, Value>,
    extra: &[(&str, Value)],
) -> serde_json::Map<String, Value> {
    for (key, value) in extra {
        properties.insert((*key).to_owned(), value.clone());
    }
    properties
}

/// The map tools, registered after the page and relation write tools.
pub(super) const MAP_TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "create_pin",
        title: "Add a pin to a map",
        description: "Adds a pin at a point of a map's image. It starts DM-only: no player can see it until the DM publishes it. The map needs its image (you cannot upload one). Use get_map for the map's ids (floors, groups) and its size.",
        annotations: MAP_ADD,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            object(
                with(
                    part_properties(false, true),
                    &[
                        (
                            "mapId",
                            json!({"type": "string", "description": "The map (a UUID from list_maps)."}),
                        ),
                        (
                            "x",
                            json!({"type": "number", "description": "Pixels from the image's left edge."}),
                        ),
                        (
                            "y",
                            json!({"type": "number", "description": "Pixels from the image's top edge."}),
                        ),
                    ],
                ),
                &["mapId", "x", "y", "label"],
            )
        },
    },
    ToolDef {
        name: "update_pin",
        title: "Update a pin",
        description: "Changes a pin: where it is, its label, icon, colour, description, link, floor or group. Send only what changes; null clears an icon, colour, description, link, floor or group. Who can see the pin does not change. Without the publish scope, a pin players can already see (or that this change would show them) is refused. The last edit wins; maps keep no history.",
        annotations: MAP_EDIT,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            let mut properties = part_properties(true, true);
            properties.insert(
                "label".to_owned(),
                json!({"type": "string", "minLength": 1, "maxLength": 100, "description": "The name shown on the map (one line, up to 100 characters)."}),
            );
            object(
                with(
                    properties,
                    &[
                        (
                            "pinId",
                            json!({"type": "string", "description": "The pin (a UUID from get_map)."}),
                        ),
                        ("x", json!({"type": "number"})),
                        ("y", json!({"type": "number"})),
                    ],
                ),
                &["pinId"],
            )
        },
    },
    ToolDef {
        name: "create_area",
        title: "Add an area to a map",
        description: "Draws an area (a polygon, rectangle or circle) on a map's image. It starts DM-only: no player can see it until the DM publishes it. The map needs its image (you cannot upload one). Use get_map for the map's ids (floors, groups) and its size.",
        annotations: MAP_ADD,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            object(
                with(
                    part_properties(false, false),
                    &[
                        (
                            "mapId",
                            json!({"type": "string", "description": "The map (a UUID from list_maps)."}),
                        ),
                        ("shape", shape_schema()),
                    ],
                ),
                &["mapId", "shape", "label"],
            )
        },
    },
    ToolDef {
        name: "update_area",
        title: "Update an area",
        description: "Changes an area: its shape (a new shape replaces the old one), label, colour, description, link, floor or group. Send only what changes; null clears a colour, description, link, floor or group. Who can see the area does not change. Without the publish scope, an area players can already see (or that this change would show them) is refused. The last edit wins; maps keep no history.",
        annotations: MAP_EDIT,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            object(
                with(
                    part_properties(true, false),
                    &[
                        (
                            "areaId",
                            json!({"type": "string", "description": "The area (a UUID from get_map)."}),
                        ),
                        ("shape", shape_schema()),
                    ],
                ),
                &["areaId"],
            )
        },
    },
];

/// Runs a map tool. `name` is one of [`MAP_TOOLS`].
pub(super) async fn call(
    state: &AppState,
    actor: &AgentActor,
    name: &str,
    arguments: Value,
) -> Result<ToolOutput, ToolError> {
    match name {
        "create_pin" => create_pin(state, actor, parse(arguments)?).await,
        "update_pin" => update_pin(state, actor, parse(arguments)?).await,
        "create_area" => create_area(state, actor, parse(arguments)?).await,
        "update_area" => update_area(state, actor, parse(arguments)?).await,
        _ => Err(ToolError::UnknownTool),
    }
}

/// An error from a map write. The code is part of the text, as for page writes, so the model can
/// act on it.
fn map_error(err: ApiError) -> ToolError {
    let code = err.code();
    match ToolError::from(err) {
        ToolError::InvalidArgs(text) => ToolError::InvalidArgs(format!("{text} ({code})")),
        ToolError::PublishRefusal { message } => ToolError::PublishRefusal {
            message: format!("{message} ({code})"),
        },
        other => other,
    }
}

fn label_of(label: &str) -> Result<String, ToolError> {
    parse_pin_label(label)
        .map_err(|err| map_error(err.into()))
        .map_err(|err| match err {
            ToolError::InvalidArgs(text) => ToolError::InvalidArgs(format!("label: {text}")),
            other => other,
        })
}

async fn description_of(value: &Value, names: &PlayerNames) -> Result<Option<DescriptionInput>, ToolError> {
    let input = RichInput::from_value(value, "description")?;
    Ok(resolve_pin_description(input, names, "description")
        .await?
        .map(DescriptionInput::Doc))
}

/// The description of an update: `null` clears it, text sets it (blank clears it too).
async fn description_patch(
    value: Option<Option<Value>>,
    names: &PlayerNames,
) -> Result<Option<Option<DescriptionInput>>, ToolError> {
    match value {
        None => Ok(None),
        Some(None) => Ok(Some(None)),
        Some(Some(value)) => {
            let input = RichInput::from_value(&value, "description")?;
            let doc = resolve_pin_description(input, names, "description").await?;
            Ok(Some(doc.map(DescriptionInput::Doc)))
        }
    }
}

async fn names_of(state: &AppState) -> Result<PlayerNames, ToolError> {
    let mut read = state.db.reader.begin().await?;
    player_names(&mut read).await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreatePinArgs {
    map_id: Uuid,
    x: f64,
    y: f64,
    label: String,
    show_label: Option<bool>,
    icon: Option<PinIcon>,
    color: Option<PinColor>,
    description: Option<Value>,
    link: Option<PinLink>,
    floor_id: Option<Uuid>,
    group_id: Option<Uuid>,
}

/// The reply for a pin or area just written: the part as the DM now sees it, never the whole map.
async fn part_output(
    state: &AppState,
    tx: &mut sqlx::SqliteConnection,
    viewer: &loreforge_domain::viewer::Viewer,
    map: Uuid,
    part: PartRef,
) -> Result<ToolOutput, ToolError> {
    let view = crate::services::maps::map_view(&mut *tx, &state.map_jobs, viewer, map)
        .await
        .map_err(map_error)?;
    let names = users::display_names(&mut *tx).await?;
    let lookup = |id: Uuid| names.get(&id).cloned();
    let text = map_part_markdown(&view, part, &lookup).ok_or(ToolError::Internal)?;
    // The step line links the map, by the title this DM sees.
    let subject = ToolSubject::new(SubjectKind::Map, view.get().id, &view.get().title);
    match part {
        PartRef::Pin(id) => {
            let pin = project_pin_part(&view, id).ok_or(ToolError::Internal)?;
            Ok(ToolOutput::from_rendered_with_data("pin", &pin, |_| text)?
                .with_field("id", json!(id))
                .with_subject(subject))
        }
        PartRef::Area(id) => {
            let area = project_area_part(&view, id).ok_or(ToolError::Internal)?;
            Ok(ToolOutput::from_rendered_with_data("area", &area, |_| text)?
                .with_field("id", json!(id))
                .with_subject(subject))
        }
    }
}

async fn create_pin(
    state: &AppState,
    actor: &AgentActor,
    args: CreatePinArgs,
) -> Result<ToolOutput, ToolError> {
    let label = label_of(&args.label)?;
    let names = names_of(state).await?;
    let description = match &args.description {
        Some(value) => description_of(value, &names).await?,
        None => None,
    };
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    let id = maps::create_pin(
        &mut tx,
        &writer,
        state.clock.now_ms(),
        args.map_id,
        NewPin {
            x: args.x,
            y: args.y,
            label,
            show_label: args.show_label,
            icon: args.icon,
            color: args.color,
            description,
            link: args.link,
            floor: args.floor_id,
            group: args.group_id,
            // INV-6: agents never publish.
            audience: Audience::Dm,
        },
    )
    .await
    .map_err(map_error)?;
    tracing::info!(token = ?writer.via.as_ref().map(|via| via.id), tool = "create_pin", pin = %id, "agent map write");
    let out = part_output(state, &mut tx, &writer.viewer(), args.map_id, PartRef::Pin(id)).await?;
    tx.commit().await?;
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdatePinArgs {
    pin_id: Uuid,
    x: Option<f64>,
    y: Option<f64>,
    label: Option<String>,
    show_label: Option<bool>,
    #[serde(default, deserialize_with = "double_option")]
    icon: Option<Option<PinIcon>>,
    #[serde(default, deserialize_with = "double_option")]
    color: Option<Option<PinColor>>,
    #[serde(default, deserialize_with = "double_option")]
    description: Option<Option<Value>>,
    #[serde(default, deserialize_with = "double_option")]
    link: Option<Option<PinLink>>,
    #[serde(default, deserialize_with = "double_option")]
    floor_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "double_option")]
    group_id: Option<Option<Uuid>>,
}

fn nothing_to_change() -> ToolError {
    ToolError::InvalidArgs("Send at least one field to change.".to_owned())
}

async fn update_pin(
    state: &AppState,
    actor: &AgentActor,
    args: UpdatePinArgs,
) -> Result<ToolOutput, ToolError> {
    if args.x.is_none()
        && args.y.is_none()
        && args.label.is_none()
        && args.show_label.is_none()
        && args.icon.is_none()
        && args.color.is_none()
        && args.description.is_none()
        && args.link.is_none()
        && args.floor_id.is_none()
        && args.group_id.is_none()
    {
        return Err(nothing_to_change());
    }
    let label = args.label.as_deref().map(label_of).transpose()?;
    let names = names_of(state).await?;
    let description = description_patch(args.description, &names).await?;
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    let map = maps::update_pin(
        &mut tx,
        &writer,
        state.clock.now_ms(),
        args.pin_id,
        PinPatch {
            x: args.x,
            y: args.y,
            label,
            show_label: args.show_label,
            icon: args.icon,
            color: args.color,
            description,
            link: args.link,
            floor: args.floor_id,
            group: args.group_id,
            // No tool changes who sees a pin.
            audience: None,
        },
    )
    .await
    .map_err(map_error)?;
    tracing::info!(token = ?writer.via.as_ref().map(|via| via.id), tool = "update_pin", pin = %args.pin_id, "agent map write");
    let out = part_output(state, &mut tx, &writer.viewer(), map, PartRef::Pin(args.pin_id)).await?;
    tx.commit().await?;
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateAreaArgs {
    map_id: Uuid,
    shape: AreaShape,
    label: String,
    show_label: Option<bool>,
    color: Option<PinColor>,
    description: Option<Value>,
    link: Option<PinLink>,
    floor_id: Option<Uuid>,
    group_id: Option<Uuid>,
}

async fn create_area(
    state: &AppState,
    actor: &AgentActor,
    args: CreateAreaArgs,
) -> Result<ToolOutput, ToolError> {
    let label = label_of(&args.label)?;
    let names = names_of(state).await?;
    let description = match &args.description {
        Some(value) => description_of(value, &names).await?,
        None => None,
    };
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    let id = maps::create_area(
        &mut tx,
        &writer,
        state.clock.now_ms(),
        args.map_id,
        NewArea {
            shape: args.shape,
            label,
            show_label: args.show_label,
            color: args.color,
            description,
            link: args.link,
            floor: args.floor_id,
            group: args.group_id,
            audience: Audience::Dm,
        },
    )
    .await
    .map_err(map_error)?;
    tracing::info!(token = ?writer.via.as_ref().map(|via| via.id), tool = "create_area", area = %id, "agent map write");
    let out = part_output(state, &mut tx, &writer.viewer(), args.map_id, PartRef::Area(id)).await?;
    tx.commit().await?;
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateAreaArgs {
    area_id: Uuid,
    shape: Option<AreaShape>,
    label: Option<String>,
    show_label: Option<bool>,
    #[serde(default, deserialize_with = "double_option")]
    color: Option<Option<PinColor>>,
    #[serde(default, deserialize_with = "double_option")]
    description: Option<Option<Value>>,
    #[serde(default, deserialize_with = "double_option")]
    link: Option<Option<PinLink>>,
    #[serde(default, deserialize_with = "double_option")]
    floor_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "double_option")]
    group_id: Option<Option<Uuid>>,
}

async fn update_area(
    state: &AppState,
    actor: &AgentActor,
    args: UpdateAreaArgs,
) -> Result<ToolOutput, ToolError> {
    if args.shape.is_none()
        && args.label.is_none()
        && args.show_label.is_none()
        && args.color.is_none()
        && args.description.is_none()
        && args.link.is_none()
        && args.floor_id.is_none()
        && args.group_id.is_none()
    {
        return Err(nothing_to_change());
    }
    let label = args.label.as_deref().map(label_of).transpose()?;
    let names = names_of(state).await?;
    let description = description_patch(args.description, &names).await?;
    let (mut tx, writer) = begin(state, actor, AgentScope::Write).await?;
    let map = maps::update_area(
        &mut tx,
        &writer,
        state.clock.now_ms(),
        args.area_id,
        AreaPatch {
            shape: args.shape,
            label,
            show_label: args.show_label,
            color: args.color,
            description,
            link: args.link,
            floor: args.floor_id,
            group: args.group_id,
            audience: None,
        },
    )
    .await
    .map_err(map_error)?;
    tracing::info!(token = ?writer.via.as_ref().map(|via| via.id), tool = "update_area", area = %args.area_id, "agent map write");
    let out = part_output(state, &mut tx, &writer.viewer(), map, PartRef::Area(args.area_id)).await?;
    tx.commit().await?;
    Ok(out)
}

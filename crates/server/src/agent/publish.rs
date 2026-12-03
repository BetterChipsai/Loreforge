//! The publish tools (ADR-148): who may see what. `set_audience` is the one tool that shows or
//! hides content, and only a DM's token holding the `publish` scope is offered it. It is marked
//! destructive so clients ask the person first. `list_still_hidden` reads the DM's "Still hidden"
//! lists. No tool here takes `viewAs`: they act as the DM.

use std::collections::{BTreeMap, HashMap};

use loreforge_domain::agents::AgentScope;
use loreforge_domain::audience::Audience;
use loreforge_domain::audience_change::{
    AudienceChange, ChangeFacts, Container, Effects, NamedAudience, StillHiddenEntry,
    audience_change_markdown, narrowing_containers, project_audience_change, project_still_hidden,
    still_hidden_markdown,
};
use loreforge_domain::maps::{MapHiddenKind, MapView};
use loreforge_domain::pages::{HiddenKind, PageView};
use loreforge_domain::viewer::Viewer;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use uuid::Uuid;

use super::tools::{PageFormat, ToolAnnotations, ToolDef, parse};
use super::writes::begin;
use super::{AgentActor, ToolError, ToolOutput};
use crate::app::AppState;
use crate::repo::{maps as map_repo, users};
use crate::services::actor::WriteActor;
use crate::services::audience::{self, PagePart, RelationPart};
use crate::services::content::{load_page, page_view};
use crate::services::maps::{self as map_service, map_view};
use crate::services::page_edit::{AudienceChoice, player_names, resolve_audience};
use crate::services::relations as rel;
use loreforge_domain::richtext::NameLookup;

const MAX_PLAYERS: usize = 50;
const MAX_PARTS: usize = 100;

/// Changes what players see, and can be changed back: destructive for clients, idempotent.
const PUBLISH_AUDIENCE: ToolAnnotations = ToolAnnotations {
    read_only: false,
    idempotent: true,
    destructive: true,
    open_world: false,
};
const READ_HIDDEN: ToolAnnotations = ToolAnnotations {
    read_only: true,
    idempotent: true,
    destructive: false,
    open_world: false,
};

const TARGETS: [&str; 11] = [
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
];

/// The publish tools, registered after the write tools.
pub(super) const PUBLISH_TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "list_still_hidden",
        title: "List what is still hidden",
        description: "Lists what players still can't see on one page (its sections, fields, secret blocks, relations and notes) or one map (the map, floors, overlays, pin groups, pins, areas and secret blocks in its description), with who each reaches now and the exact set_audience arguments that address it. Add an audience to those arguments to show or hide it.",
        annotations: READ_HIDDEN,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Write,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "pageId": {"type": "string", "description": "A page id (a UUID). Send pageId or mapId."},
                    "mapId": {"type": "string", "description": "A map id (a UUID)."},
                    "format": {"type": "string", "enum": ["markdown", "json"], "description": "markdown (default) or json."}
                },
                "additionalProperties": false
            })
        },
    },
    ToolDef {
        name: "set_audience",
        title: "Change who can see something",
        description: "Change the audience of a page, a section or field of its sheet, a secret block, a relation (or one note), a map, a floor/overlay, a pin group, pins or areas. This can show content to players or hide it again. Say what will be shown to whom and get the person's confirmation first. Narrow-only: the result can never be wider than the containers around it, and the reply says what the effective audience really is.",
        annotations: PUBLISH_AUDIENCE,
        minimal: false,
        dm_only: true,
        scope: AgentScope::Publish,
        view_as: false,
        schema: || {
            json!({
                "type": "object",
                "properties": {
                    "target": {"type": "string", "enum": TARGETS, "description": "What to change. The ids it needs: page, section, field: pageId, version (section, field: group; field: field). secretBlock: secretBlockId with pageId and version, or with mapId. relation: relationId, version. relationNote: relationId, version, note. map: mapId. layer: layerId. pinGroup: pinGroupId. pin: pinIds. area: areaIds."},
                    "audience": {
                        "type": "object",
                        "description": "Who may see it: dm (only the DM), allPlayers, or players (name them).",
                        "properties": {
                            "kind": {"type": "string", "enum": ["dm", "allPlayers", "players"]},
                            "players": {"type": "array", "minItems": 1, "maxItems": MAX_PLAYERS, "items": {"type": "string"}, "description": "Only with kind players: display names or usernames."}
                        },
                        "required": ["kind"],
                        "additionalProperties": false
                    },
                    "inherit": {"type": "boolean", "description": "Only section and field, instead of audience: true clears its own audience so it follows its container (a field that is DM-only by default stays DM-only)."},
                    "pageId": {"type": "string", "description": "The page id (a UUID)."},
                    "version": {"type": "integer", "description": "The page or relation version you read."},
                    "group": {"type": "string", "description": "The sheet section key (describe_kind). The DM section is always DM-only."},
                    "field": {"type": "string", "description": "The field key (describe_kind)."},
                    "secretBlockId": {"type": "string", "description": "The secret block id (from get_page or list_still_hidden)."},
                    "mapId": {"type": "string", "description": "The map id (a UUID)."},
                    "relationId": {"type": "string", "description": "The relation id (a UUID)."},
                    "note": {"type": "string", "description": "The note slot: nicknames, reason, commonalities, acquaintances, legalStatus or sharedSecrets."},
                    "layerId": {"type": "string", "description": "The floor or overlay id (from get_map)."},
                    "pinGroupId": {"type": "string", "description": "The pin group id (from get_map)."},
                    "pinIds": {"type": "array", "minItems": 1, "maxItems": MAX_PARTS, "items": {"type": "string"}, "description": "Pins of one map (ids from get_map); all change or none."},
                    "areaIds": {"type": "array", "minItems": 1, "maxItems": MAX_PARTS, "items": {"type": "string"}, "description": "Areas of one map; all change or none."}
                },
                "required": ["target"],
                "additionalProperties": false
            })
        },
    },
];

pub(super) async fn call(
    state: &AppState,
    actor: &AgentActor,
    name: &str,
    arguments: Value,
) -> Result<ToolOutput, ToolError> {
    match name {
        "set_audience" => set_audience(state, actor, parse(arguments)?).await,
        "list_still_hidden" => list_still_hidden(state, actor, parse(arguments)?).await,
        _ => Err(ToolError::UnknownTool),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Target {
    Page,
    Section,
    Field,
    SecretBlock,
    Relation,
    RelationNote,
    Map,
    Layer,
    PinGroup,
    Pin,
    Area,
}

impl Target {
    fn key(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Section => "section",
            Self::Field => "field",
            Self::SecretBlock => "secretBlock",
            Self::Relation => "relation",
            Self::RelationNote => "relationNote",
            Self::Map => "map",
            Self::Layer => "layer",
            Self::PinGroup => "pinGroup",
            Self::Pin => "pin",
            Self::Area => "area",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AudienceArg {
    kind: AudienceKind,
    players: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum AudienceKind {
    Dm,
    AllPlayers,
    Players,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetAudienceArgs {
    target: Target,
    audience: Option<AudienceArg>,
    inherit: Option<bool>,
    page_id: Option<Uuid>,
    version: Option<i64>,
    group: Option<String>,
    field: Option<String>,
    secret_block_id: Option<Uuid>,
    map_id: Option<Uuid>,
    relation_id: Option<Uuid>,
    note: Option<String>,
    layer_id: Option<Uuid>,
    pin_group_id: Option<Uuid>,
    pin_ids: Option<Vec<Uuid>>,
    area_ids: Option<Vec<Uuid>>,
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::InvalidArgs(message.into())
}

impl SetAudienceArgs {
    /// Every id and key must belong to the target: the ones it needs are there, no others.
    fn check_shape(&self) -> Result<(), ToolError> {
        let target = self.target;
        let (required, optional): (&[&str], &[&str]) = match target {
            Target::Page => (&["pageId", "version"], &[]),
            Target::Section => (&["pageId", "version", "group"], &[]),
            Target::Field => (&["pageId", "version", "group", "field"], &[]),
            Target::SecretBlock => (&["secretBlockId"], &["pageId", "version", "mapId"]),
            Target::Relation => (&["relationId", "version"], &[]),
            Target::RelationNote => (&["relationId", "version", "note"], &[]),
            Target::Map => (&["mapId"], &[]),
            Target::Layer => (&["layerId"], &[]),
            Target::PinGroup => (&["pinGroupId"], &[]),
            Target::Pin => (&["pinIds"], &[]),
            Target::Area => (&["areaIds"], &[]),
        };
        let present = [
            ("pageId", self.page_id.is_some()),
            ("version", self.version.is_some()),
            ("group", self.group.is_some()),
            ("field", self.field.is_some()),
            ("secretBlockId", self.secret_block_id.is_some()),
            ("mapId", self.map_id.is_some()),
            ("relationId", self.relation_id.is_some()),
            ("note", self.note.is_some()),
            ("layerId", self.layer_id.is_some()),
            ("pinGroupId", self.pin_group_id.is_some()),
            ("pinIds", self.pin_ids.is_some()),
            ("areaIds", self.area_ids.is_some()),
        ];
        for (name, there) in present {
            let needed = required.contains(&name);
            if there && !needed && !optional.contains(&name) {
                return Err(invalid(format!("{name}: not used by target {}", target.key())));
            }
            if !there && needed {
                return Err(invalid(format!("{name}: required for target {}", target.key())));
            }
        }
        if target == Target::SecretBlock {
            match (self.page_id.is_some(), self.map_id.is_some()) {
                (true, false) => {
                    if self.version.is_none() {
                        return Err(invalid("version: required for a secret block of a page"));
                    }
                }
                (false, true) => {
                    if self.version.is_some() {
                        return Err(invalid("version: not used for a secret block of a map"));
                    }
                }
                _ => {
                    return Err(invalid(
                        "Send pageId (with version) or mapId, not both, for a secret block.",
                    ));
                }
            }
        }
        for (name, len) in [
            ("pinIds", self.pin_ids.as_ref().map(Vec::len)),
            ("areaIds", self.area_ids.as_ref().map(Vec::len)),
        ] {
            if let Some(len) = len
                && !(1..=MAX_PARTS).contains(&len)
            {
                return Err(invalid(format!("{name}: send between 1 and {MAX_PARTS} ids")));
            }
        }
        match (&self.audience, self.inherit) {
            (Some(_), None) | (None, Some(true)) => {}
            (None, Some(false)) | (Some(_), Some(_)) => {
                return Err(invalid("Send exactly one of audience or inherit (true)."));
            }
            (None, None) => {
                return Err(invalid(
                    "audience: required (or inherit: true for a section or field)",
                ));
            }
        }
        if self.inherit == Some(true) && !matches!(target, Target::Section | Target::Field) {
            return Err(invalid(format!("inherit: not used by target {}", target.key())));
        }
        Ok(())
    }

    fn choice(&self) -> Result<Option<AudienceChoice>, ToolError> {
        let Some(audience) = &self.audience else {
            return Ok(None);
        };
        Ok(Some(match (audience.kind, &audience.players) {
            (AudienceKind::Dm, None) => AudienceChoice::Dm,
            (AudienceKind::AllPlayers, None) => AudienceChoice::AllPlayers,
            (AudienceKind::Players, Some(list)) => {
                if list.is_empty() || list.len() > MAX_PLAYERS {
                    return Err(invalid(format!(
                        "audience.players: name between 1 and {MAX_PLAYERS} players (use kind dm for nobody)"
                    )));
                }
                AudienceChoice::Players(list.clone())
            }
            (AudienceKind::Players, None) => {
                return Err(invalid("audience.players: required with kind players"));
            }
            (_, Some(_)) => {
                return Err(invalid("audience.players: only with kind players"));
            }
        }))
    }
}

fn name_lookup(names: &HashMap<Uuid, String>) -> impl Fn(Uuid) -> Option<String> + '_ {
    move |id| names.get(&id).cloned()
}

/// One part of a map's view, for before/after comparison: its effective audience.
fn part_audiences(view: &MapView) -> BTreeMap<Uuid, Audience> {
    let mut out = BTreeMap::new();
    for layer in &view.layers {
        if let Some(dm) = &layer.dm {
            out.insert(layer.id, dm.effective_audience.clone());
        }
    }
    for group in &view.groups {
        if let Some(dm) = &group.dm {
            out.insert(group.id, dm.effective_audience.clone());
        }
    }
    for pin in &view.pins {
        if let Some(dm) = &pin.dm {
            out.insert(pin.id, dm.effective_audience.clone());
        }
    }
    for area in &view.areas {
        if let Some(dm) = &area.dm {
            out.insert(area.id, dm.effective_audience.clone());
        }
    }
    out
}

fn effects(before: &MapView, after: &MapView) -> Effects {
    let (before, after) = (part_audiences(before), part_audiences(after));
    let mut effects = Effects {
        now_visible: 0,
        now_hidden: 0,
    };
    for (id, now) in &after {
        let was = before.get(id).unwrap_or(&Audience::Dm);
        if *was == Audience::Dm && *now != Audience::Dm {
            effects.now_visible += 1;
        } else if *was != Audience::Dm && *now == Audience::Dm {
            effects.now_hidden += 1;
        }
    }
    effects
}

/// The reply of a change, and the facts it reports (for the chat's confirmation card).
fn audience_output(
    change: loreforge_domain::visibility::Projected<AudienceChange>,
) -> Result<(ToolOutput, AudienceChange), ToolError> {
    let out = ToolOutput::from_rendered_with_data("audience", &change, audience_change_markdown)?;
    Ok((out, change.get().clone()))
}

async fn set_audience(
    state: &AppState,
    actor: &AgentActor,
    args: SetAudienceArgs,
) -> Result<ToolOutput, ToolError> {
    Ok(set_audience_inner(state, actor, args, false).await?.0)
}

/// What `set_audience` would do, for the built-in chat's confirmation card (ADR-150): the same
/// parsing, validation and writes, then the transaction is dropped without committing, so nothing
/// changes and no job is woken. Needs the publish scope on `actor`, like the real call; the chat
/// holds such an actor only for this. Errors are the ones the real call would give.
pub async fn preview_audience(
    state: &AppState,
    actor: &AgentActor,
    arguments: serde_json::Map<String, Value>,
) -> Result<AudienceChange, ToolError> {
    let args: SetAudienceArgs = parse(Value::Object(arguments))?;
    // A card describes one part. Several pins or areas would be described by the weakest of them
    // (their audiences intersect), which can read as "nobody" while another part reaches players.
    let parts = args
        .pin_ids
        .as_ref()
        .map_or(0, Vec::len)
        .max(args.area_ids.as_ref().map_or(0, Vec::len));
    if parts > 1 {
        return Err(ToolError::InvalidArgs(
            "Change one pin or area per call, so the DM can see exactly what each change does.".to_owned(),
        ));
    }
    Ok(set_audience_inner(state, actor, args, true).await?.1)
}

/// Replaces the player names of a `set_audience` call by the ids they name now, so a card's
/// stored call reaches exactly the people the card named however names change before the click
/// (ADR-150). A name that does not resolve is left as it is: the dry run reports it.
pub async fn pin_audience_players(
    state: &AppState,
    arguments: &mut serde_json::Map<String, Value>,
) -> Result<(), ToolError> {
    let Some(Value::Object(audience)) = arguments.get_mut("audience") else {
        return Ok(());
    };
    let Some(Value::Array(list)) = audience.get_mut("players") else {
        return Ok(());
    };
    let mut read = state.db.reader.begin().await?;
    let players = player_names(&mut read).await?;
    drop(read);
    for entry in list.iter_mut() {
        if let Value::String(name) = entry
            && let NameLookup::One(id) = players.lookup(name)
        {
            *name = id.to_string();
        }
    }
    Ok(())
}

async fn set_audience_inner(
    state: &AppState,
    actor: &AgentActor,
    args: SetAudienceArgs,
    dry_run: bool,
) -> Result<(ToolOutput, AudienceChange), ToolError> {
    args.check_shape()?;
    let choice = args.choice()?;
    let mut read = state.db.reader.begin().await?;
    let players = player_names(&mut read).await?;
    drop(read);
    let audience = choice
        .map(|choice| resolve_audience(&players, choice))
        .transpose()?;
    let (mut tx, writer) = begin(state, actor, AgentScope::Publish).await?;
    let now = state.clock.now_ms();
    let out = apply(state, &mut tx, &writer, now, &args, audience).await?;
    if dry_run {
        // Dropped, not committed: rolled back.
        drop(tx);
        return Ok(out);
    }
    tx.commit().await?;
    state.derive.wake();
    Ok(out)
}

async fn apply(
    state: &AppState,
    tx: &mut SqliteConnection,
    writer: &WriteActor,
    now: i64,
    args: &SetAudienceArgs,
    audience: Option<Audience>,
) -> Result<(ToolOutput, AudienceChange), ToolError> {
    let viewer = writer.viewer();
    let names = users::display_names(&mut *tx).await?;
    let name = name_lookup(&names);
    match args.target {
        Target::Page | Target::Section | Target::Field | Target::SecretBlock if args.page_id.is_some() => {
            let page_id = args.page_id.ok_or(ToolError::NotFound)?;
            let version = args.version.ok_or(ToolError::NotFound)?;
            let part = match args.target {
                Target::Page => PagePart::Page,
                Target::Section => PagePart::Section {
                    group: args.group.clone().unwrap_or_default(),
                },
                Target::Field => PagePart::Field {
                    group: args.group.clone().unwrap_or_default(),
                    field: args.field.clone().unwrap_or_default(),
                },
                _ => PagePart::SecretBlock {
                    id: args.secret_block_id.ok_or(ToolError::NotFound)?,
                },
            };
            let changed =
                audience::set_page_audience(tx, writer, now, page_id, version, part, audience.clone())
                    .await?;
            let view = page_view(&mut *tx, &viewer, page_id).await?;
            let page = load_page(&mut *tx, &viewer, page_id)
                .await?
                .ok_or(ToolError::NotFound)?;
            let facts = page_facts(args, &view, &page, audience.clone(), changed)?;
            let change = project_audience_change(&viewer, facts, &name).ok_or(ToolError::Internal)?;
            audience_output(change)
        }
        Target::Relation | Target::RelationNote => {
            let relation_id = args.relation_id.ok_or(ToolError::NotFound)?;
            let version = args.version.ok_or(ToolError::NotFound)?;
            let part = match &args.note {
                Some(slot) if args.target == Target::RelationNote => {
                    RelationPart::Note { slot: slot.clone() }
                }
                _ => RelationPart::Relation,
            };
            let set = audience.clone().ok_or_else(|| invalid("audience: required"))?;
            let changed =
                audience::set_relation_audience(tx, writer, now, relation_id, version, part, set.clone())
                    .await?;
            let view = rel::relation_view(&mut *tx, &viewer, relation_id).await?;
            let candidate = rel::find_live(&mut *tx, relation_id).await?;
            let dm = view.get().dm.as_ref().ok_or(ToolError::Internal)?;
            let (set_shown, effective, narrowed) = match &args.note {
                Some(slot) if args.target == Target::RelationNote => {
                    let own = Audience::narrow(Some(&set), &dm.effective_audience);
                    let _ = slot;
                    (
                        set.clone(),
                        own.clone(),
                        vec![
                            (Container::Relation, dm.audience.clone()),
                            (Container::RelationEnd, dm.container_audience.clone()),
                        ],
                    )
                }
                _ => (
                    dm.audience.clone(),
                    dm.effective_audience.clone(),
                    vec![(Container::RelationEnd, dm.container_audience.clone())],
                ),
            };
            let narrowed_by = narrowing_containers(&set_shown, &narrowed);
            let hidden =
                still_hidden_count_for_relation(&mut *tx, &viewer, candidate.record.source, relation_id)
                    .await?;
            let facts = ChangeFacts {
                target: args.target.key(),
                ids: vec![relation_id],
                label: None,
                within: None,
                changed,
                set: Some(set_shown),
                effective,
                narrowed_by,
                version: Some(dm.version),
                effects: None,
                still_hidden: hidden,
            };
            let change = project_audience_change(&viewer, facts, &name).ok_or(ToolError::Internal)?;
            audience_output(change)
        }
        _ => {
            let set = audience.clone().ok_or_else(|| invalid("audience: required"))?;
            map_target(state, tx, writer, now, args, set, &name).await
        }
    }
}

async fn still_hidden_count_for_relation(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    source: Uuid,
    relation: Uuid,
) -> Result<usize, ToolError> {
    let view = page_view(conn, viewer, source).await?;
    Ok(view.get().dm.as_ref().map_or(0, |dm| {
        dm.still_hidden
            .iter()
            .filter(|hidden| hidden.id == relation)
            .count()
    }))
}

/// The facts of a change to a page or one of its parts, read back from the saved page.
fn page_facts(
    args: &SetAudienceArgs,
    view: &loreforge_domain::visibility::Projected<PageView>,
    page: &loreforge_domain::pages::PageRecord,
    requested: Option<Audience>,
    changed: bool,
) -> Result<ChangeFacts<'static>, ToolError> {
    let page_view = view.get();
    let dm = page_view.dm.as_ref().ok_or(ToolError::Internal)?;
    let mut containers = vec![(Container::Universe, dm.universe_audience.clone())];
    let (set, effective, containers): (Option<Audience>, Audience, Vec<(Container, Audience)>) =
        match args.target {
            Target::Page => (
                Some(dm.audience.clone()),
                dm.effective_audience.clone(),
                containers,
            ),
            Target::Section | Target::Field => {
                let group = args.group.as_deref().unwrap_or_default();
                let field = (args.target == Target::Field).then(|| args.field.as_deref().unwrap_or_default());
                let slot = page
                    .sheet
                    .as_ref()
                    .and_then(|sheet| sheet.slot_audiences(group, field))
                    .ok_or(ToolError::Internal)?;
                containers.push((Container::Page, dm.audience.clone()));
                let mut effective = dm.effective_audience.clone();
                if let Some(section) = &slot.section {
                    effective = effective.intersect(section);
                    if args.target == Target::Field {
                        containers.push((Container::Section, section.clone()));
                    }
                }
                // Conditions narrow as the projector applies them (section_local, gate).
                if let Some(gate) = &slot.section_gate {
                    effective = effective.intersect(gate);
                    containers.push((Container::Condition, gate.clone()));
                }
                if args.target == Target::Field
                    && let Some(gate) = &slot.field_gate
                {
                    effective = effective.intersect(gate);
                    containers.push((Container::Condition, gate.clone()));
                }
                let set = if args.target == Target::Section {
                    slot.section.clone()
                } else {
                    effective = match &slot.field {
                        Some(own) => effective.intersect(own),
                        None => effective,
                    };
                    slot.field.clone()
                };
                (set, effective, containers)
            }
            _ => {
                let block = args.secret_block_id.ok_or(ToolError::Internal)?;
                let secret = dm
                    .secret_blocks
                    .iter()
                    .find(|candidate| candidate.id == block)
                    .ok_or(ToolError::NotFound)?;
                containers.push((Container::Page, dm.audience.clone()));
                if let Some(slot) = secret.slot
                    && let Some(audiences) = page
                        .sheet
                        .as_ref()
                        .and_then(|sheet| sheet.slot_audiences(slot.group, slot.field))
                {
                    if let Some(section) = audiences.section {
                        containers.push((Container::Section, section));
                    }
                    if let Some(field) = audiences.field {
                        containers.push((Container::Field, field));
                    }
                    for gate in [audiences.section_gate, audiences.field_gate]
                        .into_iter()
                        .flatten()
                    {
                        containers.push((Container::Condition, gate));
                    }
                }
                (requested, secret.effective_audience.clone(), containers)
            }
        };
    let narrowed_by = set
        .as_ref()
        .map_or_else(Vec::new, |set| narrowing_containers(set, &containers));
    Ok(ChangeFacts {
        target: args.target.key(),
        ids: vec![args.secret_block_id.or(args.page_id).ok_or(ToolError::Internal)?],
        label: Some(page_view.title.clone()),
        within: (args.target == Target::SecretBlock).then(|| ("page", page_view.title.clone())),
        changed,
        set,
        effective,
        narrowed_by,
        version: Some(dm.version),
        effects: None,
        still_hidden: dm.still_hidden.len(),
    })
}

async fn map_target(
    state: &AppState,
    tx: &mut SqliteConnection,
    writer: &WriteActor,
    now: i64,
    args: &SetAudienceArgs,
    set: Audience,
    name: &(dyn Fn(Uuid) -> Option<String> + Sync),
) -> Result<(ToolOutput, AudienceChange), ToolError> {
    let viewer = writer.viewer();
    // The map every id here lives on, found before anything is written.
    let map = match args.target {
        Target::Map | Target::SecretBlock => args.map_id.ok_or(ToolError::NotFound)?,
        Target::Layer => {
            map_repo::find_layer(&mut *tx, args.layer_id.ok_or(ToolError::NotFound)?)
                .await?
                .ok_or(ToolError::NotFound)?
                .into_record()?
                .map
        }
        Target::PinGroup => {
            map_repo::find_group(&mut *tx, args.pin_group_id.ok_or(ToolError::NotFound)?)
                .await?
                .ok_or(ToolError::NotFound)?
                .into_record()?
                .map
        }
        Target::Pin => {
            map_service::map_of_part(
                &mut *tx,
                args.pin_ids.as_ref().and_then(|ids| ids.first().copied()),
                None,
            )
            .await?
        }
        _ => {
            map_service::map_of_part(
                &mut *tx,
                None,
                args.area_ids.as_ref().and_then(|ids| ids.first().copied()),
            )
            .await?
        }
    };
    let before = map_view(&mut *tx, &state.map_jobs, &viewer, map).await?;
    let written = match args.target {
        Target::Map => map_service::set_map_audience(tx, writer, now, map, set.clone()).await?,
        Target::SecretBlock => {
            map_service::set_description_secret_audience(
                tx,
                writer,
                now,
                map,
                args.secret_block_id.ok_or(ToolError::NotFound)?,
                set.clone(),
            )
            .await?
        }
        Target::Layer => {
            map_service::set_layer_audience(
                tx,
                writer,
                now,
                args.layer_id.ok_or(ToolError::NotFound)?,
                set.clone(),
            )
            .await?
        }
        Target::PinGroup => {
            map_service::set_group_audience(
                tx,
                writer,
                now,
                args.pin_group_id.ok_or(ToolError::NotFound)?,
                set.clone(),
            )
            .await?
        }
        Target::Pin => {
            map_service::set_pins_audience(
                tx,
                writer,
                now,
                map,
                args.pin_ids.as_deref().unwrap_or_default(),
                set.clone(),
            )
            .await?
        }
        _ => {
            map_service::set_areas_audience(
                tx,
                writer,
                now,
                map,
                args.area_ids.as_deref().unwrap_or_default(),
                set.clone(),
            )
            .await?
        }
    };
    let after = map_view(&mut *tx, &state.map_jobs, &viewer, map).await?;
    let view = after.get();
    let dm = view.dm.as_ref().ok_or(ToolError::Internal)?;
    let map_effective = dm.effective_audience.clone();
    let mut containers = vec![(Container::Universe, dm.universe_audience.clone())];
    let group_of = |id: Option<Uuid>| {
        id.and_then(|id| view.groups.iter().find(|group| group.id == id))
            .and_then(|group| group.dm.as_ref())
            .map(|dm| dm.effective_audience.clone())
    };
    let floor_of = |id: Option<Uuid>| {
        id.and_then(|id| view.layers.iter().find(|layer| layer.id == id))
            .and_then(|layer| layer.dm.as_ref())
            .map(|dm| dm.effective_audience.clone())
    };
    let (ids, label, effective, shown_set) = match args.target {
        Target::Map => (
            vec![map],
            Some(view.title.clone()),
            map_effective.clone(),
            dm.audience.clone(),
        ),
        Target::SecretBlock => {
            let block = args.secret_block_id.ok_or(ToolError::NotFound)?;
            let secret = dm
                .secret_blocks
                .iter()
                .find(|secret| secret.id == block)
                .ok_or(ToolError::NotFound)?;
            containers.push((Container::Map, map_effective.clone()));
            (vec![block], None, secret.effective_audience.clone(), set.clone())
        }
        Target::Layer => {
            let id = args.layer_id.ok_or(ToolError::NotFound)?;
            let layer = view
                .layers
                .iter()
                .find(|layer| layer.id == id)
                .ok_or(ToolError::NotFound)?;
            let slot = layer.dm.as_ref().ok_or(ToolError::Internal)?;
            containers.push((Container::Map, map_effective.clone()));
            (
                vec![id],
                Some(layer.name.clone()),
                slot.effective_audience.clone(),
                slot.audience.clone(),
            )
        }
        Target::PinGroup => {
            let id = args.pin_group_id.ok_or(ToolError::NotFound)?;
            let group = view
                .groups
                .iter()
                .find(|group| group.id == id)
                .ok_or(ToolError::NotFound)?;
            let slot = group.dm.as_ref().ok_or(ToolError::Internal)?;
            containers.push((Container::Map, map_effective.clone()));
            (
                vec![id],
                Some(group.name.clone()),
                slot.effective_audience.clone(),
                slot.audience.clone(),
            )
        }
        Target::Pin => {
            let ids = args.pin_ids.clone().unwrap_or_default();
            let mut effective: Option<Audience> = None;
            let mut label = None;
            containers.push((Container::Map, map_effective.clone()));
            for id in &ids {
                let pin = view
                    .pins
                    .iter()
                    .find(|pin| pin.id == *id)
                    .ok_or(ToolError::NotFound)?;
                let part = pin.dm.as_ref().ok_or(ToolError::Internal)?;
                effective = Some(effective.map_or(part.effective_audience.clone(), |e| {
                    e.intersect(&part.effective_audience)
                }));
                if let Some(group) = group_of(pin.group_id) {
                    containers.push((Container::Group, group));
                }
                if let Some(floor) = floor_of(pin.floor_id) {
                    containers.push((Container::Floor, floor));
                }
                if ids.len() == 1 {
                    label = Some(pin.label.clone());
                }
            }
            (ids, label, effective.unwrap_or(Audience::Dm), set.clone())
        }
        _ => {
            let ids = args.area_ids.clone().unwrap_or_default();
            let mut effective: Option<Audience> = None;
            let mut label = None;
            containers.push((Container::Map, map_effective.clone()));
            for id in &ids {
                let area = view
                    .areas
                    .iter()
                    .find(|area| area.id == *id)
                    .ok_or(ToolError::NotFound)?;
                let part = area.dm.as_ref().ok_or(ToolError::Internal)?;
                effective = Some(effective.map_or(part.effective_audience.clone(), |e| {
                    e.intersect(&part.effective_audience)
                }));
                if let Some(group) = group_of(area.group_id) {
                    containers.push((Container::Group, group));
                }
                if let Some(floor) = floor_of(area.floor_id) {
                    containers.push((Container::Floor, floor));
                }
                if ids.len() == 1 {
                    label = Some(area.label.clone());
                }
            }
            (ids, label, effective.unwrap_or(Audience::Dm), set.clone())
        }
    };
    let narrowed_by = narrowing_containers(&shown_set, &containers);
    let container_effects = matches!(args.target, Target::Map | Target::Layer | Target::PinGroup)
        .then(|| effects(before.get(), view));
    let facts = ChangeFacts {
        target: args.target.key(),
        ids,
        label,
        within: (args.target == Target::SecretBlock).then(|| ("map", view.title.clone())),
        changed: written.changed,
        set: Some(shown_set),
        effective,
        narrowed_by,
        version: None,
        effects: container_effects,
        still_hidden: dm.still_hidden.len(),
    };
    let change = project_audience_change(&viewer, facts, name).ok_or(ToolError::Internal)?;
    audience_output(change)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StillHiddenArgs {
    page_id: Option<Uuid>,
    map_id: Option<Uuid>,
    #[serde(default)]
    format: PageFormat,
}

async fn list_still_hidden(
    state: &AppState,
    actor: &AgentActor,
    args: StillHiddenArgs,
) -> Result<ToolOutput, ToolError> {
    let viewer = actor.viewer();
    let mut tx = state.db.reader.begin().await?;
    let names = users::display_names(&mut *tx).await?;
    let name = name_lookup(&names);
    let entries = match (args.page_id, args.map_id) {
        (Some(page), None) => page_entries(&mut tx, &viewer, page, &name).await?,
        (None, Some(map)) => map_entries(state, &mut tx, &viewer, map, &name).await?,
        _ => return Err(invalid("Send exactly one of pageId or mapId.")),
    };
    let list = project_still_hidden(&viewer, entries).ok_or(ToolError::NotFound)?;
    match args.format {
        PageFormat::Json => ToolOutput::from_projected(&list),
        PageFormat::Markdown => {
            ToolOutput::from_rendered_with_data("stillHidden", &list, still_hidden_markdown)
        }
    }
}

fn hidden_entry(
    (kind, id): (&str, Uuid),
    (label, excerpt): (Option<String>, Option<String>),
    (audience, effective): (&Audience, &Audience),
    set_audience: Value,
    name: &(dyn Fn(Uuid) -> Option<String> + Sync),
) -> StillHiddenEntry {
    StillHiddenEntry {
        kind: kind.to_owned(),
        id,
        label,
        excerpt,
        audience: NamedAudience::of(audience, name),
        effective_audience: NamedAudience::of(effective, name),
        set_audience,
    }
}

async fn page_entries(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    page_id: Uuid,
    name: &(dyn Fn(Uuid) -> Option<String> + Sync),
) -> Result<Vec<StillHiddenEntry>, ToolError> {
    let page = load_page(&mut *conn, viewer, page_id)
        .await?
        .ok_or(ToolError::NotFound)?;
    let view = page_view(&mut *conn, viewer, page_id).await?;
    let dm = view.get().dm.as_ref().ok_or(ToolError::NotFound)?;
    let dm_groups: Vec<&str> = loreforge_domain::kinds::meta()
        .kinds
        .iter()
        .filter(|meta| meta.kind == page.kind)
        .flat_map(|meta| meta.groups.iter())
        .filter(|group| group.dm_only)
        .map(|group| group.key)
        .collect();
    let mut out = Vec::new();
    for hidden in &dm.still_hidden {
        let slot = hidden.slot;
        if slot.is_some_and(|slot| dm_groups.contains(&slot.group)) {
            continue;
        }
        let (kind, set_audience) = match hidden.kind {
            HiddenKind::Page => (
                "page",
                json!({"target": "page", "pageId": page_id, "version": dm.version}),
            ),
            HiddenKind::Section => (
                "section",
                json!({"target": "section", "pageId": page_id, "version": dm.version, "group": slot.map(|s| s.group)}),
            ),
            HiddenKind::Field => (
                "field",
                json!({"target": "field", "pageId": page_id, "version": dm.version, "group": slot.map(|s| s.group), "field": slot.and_then(|s| s.field)}),
            ),
            HiddenKind::SecretBlock => (
                "secretBlock",
                json!({"target": "secretBlock", "pageId": page_id, "version": dm.version, "secretBlockId": hidden.id}),
            ),
            HiddenKind::Relation => {
                let version = rel::find_live(&mut *conn, hidden.id).await?.record.version;
                (
                    "relation",
                    json!({"target": "relation", "relationId": hidden.id, "version": version}),
                )
            }
            HiddenKind::RelationNote => {
                let version = rel::find_live(&mut *conn, hidden.id).await?.record.version;
                (
                    "relationNote",
                    json!({"target": "relationNote", "relationId": hidden.id, "version": version, "note": slot.and_then(|s| s.field)}),
                )
            }
        };
        out.push(hidden_entry(
            (kind, hidden.id),
            (hidden.label.clone(), hidden.excerpt.clone()),
            (&hidden.audience, &hidden.effective_audience),
            set_audience,
            name,
        ));
    }
    Ok(out)
}

async fn map_entries(
    state: &AppState,
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    map_id: Uuid,
    name: &(dyn Fn(Uuid) -> Option<String> + Sync),
) -> Result<Vec<StillHiddenEntry>, ToolError> {
    let view = map_view(&mut *conn, &state.map_jobs, viewer, map_id).await?;
    let dm = view.get().dm.as_ref().ok_or(ToolError::NotFound)?;
    Ok(dm
        .still_hidden
        .iter()
        .map(|hidden| {
            let (kind, set_audience) = match hidden.kind {
                MapHiddenKind::Map => ("map", json!({"target": "map", "mapId": map_id})),
                MapHiddenKind::Layer => ("layer", json!({"target": "layer", "layerId": hidden.id})),
                MapHiddenKind::Group => ("pinGroup", json!({"target": "pinGroup", "pinGroupId": hidden.id})),
                MapHiddenKind::Pin => ("pin", json!({"target": "pin", "pinIds": [hidden.id]})),
                MapHiddenKind::Area => ("area", json!({"target": "area", "areaIds": [hidden.id]})),
                MapHiddenKind::SecretBlock => (
                    "secretBlock",
                    json!({"target": "secretBlock", "mapId": map_id, "secretBlockId": hidden.id}),
                ),
            };
            hidden_entry(
                (kind, hidden.id),
                (hidden.label.clone(), hidden.excerpt.clone()),
                (&hidden.audience, &hidden.effective_audience),
                set_audience,
                name,
            )
        })
        .collect())
}

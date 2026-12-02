//! What an agent's page edits need on top of the shared page services (ADR-146): Lore Markdown in,
//! the no-widening rule, and the sheet and tag operations REST does as whole-object replacements.
//! No HTTP and no MCP types here: the in-process chat calls the same functions.

use std::collections::BTreeSet;

use loreforge_domain::fields::FieldType;
use loreforge_domain::kinds::{FieldPatch, Sheet, meta};
use loreforge_domain::pages::{
    PageKind, PageRecord, TagName, WidenCheck, WidenKind, doc_widening, merge_preserving,
};
use loreforge_domain::richtext::{
    self, Doc, MarkdownError, NameLookup, ParseOptions, Profile, parse_markdown,
};
use serde_json::Value;
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::agent::ToolError;
use crate::http::ApiError;
use crate::repo::{tags, users};
use crate::services::actor::WriteActor;
use crate::services::content::{load_page, sheet_error};
use crate::services::pages::{self, PagePatch, SheetInput};

/// The active players an audience in a secret fence may name.
#[derive(Debug, Clone, Default)]
pub struct PlayerNames(Vec<PlayerName>);

#[derive(Debug, Clone)]
struct PlayerName {
    id: Uuid,
    display: String,
    username: String,
}

/// The active players, for resolving audiences written as names.
pub async fn player_names(conn: &mut SqliteConnection) -> Result<PlayerNames, ToolError> {
    let rows = users::list(&mut *conn).await?;
    Ok(PlayerNames(
        rows.into_iter()
            .filter(|row| row.active && row.role == "player")
            .map(|row| PlayerName {
                id: row.id,
                display: row.display_name,
                username: row.username,
            })
            .collect(),
    ))
}

impl PlayerNames {
    /// A display name, a username (both case-insensitive) or an id; two players with one name are
    /// never guessed between.
    pub fn lookup(&self, name: &str) -> NameLookup {
        let name = name.trim();
        if let Ok(id) = Uuid::parse_str(name) {
            return if self.0.iter().any(|player| player.id == id) {
                NameLookup::One(id)
            } else {
                NameLookup::Unknown
            };
        }
        for pick in [
            (|player: &PlayerName| player.display.clone()) as fn(&PlayerName) -> String,
            |player: &PlayerName| player.username.clone(),
        ] {
            let hits: Vec<Uuid> = self
                .0
                .iter()
                .filter(|player| pick(player).to_lowercase() == name.to_lowercase())
                .map(|player| player.id)
                .collect();
            match hits.as_slice() {
                [] => {}
                [one] => return NameLookup::One(*one),
                _ => return NameLookup::Ambiguous,
            }
        }
        NameLookup::Unknown
    }
}

/// Rich text as an agent sends it: Lore Markdown, or an exact TipTap document.
#[derive(Debug, Clone)]
pub enum RichInput {
    Markdown(String),
    Json(Value),
}

impl RichInput {
    /// A JSON value from an argument: a string is Markdown, `{"json": <doc>}` is a document.
    pub fn from_value(value: &Value, what: &str) -> Result<Self, ToolError> {
        match value {
            Value::String(text) => Ok(Self::Markdown(text.clone())),
            Value::Object(map) if map.len() == 1 && map.contains_key("json") => {
                Ok(Self::Json(map["json"].clone()))
            }
            _ => Err(ToolError::InvalidArgs(format!(
                "{what}: send Lore Markdown as a string, or an exact document as {{\"json\": ...}}."
            ))),
        }
    }
}

fn coded(code: ApiError, detail: String) -> ToolError {
    ToolError::InvalidArgs(format!("{detail} ({})", code.code()))
}

/// How a parse failure reads to an agent. The two audience errors carry their stable codes.
pub fn markdown_error(err: MarkdownError, what: &str) -> ToolError {
    match err {
        MarkdownError::UnknownAudience { .. } => coded(
            ApiError::invalid_field("unknown_audience_name", "No active player has that name.", "body"),
            format!("{what}: {err}"),
        ),
        MarkdownError::AmbiguousAudience { .. } => coded(
            ApiError::invalid_field(
                "ambiguous_audience_name",
                "More than one player has that name.",
                "body",
            ),
            format!("{what}: {err}"),
        ),
        other => ToolError::InvalidArgs(format!("{what}: {other}")),
    }
}

/// Parses Lore Markdown off the async workers (the parser is linear but not free).
async fn parse(md: String, names: &PlayerNames, what: &str) -> Result<richtext::ParsedDoc, ToolError> {
    let names = names.clone();
    tokio::task::spawn_blocking(move || {
        let lookup = |name: &str| names.lookup(name);
        parse_markdown(
            &md,
            &ParseOptions {
                profile: Profile::Full,
                audience_names: &lookup,
            },
        )
    })
    .await
    .map_err(|_| ToolError::Internal)?
    .map_err(|err| markdown_error(err, what))
}

/// The no-widening rule for a document: a token without `publish` may not leave a secret block
/// visible to more players than it was (a new block must be DM-only).
fn guard_doc(actor: &WriteActor, old: Option<&Doc>, new: &Doc) -> Result<(), ToolError> {
    if actor.can_widen {
        return Ok(());
    }
    match doc_widening(old, new, &[]) {
        WidenCheck::Ok => Ok(()),
        WidenCheck::Widens(kinds) => Err(needs_publish(&kinds)),
    }
}

pub fn needs_publish(kinds: &[WidenKind]) -> ToolError {
    ToolError::NeedsPublishScope {
        kinds: kinds
            .iter()
            .map(|kind| serde_json::to_string(kind).unwrap_or_default())
            .collect(),
    }
}

/// A body or rich-text field from the agent: parsed, merged into what was there before (so what
/// Markdown can't carry survives), checked against the no-widening rule and the allowlist.
pub async fn resolve_doc(
    actor: &WriteActor,
    old: Option<&Doc>,
    input: RichInput,
    names: &PlayerNames,
    what: &str,
) -> Result<Doc, ToolError> {
    let doc = match input {
        RichInput::Markdown(md) => {
            let parsed = parse(md, names, what).await?;
            match old {
                Some(old) => merge_preserving(old, parsed.doc, &parsed.secret_ids),
                None => parsed.doc,
            }
        }
        RichInput::Json(value) => richtext::validate(&value, Profile::Full)
            .map_err(|err| ToolError::InvalidArgs(format!("{what}: {} ({})", err.message(), err.code)))?,
    };
    guard_doc(actor, old, &doc)?;
    Ok(doc)
}

/// One field to set.
#[derive(Debug, Clone)]
pub struct FieldInput {
    pub group: String,
    pub field: String,
    /// `None` (or JSON null) clears the field.
    pub value: Option<Value>,
}

/// The sheet with the fields set. Only values are written, never an audience (INV-6): a field
/// first given a value takes the kind's default, a page's own audience decides what players see.
pub async fn patch_sheet(
    actor: &WriteActor,
    sheet: &Sheet,
    patches: Vec<FieldInput>,
    names: &PlayerNames,
) -> Result<Sheet, ToolError> {
    let kind = sheet.kind();
    let current = serde_json::to_value(sheet).unwrap_or(Value::Null);
    let all = meta();
    let kind_meta = all.kinds.iter().find(|meta| meta.kind == kind);
    let mut out = Vec::with_capacity(patches.len());
    for patch in patches {
        let field = kind_meta
            .and_then(|meta| meta.groups.iter().find(|group| group.key == patch.group))
            .and_then(|group| group.field(&patch.field))
            .map(|(_, field)| field)
            .ok_or_else(|| {
                ToolError::InvalidArgs(format!(
                    "sheetFields: {}.{} is not a field of this kind. Use describe_kind to list the fields.",
                    patch.group, patch.field
                ))
            })?;
        let mut value = patch.value.filter(|value| !value.is_null());
        if field.ty == FieldType::RichText
            && let Some(raw) = &value
        {
            let what = format!("sheet.{}.{}", patch.group, patch.field);
            let old = current
                .get(&patch.group)
                .and_then(|group| group.get(&patch.field))
                .and_then(|slot| slot.get("value"))
                .and_then(|doc| richtext::validate(doc, Profile::Full).ok());
            let doc = resolve_doc(
                actor,
                old.as_ref(),
                RichInput::from_value(raw, &what)?,
                names,
                &what,
            )
            .await?;
            value = Some(doc.to_json());
        }
        out.push(FieldPatch {
            group: patch.group,
            field: patch.field,
            value,
        });
    }
    sheet
        .set_fields(&out)
        .map_err(|err| ToolError::from(sheet_error(err)))
}

/// The sheet a new page starts with: empty, then the given fields.
pub async fn new_sheet(
    actor: &WriteActor,
    kind: PageKind,
    patches: Vec<FieldInput>,
    names: &PlayerNames,
) -> Result<Option<Sheet>, ToolError> {
    match Sheet::empty(kind) {
        None if patches.is_empty() => Ok(None),
        None => Err(ToolError::InvalidArgs(
            "sheetFields: this kind of page has no sheet.".to_owned(),
        )),
        Some(sheet) if patches.is_empty() => Ok(Some(sheet)),
        Some(sheet) => patch_sheet(actor, &sheet, patches, names).await.map(Some),
    }
}

/// Sets sheet fields on a page, as one change.
pub async fn set_sheet_fields(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    page_id: Uuid,
    version: i64,
    patches: Vec<FieldInput>,
) -> Result<(), ToolError> {
    let page = load_page(&mut *tx, &actor.viewer(), page_id)
        .await?
        .ok_or(ToolError::NotFound)?;
    let Some(sheet) = &page.sheet else {
        return Err(ToolError::InvalidArgs(
            "This kind of page has no sheet.".to_owned(),
        ));
    };
    let names = player_names(&mut *tx).await?;
    let patched = patch_sheet(actor, sheet, patches, &names).await?;
    pages::update_page(
        &mut *tx,
        actor,
        now,
        page_id,
        version,
        PagePatch {
            sheet: Some(SheetInput::Parsed(patched)),
            ..PagePatch::default()
        },
    )
    .await
    .map_err(ToolError::from)
}

/// How an agent changes a page's tags.
#[derive(Debug, Clone)]
pub enum TagOp {
    Set(Vec<String>),
    Change { add: Vec<String>, remove: Vec<String> },
}

/// The tag names a page has after `op`, current spelling kept.
fn tags_after(page: &PageRecord, op: &TagOp) -> Result<Vec<String>, ToolError> {
    let key = |name: &str| {
        TagName::parse(name)
            .map(|name| name.key())
            .map_err(|err| ToolError::from(ApiError::from(err)))
    };
    match op {
        TagOp::Set(names) => Ok(names.clone()),
        TagOp::Change { add, remove } => {
            let removed: BTreeSet<_> = remove.iter().map(|name| key(name)).collect::<Result<_, _>>()?;
            let mut names: Vec<String> = Vec::new();
            for name in page
                .tags
                .iter()
                .map(|tag| tag.name.clone())
                .chain(add.iter().cloned())
            {
                if !removed.contains(&key(&name)?) {
                    names.push(name);
                }
            }
            Ok(names)
        }
    }
}

/// Changes a page's tags. New tags are created hidden from players. Adding an existing tag that
/// players can see to a page they can see shows them that tag: that needs `publish`.
pub async fn set_tags(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    page_id: Uuid,
    version: i64,
    op: TagOp,
) -> Result<(), ToolError> {
    let page = load_page(&mut *tx, &actor.viewer(), page_id)
        .await?
        .ok_or(ToolError::NotFound)?;
    let names = tags_after(&page, &op)?;
    if !actor.can_widen {
        let have: BTreeSet<_> = page
            .tags
            .iter()
            .filter_map(|tag| TagName::parse(&tag.name).ok().map(|t| t.key()))
            .collect();
        let mut added = Vec::new();
        for name in &names {
            let parsed = TagName::parse(name).map_err(|err| ToolError::from(ApiError::from(err)))?;
            if !have.contains(&parsed.key()) {
                added.push(parsed.key());
            }
        }
        if !added.is_empty() {
            let visible: Vec<String> = tags::list_with_usage(&mut *tx)
                .await?
                .into_iter()
                .filter(|tag| tag.player_visible)
                .filter(|tag| TagName::parse(&tag.name).is_ok_and(|parsed| added.contains(&parsed.key())))
                .map(|tag| tag.name)
                .collect();
            if !visible.is_empty() && live_for_players(&mut *tx, actor, page_id).await? {
                return Err(needs_publish(
                    &visible
                        .into_iter()
                        .map(|name| WidenKind::Tag { name })
                        .collect::<Vec<_>>(),
                ));
            }
        }
    }
    pages::update_page(
        &mut *tx,
        actor,
        now,
        page_id,
        version,
        PagePatch {
            tags: Some(names),
            ..PagePatch::default()
        },
    )
    .await
    .map_err(ToolError::from)
}

/// Whether any player can see the page now (its audience, narrowed by its universe's).
pub async fn live_for_players(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    page_id: Uuid,
) -> Result<bool, ToolError> {
    let view = crate::services::content::page_view(conn, &actor.viewer(), page_id).await?;
    Ok(view
        .get()
        .dm
        .as_ref()
        .is_some_and(|dm| dm.effective_audience != loreforge_domain::audience::Audience::Dm))
}

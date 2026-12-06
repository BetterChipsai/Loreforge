//! Page kinds (SPEC §5.1, §6): the registry of typed sheets.
//!
//! Each kind with a sheet is an explicit, typed module (`character`, `region`, `site`,
//! `session_log`) declared with [`section!`](crate::section) and [`sheet!`](crate::sheet). This
//! module ties them together: the [`Sheet`] enum, dispatch to the generic operations in
//! [`crate::sheets`], the stored format, and the metadata exported to the web app.

pub mod character;
mod describe;
pub mod region;
pub mod session_log;
pub mod site;

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub use character::CharacterSheet;
pub use describe::{
    FieldDescriptionView, GroupDescriptionView, KindDescriptionView, OptionGroupView,
    RelationFieldDescriptionView, describe_kind, kind_markdown,
};
pub use region::RegionSheet;
pub use session_log::SessionLogSheet;
pub use site::SiteSheet;

use crate::audience::Audience;
use crate::fields::{FactValue, FieldError, FieldType, GroupMeta};
use crate::pages::PageKind;
use crate::relations::{CATALOGUE, RelationField, RelationKindMeta};
use crate::richtext::{self, ImageRef, MentionRef, MentionVisibility, Profile, RichTextError};
use crate::sheets::{
    self, Condition, FactView, HiddenSlot, ListFact, RelationGate, SheetError, SheetSecretBlock, SheetSpec,
};
use crate::viewer::Viewer;

/// A page's sheet, tagged with its kind. Generic articles have none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Sheet {
    Character(Box<CharacterSheet>),
    Region(Box<RegionSheet>),
    Site(Box<SiteSheet>),
    SessionLog(Box<SessionLogSheet>),
}

/// Runs `$body` with `$s` bound to the typed sheet, whatever its kind.
macro_rules! with_sheet {
    ($sheet:expr, $s:ident => $body:expr) => {
        match $sheet {
            Sheet::Character(inner) => {
                let $s = &**inner;
                $body
            }
            Sheet::Region(inner) => {
                let $s = &**inner;
                $body
            }
            Sheet::Site(inner) => {
                let $s = &**inner;
                $body
            }
            Sheet::SessionLog(inner) => {
                let $s = &**inner;
                $body
            }
        }
    };
}

/// Like [`with_sheet!`], for a body that yields a sheet of the same kind.
macro_rules! map_sheet {
    ($sheet:expr, $s:ident => $body:expr) => {
        match $sheet {
            Sheet::Character(inner) => {
                let $s = &**inner;
                Sheet::Character(Box::new($body))
            }
            Sheet::Region(inner) => {
                let $s = &**inner;
                Sheet::Region(Box::new($body))
            }
            Sheet::Site(inner) => {
                let $s = &**inner;
                Sheet::Site(Box::new($body))
            }
            Sheet::SessionLog(inner) => {
                let $s = &**inner;
                Sheet::SessionLog(Box::new($body))
            }
        }
    };
}

/// Why a sheet from a request was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SheetInputError {
    /// The sheet is for another kind (or the page kind has no sheet).
    #[error("the sheet doesn't match the page's kind")]
    WrongKind,
    /// The JSON doesn't have the sheet's shape (unknown field, wrong type…). `at` names the field
    /// (`group`, `field`) when the path leads into one the kind has.
    #[error("the sheet is malformed at {path}")]
    Shape {
        path: String,
        at: Option<(&'static str, &'static str)>,
    },
    /// A rich-text field failed the allowlist.
    #[error("{group}.{field}: {error:?}")]
    RichText {
        group: &'static str,
        field: &'static str,
        error: RichTextError,
    },
    #[error(transparent)]
    Field(#[from] SheetError),
}

/// The audiences of a section and one of its fields (see [`Sheet::slot_audiences`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotAudiences {
    pub section: Option<Audience>,
    pub field: Option<Audience>,
    /// What the section's conditions narrow it to for players (DM-only while one is closed).
    pub section_gate: Option<Audience>,
    /// The same for the field.
    pub field_gate: Option<Audience>,
}

/// Why a section's or field's audience could not be set.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SlotAudienceError {
    #[error("unknown group")]
    UnknownGroup,
    #[error("unknown field")]
    UnknownField,
    /// The DM group is always DM-only (INV-6).
    #[error("the DM group is always DM-only")]
    DmGroup,
    #[error(transparent)]
    Sheet(SheetInputError),
}

/// One value to set in a sheet: the field `group.field`, to `value`, or cleared when `None`
/// (or JSON `null`). Only the value is ever written; the slot's audience stays as it is.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldPatch {
    pub group: String,
    pub field: String,
    pub value: Option<Value>,
}

/// A stored sheet that can't be read back (a bug or a missing upgrade; never the client's fault).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("stored sheet for {kind:?} is unreadable: {reason}")]
pub struct StoredSheetError {
    pub kind: PageKind,
    pub reason: String,
}

/// The version of the stored sheet format. Older versions get upgrade functions here:
/// - 1: a region's and a site's `mainMap` held one map id, not a list ([`upgrade_v1`]).
const STORED_VERSION: u64 = 2;

/// The map fields of format 1, frozen: they held one map id where format 2 holds a list.
const V1_MAP_FIELDS: &[(PageKind, &str, &str)] = &[
    (PageKind::Region, "quickFacts", "mainMap"),
    (PageKind::Site, "quickFacts", "mainMap"),
];

/// Format 1 to format 2: a map id becomes a list of that one map (ADR-136). Slots with only an
/// audience, or anything else that isn't an id, are left for the reader to judge.
fn upgrade_v1(kind: PageKind, mut data: Value) -> Value {
    for (_, group, field) in V1_MAP_FIELDS.iter().filter(|(of, _, _)| *of == kind) {
        if let Some(value) = data.pointer_mut(&format!("/{group}/{field}/value"))
            && value.is_string()
        {
            *value = Value::Array(vec![value.take()]);
        }
    }
    data
}

fn parse_as<S: SheetSpec>(value: Value) -> Result<S, SheetInputError> {
    // Rich text first, so its specific error code and the field survive (ADR-060).
    for group in S::GROUPS {
        for field in group
            .fields
            .iter()
            .filter(|field| field.ty == FieldType::RichText)
        {
            let input = value.get(group.key).and_then(|section| section.get(field.key));
            if let Some(doc) = input
                .and_then(|slot| slot.get("value"))
                .filter(|doc| !doc.is_null())
            {
                richtext::validate(doc, Profile::Full).map_err(|error| SheetInputError::RichText {
                    group: group.key,
                    field: field.key,
                    error,
                })?;
            }
        }
    }
    let sheet: S = serde_path_to_error::deserialize(value).map_err(|error| shape_error::<S>(error.path()))?;
    Ok(sheets::validate_sheet(sheet)?)
}

/// A deserialization error, located at the field its path leads into (ADR-075: sheet errors name
/// `sheet.<group>.<field>`). A value that doesn't fit a number or date field (one beyond the
/// 64-bit range, say) is that field's `invalid_number` or `invalid_date`, like any other bad value.
fn shape_error<S: SheetSpec>(path: &serde_path_to_error::Path) -> SheetInputError {
    let mut keys = path.iter().map(|segment| match segment {
        serde_path_to_error::Segment::Map { key } => Some(key.as_str()),
        _ => None,
    });
    let group = keys
        .next()
        .flatten()
        .and_then(|key| S::GROUPS.iter().find(|group| group.key == key));
    let field = group.and_then(|group| {
        keys.next()
            .flatten()
            .and_then(|key| group.field(key))
            .map(|(_, field)| (group, field))
    });
    let Some((group, field)) = field else {
        return SheetInputError::Shape {
            path: path.to_string(),
            at: None,
        };
    };
    let in_value = keys.next().flatten() == Some("value");
    let value_error = match field.ty {
        FieldType::Number => Some(FieldError::InvalidNumber),
        FieldType::Date | FieldType::RealDate => Some(FieldError::InvalidDate),
        _ => None,
    };
    match value_error {
        Some(error) if in_value => SheetInputError::Field(SheetError {
            group: group.key,
            field: field.key,
            error,
        }),
        _ => SheetInputError::Shape {
            path: path.to_string(),
            at: Some((group.key, field.key)),
        },
    }
}

fn load_as<S: SheetSpec>(kind: PageKind, data: Value) -> Result<S, StoredSheetError> {
    serde_path_to_error::deserialize(data).map_err(|error| StoredSheetError {
        kind,
        reason: format!("{} at {}", error.inner(), error.path()),
    })
}

impl Sheet {
    /// An empty sheet for a kind that has one.
    pub fn empty(kind: PageKind) -> Option<Self> {
        match kind {
            PageKind::Generic => None,
            PageKind::Character => Some(Self::Character(Box::default())),
            PageKind::Region => Some(Self::Region(Box::default())),
            PageKind::Site => Some(Self::Site(Box::default())),
            PageKind::SessionLog => Some(Self::SessionLog(Box::default())),
        }
    }

    pub fn kind(&self) -> PageKind {
        match self {
            Self::Character(_) => PageKind::Character,
            Self::Region(_) => PageKind::Region,
            Self::Site(_) => PageKind::Site,
            Self::SessionLog(_) => PageKind::SessionLog,
        }
    }

    /// Parses and validates a sheet sent for a page of `kind`. The `kind` tag may be sent (as the
    /// page view has it) but must match.
    pub fn parse(kind: PageKind, value: Value) -> Result<Self, SheetInputError> {
        let Value::Object(mut map) = value else {
            return Err(SheetInputError::Shape {
                path: ".".to_owned(),
                at: None,
            });
        };
        match map.remove("kind") {
            None => {}
            Some(Value::String(tag)) if tag == kind.as_str() => {}
            Some(_) => return Err(SheetInputError::WrongKind),
        }
        let value = Value::Object(map);
        Ok(match kind {
            PageKind::Generic => return Err(SheetInputError::WrongKind),
            PageKind::Character => Self::Character(Box::new(parse_as(value)?)),
            PageKind::Region => Self::Region(Box::new(parse_as(value)?)),
            PageKind::Site => Self::Site(Box::new(parse_as(value)?)),
            PageKind::SessionLog => Self::SessionLog(Box::new(parse_as(value)?)),
        })
    }

    /// The sheet with the given fields set (or cleared), validated like a sheet from a request.
    ///
    /// Only `value` is written: a patch never reads or changes the audience of a slot, a section
    /// or the sheet, so what is hidden stays hidden and what is visible keeps its audience. A slot
    /// that doesn't exist yet starts with no audience of its own (the kind's default applies when
    /// the sheet is validated). A group or field the kind doesn't have is a shape error at
    /// `group.field`. The DM group is writable like any other (it is DM-only by type).
    pub fn set_fields(&self, patches: &[FieldPatch]) -> Result<Self, SheetInputError> {
        self.set_fields_inner(patches, false)
    }

    /// Like [`Sheet::set_fields`], but every slot that gets a value (a first one or an overwrite) is
    /// also pinned to a DM-only audience of its own, so neither the kind's default nor an audience
    /// the DM had widened can show agent-written text later when the page is published (SPEC §3.2,
    /// agent-written content).
    pub fn set_fields_dm_only(&self, patches: &[FieldPatch]) -> Result<Self, SheetInputError> {
        self.set_fields_inner(patches, true)
    }

    fn set_fields_inner(&self, patches: &[FieldPatch], pin_dm: bool) -> Result<Self, SheetInputError> {
        let kind = self.kind();
        let kinds = meta().kinds;
        let groups = kinds
            .iter()
            .find(|meta| meta.kind == kind)
            .map_or(&[][..], |meta| meta.groups);
        let mut data = with_sheet!(self, s => serde_json::to_value(s).unwrap_or(Value::Null));
        let unknown = |patch: &FieldPatch| SheetInputError::Shape {
            path: format!("{}.{}", patch.group, patch.field),
            at: None,
        };
        let Some(root) = data.as_object_mut() else {
            return Err(SheetInputError::Shape {
                path: ".".to_owned(),
                at: None,
            });
        };
        for patch in patches {
            let group = groups
                .iter()
                .find(|group| group.key == patch.group)
                .ok_or_else(|| unknown(patch))?;
            let (_, field) = group.field(&patch.field).ok_or_else(|| unknown(patch))?;
            let section = root
                .entry(group.key.to_owned())
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            let slot = section
                .as_object_mut()
                .ok_or_else(|| unknown(patch))?
                .entry(field.key.to_owned())
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            let slot = slot.as_object_mut().ok_or_else(|| unknown(patch))?;
            match &patch.value {
                Some(value) if !value.is_null() => {
                    if pin_dm {
                        slot.insert(
                            "audience".to_owned(),
                            serde_json::to_value(Audience::Dm).unwrap_or(Value::Null),
                        );
                    }
                    slot.insert("value".to_owned(), value.clone());
                }
                _ => {
                    slot.remove("value");
                }
            }
        }
        Self::parse(kind, data)
    }

    /// A copy where the section `group` (or, with `field`, that field) has `audience` and nothing
    /// else changed. `None` clears it (the section inherits the page's; a field takes the kind's
    /// default, which is DM for some). The DM group has no audience to set (INV-6).
    pub fn set_slot_audience(
        &self,
        group: &str,
        field: Option<&str>,
        audience: Option<Audience>,
    ) -> Result<Self, SlotAudienceError> {
        let kind = self.kind();
        let kinds = meta().kinds;
        let group_meta = kinds
            .iter()
            .find(|meta| meta.kind == kind)
            .and_then(|meta| meta.groups.iter().find(|candidate| candidate.key == group))
            .ok_or(SlotAudienceError::UnknownGroup)?;
        if group_meta.dm_only {
            return Err(SlotAudienceError::DmGroup);
        }
        let field_key = match field {
            Some(key) => Some(
                group_meta
                    .field(key)
                    .ok_or(SlotAudienceError::UnknownField)?
                    .1
                    .key,
            ),
            None => None,
        };
        let mut data = with_sheet!(self, s => serde_json::to_value(s).unwrap_or(Value::Null));
        let root = data.as_object_mut().ok_or(SlotAudienceError::UnknownGroup)?;
        let section = root
            .entry(group_meta.key.to_owned())
            .or_insert_with(|| Value::Object(serde_json::Map::new()))
            .as_object_mut()
            .ok_or(SlotAudienceError::UnknownGroup)?;
        let target = match field_key {
            Some(key) => section
                .entry(key.to_owned())
                .or_insert_with(|| Value::Object(serde_json::Map::new()))
                .as_object_mut()
                .ok_or(SlotAudienceError::UnknownField)?,
            None => section,
        };
        match audience {
            Some(audience) => {
                target.insert(
                    "audience".to_owned(),
                    serde_json::to_value(audience.normalized()).unwrap_or(Value::Null),
                );
            }
            None => {
                target.remove("audience");
            }
        }
        Self::parse(kind, data).map_err(SlotAudienceError::Sheet)
    }

    /// The audiences a section and one of its fields have: the section's own (`None`: inherits the
    /// page's) and the field's, with the kind's DM default applied. `None` for an unknown slot.
    pub fn slot_audiences(&self, group: &str, field: Option<&str>) -> Option<SlotAudiences> {
        let kind = self.kind();
        let kinds = meta().kinds;
        let group_meta = kinds
            .iter()
            .find(|meta| meta.kind == kind)?
            .groups
            .iter()
            .find(|candidate| candidate.key == group)?;
        let data = with_sheet!(self, s => serde_json::to_value(s).unwrap_or(Value::Null));
        let section = data.get(group_meta.key);
        let read = |value: Option<&Value>| -> Option<Audience> {
            value
                .and_then(|value| value.get("audience"))
                .and_then(|audience| serde_json::from_value(audience.clone()).ok())
        };
        let section_audience = if group_meta.dm_only {
            Some(Audience::Dm)
        } else {
            read(section)
        };
        let field_audience = match field {
            Some(key) => {
                let field_meta = group_meta.field(key)?.1;
                field_meta.resolve(read(section.and_then(|section| section.get(key))).as_ref())
            }
            None => None,
        };
        let (section_gate, field_gate) = with_sheet!(self, s => (
            crate::sheets::slot_gate_audience(s, group_meta.key, None),
            field.and_then(|key| crate::sheets::slot_gate_audience(s, group_meta.key, Some(key))),
        ));
        Some(SlotAudiences {
            section: section_audience,
            field: field_audience,
            section_gate,
            field_gate,
        })
    }

    /// A copy where the secret block `id` inside a rich-text field has `audience` and nothing
    /// else changed; `None` when no field holds a top-level block with that id.
    pub fn set_secret_audience(&self, id: Uuid, audience: &Audience) -> Option<Self> {
        let kind = self.kind();
        let kinds = meta().kinds;
        let groups = kinds
            .iter()
            .find(|meta| meta.kind == kind)
            .map_or(&[][..], |meta| meta.groups);
        let mut data = with_sheet!(self, s => serde_json::to_value(s).unwrap_or(Value::Null));
        let root = data.as_object_mut()?;
        for group in groups {
            let Some(section) = root.get_mut(group.key).and_then(Value::as_object_mut) else {
                continue;
            };
            for field in group
                .fields
                .iter()
                .filter(|field| field.ty == FieldType::RichText)
            {
                let Some(value) = section
                    .get_mut(field.key)
                    .and_then(Value::as_object_mut)
                    .and_then(|slot| slot.get_mut("value"))
                else {
                    continue;
                };
                let Ok(doc) = richtext::validate(value, Profile::Full) else {
                    continue;
                };
                if let Some(changed) = doc.set_secret_audience(id, audience.clone()) {
                    *value = changed.to_json();
                    return Self::parse(kind, data).ok();
                }
            }
        }
        None
    }

    /// The stored form: `{"v": 2, "data": {…}}`.
    pub fn to_stored(&self) -> String {
        let data = with_sheet!(self, s => serde_json::to_value(s).unwrap_or(Value::Null));
        json!({"v": STORED_VERSION, "data": data}).to_string()
    }

    /// Reads a stored sheet back (through the rich-text validator, like every stored document).
    pub fn from_stored(kind: PageKind, stored: &str) -> Result<Self, StoredSheetError> {
        let error = |reason: String| StoredSheetError { kind, reason };
        let mut value: Value = serde_json::from_str(stored).map_err(|err| error(err.to_string()))?;
        let version = value.get("v").and_then(Value::as_u64);
        let data = value.get_mut("data").map(Value::take).unwrap_or(Value::Null);
        let data = match version {
            Some(STORED_VERSION) => data,
            Some(1) => upgrade_v1(kind, data),
            _ => return Err(error(format!("unknown version {version:?}"))),
        };
        Ok(match kind {
            PageKind::Generic => return Err(error("generic pages have no sheet".to_owned())),
            PageKind::Character => Self::Character(Box::new(load_as(kind, data)?)),
            PageKind::Region => Self::Region(Box::new(load_as(kind, data)?)),
            PageKind::Site => Self::Site(Box::new(load_as(kind, data)?)),
            PageKind::SessionLog => Self::SessionLog(Box::new(load_as(kind, data)?)),
        })
    }

    /// The sheet as `viewer` may see it inside a page with effective audience `page`.
    #[must_use]
    pub fn project(&self, viewer: &Viewer, page: &Audience, mentions: &dyn MentionVisibility) -> Self {
        map_sheet!(self, s => sheets::project_sheet(s, viewer, page, mentions))
    }

    /// Mentions in rich-text fields, with slot-local audiences.
    pub fn refs(&self) -> Vec<MentionRef> {
        with_sheet!(self, s => sheets::sheet_refs(s))
    }

    /// Images in rich-text fields, with slot-local audiences.
    pub fn image_refs(&self) -> Vec<ImageRef> {
        with_sheet!(self, s => sheets::sheet_image_refs(s))
    }

    /// Every image in the sheet, hidden or not.
    pub fn images(&self) -> BTreeSet<Uuid> {
        with_sheet!(self, s => sheets::sheet_images(s))
    }

    /// Player ids named in audiences and account fields.
    pub fn player_ids(&self) -> BTreeSet<Uuid> {
        with_sheet!(self, s => sheets::sheet_player_ids(s))
    }

    /// Accounts referenced by account fields.
    pub fn accounts(&self) -> BTreeSet<Uuid> {
        with_sheet!(self, s => sheets::sheet_accounts(s))
    }

    /// Maps referenced by map fields.
    pub fn maps(&self) -> BTreeSet<Uuid> {
        with_sheet!(self, s => sheets::sheet_maps(s))
    }

    pub fn hidden_slots(&self, page: &Audience) -> Vec<HiddenSlot> {
        with_sheet!(self, s => sheets::hidden_slots(s, page))
    }

    pub fn secret_blocks(&self, page: &Audience) -> Vec<SheetSecretBlock> {
        with_sheet!(self, s => sheets::sheet_secret_blocks(s, page))
    }

    pub fn visible_units(
        &self,
        viewer: &Viewer,
        page: &Audience,
        mentions: &dyn MentionVisibility,
    ) -> Vec<String> {
        with_sheet!(self, s => sheets::visible_units(s, viewer, page, mentions))
    }

    pub fn all_units(&self) -> Vec<String> {
        with_sheet!(self, s => sheets::all_units(s))
    }

    /// The readable text of every slot with a value (call it on a projected sheet).
    pub fn text_units(&self) -> Vec<String> {
        with_sheet!(self, s => sheets::text_units(s))
    }

    /// Every chosen option as (field key, option key); see [`sheets::chosen_options`].
    pub fn chosen_options(&self) -> Vec<(&'static str, String)> {
        with_sheet!(self, s => sheets::chosen_options(s))
    }

    /// Readable lines for revision diffs (values and the audiences set on slots).
    pub fn diff_lines(&self) -> Vec<String> {
        with_sheet!(self, s => sheets::diff_lines(s))
    }

    /// List facts of an already projected sheet.
    pub fn facts(&self) -> Vec<FactView> {
        with_sheet!(self, s => sheets::list_facts(s))
    }

    /// The projected fact answering a list filter (`type`, `status`), if visible.
    pub fn filter_value(&self, filter: &str) -> Option<FactValue> {
        let facts = self.facts();
        let key = self
            .list_facts()
            .iter()
            .find(|fact| fact.filter == Some(filter))?;
        let key = format!("{}.{}", key.group, key.field);
        facts
            .into_iter()
            .find(|fact| fact.key == key)
            .map(|fact| fact.value)
    }

    fn list_facts(&self) -> &'static [ListFact] {
        match self {
            Self::Character(_) => CharacterSheet::LIST_FACTS,
            Self::Region(_) => RegionSheet::LIST_FACTS,
            Self::Site(_) => SiteSheet::LIST_FACTS,
            Self::SessionLog(_) => SessionLogSheet::LIST_FACTS,
        }
    }

    /// The gates this page puts on its relations (ADR-023).
    pub fn relation_gates(&self) -> Vec<RelationGate> {
        with_sheet!(self, s => sheets::relation_gates(s))
    }

    /// Whether this is a deity (the target rule of `worships`).
    pub fn is_deity(&self) -> bool {
        matches!(self, Self::Character(sheet) if sheet.is_deity())
    }

    /// A session's number, if set.
    pub fn session_number(&self) -> Option<i64> {
        match self {
            Self::SessionLog(sheet) => sheet.number(),
            _ => None,
        }
    }

    /// A session log's recap, as far as this (projected) sheet holds it.
    pub fn session_recap(&self) -> Option<&crate::richtext::Doc> {
        match self {
            Self::SessionLog(sheet) => sheet.recap(),
            _ => None,
        }
    }
}

/// A sheet in its stored form plus its kind (`{"kind", "v", "data"}`), for documents that hold a
/// sheet outside a page row, such as revision snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSheet(pub Sheet);

impl Serialize for StoredSheet {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut stored: Value =
            serde_json::from_str(&self.0.to_stored()).map_err(serde::ser::Error::custom)?;
        stored["kind"] = Value::String(self.0.kind().as_str().to_owned());
        stored.serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for StoredSheet {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let value = Value::deserialize(deserializer)?;
        let kind = value
            .get("kind")
            .and_then(Value::as_str)
            .and_then(PageKind::parse)
            .ok_or_else(|| D::Error::custom("a stored sheet needs its kind"))?;
        Sheet::from_stored(kind, &value.to_string())
            .map(Self)
            .map_err(D::Error::custom)
    }
}

/// Static facts about one kind, exported to the web app (`meta.gen.ts`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KindMeta {
    pub kind: PageKind,
    pub groups: &'static [GroupMeta],
    pub relation_fields: &'static [RelationField],
    pub conditions: &'static [Condition],
    pub list_facts: &'static [ListFact],
    /// Containment (SPEC §5.1): the kinds a page of this kind may sit under.
    pub allowed_parents: Vec<PageKind>,
    pub allowed_children: Vec<PageKind>,
}

/// Everything the web app needs to render and edit sheets and relations.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KindsMeta {
    pub kinds: Vec<KindMeta>,
    pub relations: &'static [RelationKindMeta],
}

fn kind_meta<S: SheetSpec>(kind: PageKind) -> KindMeta {
    let mut meta = kind_meta_base(kind);
    meta.groups = S::GROUPS;
    meta.relation_fields = S::RELATION_FIELDS;
    meta.conditions = S::CONDITIONS;
    meta.list_facts = S::LIST_FACTS;
    meta
}

fn kind_meta_base(kind: PageKind) -> KindMeta {
    KindMeta {
        kind,
        groups: &[],
        relation_fields: &[],
        conditions: &[],
        list_facts: &[],
        allowed_parents: PageKind::ALL
            .into_iter()
            .filter(|parent| kind.allows_parent(*parent))
            .collect(),
        allowed_children: PageKind::ALL
            .into_iter()
            .filter(|child| child.allows_parent(kind))
            .collect(),
    }
}

/// The metadata of every kind and the relation catalogue.
pub fn meta() -> KindsMeta {
    KindsMeta {
        kinds: vec![
            kind_meta_base(PageKind::Generic),
            kind_meta::<CharacterSheet>(PageKind::Character),
            kind_meta::<RegionSheet>(PageKind::Region),
            kind_meta::<SiteSheet>(PageKind::Site),
            kind_meta::<SessionLogSheet>(PageKind::SessionLog),
        ],
        relations: CATALOGUE,
    }
}

#[cfg(test)]
mod tests;

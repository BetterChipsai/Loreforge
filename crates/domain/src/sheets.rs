//! Generic sheet operations (SPEC §6): validation, per-viewer projection, references, hidden
//! slots, text and relation gates, written once over [`SheetSections`] so every kind gets the same
//! rules.
//!
//! Effective audiences nest (INV-3): a field's is `field ∩ section ∩ page`, where the page's is
//! already narrowed by its universe. A section or field may also depend on another field's value
//! ([`Condition`], e.g. Divine only for deities); that condition is one more container in the
//! chain, applied by every function here, so nothing leaks around it (ADR-075). The DM group is
//! DM-only whatever else is set (INV-6).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::audience::Audience;
use crate::fields::{AnySection, AnySlot, FactValue, FieldError, FieldMeta, SheetSections};
use crate::relations::{RelationField, RelationKind, Side};
use crate::richtext::{ImageRef, MentionRef, MentionVisibility, image_line, merge_image_refs};
use crate::viewer::Viewer;

/// A slot (a section, or a field in it) that is shown only while another field has a given
/// option: e.g. the Divine section while the character type is "deity" (SPEC §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Condition {
    pub group: &'static str,
    /// `None`: the whole section.
    pub field: Option<&'static str>,
    /// The deciding field, as `(group, field)`.
    pub when: (&'static str, &'static str),
    /// The option key that opens the slot.
    pub equals: &'static str,
}

/// A quick fact that page lists show and filter by (e.g. a character's status).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListFact {
    pub group: &'static str,
    pub field: &'static str,
    /// The list filter this fact answers (`type` or `status`), if any.
    pub filter: Option<&'static str>,
}

/// A kind's typed sheet (one implementation per kind module).
pub trait SheetSpec: SheetSections + Default + Clone + PartialEq + Serialize + DeserializeOwned {
    /// Slots that depend on another field's value.
    const CONDITIONS: &'static [Condition] = &[];
    /// Quick facts for page lists, in display order.
    const LIST_FACTS: &'static [ListFact] = &[];
    /// Fields backed by relations.
    const RELATION_FIELDS: &'static [RelationField] = &[];
}

/// Why a sheet was rejected: which field, and what was wrong with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{group}.{field}: {error}")]
pub struct SheetError {
    pub group: &'static str,
    pub field: &'static str,
    pub error: FieldError,
}

fn narrow_slot(outer: Option<&Audience>, inner: Option<&Audience>) -> Option<Audience> {
    match (outer, inner) {
        (None, None) => None,
        (Some(one), None) | (None, Some(one)) => Some(one.clone()),
        (Some(outer), Some(inner)) => Some(outer.intersect(inner)),
    }
}

/// How a condition narrows a slot: open (with the deciding field's own audience, slot-local) or
/// closed (the deciding field doesn't have the value, so players never see the slot).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Gate {
    Open(Option<Audience>),
    Closed,
}

impl Gate {
    fn audience(&self) -> Option<Audience> {
        match self {
            Self::Open(audience) => audience.clone(),
            Self::Closed => Some(Audience::Dm),
        }
    }
}

/// The slot-local audience of a field (section ∩ field), resolving its DM default.
fn field_local<S: SheetSpec>(
    sheet: &S,
    group: &str,
    field: &str,
) -> Option<(Option<Audience>, bool, Option<String>)> {
    let group_index = S::GROUPS.iter().position(|meta| meta.key == group)?;
    let group_meta = &S::GROUPS[group_index];
    let (field_index, field_meta) = group_meta.field(field)?;
    let sections = sheet.sections();
    let section = sections[group_index];
    let slots = section.slots();
    let slot = slots[field_index];
    let section_audience = if group_meta.dm_only {
        Some(Audience::Dm)
    } else {
        section.audience().cloned()
    };
    let own = field_meta.resolve(slot.own_audience());
    Some((
        narrow_slot(section_audience.as_ref(), own.as_ref()),
        slot.has_value(),
        slot.choice_key().map(str::to_owned),
    ))
}

/// The combined gate of every condition on a slot (`field` None: the section itself).
fn gate<S: SheetSpec>(sheet: &S, group: &str, field: Option<&str>) -> Gate {
    let mut audience: Option<Audience> = None;
    for condition in S::CONDITIONS
        .iter()
        .filter(|c| c.group == group && c.field == field)
    {
        let Some((local, _, key)) = field_local(sheet, condition.when.0, condition.when.1) else {
            return Gate::Closed;
        };
        if key.as_deref() != Some(condition.equals) {
            return Gate::Closed;
        }
        audience = narrow_slot(audience.as_ref(), local.as_ref());
    }
    Gate::Open(audience)
}

/// The audience a slot's conditions narrow it to, as the projector applies it: `None` when it
/// has no condition (or only open ones whose deciding fields inherit), DM-only when a condition
/// is closed (`field` None: the section itself).
pub fn slot_gate_audience<S: SheetSpec>(sheet: &S, group: &str, field: Option<&str>) -> Option<Audience> {
    gate(sheet, group, field).audience()
}

/// Validates and normalizes a sheet that was already deserialized (which checked its shape and
/// ran the rich-text allowlist on every rich-text field). Stateless: the same input always gives
/// the same result, so an editor re-sending its own draft never changes what is stored (ADR-075).
pub fn validate_sheet<S: SheetSpec>(mut sheet: S) -> Result<S, SheetError> {
    for (group_index, section) in sheet.sections_mut().into_iter().enumerate() {
        let group = &S::GROUPS[group_index];
        if let Some(audience) = section.audience().cloned() {
            section.set_audience(Some(audience.normalized()));
        }
        for (field_index, slot) in section.slots_mut().into_iter().enumerate() {
            let meta = &group.fields[field_index];
            slot.validate(meta).map_err(|error| SheetError {
                group: group.key,
                field: meta.key,
                error,
            })?;
        }
    }
    Ok(sheet)
}

/// The sheet as `viewer` may see it, inside a page whose effective audience is `page`. DMs get the
/// stored sheet unchanged. For players, hidden and empty slots are both absent (ADR-017), no
/// audience is sent (INV-4), and the DM group never appears.
pub fn project_sheet<S: SheetSpec>(
    sheet: &S,
    viewer: &Viewer,
    page: &Audience,
    mentions: &dyn MentionVisibility,
) -> S {
    if viewer.is_dm() {
        return sheet.clone();
    }
    // Gates read the stored sheet, before any slot is cleared.
    let gates: Vec<(Gate, Vec<Gate>)> = S::GROUPS
        .iter()
        .map(|group| {
            let fields = group
                .fields
                .iter()
                .map(|field| gate(sheet, group.key, Some(field.key)))
                .collect();
            (gate(sheet, group.key, None), fields)
        })
        .collect();
    let mut out = sheet.clone();
    for ((group, section), (section_gate, field_gates)) in S::GROUPS.iter().zip(out.sections_mut()).zip(gates)
    {
        if group.dm_only {
            section.clear();
            continue;
        }
        let effective = Audience::narrow(
            narrow_slot(section.audience(), section_gate.audience().as_ref()).as_ref(),
            page,
        );
        if !effective.admits(viewer) {
            section.clear();
            continue;
        }
        for ((meta, slot), field_gate) in group.fields.iter().zip(section.slots_mut()).zip(field_gates) {
            let container = Audience::narrow(field_gate.audience().as_ref(), &effective);
            slot.project(meta, viewer, &container, mentions);
        }
        section.set_audience(None);
    }
    out
}

/// The slot-local audience of a whole section: its own, narrowed by its conditions, DM-only for
/// the DM group.
fn section_local<S: SheetSpec>(sheet: &S, group_index: usize, section: &dyn AnySection) -> Option<Audience> {
    let group = &S::GROUPS[group_index];
    if group.dm_only {
        return Some(Audience::Dm);
    }
    narrow_slot(
        section.audience(),
        gate(sheet, group.key, None).audience().as_ref(),
    )
}

/// Merges references to the same page, keeping the widest slot: plain content (`None`) beats any
/// audience, and two audiences combine by union (ADR-019).
pub fn merge_refs(refs: impl IntoIterator<Item = MentionRef>) -> Vec<MentionRef> {
    let mut merged: BTreeMap<Uuid, Option<Audience>> = BTreeMap::new();
    for reference in refs {
        merged
            .entry(reference.target)
            .and_modify(|existing| {
                *existing = match (existing.take(), &reference.slot) {
                    (None, _) | (_, None) => None,
                    (Some(a), Some(b)) => Some(a.union(b)),
                };
            })
            .or_insert(reference.slot);
    }
    merged
        .into_iter()
        .map(|(target, slot)| MentionRef { target, slot })
        .collect()
}

/// Pages mentioned in the sheet's rich-text fields, with slot audiences local to the page:
/// section ∩ conditions ∩ field ∩ secret block, and DM-only for the DM group.
pub fn sheet_refs<S: SheetSpec>(sheet: &S) -> Vec<MentionRef> {
    let mut refs = Vec::new();
    each_field(sheet, |slot, meta, outer| {
        refs.extend(slot.refs(meta).into_iter().map(|reference| MentionRef {
            target: reference.target,
            slot: narrow_slot(outer, reference.slot.as_ref()),
        }));
    });
    merge_refs(refs)
}

/// Images used in the sheet's rich-text fields, with slot audiences local to the page, narrowed
/// like [`sheet_refs`].
pub fn sheet_image_refs<S: SheetSpec>(sheet: &S) -> Vec<ImageRef> {
    let mut refs = Vec::new();
    each_field(sheet, |slot, meta, outer| {
        refs.extend(slot.image_refs(meta).into_iter().map(|reference| ImageRef {
            asset: reference.asset,
            slot: narrow_slot(outer, reference.slot.as_ref()),
        }));
    });
    merge_image_refs(refs)
}

/// Every image used in the sheet, hidden or not.
pub fn sheet_images<S: SheetSpec>(sheet: &S) -> BTreeSet<Uuid> {
    sheet
        .sections()
        .into_iter()
        .flat_map(|section| section.slots())
        .flat_map(|slot| slot.images())
        .map(|image| image.asset_id)
        .collect()
}

/// Calls `visit` with every field and the slot audience its section, the section's conditions and
/// the field's own condition put on what it holds (DM-only for the DM group).
fn each_field<S: SheetSpec>(sheet: &S, mut visit: impl FnMut(&dyn AnySlot, &FieldMeta, Option<&Audience>)) {
    for (group_index, section) in sheet.sections().into_iter().enumerate() {
        let group = &S::GROUPS[group_index];
        let section_slot = section_local(sheet, group_index, section);
        for (meta, slot) in group.fields.iter().zip(section.slots()) {
            let field_gate = gate(sheet, group.key, Some(meta.key)).audience();
            let outer = narrow_slot(section_slot.as_ref(), field_gate.as_ref());
            visit(slot, meta, outer.as_ref());
        }
    }
}

/// Player ids named anywhere in the sheet: section, field and secret-block audiences, and account
/// fields. The server checks the ones a save adds (ADR-074).
pub fn sheet_player_ids<S: SheetSpec>(sheet: &S) -> BTreeSet<Uuid> {
    let mut ids = BTreeSet::new();
    for section in sheet.sections() {
        let section_audiences = section.audience().cloned().into_iter();
        let slot_audiences = section.slots().into_iter().flat_map(|slot| slot.audiences());
        for audience in section_audiences.chain(slot_audiences) {
            if let Some(players) = audience.player_ids() {
                ids.extend(players.iter().copied());
            }
        }
        ids.extend(section.slots().into_iter().flat_map(|slot| slot.accounts()));
    }
    ids
}

/// Player accounts referenced by account fields.
pub fn sheet_accounts<S: SheetSpec>(sheet: &S) -> BTreeSet<Uuid> {
    sheet
        .sections()
        .into_iter()
        .flat_map(|section| section.slots())
        .flat_map(|slot| slot.accounts())
        .collect()
}

/// Maps referenced by map fields.
pub fn sheet_maps<S: SheetSpec>(sheet: &S) -> BTreeSet<Uuid> {
    sheet
        .sections()
        .into_iter()
        .flat_map(|section| section.slots())
        .flat_map(|slot| slot.maps())
        .collect()
}

/// Where in a sheet something sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SlotRef {
    pub group: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<&'static str>,
}

/// A part of the sheet that not every player can see ("Still hidden", SPEC §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenSlot {
    pub slot: SlotRef,
    /// A secret block inside a rich-text field, by id.
    pub block: Option<Uuid>,
    pub label: Option<String>,
    /// The audience set on the element itself (`AllPlayers` when a container is what hides it).
    pub audience: Audience,
    pub effective: Audience,
    /// The element's text, for an excerpt.
    pub text: Vec<String>,
}

/// Sections, fields and secret blocks that narrow what contains them, so that not every player
/// can see them. Slots that merely inherit a narrow page are left out (the page itself is
/// listed), and so is the DM group, which is DM-only by design, and a section closed by an unmet
/// condition (no reveal can open it; the editor says why).
pub fn hidden_slots<S: SheetSpec>(sheet: &S, page: &Audience) -> Vec<HiddenSlot> {
    let mut out = Vec::new();
    for (group_index, section) in sheet.sections().into_iter().enumerate() {
        let group = &S::GROUPS[group_index];
        if group.dm_only || section.slots().iter().all(|slot| !slot.has_value()) {
            continue;
        }
        let section_gate = gate(sheet, group.key, None);
        if section_gate == Gate::Closed {
            continue;
        }
        let effective = Audience::narrow(section_local(sheet, group_index, section).as_ref(), page);
        if effective != Audience::AllPlayers && effective != *page {
            out.push(HiddenSlot {
                slot: SlotRef {
                    group: group.key,
                    field: None,
                },
                block: None,
                label: None,
                audience: section.audience().cloned().unwrap_or(Audience::AllPlayers),
                effective: effective.clone(),
                text: section
                    .slots()
                    .iter()
                    .flat_map(|slot| slot.text_units())
                    .collect(),
            });
        }
        for (meta, slot) in group.fields.iter().zip(section.slots()) {
            if !slot.has_value() {
                continue;
            }
            let field_gate = gate(sheet, group.key, Some(meta.key));
            if field_gate == Gate::Closed {
                continue;
            }
            let own = meta.resolve(slot.own_audience());
            let local = narrow_slot(own.as_ref(), field_gate.audience().as_ref());
            let field_effective = Audience::narrow(local.as_ref(), &effective);
            let location = SlotRef {
                group: group.key,
                field: Some(meta.key),
            };
            if field_effective != Audience::AllPlayers && field_effective != effective {
                out.push(HiddenSlot {
                    slot: location,
                    block: None,
                    label: None,
                    audience: own.unwrap_or(Audience::AllPlayers),
                    effective: field_effective.clone(),
                    text: slot.text_units(),
                });
            }
            for secret in slot.secret_blocks() {
                let block_effective = field_effective.intersect(&secret.audience);
                if block_effective != Audience::AllPlayers && block_effective != field_effective {
                    out.push(HiddenSlot {
                        slot: location,
                        block: Some(secret.id),
                        label: secret.label.clone(),
                        audience: secret.audience.clone(),
                        effective: block_effective,
                        text: crate::richtext::extract_text_units(&crate::richtext::Doc {
                            blocks: secret.content.clone(),
                        }),
                    });
                }
            }
        }
    }
    out
}

/// A secret block inside a sheet field, with its effective audience (for the DM's indicator).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetSecretBlock {
    pub slot: SlotRef,
    pub id: Uuid,
    pub effective: Audience,
}

/// Every secret block in the sheet's rich-text fields, with its effective audience.
pub fn sheet_secret_blocks<S: SheetSpec>(sheet: &S, page: &Audience) -> Vec<SheetSecretBlock> {
    let mut out = Vec::new();
    for (group_index, section) in sheet.sections().into_iter().enumerate() {
        let group = &S::GROUPS[group_index];
        let effective = Audience::narrow(section_local(sheet, group_index, section).as_ref(), page);
        for (meta, slot) in group.fields.iter().zip(section.slots()) {
            let own = meta.resolve(slot.own_audience());
            let field_gate = gate(sheet, group.key, Some(meta.key)).audience();
            let local = narrow_slot(own.as_ref(), field_gate.as_ref());
            let field_effective = Audience::narrow(local.as_ref(), &effective);
            for secret in slot.secret_blocks() {
                out.push(SheetSecretBlock {
                    slot: SlotRef {
                        group: group.key,
                        field: Some(meta.key),
                    },
                    id: secret.id,
                    effective: field_effective.intersect(&secret.audience),
                });
            }
        }
    }
    out
}

fn units<S: SheetSpec>(sheet: &S) -> Vec<String> {
    let mut out = Vec::new();
    for (group, section) in S::GROUPS.iter().zip(sheet.sections()) {
        for (meta, slot) in group.fields.iter().zip(section.slots()) {
            out.extend(slot.text_units());
            // Unkeyed like text, so an image moved out of a hidden slot is caught too.
            out.extend(
                slot.images()
                    .into_iter()
                    .map(|image| format!("image:{}", image.asset_id)),
            );
            out.extend(
                slot.value_units()
                    .into_iter()
                    .map(|unit| format!("{}.{}={unit}", group.key, meta.key)),
            );
        }
    }
    out
}

/// What `viewer` can see of the sheet, as units for revision-restore checks: the text of each
/// visible slot (unkeyed, so moving text between slots is still caught) and every visible value
/// keyed by its slot (`group.field=value`).
pub fn visible_units<S: SheetSpec>(
    sheet: &S,
    viewer: &Viewer,
    page: &Audience,
    mentions: &dyn MentionVisibility,
) -> Vec<String> {
    units(&project_sheet(sheet, viewer, page, mentions))
}

/// Every unit of the stored sheet, whoever may see it.
pub fn all_units<S: SheetSpec>(sheet: &S) -> Vec<String> {
    units(sheet)
}

/// The readable text of every slot that holds a value, in sheet order: what search indexes. Call
/// it on a sheet already projected for the viewer; option keys and ids are not text.
pub fn text_units<S: SheetSpec>(sheet: &S) -> Vec<String> {
    let mut out = Vec::new();
    for section in sheet.sections() {
        for slot in section.slots() {
            out.extend(slot.text_units());
        }
    }
    out
}

/// Every chosen option of the sheet as (field key, option key), in sheet order: search adds their
/// labels (ADR-124). Call it on a sheet already projected for the viewer.
pub fn chosen_options<S: SheetSpec>(sheet: &S) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for (group, section) in S::GROUPS.iter().zip(sheet.sections()) {
        for (meta, slot) in group.fields.iter().zip(section.slots()) {
            out.extend(
                slot.choice_keys()
                    .into_iter()
                    .map(|key| (meta.key, key.to_owned())),
            );
        }
    }
    out
}

fn describe(audience: &Audience) -> String {
    match audience {
        Audience::Dm => "DM only".to_owned(),
        Audience::AllPlayers => "all players".to_owned(),
        Audience::Players(players) => format!("{} player(s)", players.len()),
    }
}

/// Readable lines for revision diffs: every value by slot, every image (named like the body's, so
/// swapping one without alt text shows), and every audience set on a section or field (revisions
/// are DM-only, so audiences may show here).
pub fn diff_lines<S: SheetSpec>(sheet: &S) -> Vec<String> {
    let mut out = Vec::new();
    for (group, section) in S::GROUPS.iter().zip(sheet.sections()) {
        if let Some(audience) = section.audience() {
            out.push(format!("[{}] visible to {}", group.key, describe(audience)));
        }
        for (meta, slot) in group.fields.iter().zip(section.slots()) {
            let text = slot.text_units();
            let values = if text.is_empty() { slot.value_units() } else { text };
            out.extend(
                values
                    .into_iter()
                    .map(|value| format!("{}.{}: {value}", group.key, meta.key)),
            );
            out.extend(
                slot.images()
                    .into_iter()
                    .map(|image| format!("{}.{}: {}", group.key, meta.key, image_line(image))),
            );
            if let Some(audience) = slot.own_audience() {
                out.push(format!(
                    "[{}.{}] visible to {}",
                    group.key,
                    meta.key,
                    describe(audience)
                ));
            }
        }
    }
    out
}

/// A list fact as the viewer may see it (from an already projected sheet).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct FactView {
    /// `group.field`, e.g. `quickFacts.status`.
    pub key: String,
    pub value: FactValue,
}

/// The list facts of a projected sheet: only values the viewer can see are present.
pub fn list_facts<S: SheetSpec>(projected: &S) -> Vec<FactView> {
    let mut out = Vec::new();
    for fact in S::LIST_FACTS {
        let Some(group_index) = S::GROUPS.iter().position(|group| group.key == fact.group) else {
            continue;
        };
        let Some((field_index, _)) = S::GROUPS[group_index].field(fact.field) else {
            continue;
        };
        let sections = projected.sections();
        let slots = sections[group_index].slots();
        if let Some(value) = slots[field_index].fact() {
            out.push(FactView {
                key: format!("{}.{}", fact.group, fact.field),
                value,
            });
        }
    }
    out
}

/// A slot-local gate on a page's relations of one kind (ADR-023): the audience of the section
/// holding the relation-backed field, narrowed by its conditions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationGate {
    pub kind: RelationKind,
    pub side: Side,
    pub audience: Audience,
}

/// The gates this page puts on its relations. A field whose section narrows nothing adds none;
/// a symmetric kind is gated on both ends.
pub fn relation_gates<S: SheetSpec>(sheet: &S) -> Vec<RelationGate> {
    let mut gates: BTreeMap<(RelationKind, Side), Audience> = BTreeMap::new();
    for field in S::RELATION_FIELDS {
        let Some(group_index) = S::GROUPS.iter().position(|group| group.key == field.group) else {
            continue;
        };
        let sections = sheet.sections();
        let local = narrow_slot(
            section_local(sheet, group_index, sections[group_index]).as_ref(),
            gate(sheet, field.group, Some(field.key)).audience().as_ref(),
        );
        let Some(audience) = local else { continue };
        for &kind in field.kinds {
            let sides: &[Side] = if kind.meta().symmetric {
                &[Side::Source, Side::Target]
            } else {
                std::slice::from_ref(&field.side)
            };
            for &side in sides {
                gates
                    .entry((kind, side))
                    .and_modify(|existing| *existing = existing.intersect(&audience))
                    .or_insert_with(|| audience.clone());
            }
        }
    }
    gates
        .into_iter()
        .map(|((kind, side), audience)| RelationGate { kind, side, audience })
        .collect()
}

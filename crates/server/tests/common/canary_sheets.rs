//! Sheets for the leak canary, planned from every kind's metadata, so a field added to any kind
//! is planted and checked without touching the canary (SPEC §11: "every section and field").
//!
//! Who may see each slot is decided here by a rule written out by hand from SPEC §4 and §6
//! (page ∩ section ∩ condition ∩ field, DM defaults, the DM group), independently of the code
//! under test. Values that can't carry a unique token (option keys) are covered by the
//! invisible-mutation suite instead: [`PlannedSheet::changed_for_b`] changes every value B may
//! not see. Account fields each name their own player (see [`account_slots`]), whose name and id
//! are entitled exactly like the field. Rich-text fields each hold two images of their own (see
//! [`image_slots`]), entitled like the text beside them. Map fields name a map everyone sees, so
//! they carry nothing secret themselves; the invisible-mutation suite changes them where B can't
//! see them, and `canary_maps` covers a field naming a hidden map.

use std::collections::BTreeMap;

use loreforge_domain::fields::{DefaultAudience, FieldMeta, FieldType};
use loreforge_domain::kinds::{KindMeta, meta};
use loreforge_domain::pages::PageKind;
use serde_json::{Value, json};
use uuid::Uuid;

use super::canary::Who;
use super::{doc, image_block, paragraph};

/// The kinds with sheets, in planting order.
pub const SHEET_KINDS: [PageKind; 4] = [
    PageKind::Character,
    PageKind::Region,
    PageKind::Site,
    PageKind::SessionLog,
];

/// An audience in the rotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rot {
    Inherit,
    A,
    B,
    Dm,
}

impl Rot {
    fn admits(self, who: Who, inherit: bool) -> bool {
        match self {
            Self::Inherit => inherit,
            Self::A => who == Who::PlayerA,
            Self::B => who == Who::PlayerB,
            Self::Dm => false,
        }
    }

    fn json(self, a: Uuid, b: Uuid) -> Option<Value> {
        match self {
            Self::Inherit => None,
            Self::A => Some(json!({"kind": "players", "players": [a]})),
            Self::B => Some(json!({"kind": "players", "players": [b]})),
            Self::Dm => Some(json!({"kind": "dm"})),
        }
    }
}

struct Slot {
    group: &'static str,
    field: &'static FieldMeta,
    dm_group: bool,
    section: Rot,
    own: Rot,
}

pub struct PlannedSheet {
    pub kind: PageKind,
    pub sheet: Value,
    /// Sentinels with the players (besides DMs) who may see them.
    pub secrets: Vec<(String, Vec<Who>)>,
    /// The images in the sheet with the players (besides DMs) who may fetch their files.
    pub images: Vec<(Uuid, Vec<Who>)>,
    /// The sheet with every value B may not see changed.
    pub changed_for_b: Value,
    /// List filter queries worth trying (`type=…`, `status=…`), including hidden values.
    pub filter_queries: Vec<String>,
}

fn kind_meta(kind: PageKind) -> KindMeta {
    meta().kinds.into_iter().find(|meta| meta.kind == kind).unwrap()
}

/// Each deciding field with the values its conditions open on, in declaration order (a
/// character's type opens Divine on "deity" and the player account on "player character").
fn deciding_values(meta: &KindMeta) -> Vec<((&'static str, &'static str), Vec<&'static str>)> {
    let mut deciding: Vec<((&str, &str), Vec<&str>)> = Vec::new();
    for condition in meta.conditions {
        match deciding.iter_mut().find(|(when, _)| *when == condition.when) {
            Some((_, values)) if !values.contains(&condition.equals) => values.push(condition.equals),
            Some(_) => {}
            None => deciding.push((condition.when, vec![condition.equals])),
        }
    }
    deciding
}

/// How many sheets of a kind the canary plants so that every condition is open in one of them:
/// sheet `variant` gives each deciding field its `variant`-th value (cycling).
pub fn variants(kind: PageKind) -> usize {
    deciding_values(&kind_meta(kind))
        .iter()
        .map(|(_, values)| values.len())
        .max()
        .unwrap_or(1)
}

fn token(parts: &[&str]) -> String {
    let joined: String = parts
        .concat()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    format!("zq{}zq", joined.to_lowercase())
}

fn variant_tag(variant: usize) -> String {
    if variant == 0 {
        String::new()
    } else {
        variant.to_string()
    }
}

/// The sentinel planted in one slot of one sheet (and the key of its account, for account fields).
fn slot_token(kind: PageKind, variant: usize, group: &str, field: &str) -> String {
    token(&[kind.as_str(), &variant_tag(variant), group, field])
}

/// Every account field of one sheet, as `(slot token, display name)`: the fixture invites one
/// player per slot under that sentinel name, so each account is entitled exactly like its field.
pub fn account_slots(kind: PageKind, variant: usize) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for group in kind_meta(kind).groups {
        for field in group
            .fields
            .iter()
            .filter(|field| matches!(field.ty, FieldType::Account | FieldType::Accounts))
        {
            let tag = variant_tag(variant);
            out.push((
                slot_token(kind, variant, group.key, field.key),
                token(&["account", kind.as_str(), &tag, group.key, field.key]),
            ));
        }
    }
    out
}

/// Every rich-text field of one sheet, by slot token: the fixture uploads two images per slot, one
/// shown beside its text and one in its secret block for B.
pub fn image_slots(kind: PageKind, variant: usize) -> Vec<String> {
    let mut out = Vec::new();
    for group in kind_meta(kind).groups {
        for field in group
            .fields
            .iter()
            .filter(|field| field.ty == FieldType::RichText)
        {
            out.push(slot_token(kind, variant, group.key, field.key));
        }
    }
    out
}

const PLAYERS: [Who; 2] = [Who::PlayerA, Who::PlayerB];

/// Plans one sheet of a kind (see [`variants`]). `counter` numbers slots across kinds and
/// variants, so rotations and numeric sentinels differ from sheet to sheet. `accounts` holds the
/// player invited for each account slot (see [`account_slots`]): its id and display name.
/// `images` holds the two images uploaded for each rich-text slot (see [`image_slots`]).
/// `maps` are two maps everyone sees: map fields name the first and change to the second.
#[allow(clippy::too_many_arguments)]
pub fn plan(
    kind: PageKind,
    variant: usize,
    a: Uuid,
    b: Uuid,
    accounts: &BTreeMap<String, (Uuid, String)>,
    images: &BTreeMap<String, (Uuid, Uuid)>,
    maps: (Uuid, Uuid),
    counter: &mut usize,
) -> PlannedSheet {
    let meta = kind_meta(kind);
    let conditioned: Vec<&str> = meta
        .conditions
        .iter()
        .filter(|condition| condition.field.is_none())
        .map(|condition| condition.group)
        .collect();
    let deciding = deciding_values(&meta);
    // The value planted in a deciding field of this sheet.
    let planted = |group: &str, field: &str| {
        deciding
            .iter()
            .find(|((g, f), _)| *g == group && *f == field)
            .map(|(_, values)| values[variant % values.len()])
    };

    let mut slots = Vec::new();
    let mut section_index = 0;
    for group in meta.groups {
        let section = if group.dm_only || conditioned.contains(&group.key) {
            // Conditioned sections inherit, so only the condition can hide them.
            Rot::Inherit
        } else {
            section_index += 1;
            [Rot::Inherit, Rot::A, Rot::Dm][(section_index - 1) % 3]
        };
        for field in group.fields {
            *counter += 1;
            let own = if planted(group.key, field.key).is_some() {
                // The deciding field is A's only: B must lose the conditioned section by it.
                Rot::A
            } else {
                [Rot::Inherit, Rot::A, Rot::B, Rot::Dm][*counter % 4]
            };
            slots.push((
                *counter,
                Slot {
                    group: group.key,
                    field,
                    dm_group: group.dm_only,
                    section,
                    own,
                },
            ));
        }
    }

    // The rule, from SPEC §4 and §6, for a slot alone (no conditions yet). A condition then also
    // needs its value planted, and its deciding field visible.
    let slot_sees = |slot: &Slot, who: Who| {
        !slot.dm_group
            && slot.section.admits(who, true)
            && slot
                .own
                .admits(who, slot.field.default_audience == DefaultAudience::Inherit)
    };
    let find = |group: &str, field: &str| {
        slots
            .iter()
            .find(|(_, slot)| slot.group == group && slot.field.key == field)
    };
    let sees = |slot: &Slot, who: Who| {
        slot_sees(slot, who)
            && meta
                .conditions
                .iter()
                .filter(|c| c.group == slot.group && c.field.is_none_or(|f| f == slot.field.key))
                .all(|c| {
                    planted(c.when.0, c.when.1) == Some(c.equals)
                        && find(c.when.0, c.when.1).is_some_and(|(_, deciding)| slot_sees(deciding, who))
                })
    };
    let entitled = |slot: &Slot| -> Vec<Who> { PLAYERS.into_iter().filter(|who| sees(slot, *who)).collect() };

    let mut sheet = serde_json::Map::new();
    let mut changed = serde_json::Map::new();
    let mut secrets = Vec::new();
    let mut planted_images = Vec::new();
    let mut filter_queries = Vec::new();
    for group in meta.groups {
        let mut section = serde_json::Map::new();
        let mut changed_section = serde_json::Map::new();
        if let Some((_, first)) = slots.iter().find(|(_, slot)| slot.group == group.key)
            && let Some(audience) = first.section.json(a, b)
        {
            section.insert("audience".into(), audience.clone());
            changed_section.insert("audience".into(), audience);
        }
        for (n, slot) in slots.iter().filter(|(_, slot)| slot.group == group.key) {
            let field = slot.field;
            let variant_tag = variant_tag(variant);
            let name = slot_token(kind, variant, group.key, field.key);
            let who = entitled(slot);
            let deciding_key = planted(group.key, field.key);
            let (value, other) = match field.ty {
                FieldType::Text | FieldType::LongText => {
                    secrets.push((name.clone(), who.clone()));
                    (json!(name), json!("zqchangedzq"))
                }
                FieldType::RichText => {
                    let inner = token(&[kind.as_str(), &variant_tag, group.key, field.key, "secret"]);
                    secrets.push((name.clone(), who.clone()));
                    let inner_who: Vec<Who> = who.iter().copied().filter(|w| *w == Who::PlayerB).collect();
                    secrets.push((inner.clone(), inner_who.clone()));
                    // This slot's own images, each fetchable exactly where its text is visible.
                    let (shown, in_block) = images[&name];
                    planted_images.push((shown, who.clone()));
                    planted_images.push((in_block, inner_who));
                    let value = doc(vec![
                        paragraph(&name),
                        image_block(shown, "", ""),
                        json!({"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "players", "players": [b]}, "label": null},
                               "content": [paragraph(&inner), image_block(in_block, "", "")]}),
                    ]);
                    (value, doc(vec![paragraph("zqchangedzq")]))
                }
                FieldType::Number => {
                    let number = 918_273_000 + i64::try_from(*n).unwrap();
                    secrets.push((number.to_string(), who.clone()));
                    (json!(number), json!(number + 1))
                }
                FieldType::Select | FieldType::MultiSelect => {
                    let other_key = field.options[1 % field.options.len()];
                    let choice = if let Some(key) = deciding_key {
                        json!({"key": key})
                    } else if field.custom {
                        secrets.push((name.clone(), who.clone()));
                        json!({"other": name})
                    } else {
                        json!({"key": field.options[0]})
                    };
                    for key in field.options.iter().take(3) {
                        filter_queries.push((*key).to_owned());
                    }
                    if let Some(other) = choice.get("other").and_then(Value::as_str) {
                        filter_queries.push(other.to_owned());
                    }
                    let alternative = json!({"key": other_key});
                    if field.ty == FieldType::MultiSelect {
                        (json!([choice]), json!([alternative]))
                    } else {
                        (choice, alternative)
                    }
                }
                FieldType::List => {
                    secrets.push((name.clone(), who.clone()));
                    (json!([name]), json!(["zqchangedzq"]))
                }
                FieldType::Date => {
                    secrets.push((name.clone(), who.clone()));
                    (
                        json!({"sortKey": 0, "display": name}),
                        json!({"sortKey": 99, "display": "zqchangedzq"}),
                    )
                }
                FieldType::RealDate => {
                    let date = format!("1{:03}-07-19", n % 1000);
                    secrets.push((date.clone(), who.clone()));
                    (json!(date), json!("1999-01-01"))
                }
                FieldType::Maps => (json!([maps.0, maps.1]), json!([maps.1])),
                FieldType::Account | FieldType::Accounts => {
                    // This slot's own player: its name and id are entitled like the slot.
                    let (account, display_name) = &accounts[&name];
                    secrets.push((display_name.clone(), who.clone()));
                    secrets.push((account.to_string(), who.clone()));
                    if field.ty == FieldType::Account {
                        (json!(account), json!(a))
                    } else {
                        (json!([account]), json!([a]))
                    }
                }
            };
            let mut planted = json!({"value": value});
            if let Some(audience) = slot.own.json(a, b) {
                planted["audience"] = audience;
            }
            let mut mutated = planted.clone();
            if !sees(slot, Who::PlayerB) {
                mutated["value"] = other;
            }
            section.insert(field.key.into(), planted);
            changed_section.insert(field.key.into(), mutated);
        }
        sheet.insert(group.key.into(), Value::Object(section));
        changed.insert(group.key.into(), Value::Object(changed_section));
    }
    PlannedSheet {
        kind,
        sheet: Value::Object(sheet),
        secrets,
        images: planted_images,
        changed_for_b: Value::Object(changed),
        filter_queries,
    }
}

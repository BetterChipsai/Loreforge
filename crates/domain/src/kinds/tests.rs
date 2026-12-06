//! Laws every kind's sheet must obey. The generators build sheets from each kind's metadata alone,
//! so a field added to any kind is covered without touching these tests.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use proptest::prelude::*;
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;
use crate::accounts::Role;
use crate::fields::{DefaultAudience, FieldMeta};
use crate::relations::{Endpoints, Side};

const PLAYER_A: Uuid = Uuid::from_u128(0xA);
const PLAYER_B: Uuid = Uuid::from_u128(0xB);
const PAGES: [Uuid; 3] = [
    Uuid::from_u128(0x100),
    Uuid::from_u128(0x101),
    Uuid::from_u128(0x102),
];
const ASSETS: [Uuid; 3] = [
    Uuid::from_u128(0x200),
    Uuid::from_u128(0x201),
    Uuid::from_u128(0x202),
];

fn dm() -> Viewer {
    Viewer::new(Uuid::from_u128(0xD), Role::Dm)
}

fn player(id: Uuid) -> Viewer {
    Viewer::new(id, Role::Player)
}

const KINDS: [PageKind; 4] = [
    PageKind::Character,
    PageKind::Region,
    PageKind::Site,
    PageKind::SessionLog,
];

fn kind_meta_of(kind: PageKind) -> KindMeta {
    meta().kinds.into_iter().find(|meta| meta.kind == kind).unwrap()
}

// ---- metadata -------------------------------------------------------------------------------

#[test]
fn metadata_is_consistent_for_every_kind() {
    for kind in KINDS {
        let meta = kind_meta_of(kind);
        let mut groups = BTreeSet::new();
        let mut fields = BTreeSet::new();
        for group in meta.groups {
            assert!(groups.insert(group.key), "{kind:?}: group {} twice", group.key);
            for field in group.fields {
                assert!(fields.insert(field.key), "{kind:?}: field {} twice", field.key);
                if matches!(field.ty, FieldType::Select | FieldType::MultiSelect) {
                    assert!(
                        !field.options.is_empty(),
                        "{kind:?}.{}: a select needs options",
                        field.key
                    );
                }
                let grouped: Vec<&str> = field
                    .option_groups
                    .iter()
                    .flat_map(|group| group.options.iter().copied())
                    .collect();
                assert!(
                    grouped.is_empty() || grouped == field.options,
                    "{kind:?}.{}: groups must list the options",
                    field.key
                );
            }
        }
        assert_eq!(
            meta.groups.iter().filter(|group| group.dm_only).count(),
            1,
            "{kind:?}: exactly one DM group (INV-6)"
        );
        assert_eq!(
            meta.groups.last().map(|group| group.dm_only),
            Some(true),
            "{kind:?}: the DM group comes last"
        );

        for field in meta.relation_fields {
            assert!(fields.insert(field.key), "{kind:?}: field {} twice", field.key);
            let group = meta.groups.iter().find(|group| group.key == field.group);
            let group = group.unwrap_or_else(|| panic!("{kind:?}.{}: unknown group", field.key));
            assert!(
                !group.dm_only,
                "{kind:?}.{}: relation fields can't sit in the DM group",
                field.key
            );
            if let Some(after) = field.after {
                let known = group.fields.iter().any(|other| other.key == after)
                    || meta
                        .relation_fields
                        .iter()
                        .any(|other| other.key == after && other.group == field.group);
                assert!(known, "{kind:?}.{}: `after` names an unknown field", field.key);
            }
            assert!(
                !field.kinds.is_empty(),
                "{kind:?}.{}: no relation kind",
                field.key
            );
            for relation in field.kinds {
                let catalogue = relation.meta();
                let (this_end, other_end) = match field.side {
                    Side::Source => (catalogue.sources, catalogue.targets),
                    Side::Target => (catalogue.targets, catalogue.sources),
                };
                let symmetric = catalogue.symmetric && catalogue.sources.allows(kind);
                assert!(
                    this_end.allows(kind) || symmetric,
                    "{kind:?}.{}: {relation:?} can't have this kind at {:?}",
                    field.key,
                    field.side
                );
                if let Endpoints::Only(others) = field.other {
                    assert!(
                        others.iter().all(|other| other_end.allows(*other)),
                        "{kind:?}.{}: `other` exceeds the catalogue",
                        field.key
                    );
                }
            }
        }
        // One section per (relation kind, side), so each relation has one gate per page.
        let mut backed = std::collections::BTreeMap::new();
        for field in meta.relation_fields {
            for relation in field.kinds {
                let previous = backed.insert((*relation, field.side), field.group);
                assert!(
                    previous.is_none_or(|group| group == field.group),
                    "{kind:?}: {relation:?} backed in two sections"
                );
            }
        }

        for condition in meta.conditions {
            let group = meta
                .groups
                .iter()
                .find(|group| group.key == condition.group)
                .unwrap();
            assert!(!group.dm_only);
            if let Some(field) = condition.field {
                assert!(
                    group.field(field).is_some(),
                    "{kind:?}: condition on unknown field"
                );
            }
            let when = meta
                .groups
                .iter()
                .find(|group| group.key == condition.when.0)
                .unwrap();
            let (_, deciding) = when.field(condition.when.1).unwrap();
            assert_eq!(
                deciding.ty,
                FieldType::Select,
                "{kind:?}: conditions depend on a select"
            );
            assert!(
                deciding.options.contains(&condition.equals),
                "{kind:?}: condition on an unknown option"
            );
        }

        let mut filters = BTreeSet::new();
        for fact in meta.list_facts {
            let group = meta.groups.iter().find(|group| group.key == fact.group).unwrap();
            assert!(
                group.field(fact.field).is_some(),
                "{kind:?}: list fact on unknown field"
            );
            assert!(
                !group.dm_only,
                "{kind:?}: list facts can't come from the DM group"
            );
            if let Some(filter) = fact.filter {
                assert!(filters.insert(filter), "{kind:?}: filter {filter} twice");
            }
        }
    }
}

#[test]
fn containment_follows_the_brief() {
    let parents = |kind| kind_meta_of(kind).allowed_parents;
    assert_eq!(parents(PageKind::Region), [PageKind::Region]);
    assert_eq!(parents(PageKind::Site), [PageKind::Region, PageKind::Site]);
    assert!(parents(PageKind::Character).is_empty());
    assert!(parents(PageKind::SessionLog).is_empty());
    assert_eq!(
        kind_meta_of(PageKind::Generic).allowed_parents,
        [PageKind::Generic]
    );
}

#[cfg(feature = "openapi")]
#[test]
fn sheet_schemas_carry_their_kind_prefix() {
    use utoipa::ToSchema;
    const SHARED: &[&str] = &[
        "Audience",
        "Choice",
        "DateParts",
        "InWorldDate",
        "MapRef",
        "RealDate",
        "RichTextDoc",
    ];
    let mut seen: std::collections::BTreeMap<String, Value> = std::collections::BTreeMap::new();
    let mut check =
        |prefix: &str, schemas: Vec<(String, utoipa::openapi::RefOr<utoipa::openapi::schema::Schema>)>| {
            for (name, schema) in schemas {
                let json = serde_json::to_value(&schema).unwrap();
                assert!(
                    name.starts_with(prefix) || name.starts_with("Gated") || SHARED.contains(&name.as_str()),
                    "schema {name} reached from the {prefix} sheet must be named {prefix}…"
                );
                if let Some(previous) = seen.insert(name.clone(), json.clone()) {
                    assert_eq!(previous, json, "two different schemas named {name}");
                }
            }
        };
    let collect = |f: fn(&mut Vec<(String, utoipa::openapi::RefOr<utoipa::openapi::schema::Schema>)>)| {
        let mut out = Vec::new();
        f(&mut out);
        out
    };
    check("Character", collect(CharacterSheet::schemas));
    check("Region", collect(RegionSheet::schemas));
    check("Site", collect(SiteSheet::schemas));
    check("SessionLog", collect(SessionLogSheet::schemas));
}

#[cfg(feature = "openapi")]
#[test]
fn published_schemas_use_the_metadata_keys() {
    use utoipa::ToSchema;
    fn check<S: SheetSpec + ToSchema>(kind: PageKind) {
        let mut schemas = Vec::new();
        S::schemas(&mut schemas);
        let schemas: std::collections::BTreeMap<String, Value> = schemas
            .into_iter()
            .map(|(name, schema)| (name, serde_json::to_value(schema).unwrap()))
            .collect();
        let sheet = serde_json::to_value(S::schema()).unwrap();
        let keys = |schema: &Value| -> BTreeSet<String> {
            schema["properties"]
                .as_object()
                .unwrap()
                .keys()
                .filter(|key| *key != "audience")
                .cloned()
                .collect()
        };
        let groups: BTreeSet<String> = S::GROUPS.iter().map(|group| group.key.to_owned()).collect();
        assert_eq!(keys(&sheet), groups, "{kind:?}: sheet schema keys");
        for group in S::GROUPS {
            let reference = sheet["properties"][group.key]["$ref"].as_str().unwrap();
            let section = &schemas[reference.rsplit('/').next().unwrap()];
            let fields: BTreeSet<String> = group.fields.iter().map(|field| field.key.to_owned()).collect();
            assert_eq!(
                keys(section),
                fields,
                "{kind:?}.{}: section schema keys",
                group.key
            );
        }
    }
    check::<CharacterSheet>(PageKind::Character);
    check::<RegionSheet>(PageKind::Region);
    check::<SiteSheet>(PageKind::Site);
    check::<SessionLogSheet>(PageKind::SessionLog);
}

// ---- generators -----------------------------------------------------------------------------

fn arb_audience() -> impl Strategy<Value = Option<Value>> {
    prop_oneof![
        3 => Just(None),
        1 => Just(Some(json!({"kind": "dm"}))),
        1 => Just(Some(json!({"kind": "allPlayers"}))),
        1 => Just(Some(json!({"kind": "players", "players": [PLAYER_A]}))),
        1 => Just(Some(json!({"kind": "players", "players": [PLAYER_B]}))),
        1 => Just(Some(json!({"kind": "players", "players": [PLAYER_A, PLAYER_B]}))),
    ]
}

fn arb_word() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "amber", "brine", "cinder", "dusk", "ember", "frost", "gale", "hollow",
    ])
    .prop_map(str::to_owned)
}

fn arb_doc() -> impl Strategy<Value = Value> {
    let paragraph = (arb_word(), prop::option::of(prop::sample::select(PAGES.to_vec())))
        .prop_map(|(word, mention)| {
            let mut content = vec![json!({"type": "text", "text": word})];
            if let Some(page) = mention {
                content.push(json!({"type": "pageMention", "attrs": {"pageId": page, "label": "a page"}}));
            }
            json!({"type": "paragraph", "content": content})
        })
        .boxed();
    let image = prop::sample::select(ASSETS.to_vec())
        .prop_map(|asset| json!({"type": "image", "attrs": {"assetId": asset, "alt": null, "caption": null, "size": "medium"}}))
        .boxed();
    let inner = prop_oneof![2 => paragraph.clone(), 1 => image.clone()];
    let block = prop_oneof![
        3 => paragraph,
        1 => image,
        1 => (inner, arb_audience()).prop_map(|(inner, audience)| json!({
            "type": "secretBlock",
            "attrs": {"id": null, "audience": audience.unwrap_or(json!({"kind": "dm"})), "label": null},
            "content": [inner],
        })),
    ];
    prop::collection::vec(block, 1..3).prop_map(|content| json!({"type": "doc", "content": content}))
}

fn arb_choice(field: &'static FieldMeta) -> BoxedStrategy<Value> {
    let keys = prop::sample::select(field.options.to_vec()).prop_map(|key| json!({"key": key}));
    if field.custom {
        prop_oneof![3 => keys, 1 => arb_word().prop_map(|word| json!({"other": word}))].boxed()
    } else {
        keys.boxed()
    }
}

fn arb_value(field: &'static FieldMeta) -> BoxedStrategy<Value> {
    match field.ty {
        FieldType::Text | FieldType::LongText => arb_word().prop_map(Value::String).boxed(),
        FieldType::RichText => arb_doc().boxed(),
        FieldType::Number => (-50_i64..50).prop_map(|n| json!(n)).boxed(),
        FieldType::Select => arb_choice(field),
        FieldType::MultiSelect => prop::collection::vec(arb_choice(field), 1..3)
            .prop_map(Value::Array)
            .boxed(),
        FieldType::List => prop::collection::vec(arb_word(), 1..3)
            .prop_map(|words| json!(words))
            .boxed(),
        FieldType::Date => (arb_word(), -20_i64..20)
            .prop_map(|(word, year)| json!({"sortKey": 0, "display": word, "parts": {"year": year}}))
            .boxed(),
        FieldType::RealDate => (1_u8..28)
            .prop_map(|day| json!(format!("2026-02-{day:02}")))
            .boxed(),
        FieldType::Account => prop::sample::select(vec![PLAYER_A, PLAYER_B])
            .prop_map(|id| json!(id))
            .boxed(),
        FieldType::Accounts => prop::sample::subsequence(vec![PLAYER_A, PLAYER_B], 1..=2)
            .prop_map(|ids| json!(ids))
            .boxed(),
        // Repeats included, so the de-duplication runs too.
        FieldType::Maps => prop::collection::vec(
            prop::sample::select(vec![
                Uuid::from_u128(0x3a9),
                Uuid::from_u128(0x3aa),
                Uuid::from_u128(0x3ab),
            ]),
            1..4,
        )
        .prop_map(|ids| json!(ids))
        .boxed(),
    }
}

fn arb_slot(field: &'static FieldMeta) -> BoxedStrategy<Option<Value>> {
    prop_oneof![
        2 => Just(None),
        3 => (arb_value(field), arb_audience()).prop_map(|(value, audience)| {
            let mut slot = json!({"value": value});
            if let Some(audience) = audience {
                slot["audience"] = audience;
            }
            Some(slot)
        }),
        1 => arb_audience().prop_map(|audience| audience.map(|audience| json!({"audience": audience}))),
    ]
    .boxed()
}

/// The option keys that open a condition, per deciding field (a character's type opens Divine on
/// "deity" and the player account on "playerCharacter").
type Deciding = Vec<((&'static str, &'static str), Vec<&'static str>)>;

fn deciding_keys(kind: PageKind) -> Deciding {
    let mut deciding: Deciding = Vec::new();
    for condition in kind_meta_of(kind).conditions {
        match deciding.iter_mut().find(|(when, _)| *when == condition.when) {
            Some((_, keys)) => keys.push(condition.equals),
            None => deciding.push((condition.when, vec![condition.equals])),
        }
    }
    deciding
}

/// A deciding field always has a value, two times in three one that opens a condition, so the
/// slots a condition gates are exercised open and closed, with the deciding field seen by one
/// player, both or neither (left to `arb_slot`, only about one sheet in thirteen had a deity).
fn arb_deciding_slot(field: &'static FieldMeta, keys: Vec<&'static str>) -> BoxedStrategy<Option<Value>> {
    let value = prop_oneof![
        2 => prop::sample::select(keys).prop_map(|key| json!({"key": key})),
        1 => arb_choice(field),
    ];
    (value, arb_audience())
        .prop_map(|(value, audience)| {
            let mut slot = json!({"value": value});
            if let Some(audience) = audience {
                slot["audience"] = audience;
            }
            Some(slot)
        })
        .boxed()
}

fn arb_section(group: &'static GroupMeta, deciding: &Deciding) -> BoxedStrategy<Value> {
    let slots: Vec<BoxedStrategy<Option<Value>>> = group
        .fields
        .iter()
        .map(|field| {
            match deciding
                .iter()
                .find(|((g, f), _)| *g == group.key && *f == field.key)
            {
                Some((_, keys)) => arb_deciding_slot(field, keys.clone()),
                None => arb_slot(field),
            }
        })
        .collect();
    let audience = if group.dm_only {
        Just(None).boxed()
    } else {
        arb_audience().boxed()
    };
    (slots, audience)
        .prop_map(move |(slots, audience)| {
            let mut section = serde_json::Map::new();
            if let Some(audience) = audience {
                section.insert("audience".to_owned(), audience);
            }
            for (field, slot) in group.fields.iter().zip(slots) {
                if let Some(slot) = slot {
                    section.insert(field.key.to_owned(), slot);
                }
            }
            Value::Object(section)
        })
        .boxed()
}

fn arb_sheet(kind: PageKind) -> BoxedStrategy<Value> {
    let groups = kind_meta_of(kind).groups;
    let deciding = deciding_keys(kind);
    let sections: Vec<BoxedStrategy<Value>> =
        groups.iter().map(|group| arb_section(group, &deciding)).collect();
    sections
        .prop_map(move |sections| {
            let mut sheet = serde_json::Map::new();
            for (group, section) in groups.iter().zip(sections) {
                sheet.insert(group.key.to_owned(), section);
            }
            Value::Object(sheet)
        })
        .boxed()
}

fn arb_page() -> impl Strategy<Value = Audience> {
    prop::sample::select(vec![
        Audience::AllPlayers,
        Audience::Dm,
        Audience::players([PLAYER_A]),
        Audience::players([PLAYER_A, PLAYER_B]),
    ])
}

// ---- an independent oracle --------------------------------------------------------------------

fn parse_audience(value: Option<&Value>) -> Option<Audience> {
    value.map(|value| {
        serde_json::from_value::<Audience>(value.clone())
            .unwrap()
            .normalized()
    })
}

fn admits(audience: Option<&Audience>, viewer: &Viewer) -> bool {
    audience.is_none_or(|audience| audience.admits(viewer))
}

/// Whether `viewer` may see the value of `group.field` in the stored `sheet` JSON, by the rule
/// written out from the brief: page ∩ section ∩ conditions ∩ field (with DM defaults), and the DM
/// group for DMs only. Written independently of `crate::sheets`.
fn oracle_sees(
    kind: PageKind,
    sheet: &Value,
    page: &Audience,
    group: &str,
    field: &str,
    viewer: &Viewer,
) -> bool {
    if viewer.is_dm() {
        return true;
    }
    let meta = kind_meta_of(kind);
    let local = |group_key: &str, field_key: &str| -> (bool, Option<String>) {
        let group_meta = meta.groups.iter().find(|group| group.key == group_key).unwrap();
        let (_, field_meta) = group_meta.field(field_key).unwrap();
        let section = &sheet[group_key];
        let slot = &section[field_key];
        let own = parse_audience(slot.get("audience")).or(match field_meta.default_audience {
            DefaultAudience::Dm => Some(Audience::Dm),
            DefaultAudience::Inherit => None,
        });
        let visible = !group_meta.dm_only
            && admits(parse_audience(section.get("audience")).as_ref(), viewer)
            && admits(own.as_ref(), viewer);
        let key = slot
            .get("value")
            .and_then(|value| value.get("key"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        (visible, key)
    };
    if !page.admits(viewer) {
        return false;
    }
    let (visible, _) = local(group, field);
    if !visible {
        return false;
    }
    for condition in meta.conditions {
        if condition.group == group && (condition.field.is_none() || condition.field == Some(field)) {
            let (deciding_visible, key) = local(condition.when.0, condition.when.1);
            if key.as_deref() != Some(condition.equals) || !deciding_visible {
                return false;
            }
        }
    }
    true
}

/// Every mentioned page and named map is visible.
struct AllVisible;

impl crate::richtext::MentionVisibility for AllVisible {
    fn is_visible(&self, _page_id: Uuid) -> bool {
        true
    }

    fn map_visible(&self, _map_id: Uuid) -> bool {
        true
    }
}

fn mentioned(value: &Value, out: &mut BTreeSet<Uuid>) {
    match value {
        Value::Object(map) => {
            if map.get("type") == Some(&json!("pageMention")) {
                out.insert(serde_json::from_value(map["attrs"]["pageId"].clone()).unwrap());
            }
            map.values().for_each(|inner| mentioned(inner, out));
        }
        Value::Array(items) => items.iter().for_each(|inner| mentioned(inner, out)),
        _ => {}
    }
}

fn imaged(value: &Value, out: &mut BTreeSet<Uuid>) {
    match value {
        Value::Object(map) => {
            if map.get("type") == Some(&json!("image")) {
                out.insert(serde_json::from_value(map["attrs"]["assetId"].clone()).unwrap());
            }
            map.values().for_each(|inner| imaged(inner, out));
        }
        Value::Array(items) => items.iter().for_each(|inner| imaged(inner, out)),
        _ => {}
    }
}

fn arb_case() -> impl Strategy<Value = (PageKind, Value, Audience)> {
    prop::sample::select(KINDS.to_vec()).prop_flat_map(|kind| (Just(kind), arb_sheet(kind), arb_page()))
}

#[test]
fn generated_sheets_open_every_condition_often() {
    // The laws below are only as good as the cases: conditioned slots must be open (and their
    // deciding field visible to just one player) in a good share of sheets.
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let viewer_a = player(PLAYER_A);
    for kind in KINDS {
        let strategy = arb_sheet(kind);
        let sheets: Vec<Value> = (0..300)
            .map(|_| strategy.new_tree(&mut runner).unwrap().current())
            .collect();
        for condition in kind_meta_of(kind).conditions {
            let (group, field) = condition.when;
            let open: Vec<&Value> = sheets
                .iter()
                .filter(|sheet| sheet[group][field]["value"]["key"] == condition.equals)
                .collect();
            assert!(
                open.len() >= 60,
                "{kind:?}: {group}.{field} = {} in only {} of 300 sheets",
                condition.equals,
                open.len()
            );
            let only_a = open
                .iter()
                .filter(|sheet| {
                    let audience = parse_audience(sheet[group][field].get("audience"));
                    audience.as_ref().is_some_and(|audience| {
                        audience.admits(&viewer_a) && !audience.admits(&player(PLAYER_B))
                    })
                })
                .count();
            assert!(
                only_a >= 5,
                "{kind:?}: {group}.{field} opens for A alone in only {only_a} sheets"
            );
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    #[test]
    fn stored_sheets_round_trip((kind, json, _page) in arb_case()) {
        let sheet = Sheet::parse(kind, json).unwrap();
        prop_assert_eq!(&Sheet::from_stored(kind, &sheet.to_stored()).unwrap(), &sheet);
        // What the DM receives can be sent back unchanged (the editor's whole-sheet save).
        let echoed = serde_json::to_value(sheet.project(&dm(), &Audience::AllPlayers, &AllVisible)).unwrap();
        prop_assert_eq!(&Sheet::parse(kind, echoed).unwrap(), &sheet);
        // Validation is idempotent: re-saving a stored sheet changes nothing.
        let again = serde_json::to_value(&sheet).unwrap();
        prop_assert_eq!(&Sheet::parse(kind, again).unwrap(), &sheet);
    }

    /// The page hash's canonical form is injective only while no sheet serializes a `mainMap`
    /// value as a bare string (ADR-137): format 2 writes a list there, also for one map, in what
    /// is stored and in every viewer's projection.
    #[test]
    fn no_sheet_writes_a_bare_map_id((kind, json, page) in arb_case()) {
        let sheet = Sheet::parse(kind, json).unwrap();
        let bare = r#""mainMap":{"value":""#;
        let stored = serde_json::to_string(&sheet).unwrap();
        prop_assert!(!stored.contains(bare), "{}", stored);
        for viewer in [dm(), player(PLAYER_A), player(PLAYER_B)] {
            let projected = serde_json::to_string(&sheet.project(&viewer, &page, &AllVisible)).unwrap();
            prop_assert!(!projected.contains(bare), "{}", projected);
        }
    }

    #[test]
    fn players_see_exactly_what_the_oracle_allows((kind, json, page) in arb_case()) {
        let sheet = Sheet::parse(kind, json).unwrap();
        let stored = serde_json::to_value(&sheet).unwrap();
        for viewer in [player(PLAYER_A), player(PLAYER_B)] {
            let projected = serde_json::to_value(sheet.project(&viewer, &page, &AllVisible)).unwrap();
            let serialized = projected.to_string();
            prop_assert!(!serialized.contains("\"audience\""), "players never receive audiences");
            for group in kind_meta_of(kind).groups {
                for field in group.fields {
                    let has_value = stored[group.key][field.key].get("value").is_some();
                    let shown = projected[group.key][field.key].get("value").is_some();
                    if !has_value {
                        prop_assert!(!shown);
                        continue;
                    }
                    let entitled = oracle_sees(kind, &stored, &page, group.key, field.key, &viewer);
                    if !entitled {
                        prop_assert!(!shown, "{}.{} leaked to {:?}", group.key, field.key, viewer.user_id);
                    } else if field.ty != FieldType::RichText {
                        prop_assert!(shown, "{}.{} missing for {:?}", group.key, field.key, viewer.user_id);
                    }
                }
            }
            // Projecting twice changes nothing, except for fields that default to DM-only: a
            // player's view carries no audiences, so such a field reads as DM-only when projected
            // again. (Stored sheets never lack their audience: every write resolves the default.)
            let twice = sheet.project(&viewer, &page, &AllVisible).project(&viewer, &page, &AllVisible);
            let without_dm_defaults = |mut value: Value| {
                for group in kind_meta_of(kind).groups {
                    for field in group.fields.iter().filter(|field| field.default_audience == DefaultAudience::Dm) {
                        if let Some(section) = value.get_mut(group.key).and_then(Value::as_object_mut) {
                            section.remove(field.key);
                            if section.is_empty() {
                                value.as_object_mut().unwrap().remove(group.key);
                            }
                        }
                    }
                }
                value
            };
            prop_assert_eq!(
                without_dm_defaults(serde_json::to_value(twice).unwrap()),
                without_dm_defaults(projected.clone())
            );
        }
        prop_assert_eq!(sheet.project(&dm(), &page, &AllVisible), sheet);
    }

    #[test]
    fn references_agree_with_the_projection((kind, json, page) in arb_case()) {
        let sheet = Sheet::parse(kind, json).unwrap();
        for viewer in [dm(), player(PLAYER_A), player(PLAYER_B)] {
            let from_refs: BTreeSet<Uuid> = sheet
                .refs()
                .into_iter()
                .filter(|reference| Audience::narrow(reference.slot.as_ref(), &page).admits(&viewer))
                .map(|reference| reference.target)
                .collect();
            let mut from_projection = BTreeSet::new();
            if page.admits(&viewer) {
                mentioned(&serde_json::to_value(sheet.project(&viewer, &page, &AllVisible)).unwrap(), &mut from_projection);
            }
            prop_assert_eq!(from_refs, from_projection);
        }
    }

    #[test]
    fn image_refs_agree_with_the_projection((kind, json, page) in arb_case()) {
        // `asset_refs` decides who may fetch an image's files: exactly the viewers who see the
        // image in the projected sheet (section, conditions, field and DM defaults, secret block).
        let sheet = Sheet::parse(kind, json).unwrap();
        for viewer in [dm(), player(PLAYER_A), player(PLAYER_B)] {
            let from_refs: BTreeSet<Uuid> = sheet
                .image_refs()
                .into_iter()
                .filter(|reference| Audience::narrow(reference.slot.as_ref(), &page).admits(&viewer))
                .map(|reference| reference.asset)
                .collect();
            let mut from_projection = BTreeSet::new();
            if page.admits(&viewer) {
                imaged(&serde_json::to_value(sheet.project(&viewer, &page, &AllVisible)).unwrap(), &mut from_projection);
            }
            prop_assert_eq!(from_refs, from_projection);
        }
    }

    #[test]
    fn changes_a_player_cannot_see_leave_their_view_untouched(
        (kind, json, page) in arb_case(),
        pick in any::<prop::sample::Index>(),
        replacement in any::<prop::sample::Index>(),
    ) {
        let groups = kind_meta_of(kind).groups;
        let slots: Vec<(&GroupMeta, &FieldMeta)> =
            groups.iter().flat_map(|group| group.fields.iter().map(move |field| (group, field))).collect();
        let (group, field) = slots[pick.index(slots.len())];
        let sheet = Sheet::parse(kind, json.clone()).unwrap();
        let stored = serde_json::to_value(&sheet).unwrap();
        for viewer in [player(PLAYER_A), player(PLAYER_B)] {
            if oracle_sees(kind, &stored, &page, group.key, field.key, &viewer) {
                continue;
            }
            // Replace the hidden value with another one (or remove it).
            let mut changed = stored.clone();
            let slot = &mut changed[group.key][field.key];
            let mut runner = proptest::test_runner::TestRunner::deterministic();
            let other = arb_value(field).new_tree(&mut runner).unwrap().current();
            if replacement.index(2) == 0 {
                *slot = json!({"value": other, "audience": stored[group.key][field.key].get("audience").cloned().unwrap_or(Value::Null)});
                if slot["audience"].is_null() {
                    slot.as_object_mut().unwrap().remove("audience");
                }
            } else if let Some(object) = slot.as_object_mut() {
                object.remove("value");
            }
            let Ok(changed) = Sheet::parse(kind, changed) else { continue };
            prop_assert_eq!(
                serde_json::to_value(changed.project(&viewer, &page, &AllVisible)).unwrap(),
                serde_json::to_value(sheet.project(&viewer, &page, &AllVisible)).unwrap(),
                "changing {}.{} (hidden) changed what {:?} sees", group.key, field.key, viewer.user_id
            );
        }
    }
}

// ---- specific rules -------------------------------------------------------------------------

fn doc(text: &str, mention: Option<Uuid>) -> Value {
    let mut content = vec![json!({"type": "text", "text": text})];
    if let Some(page) = mention {
        content.push(json!({"type": "pageMention", "attrs": {"pageId": page, "label": "x"}}));
    }
    json!({"type": "doc", "content": [{"type": "paragraph", "content": content}]})
}

#[test]
fn divine_is_only_for_deities_and_follows_the_type_field() {
    let divine = json!({"divineDomains": {"value": doc("storms", Some(PAGES[0]))}});
    let npc = json!({"quickFacts": {"characterType": {"value": {"key": "npc"}}}, "divine": divine.clone()});
    let sheet = Sheet::parse(PageKind::Character, npc).unwrap();
    let seen =
        serde_json::to_value(sheet.project(&player(PLAYER_A), &Audience::AllPlayers, &AllVisible)).unwrap();
    assert!(seen.get("divine").is_none(), "not a deity: no Divine for players");
    assert_eq!(
        sheet.refs()[0].slot,
        Some(Audience::Dm),
        "…and no backlink either"
    );
    assert!(
        sheet.hidden_slots(&Audience::AllPlayers).is_empty(),
        "a closed condition isn't 'still hidden'"
    );
    // The DM keeps it (DM projection == stored).
    assert_eq!(sheet.project(&dm(), &Audience::AllPlayers, &AllVisible), sheet);

    let deity_for_a = json!({
        "quickFacts": {"characterType": {"value": {"key": "deity"}, "audience": {"kind": "players", "players": [PLAYER_A]}}},
        "divine": divine,
    });
    let sheet = Sheet::parse(PageKind::Character, deity_for_a).unwrap();
    let for_a =
        serde_json::to_value(sheet.project(&player(PLAYER_A), &Audience::AllPlayers, &AllVisible)).unwrap();
    let for_b =
        serde_json::to_value(sheet.project(&player(PLAYER_B), &Audience::AllPlayers, &AllVisible)).unwrap();
    assert!(for_a["divine"]["divineDomains"].get("value").is_some());
    assert!(
        for_b.get("divine").is_none(),
        "B can't see the type, so B can't see Divine"
    );
    assert_eq!(sheet.refs()[0].slot, Some(Audience::players([PLAYER_A])));
    assert!(sheet.is_deity());
}

#[test]
fn open_threads_stay_dm_only_until_shared() {
    let draft = json!({"story": {"openThreads": {"value": doc("the lich", None)}, "recap": {"value": doc("we won", None)}}});
    let first = Sheet::parse(PageKind::SessionLog, draft.clone()).unwrap();
    // The editor re-sends its draft (still without an audience): nothing widens.
    let second = Sheet::parse(PageKind::SessionLog, draft).unwrap();
    assert_eq!(first, second);
    let seen =
        serde_json::to_value(second.project(&player(PLAYER_A), &Audience::AllPlayers, &AllVisible)).unwrap();
    assert!(seen["story"].get("openThreads").is_none());
    assert!(seen["story"]["recap"].get("value").is_some());
    let shared = json!({"story": {"openThreads": {"value": doc("the lich", None), "audience": {"kind": "allPlayers"}}}});
    let shared = Sheet::parse(PageKind::SessionLog, shared).unwrap();
    let seen =
        serde_json::to_value(shared.project(&player(PLAYER_A), &Audience::AllPlayers, &AllVisible)).unwrap();
    assert!(seen["story"]["openThreads"].get("value").is_some());
}

#[test]
fn input_errors_name_the_field() {
    let long = json!({"story": {"recap": {"value": {"type": "doc", "content": [{"type": "script"}]}}}});
    match Sheet::parse(PageKind::SessionLog, long) {
        Err(SheetInputError::RichText { group, field, error }) => {
            assert_eq!((group, field), ("story", "recap"));
            assert_eq!(error.code, "rich_text_invalid");
        }
        other => panic!("{other:?}"),
    }
    let bad_option = json!({"quickFacts": {"characterType": {"value": {"key": "dragon"}}}});
    assert!(matches!(
        Sheet::parse(PageKind::Character, bad_option),
        Err(SheetInputError::Field(SheetError {
            group: "quickFacts",
            field: "characterType",
            ..
        }))
    ));
    let unknown = json!({"quickFacts": {"favouriteColour": {"value": "red"}}});
    assert!(matches!(
        Sheet::parse(PageKind::Character, unknown),
        Err(SheetInputError::Shape { at: None, .. })
    ));
    // Values that don't fit their field's type name the field, as a bad value of its type where
    // there is one (a number or date out of the 64-bit range, a month of 300).
    let field_error = |kind: PageKind, sheet: Value| match Sheet::parse(kind, sheet) {
        Err(SheetInputError::Field(SheetError { group, field, error })) => (group, field, error),
        other => panic!("{other:?}"),
    };
    let huge: Value = serde_json::from_str("99999999999999999999").unwrap();
    assert_eq!(
        field_error(
            PageKind::SessionLog,
            json!({"session": {"number": {"value": huge}}})
        ),
        ("session", "number", FieldError::InvalidNumber)
    );
    assert_eq!(
        field_error(
            PageKind::SessionLog,
            json!({"session": {"number": {"value": "seven"}}})
        ),
        ("session", "number", FieldError::InvalidNumber)
    );
    for parts in [
        json!({"year": 1492, "month": 300}),
        json!({"year": 1492, "month": -1}),
        json!({"year": huge, "month": 1}),
        json!({"year": 1492, "month": huge}),
    ] {
        assert_eq!(
            field_error(
                PageKind::Character,
                json!({"quickFacts": {"dateOfBirth": {"value": {"sortKey": 0, "display": "x", "parts": parts}}}})
            ),
            ("quickFacts", "dateOfBirth", FieldError::InvalidDate),
            "{parts}"
        );
    }
    assert_eq!(
        field_error(
            PageKind::Character,
            json!({"quickFacts": {"dateOfBirth": {"value": {"sortKey": huge, "display": "x"}}}})
        ),
        ("quickFacts", "dateOfBirth", FieldError::InvalidDate)
    );
    assert_eq!(
        field_error(
            PageKind::SessionLog,
            json!({"session": {"playedOn": {"value": 20_260_219}}})
        ),
        ("session", "playedOn", FieldError::InvalidDate)
    );
    // Other shapes are located, but keep the generic code; an audience isn't the value.
    for (sheet, at) in [
        (
            json!({"session": {"attendees": {"value": ["not an id"]}}}),
            ("session", "attendees"),
        ),
        (
            json!({"session": {"number": {"value": 3, "audience": {"kind": "everyone"}}}}),
            ("session", "number"),
        ),
        (
            json!({"session": {"number": {"value": 3, "extra": 1}}}),
            ("session", "number"),
        ),
    ] {
        match Sheet::parse(PageKind::SessionLog, sheet) {
            Err(SheetInputError::Shape { at: found, .. }) => assert_eq!(found, Some(at)),
            other => panic!("{other:?}"),
        }
    }
    assert!(matches!(
        Sheet::parse(PageKind::SessionLog, json!({"session": "everything"})),
        Err(SheetInputError::Shape { at: None, .. })
    ));
    assert_eq!(
        Sheet::parse(PageKind::Region, json!({"kind": "site"})),
        Err(SheetInputError::WrongKind)
    );
    assert!(Sheet::parse(PageKind::Region, json!({"kind": "region"})).is_ok());
    assert_eq!(
        Sheet::parse(PageKind::Generic, json!({})),
        Err(SheetInputError::WrongKind)
    );
}

#[test]
fn relation_fields_gate_their_relations_by_section() {
    let only_a =
        json!({"session": {"audience": {"kind": "players", "players": [PLAYER_A]}, "number": {"value": 3}}});
    let sheet = Sheet::parse(PageKind::SessionLog, only_a).unwrap();
    assert_eq!(
        sheet.relation_gates(),
        vec![RelationGate {
            kind: crate::relations::RelationKind::FeaturesCharacter,
            side: Side::Source,
            audience: Audience::players([PLAYER_A]),
        }]
    );
    let open = Sheet::parse(PageKind::SessionLog, json!({"session": {"number": {"value": 3}}})).unwrap();
    assert!(
        open.relation_gates().is_empty(),
        "a section that narrows nothing adds no gate"
    );
    assert_eq!(open.session_number(), Some(3));
}

#[test]
fn list_facts_come_from_the_projection() {
    let sheet = json!({"quickFacts": {
        "characterType": {"value": {"key": "npc"}},
        "status": {"value": {"key": "dead"}, "audience": {"kind": "players", "players": [PLAYER_A]}},
    }});
    let sheet = Sheet::parse(PageKind::Character, sheet).unwrap();
    let for_b = sheet.project(&player(PLAYER_B), &Audience::AllPlayers, &AllVisible);
    assert_eq!(for_b.filter_value("status"), None);
    assert!(for_b.filter_value("type").is_some());
    let for_a = sheet.project(&player(PLAYER_A), &Audience::AllPlayers, &AllVisible);
    assert_eq!(
        for_a.filter_value("status"),
        Some(FactValue::Choice(crate::fields::Choice::Key("dead".to_owned())))
    );
}

#[test]
fn player_ids_cover_audiences_and_accounts() {
    let sheet = json!({"session": {
        "audience": {"kind": "players", "players": [PLAYER_A]},
        "attendees": {"value": [PLAYER_B]},
    }});
    let sheet = Sheet::parse(PageKind::SessionLog, sheet).unwrap();
    assert_eq!(sheet.player_ids(), BTreeSet::from([PLAYER_A, PLAYER_B]));
    assert_eq!(sheet.accounts(), BTreeSet::from([PLAYER_B]));
}

/// A region's or a site's sheet as stored while its main map held one map id (format 1). Page
/// rows, revision snapshots and backups hold sheets like these, so they must stay readable: they
/// read as a list of that one map.
#[test]
fn stored_sheets_with_one_main_map_read_back() {
    let map = Uuid::from_u128(0x300);
    let stored = format!(
        r#"{{"v":1,"data":{{"quickFacts":{{"mainMap":{{"value":"{map}","audience":{{"kind":"allPlayers"}}}}}}}}}}"#
    );
    for kind in [PageKind::Region, PageKind::Site] {
        let sheet = Sheet::from_stored(kind, &stored).unwrap();
        let slot = json!({"value": [map], "audience": {"kind": "allPlayers"}});
        assert_eq!(
            sheet,
            Sheet::parse(kind, json!({"quickFacts": {"mainMap": slot}})).unwrap()
        );
        assert_eq!(sheet.maps(), BTreeSet::from([map]));
        // Revision snapshots hold the same form with the kind beside it.
        let mut snapshot: Value = serde_json::from_str(&stored).unwrap();
        snapshot["kind"] = json!(kind.as_str());
        let snapshot: StoredSheet = serde_json::from_value(snapshot).unwrap();
        assert_eq!(snapshot.0, sheet);
        let for_a = sheet.project(&player(PLAYER_A), &Audience::AllPlayers, &AllVisible);
        assert_eq!(
            serde_json::to_value(&for_a).unwrap()["quickFacts"]["mainMap"],
            json!({"value": [map]})
        );
    }
}

/// Format 1 is upgraded where it differs and nowhere else; the current format is written back,
/// and a format this server doesn't know stays unreadable.
#[test]
fn stored_sheets_of_format_1_read_as_one_map_lists() {
    let map = Uuid::from_u128(0x300);
    let v1 = |quick_facts: Value| json!({"v": 1, "data": {"quickFacts": quick_facts}}).to_string();
    let main_map = |slot: Value| {
        let stored = v1(json!({"mainMap": slot}));
        Sheet::from_stored(PageKind::Region, &stored).unwrap()
    };
    let parsed =
        |slot: Value| Sheet::parse(PageKind::Region, json!({"quickFacts": {"mainMap": slot}})).unwrap();
    assert_eq!(main_map(json!({"value": map})), parsed(json!({"value": [map]})));
    // An audience-only slot has nothing to upgrade.
    let dm_only = json!({"audience": {"kind": "dm"}});
    assert_eq!(main_map(dm_only.clone()), parsed(dm_only));
    assert_eq!(
        main_map(json!({"value": null})),
        Sheet::empty(PageKind::Region).unwrap()
    );
    // Other fields and other kinds read as before.
    let population = json!({"population": {"value": "2,400"}});
    assert_eq!(
        Sheet::from_stored(PageKind::Region, &v1(population.clone())).unwrap(),
        Sheet::parse(PageKind::Region, json!({"quickFacts": population})).unwrap()
    );
    let character = json!({"v": 1, "data": {"quickFacts": {"age": {"value": "40"}}}}).to_string();
    assert_eq!(
        Sheet::from_stored(PageKind::Character, &character).unwrap(),
        Sheet::parse(
            PageKind::Character,
            json!({"quickFacts": {"age": {"value": "40"}}})
        )
        .unwrap()
    );
    // A character never had a map field to upgrade.
    let stray = json!({"v": 1, "data": {"quickFacts": {"mainMap": {"value": map}}}}).to_string();
    assert!(Sheet::from_stored(PageKind::Character, &stray).is_err());
    // Saved sheets are written in format 2, lists as they are.
    let sheet = main_map(json!({"value": map}));
    let stored: Value = serde_json::from_str(&sheet.to_stored()).unwrap();
    assert_eq!(stored["v"], 2);
    assert_eq!(stored["data"]["quickFacts"]["mainMap"], json!({"value": [map]}));
    assert_eq!(
        Sheet::from_stored(PageKind::Region, &sheet.to_stored()).unwrap(),
        sheet
    );
    // Format 2 holds lists only, and unknown formats are errors.
    let bare = json!({"v": 2, "data": {"quickFacts": {"mainMap": {"value": map}}}}).to_string();
    assert!(Sheet::from_stored(PageKind::Region, &bare).is_err());
    for version in [json!(0), json!(3), json!(null), json!("2")] {
        let stored = json!({"v": version, "data": {}}).to_string();
        assert!(
            Sheet::from_stored(PageKind::Region, &stored).is_err(),
            "{version}"
        );
    }
}

/// The API takes lists only: one bare id, the shape of format 1, is a malformed field.
#[test]
fn the_maps_field_takes_a_list_of_maps() {
    let (first, second) = (Uuid::from_u128(0x301), Uuid::from_u128(0x302));
    for kind in [PageKind::Region, PageKind::Site] {
        let meta = kind_meta_of(kind)
            .groups
            .iter()
            .find(|group| group.key == "quickFacts")
            .and_then(|group| group.field("mainMap"))
            .map(|(_, field)| *field)
            .unwrap();
        assert_eq!((meta.ty, meta.max), (FieldType::Maps, 10));
        let sheet = Sheet::parse(
            kind,
            json!({"quickFacts": {"mainMap": {"value": [second, first, second]}}}),
        )
        .unwrap();
        let stored: Value = serde_json::from_str(&sheet.to_stored()).unwrap();
        assert_eq!(
            stored["data"]["quickFacts"]["mainMap"]["value"],
            json!([second, first])
        );
        assert_eq!(sheet.maps(), BTreeSet::from([first, second]));
        assert!(matches!(
            Sheet::parse(kind, json!({"quickFacts": {"mainMap": {"value": first}}})),
            Err(SheetInputError::Shape {
                at: Some(("quickFacts", "mainMap")),
                ..
            })
        ));
        let eleven: Vec<Uuid> = (0..11).map(|n| Uuid::from_u128(0x310 + n)).collect();
        assert!(matches!(
            Sheet::parse(kind, json!({"quickFacts": {"mainMap": {"value": eleven}}})),
            Err(SheetInputError::Field(SheetError {
                group: "quickFacts",
                field: "mainMap",
                error: FieldError::InvalidList,
            }))
        ));
    }
}

#[test]
fn describe_kind_lists_every_group_and_field_of_the_metadata() {
    for kind in meta().kinds {
        let view = describe_kind(kind.kind);
        let description = view.get();
        assert_eq!(description.groups.len(), kind.groups.len());
        let text = kind_markdown(&view);
        for group in kind.groups {
            assert!(text.contains(&format!("(`{}`)", group.key)));
            assert_eq!(
                description
                    .groups
                    .iter()
                    .find(|g| g.key == group.key)
                    .unwrap()
                    .dm_only,
                group.dm_only
            );
            for field in group.fields {
                assert!(text.contains(&format!("`{}`", field.key)), "{}", field.key);
            }
        }
        assert_eq!(description.allowed_parents, kind.allowed_parents);
    }
    let generic = kind_markdown(&describe_kind(PageKind::Generic));
    assert!(generic.contains("no sheet"));
}

// ---- set_fields -------------------------------------------------------------------------------

fn patch(group: &str, field: &str, value: Option<Value>) -> FieldPatch {
    FieldPatch {
        group: group.to_owned(),
        field: field.to_owned(),
        value,
    }
}

fn character(value: Value) -> Sheet {
    Sheet::parse(PageKind::Character, value).unwrap()
}

#[test]
fn set_fields_sets_values_and_leaves_every_audience_alone() {
    let before = character(json!({
        "naming": {"audience": {"kind": "allPlayers"}, "givenName": {"value": "Mira", "audience": {"kind": "dm"}}},
        "quickFacts": {"status": {"value": {"key": "alive"}}},
    }));
    let after = before
        .set_fields(&[
            patch("naming", "givenName", Some(json!("Mirabel"))),
            patch("naming", "epithet", Some(json!("the Quiet"))),
            patch("quickFacts", "status", None),
            patch("dm", "secrets", Some(rich_doc("hush"))),
        ])
        .unwrap();
    let json = serde_json::to_value(match &after {
        Sheet::Character(sheet) => sheet.as_ref(),
        _ => unreachable!(),
    })
    .unwrap();
    // The values changed and the audience of the slot and of the section did not.
    assert_eq!(
        json["naming"]["givenName"],
        json!({"value": "Mirabel", "audience": {"kind": "dm"}})
    );
    assert_eq!(json["naming"]["audience"], json!({"kind": "allPlayers"}));
    assert_eq!(json["naming"]["epithet"]["value"], "the Quiet");
    assert!(json["naming"]["epithet"].get("audience").is_none());
    // Cleared, and the DM group takes a value like any other.
    assert!(json["quickFacts"].get("status").is_none());
    assert!(json["dm"]["secrets"]["value"].is_object());
    // The input is untouched.
    assert_eq!(
        before,
        character(
            serde_json::to_value(match &before {
                Sheet::Character(sheet) => sheet.as_ref(),
                _ => unreachable!(),
            })
            .unwrap()
        )
    );
}

#[test]
fn set_fields_dm_only_pins_first_values_to_the_dm() {
    let before = character(json!({"naming": {
        "givenName": {"value": "Mira"},
        "epithet": {"value": "the Old", "audience": {"kind": "allPlayers"}},
    }}));
    let after = before
        .set_fields_dm_only(&[
            patch("naming", "givenName", Some(json!("Mirabel"))),
            patch("naming", "epithet", Some(json!("the Quiet"))),
            patch("dm", "secrets", Some(rich_doc("hush"))),
        ])
        .unwrap();
    let Sheet::Character(sheet) = &after else {
        unreachable!()
    };
    let json = serde_json::to_value(sheet.as_ref()).unwrap();
    assert_eq!(json["naming"]["epithet"]["audience"], json!({"kind": "dm"}));
    // A field that already had a value is pinned too, whatever audience it had (S4), and the
    // slot's audience is pinned even when it was widened.
    assert_eq!(json["naming"]["givenName"]["audience"], json!({"kind": "dm"}));
    assert!(json["dm"]["secrets"]["value"].is_object());
}

fn rich_doc(text: &str) -> Value {
    json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]})
}

#[test]
fn set_fields_refuses_what_the_kind_does_not_have() {
    let sheet = Sheet::empty(PageKind::Character).unwrap();
    for (group, field) in [
        ("naming", "nope"),
        ("nope", "givenName"),
        ("dm", "givenName"),
        ("", ""),
    ] {
        match sheet.set_fields(&[patch(group, field, Some(json!("x")))]) {
            Err(SheetInputError::Shape { path, at: None }) => assert_eq!(path, format!("{group}.{field}")),
            other => panic!("{group}.{field}: {other:?}"),
        }
    }
    // A wrong type is located at the field; rich text is checked against the allowlist.
    match sheet.set_fields(&[patch("naming", "givenName", Some(json!({"a": 1})))]) {
        Err(SheetInputError::Shape {
            at: Some(("naming", "givenName")),
            ..
        }) => {}
        other => panic!("{other:?}"),
    }
    match sheet.set_fields(&[patch(
        "dm",
        "secrets",
        Some(json!({"type": "doc", "content": [{"type": "script"}]})),
    )]) {
        Err(SheetInputError::RichText {
            group: "dm",
            field: "secrets",
            ..
        }) => {}
        other => panic!("{other:?}"),
    }
    // Several patches apply together or not at all.
    assert!(
        sheet
            .set_fields(&[
                patch("naming", "givenName", Some(json!("A"))),
                patch("naming", "nope", None)
            ])
            .is_err()
    );
    // A page kind without a sheet has no sheet to patch.
    assert!(Sheet::empty(PageKind::Generic).is_none());
}

#[test]
fn set_fields_is_a_value_only_edit_for_every_field_of_every_kind() {
    // Whatever was there keeps its audience, whatever the field type: set a value taken from the
    // generator, then clear it, and the sheet's audiences never move.
    for kind in KINDS {
        let sheet = Sheet::empty(kind).unwrap();
        let mut runner = proptest::test_runner::TestRunner::deterministic();
        for group in kind_meta_of(kind).groups {
            for field in group.fields {
                let value = arb_value(field).new_tree(&mut runner).unwrap().current();
                let Ok(set) = sheet.set_fields(&[patch(group.key, field.key, Some(value))]) else {
                    // A field with a condition or a dependency may refuse a value alone.
                    continue;
                };
                let audiences = |sheet: &Sheet| {
                    let value = serde_json::to_value(
                        match sheet {
                            Sheet::Character(s) => serde_json::to_value(s.as_ref()),
                            Sheet::Region(s) => serde_json::to_value(s.as_ref()),
                            Sheet::Site(s) => serde_json::to_value(s.as_ref()),
                            Sheet::SessionLog(s) => serde_json::to_value(s.as_ref()),
                        }
                        .unwrap(),
                    )
                    .unwrap();
                    value.to_string().matches("audience").count()
                };
                let cleared = set.set_fields(&[patch(group.key, field.key, None)]).unwrap();
                // Setting adds at most the default audience of this one slot; clearing removes the
                // value and nothing else.
                assert!(
                    audiences(&set) <= audiences(&sheet) + 1,
                    "{kind:?} {}.{}",
                    group.key,
                    field.key
                );
                assert!(
                    audiences(&cleared) <= audiences(&set),
                    "{kind:?} {}.{}",
                    group.key,
                    field.key
                );
            }
        }
    }
}

fn character_with(sheet: Value) -> Sheet {
    Sheet::parse(PageKind::Character, sheet).unwrap()
}

#[test]
fn setting_a_slot_audience_changes_only_that_audience_and_round_trips() {
    let sheet = character_with(json!({
        "appearance": {"physicalCondition": {"value": {"type": "doc", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "tired"}]}]}}},
    }));
    let section = sheet
        .set_slot_audience("appearance", None, Some(Audience::AllPlayers))
        .unwrap();
    let audiences = section
        .slot_audiences("appearance", Some("physicalCondition"))
        .unwrap();
    assert_eq!(audiences.section, Some(Audience::AllPlayers));
    assert_eq!(audiences.field, None);
    // Idempotent, and clearing returns the original sheet bit for bit.
    assert_eq!(
        section
            .set_slot_audience("appearance", None, Some(Audience::AllPlayers))
            .unwrap(),
        section
    );
    assert_eq!(
        section.set_slot_audience("appearance", None, None).unwrap(),
        sheet
    );
    let field = sheet
        .set_slot_audience("appearance", Some("physicalCondition"), Some(Audience::Dm))
        .unwrap();
    assert_eq!(
        field
            .slot_audiences("appearance", Some("physicalCondition"))
            .unwrap()
            .field,
        Some(Audience::Dm)
    );
    assert_eq!(
        field
            .set_slot_audience("appearance", Some("physicalCondition"), None)
            .unwrap(),
        sheet
    );
}

#[test]
fn the_dm_group_and_unknown_keys_refuse_an_audience() {
    let sheet = character_with(json!({}));
    assert_eq!(
        sheet.set_slot_audience("dm", None, Some(Audience::AllPlayers)),
        Err(SlotAudienceError::DmGroup)
    );
    assert_eq!(
        sheet.set_slot_audience("dm", Some("secrets"), Some(Audience::AllPlayers)),
        Err(SlotAudienceError::DmGroup)
    );
    assert_eq!(
        sheet.set_slot_audience("nonsense", None, None),
        Err(SlotAudienceError::UnknownGroup)
    );
    assert_eq!(
        sheet.set_slot_audience("appearance", Some("nonsense"), None),
        Err(SlotAudienceError::UnknownField)
    );
}

#[test]
fn a_secret_block_in_a_field_changes_audience_and_nothing_else() {
    let id = Uuid::now_v7();
    let sheet = character_with(json!({
        "appearance": {"physicalCondition": {"value": {"type": "doc", "content": [
            {"type": "secretBlock", "attrs": {"id": id.to_string(), "audience": {"kind": "dm"}, "label": null},
             "content": [{"type": "paragraph", "content": [{"type": "text", "text": "hidden"}]}]}]}}},
    }));
    let shown = sheet.set_secret_audience(id, &Audience::AllPlayers).unwrap();
    assert_ne!(shown, sheet);
    assert_eq!(
        shown.secret_blocks(&Audience::AllPlayers)[0].effective,
        Audience::AllPlayers
    );
    assert_eq!(shown.set_secret_audience(id, &Audience::Dm).unwrap(), sheet);
    assert!(sheet.set_secret_audience(Uuid::now_v7(), &Audience::Dm).is_none());
}

#[test]
fn slot_audiences_report_what_a_closed_condition_narrows_to() {
    let npc = character_with(json!({"quickFacts": {"characterType": {"value": {"key": "npc"}}}}));
    let divine = npc.slot_audiences("divine", None).unwrap();
    assert_eq!(divine.section_gate, Some(Audience::Dm));
    let account = npc.slot_audiences("quickFacts", Some("playerAccount")).unwrap();
    assert_eq!(account.field_gate, Some(Audience::Dm));
    let deity = character_with(json!({"quickFacts": {"characterType": {"value": {"key": "deity"}}}}));
    assert_eq!(deity.slot_audiences("divine", None).unwrap().section_gate, None);
}

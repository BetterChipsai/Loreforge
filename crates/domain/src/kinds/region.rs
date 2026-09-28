//! Region (SPEC §6.2): a place larger than a site, from a plane down to a valley. "Located in" is
//! the page's parent (ADR-083), the overview is the page body, and the main map arrives with maps
//! (M6). Ruler, capital, predecessors, successors and borders are relation-backed fields
//! (ADR-023): they have no storage here, and the quick facts section gates their relations.

use crate::pages::PageKind;
use crate::relations::{Endpoints, RelationField, RelationKind, Side};
use crate::sheets::{ListFact, SheetSpec};
use crate::{section, sheet};

/// Region types (SPEC §6.2); "Other" takes a free value.
pub const REGION_TYPES: &[&str] = &[
    "plane",
    "world",
    "continent",
    "islandArchipelago",
    "oceanSea",
    "lake",
    "kingdomNation",
    "provinceDuchyCounty",
    "wilderness",
    "forest",
    "mountainRange",
    "hills",
    "plains",
    "desert",
    "swampMarsh",
    "valley",
    "coast",
    "riverSystem",
    "underground",
];

/// Danger levels (SPEC §6.2), from harmless to lethal. A closed scale: no "Other".
pub const DANGER_LEVELS: &[&str] = &["safe", "low", "moderate", "high", "deadly"];

section! {
    /// Quick facts (the infobox).
    pub struct RegionQuickFacts {
        region_type "regionType": Select(REGION_TYPES),
        other_names "otherNames": List,
        pronunciation "pronunciation": Text(100),
        population "population": Text(100),
        demonym "demonym": Text(100),
        peoples_cultures "peoplesCultures": List,
        languages "languages": List,
        religions "religions": List,
        currency "currency": Text(100),
        area "area": Text(100),
        climate "climate": Text(100),
        terrain "terrain": Text(100),
        danger_level "dangerLevel": Fixed(DANGER_LEVELS),
        founded "founded": WorldDate,
        dissolved "dissolved": WorldDate,
    }
}

section! {
    /// Land: the physical world.
    pub struct RegionLand {
        geography "geography": RichText,
        climate_seasons "climateSeasons": RichText,
        ecosystem "ecosystem": RichText,
        fauna_flora "faunaFlora": RichText,
        phenomena "phenomena": RichText,
        natural_resources "naturalResources": RichText,
    }
}

section! {
    /// People: who lives here and how.
    pub struct RegionPeople {
        demographics "demographics": RichText,
        culture_traditions "cultureTraditions": RichText,
        religion "religion": RichText,
        languages_dialects "languagesDialects": RichText,
    }
}

section! {
    /// Power: who rules, and how order is kept.
    pub struct RegionPower {
        government_politics "governmentPolitics": RichText,
        law_order "lawOrder": RichText,
        military_defenses "militaryDefenses": RichText,
        factions "factions": RichText,
        foreign_relations "foreignRelations": RichText,
    }
}

section! {
    /// Economy & travel.
    pub struct RegionEconomyTravel {
        industry_trade "industryTrade": RichText,
        infrastructure "infrastructure": RichText,
        travel_routes "travelRoutes": RichText,
    }
}

section! {
    /// Lore: the past, and what people say about it.
    pub struct RegionLore {
        history "history": RichText,
        myths_legends "mythsLegends": RichText,
        tourism_reputation "tourismReputation": RichText,
    }
}

section! {
    /// At the table: what the party can hear and chase right now.
    pub struct RegionAtTheTable {
        rumors_hooks "rumorsHooks": RichText,
        current_events "currentEvents": RichText,
    }
}

section! {
    /// DM (always DM-only): the truth behind the rumors, secrets, notes.
    dm pub struct RegionDm {
        truth_behind_rumors "truthBehindRumors": RichText,
        secrets "secrets": RichText,
        dm_notes "dmNotes": RichText,
    }
}

sheet! {
    /// The region sheet (SPEC §6.2).
    pub struct RegionSheet {
        quick_facts "quickFacts": RegionQuickFacts,
        land "land": RegionLand,
        people "people": RegionPeople,
        power "power": RegionPower,
        economy_travel "economyTravel": RegionEconomyTravel,
        lore "lore": RegionLore,
        at_the_table "atTheTable": RegionAtTheTable,
        dm "dm": RegionDm,
    }
}

/// The other end of a region's predecessors, successors and borders: another region (the
/// catalogue's `SameKind` rule for `precededBy`, and `borders` is region ↔ region).
const REGIONS: Endpoints = Endpoints::Only(&[PageKind::Region]);

impl SheetSpec for RegionSheet {
    const LIST_FACTS: &'static [ListFact] = &[
        ListFact {
            group: "quickFacts",
            field: "regionType",
            filter: Some("type"),
        },
        ListFact {
            group: "quickFacts",
            field: "dangerLevel",
            filter: None,
        },
    ];

    // Each `after` names a stored field: the editor places a relation field only after one.
    const RELATION_FIELDS: &'static [RelationField] = &[
        RelationField {
            key: "ruler",
            group: "quickFacts",
            after: Some("pronunciation"),
            kinds: &[RelationKind::Rules],
            side: Side::Target,
            max: None,
            // A ruler (character) or a governing body (an article standing in for a group).
            other: Endpoints::Only(&[PageKind::Character, PageKind::Generic]),
        },
        RelationField {
            key: "capital",
            group: "quickFacts",
            after: Some("pronunciation"),
            kinds: &[RelationKind::CapitalOf],
            side: Side::Target,
            max: Some(1),
            other: Endpoints::Only(&[PageKind::Site]),
        },
        RelationField {
            key: "precededBy",
            group: "quickFacts",
            after: Some("dissolved"),
            kinds: &[RelationKind::PrecededBy],
            side: Side::Source,
            max: None,
            other: REGIONS,
        },
        RelationField {
            key: "succeededBy",
            group: "quickFacts",
            after: Some("dissolved"),
            kinds: &[RelationKind::PrecededBy],
            side: Side::Target,
            max: None,
            other: REGIONS,
        },
        RelationField {
            key: "borders",
            group: "quickFacts",
            after: Some("dissolved"),
            kinds: &[RelationKind::Borders],
            // Symmetric: the field lists borders from either end.
            side: Side::Source,
            max: None,
            other: REGIONS,
        },
    ];
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::*;
    use crate::accounts::Role;
    use crate::audience::Audience;
    use crate::fields::{Choice, DefaultAudience, FactValue, FieldError, FieldType, SheetSections};
    use crate::kinds::{Sheet, SheetInputError};
    use crate::sheets::{RelationGate, SheetError};
    use crate::viewer::Viewer;

    const PLAYER_A: Uuid = Uuid::from_u128(0xA);
    const PLAYER_B: Uuid = Uuid::from_u128(0xB);

    fn player(id: Uuid) -> Viewer {
        Viewer::new(id, Role::Player)
    }

    fn doc(text: &str) -> Value {
        json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]})
    }

    fn parse(value: Value) -> Sheet {
        Sheet::parse(PageKind::Region, value).unwrap()
    }

    fn seen_by(sheet: &Sheet, viewer: &Viewer) -> Value {
        serde_json::to_value(sheet.project(viewer, &Audience::AllPlayers, &|_| true)).unwrap()
    }

    fn only(players: &[Uuid]) -> Value {
        json!({"kind": "players", "players": players})
    }

    fn field(group: &str, key: &str) -> &'static crate::fields::FieldMeta {
        let group = RegionSheet::GROUPS.iter().find(|meta| meta.key == group).unwrap();
        group.field(key).unwrap().1
    }

    #[test]
    fn option_lists_are_consistent() {
        for options in [REGION_TYPES, DANGER_LEVELS] {
            let unique: BTreeSet<&str> = options.iter().copied().collect();
            assert_eq!(unique.len(), options.len(), "no duplicate option keys");
            // "Other" is the select's custom choice, never a key.
            assert!(!options.contains(&"other"));
        }
        let region_type = field("quickFacts", "regionType");
        assert_eq!(region_type.ty, FieldType::Select);
        assert_eq!(region_type.options, REGION_TYPES);
        assert!(region_type.custom, "region types end with \"other + custom\"");
        assert!(region_type.option_groups.is_empty());
        let danger = field("quickFacts", "dangerLevel");
        assert_eq!(danger.options, ["safe", "low", "moderate", "high", "deadly"]);
        assert!(!danger.custom, "the danger scale is closed");
    }

    #[test]
    fn groups_follow_the_brief() {
        let groups: Vec<&str> = RegionSheet::GROUPS.iter().map(|group| group.key).collect();
        assert_eq!(
            groups,
            [
                "quickFacts",
                "land",
                "people",
                "power",
                "economyTravel",
                "lore",
                "atTheTable",
                "dm"
            ]
        );
        let dm = RegionSheet::GROUPS.last().unwrap();
        assert!(dm.dm_only);
        assert_eq!(
            dm.fields.iter().map(|field| field.key).collect::<Vec<_>>(),
            ["truthBehindRumors", "secrets", "dmNotes"]
        );
        // Every section group below the quick facts is prompts only, each with its own editor.
        for group in &RegionSheet::GROUPS[1..] {
            assert!(
                group.fields.iter().all(|field| field.ty == FieldType::RichText),
                "{}",
                group.key
            );
        }
        // SPEC §6.2 names no slot that defaults to DM-only outside the DM group.
        let all_fields = RegionSheet::GROUPS.iter().flat_map(|group| group.fields);
        assert!(
            all_fields
                .into_iter()
                .all(|field| field.default_audience == DefaultAudience::Inherit)
        );
        assert!(RegionSheet::CONDITIONS.is_empty());
    }

    #[test]
    fn no_region_type_closes_a_section() {
        // A forest can have a government and a kingdom can have fauna: no section depends on the
        // type, so every section a player may see stays open whatever the type is.
        for region_type in REGION_TYPES {
            let sheet = parse(json!({
                "quickFacts": {"regionType": {"value": {"key": region_type}, "audience": only(&[PLAYER_A])}},
                "power": {"governmentPolitics": {"value": doc("the elven council")}},
                "land": {"geography": {"value": doc("old woods")}},
            }));
            for viewer in [player(PLAYER_A), player(PLAYER_B)] {
                let seen = seen_by(&sheet, &viewer);
                assert!(seen["power"]["governmentPolitics"].get("value").is_some());
                assert!(seen["land"]["geography"].get("value").is_some());
            }
            assert_eq!(
                seen_by(&sheet, &player(PLAYER_B))["quickFacts"].get("regionType"),
                None,
                "the type itself stays A's"
            );
        }
    }

    #[test]
    fn relation_fields_match_the_catalogue() {
        let keys: Vec<&str> = RegionSheet::RELATION_FIELDS
            .iter()
            .map(|field| field.key)
            .collect();
        assert_eq!(keys, ["ruler", "capital", "precededBy", "succeededBy", "borders"]);
        for field in RegionSheet::RELATION_FIELDS {
            assert_eq!(field.group, "quickFacts", "{}", field.key);
            let after = field.after.unwrap();
            assert!(
                RegionSheet::GROUPS[0].fields.iter().any(|meta| meta.key == after),
                "{}: `after` names a stored field",
                field.key
            );
            let [kind] = field.kinds else {
                panic!("{}: one relation kind", field.key)
            };
            let catalogue = kind.meta();
            let (this_end, other_end, limit) = match field.side {
                Side::Source => (catalogue.sources, catalogue.targets, catalogue.source_max),
                Side::Target => (catalogue.targets, catalogue.sources, catalogue.target_max),
            };
            assert!(this_end.allows(PageKind::Region), "{}", field.key);
            assert_eq!(field.max, limit, "{}: max mirrors the catalogue", field.key);
            let Endpoints::Only(others) = field.other else {
                panic!("{}: the other end is narrowed", field.key)
            };
            assert!(
                others.iter().all(|other| other_end.allows(*other)),
                "{}",
                field.key
            );
        }
        let by_key = |key: &str| {
            RegionSheet::RELATION_FIELDS
                .iter()
                .find(|field| field.key == key)
                .unwrap()
        };
        assert_eq!(by_key("capital").kinds, [RelationKind::CapitalOf]);
        assert_eq!(by_key("capital").max, Some(1), "one capital per region");
        assert_eq!(by_key("ruler").kinds, [RelationKind::Rules]);
        assert_eq!(
            by_key("ruler").other,
            Endpoints::Only(&[PageKind::Character, PageKind::Generic])
        );
        // "Preceded by" and "succeeded by" read one relation kind from its two ends.
        assert_eq!(by_key("precededBy").side, Side::Source);
        assert_eq!(by_key("succeededBy").side, Side::Target);
        assert_eq!(by_key("precededBy").kinds, by_key("succeededBy").kinds);
        assert!(RelationKind::Borders.meta().symmetric);
    }

    #[test]
    fn quick_facts_gate_every_relation_they_show() {
        let sheet = parse(
            json!({"quickFacts": {"audience": only(&[PLAYER_A]), "regionType": {"value": {"key": "forest"}}}}),
        );
        let gate = |kind, side| RelationGate {
            kind,
            side,
            audience: Audience::players([PLAYER_A]),
        };
        let mut expected = vec![
            gate(RelationKind::Rules, Side::Target),
            gate(RelationKind::CapitalOf, Side::Target),
            gate(RelationKind::Borders, Side::Source),
            gate(RelationKind::Borders, Side::Target),
            gate(RelationKind::PrecededBy, Side::Source),
            gate(RelationKind::PrecededBy, Side::Target),
        ];
        expected.sort_by_key(|gate| (gate.kind, gate.side));
        assert_eq!(sheet.relation_gates(), expected);
        // Another section's audience gates nothing; open quick facts add no gate.
        let open = parse(
            json!({"lore": {"audience": only(&[PLAYER_A])}, "quickFacts": {"regionType": {"value": {"key": "forest"}}}}),
        );
        assert!(open.relation_gates().is_empty());
    }

    #[test]
    fn projection_narrows_sections_and_fields_per_player() {
        let sheet = parse(json!({
            "quickFacts": {
                "regionType": {"value": {"key": "kingdomNation"}},
                "dangerLevel": {"value": {"key": "high"}, "audience": only(&[PLAYER_B])},
                "otherNames": {"value": ["The Old Realm", "  "]},
            },
            "power": {"audience": only(&[PLAYER_A]), "lawOrder": {"value": doc("the iron code")}},
            "dm": {"truthBehindRumors": {"value": doc("the king is a ghost")}},
        }));
        let for_a = seen_by(&sheet, &player(PLAYER_A));
        let for_b = seen_by(&sheet, &player(PLAYER_B));
        assert_eq!(
            for_a["quickFacts"]["otherNames"]["value"],
            json!(["The Old Realm"])
        );
        assert!(for_a["power"]["lawOrder"].get("value").is_some());
        assert!(for_a["quickFacts"].get("dangerLevel").is_none());
        assert!(for_b.get("power").is_none(), "hidden sections are absent");
        assert_eq!(
            for_b["quickFacts"]["dangerLevel"]["value"],
            json!({"key": "high"})
        );
        for seen in [&for_a, &for_b] {
            assert!(seen.get("dm").is_none(), "the DM group is DM-only");
            assert!(!seen.to_string().contains("audience"));
        }
        // List facts come from the projection: B sees the danger level, A doesn't.
        let facts = |viewer: &Viewer| {
            sheet
                .project(viewer, &Audience::AllPlayers, &|_| true)
                .facts()
                .into_iter()
                .map(|fact| (fact.key, fact.value))
                .collect::<Vec<_>>()
        };
        let kingdom = FactValue::Choice(Choice::Key("kingdomNation".to_owned()));
        assert_eq!(
            facts(&player(PLAYER_A)),
            [("quickFacts.regionType".to_owned(), kingdom.clone())]
        );
        assert_eq!(
            facts(&player(PLAYER_B)),
            [
                ("quickFacts.regionType".to_owned(), kingdom),
                (
                    "quickFacts.dangerLevel".to_owned(),
                    FactValue::Choice(Choice::Key("high".to_owned()))
                ),
            ]
        );
    }

    #[test]
    fn a_custom_type_is_kept_and_filters_by_its_value() {
        let sheet = parse(json!({"quickFacts": {"regionType": {"value": {"other": "  Floating  isles "}}}}));
        let seen = sheet.project(&player(PLAYER_A), &Audience::AllPlayers, &|_| true);
        assert_eq!(
            seen.filter_value("type"),
            Some(FactValue::Choice(Choice::Other("Floating isles".to_owned())))
        );
        assert_eq!(seen.filter_value("status"), None, "regions have no status");
    }

    #[test]
    fn parse_errors_name_the_field() {
        let field_error = |value: Value| match Sheet::parse(PageKind::Region, value) {
            Err(SheetInputError::Field(SheetError { group, field, error })) => (group, field, error),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            field_error(json!({"quickFacts": {"dangerLevel": {"value": {"other": "apocalyptic"}}}})),
            ("quickFacts", "dangerLevel", FieldError::UnknownOption)
        );
        assert_eq!(
            field_error(json!({"quickFacts": {"regionType": {"value": {"key": "other"}}}})),
            ("quickFacts", "regionType", FieldError::UnknownOption)
        );
        assert_eq!(
            field_error(json!({"quickFacts": {"pronunciation": {"value": "x".repeat(101)}}})),
            ("quickFacts", "pronunciation", FieldError::InvalidText)
        );
        assert_eq!(
            field_error(json!({"quickFacts": {"founded": {"value": {"sortKey": 0, "display": "  "}}}})),
            ("quickFacts", "founded", FieldError::InvalidDate)
        );
        let too_many: Vec<String> = (0..51).map(|n| format!("name {n}")).collect();
        assert_eq!(
            field_error(json!({"quickFacts": {"otherNames": {"value": too_many}}})),
            ("quickFacts", "otherNames", FieldError::InvalidList)
        );
        match Sheet::parse(
            PageKind::Region,
            json!({"economyTravel": {"travelRoutes": {"value": {"type": "doc", "content": [{"type": "script"}]}}}}),
        ) {
            Err(SheetInputError::RichText { group, field, .. }) => {
                assert_eq!((group, field), ("economyTravel", "travelRoutes"));
            }
            other => panic!("{other:?}"),
        }
        // Relation-backed fields have no storage in the sheet.
        assert!(matches!(
            Sheet::parse(
                PageKind::Region,
                json!({"quickFacts": {"capital": {"value": "Frostgate"}}})
            ),
            Err(SheetInputError::Shape { .. })
        ));
    }
}

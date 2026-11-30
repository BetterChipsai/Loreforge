//! Site (SPEC §6.3): settlements, buildings, adventure sites and landmarks.
//!
//! "Located in" is the page's parent (ADR-083) and the overview is the page body, so neither is a
//! field. The site type's group picks the editor's default tabs (the web module's
//! `primaryGroups`); the other groups sit under "More prompts" and stay visible to players, so the
//! type hides nothing and Site declares no conditions.

use crate::fields::OptionGroup;
use crate::pages::PageKind;
use crate::relations::{Endpoints, RelationField, RelationKind, Side};
use crate::sheets::{ListFact, SheetSpec};
use crate::{section, sheet};

/// Site types, grouped (SPEC §6.3). The group decides which section groups the editor shows by
/// default; the rest sit under "More prompts".
pub const SITE_TYPE_GROUPS: &[OptionGroup] = &[
    OptionGroup {
        key: "settlement",
        options: &[
            "camp",
            "caravan",
            "hamlet",
            "village",
            "town",
            "city",
            "metropolis",
            "capital",
            "district",
            "outpost",
            "tradePost",
            "fortress",
        ],
    },
    OptionGroup {
        key: "structure",
        options: &[
            "castle",
            "tower",
            "palace",
            "manor",
            "temple",
            "monastery",
            "tavern",
            "shop",
            "market",
            "guildhall",
            "library",
            "prison",
            "harbor",
            "bridge",
            "monument",
            "street",
            "room",
            "otherStructure",
        ],
    },
    OptionGroup {
        key: "adventureSite",
        options: &[
            "dungeon",
            "cave",
            "ruin",
            "lair",
            "tomb",
            "mine",
            "portal",
            "battlefield",
        ],
    },
    OptionGroup {
        key: "landmark",
        options: &["naturalLandmark", "magicalSite", "otherLandmark"],
    },
];

/// Every site type, in the order of [`SITE_TYPE_GROUPS`].
pub const SITE_TYPES: &[&str] = &[
    "camp",
    "caravan",
    "hamlet",
    "village",
    "town",
    "city",
    "metropolis",
    "capital",
    "district",
    "outpost",
    "tradePost",
    "fortress",
    "castle",
    "tower",
    "palace",
    "manor",
    "temple",
    "monastery",
    "tavern",
    "shop",
    "market",
    "guildhall",
    "library",
    "prison",
    "harbor",
    "bridge",
    "monument",
    "street",
    "room",
    "otherStructure",
    "dungeon",
    "cave",
    "ruin",
    "lair",
    "tomb",
    "mine",
    "portal",
    "battlefield",
    "naturalLandmark",
    "magicalSite",
    "otherLandmark",
];

/// Current status (SPEC §6.3); "Other" takes a free value.
pub const SITE_STATUSES: &[&str] = &[
    "thriving",
    "stable",
    "declining",
    "besieged",
    "occupied",
    "abandoned",
    "ruined",
    "destroyed",
    "hidden",
    "unknown",
];

/// Services available (SPEC §6.3). SPEC's "other" is a free value, not a key.
pub const SITE_SERVICES: &[&str] = &[
    "inn",
    "tavern",
    "temple",
    "healer",
    "smith",
    "generalStore",
    "market",
    "stables",
    "moneylender",
    "library",
    "magicShop",
    "guildOffice",
    "shipyard",
];

/// Danger level (SPEC §6.3): a closed scale, so no "Other".
pub const DANGER_LEVELS: &[&str] = &["safe", "low", "moderate", "high", "deadly"];

/// How far the party has explored the site, as they know it (SPEC §6.3): a closed scale.
pub const EXPLORATION_STATUSES: &[&str] = &["unknown", "rumored", "visited", "cleared"];

section! {
    /// Quick facts (the infobox). Ruler or owner, ruling organization, founder, notable NPCs and
    /// factions present are relation-backed fields ([`SiteSheet::RELATION_FIELDS`]).
    pub struct SiteQuickFacts {
        site_type "siteType": Grouped(SITE_TYPES, SITE_TYPE_GROUPS),
        other_names "otherNames": List,
        pronunciation "pronunciation": Text(100),
        current_status "currentStatus": Select(SITE_STATUSES),
        population "population": Text(100),
        demonym "demonym": Text(100),
        size "size": Text(100),
        founded "founded": WorldDate,
        destroyed "destroyed": WorldDate,
        government_type "governmentType": Text(100),
        services "services": Tags(SITE_SERVICES),
        danger_level "dangerLevel": Fixed(DANGER_LEVELS),
        level_range "levelRange": Text(40),
        exploration_status "explorationStatus": Fixed(EXPLORATION_STATUSES),
        main_map "mainMap": Maps,
    }
}

section! {
    /// Prompts for every site (the overview is the page body).
    pub struct SiteCommon {
        sensory_impressions "sensoryImpressions": RichText,
        architecture "architecture": RichText,
        history "history": RichText,
        reputation "reputation": RichText,
        rumors_hooks "rumorsHooks": RichText,
    }
}

section! {
    /// Settlement prompts.
    pub struct SiteSettlement {
        demographics "demographics": RichText,
        government "government": RichText,
        defenses "defenses": RichText,
        industry_trade "industryTrade": RichText,
        infrastructure "infrastructure": RichText,
        districts "districts": RichText,
        assets "assets": RichText,
        guilds_factions "guildsFactions": RichText,
        points_of_interest "pointsOfInterest": RichText,
        geography "geography": RichText,
        natural_resources "naturalResources": RichText,
    }
}

section! {
    /// Structure prompts. Prompts that the adventure site group repeats carry their group's name,
    /// because field keys are unique across a sheet.
    pub struct SiteStructure {
        purpose "purpose": RichText,
        layout "layout": RichText,
        structure_entries "structureEntries": RichText,
        structure_denizens "structureDenizens": RichText,
        contents "contents": RichText,
        valuables "valuables": RichText,
        structure_hazards "structureHazards": RichText,
        structure_properties "structureProperties": RichText,
        alterations "alterations": RichText,
    }
}

section! {
    /// Adventure site prompts.
    pub struct SiteAdventureSite {
        origin "origin": RichText,
        adventure_entries "adventureEntries": RichText,
        adventure_denizens "adventureDenizens": RichText,
        encounters "encounters": RichText,
        adventure_hazards "adventureHazards": RichText,
        treasure "treasure": RichText,
        adventure_properties "adventureProperties": RichText,
    }
}

section! {
    /// DM (always DM-only): secrets, notes.
    dm pub struct SiteDm {
        secrets "secrets": RichText,
        dm_notes "dmNotes": RichText,
    }
}

sheet! {
    /// The site sheet (SPEC §6.3).
    pub struct SiteSheet {
        quick_facts "quickFacts": SiteQuickFacts,
        common "common": SiteCommon,
        settlement "settlement": SiteSettlement,
        structure "structure": SiteStructure,
        adventure_site "adventureSite": SiteAdventureSite,
        dm "dm": SiteDm,
    }
}

// The page at the other end of a relation-backed field: a person, or a group (generic pages stand
// in for organizations and factions, ADR-023).
const CHARACTERS: Endpoints = Endpoints::Only(&[PageKind::Character]);
const GROUPS: Endpoints = Endpoints::Only(&[PageKind::Generic]);
const PEOPLE_AND_GROUPS: Endpoints = Endpoints::Only(&[PageKind::Character, PageKind::Generic]);

impl SheetSpec for SiteSheet {
    const LIST_FACTS: &'static [ListFact] = &[
        ListFact {
            group: "quickFacts",
            field: "siteType",
            filter: Some("type"),
        },
        ListFact {
            group: "quickFacts",
            field: "currentStatus",
            filter: Some("status"),
        },
    ];

    /// ADR-023: the site is the target of every one of them, and none has a limit per target.
    const RELATION_FIELDS: &'static [RelationField] = &[
        RelationField {
            key: "rulerOwner",
            group: "quickFacts",
            after: Some("size"),
            kinds: &[RelationKind::Rules, RelationKind::Owns],
            side: Side::Target,
            max: None,
            other: CHARACTERS,
        },
        RelationField {
            key: "rulingOrganization",
            group: "quickFacts",
            after: Some("size"),
            kinds: &[RelationKind::Rules],
            side: Side::Target,
            max: None,
            other: GROUPS,
        },
        RelationField {
            key: "founder",
            group: "quickFacts",
            after: Some("founded"),
            kinds: &[RelationKind::Founded],
            side: Side::Target,
            max: None,
            other: PEOPLE_AND_GROUPS,
        },
        RelationField {
            key: "notableNpcs",
            group: "quickFacts",
            after: Some("services"),
            kinds: &[RelationKind::NotableAt],
            side: Side::Target,
            max: None,
            other: CHARACTERS,
        },
        RelationField {
            key: "factionsPresent",
            group: "quickFacts",
            after: Some("services"),
            kinds: &[RelationKind::PresentAt],
            side: Side::Target,
            max: None,
            other: GROUPS,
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
    use crate::sheets::SheetError;
    use crate::viewer::Viewer;

    const PLAYER_A: Uuid = Uuid::from_u128(0xA);
    const PLAYER_B: Uuid = Uuid::from_u128(0xB);

    fn player(id: Uuid) -> Viewer {
        Viewer::new(id, Role::Player)
    }

    fn dm() -> Viewer {
        Viewer::new(Uuid::from_u128(0xD), Role::Dm)
    }

    fn only(id: Uuid) -> Value {
        json!({"kind": "players", "players": [id]})
    }

    fn rich(text: &str) -> Value {
        json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]})
    }

    fn parse(value: Value) -> Sheet {
        Sheet::parse(PageKind::Site, value).unwrap()
    }

    fn seen(sheet: &Sheet, viewer: Uuid) -> Value {
        serde_json::to_value(sheet.project(&player(viewer), &Audience::AllPlayers, &|_| true)).unwrap()
    }

    fn quick_fact(key: &str) -> &'static crate::fields::FieldMeta {
        SiteSheet::GROUPS[0].field(key).unwrap().1
    }

    #[test]
    fn the_flat_site_types_follow_the_groups() {
        let flat: Vec<&str> = SITE_TYPE_GROUPS
            .iter()
            .flat_map(|group| group.options.iter().copied())
            .collect();
        assert_eq!(flat, SITE_TYPES);
        let groups: Vec<&str> = SITE_TYPE_GROUPS.iter().map(|group| group.key).collect();
        assert_eq!(groups, ["settlement", "structure", "adventureSite", "landmark"]);
    }

    #[test]
    fn option_lists_have_no_duplicates_and_leave_other_to_the_custom_choice() {
        for (name, options) in [
            ("SITE_TYPES", SITE_TYPES),
            ("SITE_STATUSES", SITE_STATUSES),
            ("SITE_SERVICES", SITE_SERVICES),
            ("DANGER_LEVELS", DANGER_LEVELS),
            ("EXPLORATION_STATUSES", EXPLORATION_STATUSES),
        ] {
            let unique: BTreeSet<&str> = options.iter().copied().collect();
            assert_eq!(unique.len(), options.len(), "{name} lists a key twice");
            assert!(
                !options.contains(&"other"),
                "{name}: \"Other\" is the custom choice, not a key"
            );
        }
        // The curated lists that SPEC ends with "other" take free values; the closed scales don't.
        assert!(quick_fact("siteType").custom);
        assert!(quick_fact("currentStatus").custom);
        assert!(quick_fact("services").custom);
        assert!(!quick_fact("dangerLevel").custom);
        assert!(!quick_fact("explorationStatus").custom);
        assert_eq!(quick_fact("siteType").options, SITE_TYPES);
        assert_eq!(quick_fact("siteType").option_groups, SITE_TYPE_GROUPS);
        assert_eq!(quick_fact("services").ty, FieldType::MultiSelect);
        assert_eq!(quick_fact("founded").ty, FieldType::Date);
        assert_eq!(quick_fact("destroyed").ty, FieldType::Date);
        assert_eq!(quick_fact("otherNames").ty, FieldType::List);
    }

    #[test]
    fn the_groups_follow_the_brief() {
        let groups: Vec<&str> = SiteSheet::GROUPS.iter().map(|group| group.key).collect();
        assert_eq!(
            groups,
            [
                "quickFacts",
                "common",
                "settlement",
                "structure",
                "adventureSite",
                "dm"
            ]
        );
        // Every prompt of the section groups is its own rich-text field.
        for group in &SiteSheet::GROUPS[1..] {
            for field in group.fields {
                assert_eq!(field.ty, FieldType::RichText, "{}.{}", group.key, field.key);
            }
        }
        let dm_group = SiteSheet::GROUPS.last().unwrap();
        assert!(dm_group.dm_only);
        assert!(dm_group.field("secrets").is_some() && dm_group.field("dmNotes").is_some());
        // SPEC §6.3 makes no field DM-only by default: only the DM group is.
        assert!(
            SiteSheet::GROUPS
                .iter()
                .flat_map(|group| group.fields)
                .all(|field| field.default_audience == DefaultAudience::Inherit)
        );
    }

    #[test]
    fn the_site_type_hides_nothing() {
        assert!(SiteSheet::CONDITIONS.is_empty());
        let prompts = json!({
            "settlement": {"government": {"value": rich("a council of millers")}},
            "structure": {"purpose": {"value": rich("a toll house")}},
            "adventureSite": {"origin": {"value": rich("a collapsed mine")}},
        });
        // Whatever the type, and even when the type is hidden from a player (B here), every
        // group stays open: the type only picks the editor's default tabs.
        for site_type in [
            Some(json!({"key": "village"})),
            Some(json!({"key": "dungeon"})),
            Some(json!({"other": "a floating isle"})),
            None,
        ] {
            let mut input = prompts.clone();
            if let Some(site_type) = site_type {
                input["quickFacts"] = json!({"siteType": {"value": site_type, "audience": only(PLAYER_A)}});
            }
            let sheet = parse(input);
            for viewer in [PLAYER_A, PLAYER_B] {
                let view = seen(&sheet, viewer);
                for group in ["settlement", "structure", "adventureSite"] {
                    assert!(view[group].is_object(), "{group} hidden from {viewer}");
                }
            }
            assert!(sheet.relation_gates().is_empty());
        }
    }

    #[test]
    fn relation_fields_follow_the_decision_table_and_the_catalogue() {
        let expected: [(&str, &[RelationKind], &[PageKind]); 5] = [
            (
                "rulerOwner",
                &[RelationKind::Rules, RelationKind::Owns],
                &[PageKind::Character],
            ),
            ("rulingOrganization", &[RelationKind::Rules], &[PageKind::Generic]),
            (
                "founder",
                &[RelationKind::Founded],
                &[PageKind::Character, PageKind::Generic],
            ),
            ("notableNpcs", &[RelationKind::NotableAt], &[PageKind::Character]),
            (
                "factionsPresent",
                &[RelationKind::PresentAt],
                &[PageKind::Generic],
            ),
        ];
        assert_eq!(SiteSheet::RELATION_FIELDS.len(), expected.len());
        for (field, (key, kinds, other)) in SiteSheet::RELATION_FIELDS.iter().zip(expected) {
            assert_eq!(field.key, key);
            assert_eq!(field.group, "quickFacts", "{key}");
            assert_eq!(field.kinds, kinds, "{key}");
            assert_eq!(field.side, Side::Target, "{key}");
            assert_eq!(field.other, Endpoints::Only(other), "{key}");
            let after = field.after.unwrap();
            assert!(
                SiteSheet::GROUPS[0].field(after).is_some(),
                "{key} sits after a stored quick fact"
            );
            for kind in kinds {
                let catalogue = kind.meta();
                assert!(catalogue.targets.allows(PageKind::Site), "{key}: {kind:?}");
                assert!(
                    other.iter().all(|end| catalogue.sources.allows(*end)),
                    "{key}: {kind:?} can't start at {other:?}"
                );
                assert_eq!(field.max, catalogue.target_max, "{key}: {kind:?} limit");
            }
        }
        // Without narrowing, founder is exactly what the catalogue allows at the other end.
        assert_eq!(
            RelationKind::Founded.meta().sources,
            Endpoints::Only(&[PageKind::Character, PageKind::Generic])
        );
    }

    #[test]
    fn the_quick_facts_section_gates_every_relation_backed_field() {
        let sheet =
            parse(json!({"quickFacts": {"audience": only(PLAYER_A), "size": {"value": "a few streets"}}}));
        let gates = sheet.relation_gates();
        let kinds: BTreeSet<RelationKind> = gates.iter().map(|gate| gate.kind).collect();
        assert_eq!(
            kinds,
            BTreeSet::from([
                RelationKind::Rules,
                RelationKind::Owns,
                RelationKind::Founded,
                RelationKind::NotableAt,
                RelationKind::PresentAt,
            ])
        );
        for gate in &gates {
            assert_eq!(gate.side, Side::Target);
            assert_eq!(gate.audience, Audience::players([PLAYER_A]));
        }
        // A field's own audience doesn't gate relations (only the section does), and other
        // sections hold no relation fields.
        let narrowed_elsewhere = parse(json!({
            "quickFacts": {"size": {"value": "a few streets", "audience": {"kind": "dm"}}},
            "settlement": {"audience": {"kind": "dm"}, "government": {"value": rich("none")}},
        }));
        assert!(narrowed_elsewhere.relation_gates().is_empty());
    }

    #[test]
    fn players_see_their_slots_and_hidden_reads_as_empty() {
        let full = parse(json!({
            "quickFacts": {
                "siteType": {"value": {"key": "town"}},
                "population": {"value": "about 4,000", "audience": only(PLAYER_B)},
            },
            "settlement": {"audience": only(PLAYER_A), "government": {"value": rich("a council of millers")}},
            "dm": {
                "secrets": {"value": rich("the mayor is a changeling")},
                "dmNotes": {"value": rich("prices double at night")},
            },
        }));
        let for_a = seen(&full, PLAYER_A);
        let for_b = seen(&full, PLAYER_B);
        assert!(for_a.get("dm").is_none() && for_b.get("dm").is_none());
        assert!(!for_a.to_string().contains("audience"));
        assert!(!for_b.to_string().contains("audience"));
        // What each player sees is exactly the sheet without what they may not see.
        let a_only = parse(json!({
            "quickFacts": {"siteType": {"value": {"key": "town"}}},
            "settlement": {"government": {"value": rich("a council of millers")}},
        }));
        let b_only = parse(json!({"quickFacts": {
            "siteType": {"value": {"key": "town"}},
            "population": {"value": "about 4,000"},
        }}));
        assert_eq!(for_a, seen(&a_only, PLAYER_A));
        assert_eq!(for_b, seen(&b_only, PLAYER_B));
        // The DM receives the stored sheet.
        assert_eq!(full.project(&dm(), &Audience::AllPlayers, &|_| true), full);
    }

    #[test]
    fn input_errors_name_the_field() {
        let field_error = |input: Value| match Sheet::parse(PageKind::Site, input) {
            Err(SheetInputError::Field(SheetError { group, field, error })) => (group, field, error),
            other => panic!("{other:?}"),
        };
        let cases = [
            (
                json!({"quickFacts": {"siteType": {"value": {"key": "spaceport"}}}}),
                "siteType",
                FieldError::UnknownOption,
            ),
            (
                json!({"quickFacts": {"services": {"value": [{"key": "inn"}, {"key": "bank"}]}}}),
                "services",
                FieldError::UnknownOption,
            ),
            (
                json!({"quickFacts": {"dangerLevel": {"value": {"other": "apocalyptic"}}}}),
                "dangerLevel",
                FieldError::UnknownOption,
            ),
            (
                json!({"quickFacts": {"explorationStatus": {"value": {"key": "mapped"}}}}),
                "explorationStatus",
                FieldError::UnknownOption,
            ),
            (
                json!({"quickFacts": {"levelRange": {"value": "x".repeat(41)}}}),
                "levelRange",
                FieldError::InvalidText,
            ),
            (
                json!({"quickFacts": {"founded": {"value": {"sortKey": 0, "display": " "}}}}),
                "founded",
                FieldError::InvalidDate,
            ),
        ];
        for (input, field, error) in cases {
            assert_eq!(field_error(input), ("quickFacts", field, error));
        }
        let script = json!({"structure": {"structureHazards": {"value": {"type": "doc", "content": [{"type": "script"}]}}}});
        match Sheet::parse(PageKind::Site, script) {
            Err(SheetInputError::RichText { group, field, .. }) => {
                assert_eq!((group, field), ("structure", "structureHazards"));
            }
            other => panic!("{other:?}"),
        }
        for shape in [
            json!({"quickFacts": {"harbourMaster": {"value": "Old Wen"}}}),
            json!({"quickFacts": {"rulerOwner": {"value": "relation fields have no storage"}}}),
            json!({"dm": {"audience": {"kind": "allPlayers"}}}),
        ] {
            assert!(matches!(
                Sheet::parse(PageKind::Site, shape),
                Err(SheetInputError::Shape { .. })
            ));
        }
        // Free values where SPEC says "other".
        let free = parse(json!({"quickFacts": {
            "siteType": {"value": {"other": "a floating isle"}},
            "currentStatus": {"value": {"other": "cursed"}},
            "services": {"value": [{"key": "inn"}, {"other": "bathhouse"}, {"key": "inn"}]},
        }}));
        let Sheet::Site(site) = free else { panic!("a site") };
        assert_eq!(
            site.quick_facts.services.value,
            Some(vec![
                Choice::Key("inn".to_owned()),
                Choice::Other("bathhouse".to_owned())
            ])
        );
    }

    #[test]
    fn list_facts_answer_the_type_and_status_filters() {
        let sheet = parse(json!({"quickFacts": {
            "siteType": {"value": {"key": "ruin"}},
            "currentStatus": {"value": {"key": "abandoned"}, "audience": only(PLAYER_A)},
        }}));
        let for_b = sheet.project(&player(PLAYER_B), &Audience::AllPlayers, &|_| true);
        assert_eq!(
            for_b.filter_value("type"),
            Some(FactValue::Choice(Choice::Key("ruin".to_owned())))
        );
        assert_eq!(for_b.filter_value("status"), None);
        let for_a = sheet.project(&player(PLAYER_A), &Audience::AllPlayers, &|_| true);
        assert_eq!(
            for_a.filter_value("status"),
            Some(FactValue::Choice(Choice::Key("abandoned".to_owned())))
        );
    }
}

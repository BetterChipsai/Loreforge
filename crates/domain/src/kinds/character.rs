//! Character (SPEC §6.1): who someone is, what they look like, how they think and whom they are
//! bound to. The infobox (quick facts) comes first, then the naming and the prompts by group; the
//! Divine group only opens for deities and the player account only for player characters
//! (ADR-077). "Relationships" is the shared relations panel and "Overview" is the page body, so
//! neither is a group here.

use crate::pages::PageKind;
use crate::relations::{Endpoints, RelationField, RelationKind, Side};
use crate::sheets::{Condition, ListFact, SheetSpec};
use crate::{section, sheet};

/// Character types (SPEC §6.1 quick facts). "Deity" opens the Divine section and "player
/// character" the player account; "Other" takes a free value.
pub const CHARACTER_TYPES: &[&str] = &["npc", "playerCharacter", "deity", "creature", "sentientObject"];

/// Life status (SPEC §6.1); "Other" takes a free value.
pub const STATUSES: &[&str] = &["alive", "dead", "undead", "missing", "unknown"];

/// D&D-style alignments offered as suggestions (SPEC §6.1: "text with D&D-style suggestions");
/// "Other" takes any other wording.
pub const ALIGNMENTS: &[&str] = &[
    "lawfulGood",
    "neutralGood",
    "chaoticGood",
    "lawfulNeutral",
    "neutral",
    "chaoticNeutral",
    "lawfulEvil",
    "neutralEvil",
    "chaoticEvil",
    "unaligned",
];

/// Curated personality traits (SPEC §6.1: "ship ~150 curated traits"), by key; labels live in the
/// locale files. The DM can add traits of their own.
pub const TRAITS: &[&str] = &[
    "absentMinded",
    "adventurous",
    "affectionate",
    "aggressive",
    "aloof",
    "ambitious",
    "analytical",
    "anxious",
    "apathetic",
    "arrogant",
    "bitter",
    "blunt",
    "boastful",
    "brave",
    "calm",
    "carefree",
    "cautious",
    "charismatic",
    "charming",
    "cheerful",
    "cold",
    "compassionate",
    "competitive",
    "condescending",
    "confident",
    "conscientious",
    "considerate",
    "courteous",
    "cowardly",
    "creative",
    "cruel",
    "cunning",
    "curious",
    "cynical",
    "deceitful",
    "determined",
    "devout",
    "diligent",
    "diplomatic",
    "disciplined",
    "dishonest",
    "domineering",
    "dramatic",
    "dreamy",
    "eccentric",
    "empathetic",
    "energetic",
    "enigmatic",
    "envious",
    "extroverted",
    "fair",
    "fanatical",
    "foolish",
    "forgiving",
    "formal",
    "friendly",
    "frugal",
    "funny",
    "generous",
    "gentle",
    "gluttonous",
    "gossipy",
    "grateful",
    "greedy",
    "grumpy",
    "gullible",
    "helpful",
    "honest",
    "honorable",
    "hotHeaded",
    "humble",
    "hypocritical",
    "idealistic",
    "imaginative",
    "impatient",
    "impulsive",
    "indecisive",
    "independent",
    "insecure",
    "introverted",
    "irresponsible",
    "jealous",
    "kind",
    "laconic",
    "lazy",
    "loyal",
    "manipulative",
    "melancholic",
    "merciful",
    "mischievous",
    "moody",
    "naive",
    "nostalgic",
    "obedient",
    "observant",
    "obsessive",
    "openMinded",
    "optimistic",
    "organized",
    "overconfident",
    "passionate",
    "patient",
    "pessimistic",
    "petty",
    "playful",
    "possessive",
    "pragmatic",
    "prejudiced",
    "principled",
    "protective",
    "proud",
    "quarrelsome",
    "rebellious",
    "reckless",
    "resentful",
    "reserved",
    "resilient",
    "resourceful",
    "responsible",
    "restless",
    "rude",
    "ruthless",
    "sarcastic",
    "secretive",
    "selfish",
    "selfless",
    "sensitive",
    "serious",
    "shy",
    "skeptical",
    "solitary",
    "spiteful",
    "spontaneous",
    "stingy",
    "stoic",
    "stubborn",
    "studious",
    "superstitious",
    "suspicious",
    "tactless",
    "talkative",
    "tolerant",
    "traditional",
    "treacherous",
    "trustworthy",
    "unpredictable",
    "vain",
    "vengeful",
    "violent",
    "warm",
    "whimsical",
    "wise",
    "withdrawn",
    "witty",
];

section! {
    /// Quick facts (the infobox). Species, birth and death places, whereabouts and affiliations
    /// are relation-backed fields placed among these (see `RELATION_FIELDS`).
    pub struct CharacterQuickFacts {
        character_type "characterType": Select(CHARACTER_TYPES),
        status "status": Select(STATUSES),
        /// Only for player characters (a field condition): who plays them. Kept third so the leak
        /// canary's audience rotation plants it DM-only: the canary plants the type that opens
        /// Divine (deity), which closes this field, and its rule doesn't read the type's value.
        player_account "playerAccount": Account,
        /// A species without a page of its own (the `species` relation links one that has).
        species_text "speciesText": Text,
        ethnicity "ethnicity": Text,
        sex "sex": Text,
        gender "gender": Text,
        pronouns "pronouns": Text,
        age "age": Text,
        date_of_birth "dateOfBirth": WorldDate,
        date_of_death "dateOfDeath": WorldDate,
        circumstances_of_death "circumstancesOfDeath": Text,
        occupation "occupation": Text,
        level "level": Text,
        alignment "alignment": Select(ALIGNMENTS),
        titles "titles": List,
        languages "languages": List,
        height "height": Text,
        weight "weight": Text,
        build "build": Text,
        eyes "eyes": Text,
        hair "hair": Text,
        skin "skin": Text,
        distinguishing_marks "distinguishingMarks": Text,
    }
}

section! {
    /// Naming (SPEC §6.1 "Naming & header"). The display title is the page title.
    pub struct CharacterNaming {
        honorific "honorific": Text,
        given_name "givenName": Text,
        middle_names "middleNames": Text,
        family_name "familyName": Text,
        birth_name "birthName": Text,
        suffix "suffix": Text,
        epithet "epithet": Text,
        other_names "otherNames": List,
        pronunciation "pronunciation": Text,
        epigraph "epigraph": LongText,
    }
}

section! {
    /// Appearance.
    pub struct CharacterAppearance {
        physical_condition "physicalCondition": RichText,
        body_features "bodyFeatures": RichText,
        facial_features "facialFeatures": RichText,
        identifying_characteristics "identifyingCharacteristics": RichText,
        physical_quirks "physicalQuirks": RichText,
        special_abilities "specialAbilities": RichText,
        apparel "apparel": RichText,
        specialized_equipment "specializedEquipment": RichText,
    }
}

section! {
    /// Personality, with a traits tag list (curated keys or the DM's own).
    pub struct CharacterPersonality {
        traits "traits": Tags(TRAITS),
        motivation "motivation": RichText,
        savvies_ineptitudes "savviesIneptitudes": RichText,
        likes_dislikes "likesDislikes": RichText,
        virtues "virtues": RichText,
        vices "vices": RichText,
        quirks "quirks": RichText,
        hygiene "hygiene": RichText,
    }
}

section! {
    /// Mind and history.
    pub struct CharacterMindHistory {
        personal_history "personalHistory": RichText,
        education "education": RichText,
        employment "employment": RichText,
        accomplishments "accomplishments": RichText,
        failures "failures": RichText,
        mental_trauma "mentalTrauma": RichText,
        intellectual_characteristics "intellectualCharacteristics": RichText,
        morality "morality": RichText,
        taboos "taboos": RichText,
        gender_identity "genderIdentity": RichText,
        sexuality "sexuality": RichText,
    }
}

section! {
    /// Social life.
    pub struct CharacterSocial {
        reign "reign": RichText,
        contacts "contacts": RichText,
        family_ties "familyTies": RichText,
        religious_views "religiousViews": RichText,
        social_aptitude "socialAptitude": RichText,
        mannerisms "mannerisms": RichText,
        hobbies "hobbies": RichText,
        speech "speech": RichText,
        wealth "wealth": RichText,
    }
}

section! {
    /// Divine (only when the character type is deity). Worshippers are relation-backed.
    pub struct CharacterDivine {
        divine_domains "divineDomains": RichText,
        artifacts "artifacts": RichText,
        holy_books "holyBooks": RichText,
        symbols "symbols": RichText,
        tenets "tenets": RichText,
        holidays "holidays": RichText,
        divine_goals "divineGoals": RichText,
    }
}

section! {
    /// Possessions and abilities (free text; statblocks are SPEC §13).
    pub struct CharacterPossessions {
        notable_items "notableItems": RichText,
        spells_powers "spellsPowers": RichText,
        skills_stats "skillsStats": RichText,
    }
}

section! {
    /// DM (always DM-only): roleplaying notes, secrets and plot hooks, notes.
    dm pub struct CharacterDm {
        roleplaying "roleplaying": RichText,
        secrets "secrets": RichText,
        dm_notes "dmNotes": RichText,
    }
}

sheet! {
    /// The character sheet (SPEC §6.1).
    pub struct CharacterSheet {
        quick_facts "quickFacts": CharacterQuickFacts,
        naming "naming": CharacterNaming,
        appearance "appearance": CharacterAppearance,
        personality "personality": CharacterPersonality,
        mind_history "mindHistory": CharacterMindHistory,
        social "social": CharacterSocial,
        divine "divine": CharacterDivine,
        possessions "possessions": CharacterPossessions,
        dm "dm": CharacterDm,
    }
}

const PLACES: Endpoints = Endpoints::Only(&[PageKind::Region, PageKind::Site]);

impl SheetSpec for CharacterSheet {
    // The Divine condition comes first: the leak canary plants the first condition's value.
    const CONDITIONS: &'static [Condition] = &[
        Condition {
            group: "divine",
            field: None,
            when: ("quickFacts", "characterType"),
            equals: "deity",
        },
        Condition {
            group: "quickFacts",
            field: Some("playerAccount"),
            when: ("quickFacts", "characterType"),
            equals: "playerCharacter",
        },
    ];

    const LIST_FACTS: &'static [ListFact] = &[
        ListFact {
            group: "quickFacts",
            field: "characterType",
            filter: Some("type"),
        },
        ListFact {
            group: "quickFacts",
            field: "status",
            filter: Some("status"),
        },
    ];

    /// ADR-023's Character rows: limits mirror the catalogue, other ends are the catalogue's.
    const RELATION_FIELDS: &'static [RelationField] = &[
        RelationField {
            key: "species",
            group: "quickFacts",
            after: Some("playerAccount"),
            kinds: &[RelationKind::OfSpecies],
            side: Side::Source,
            max: None,
            other: Endpoints::Only(&[PageKind::Generic]),
        },
        RelationField {
            key: "placeOfBirth",
            group: "quickFacts",
            after: Some("dateOfBirth"),
            kinds: &[RelationKind::BornIn],
            side: Side::Source,
            max: Some(1),
            other: PLACES,
        },
        RelationField {
            key: "placeOfDeath",
            group: "quickFacts",
            after: Some("dateOfDeath"),
            kinds: &[RelationKind::DiedIn],
            side: Side::Source,
            max: Some(1),
            other: PLACES,
        },
        RelationField {
            key: "currentLocation",
            group: "quickFacts",
            after: Some("circumstancesOfDeath"),
            kinds: &[RelationKind::CurrentlyAt],
            side: Side::Source,
            max: Some(1),
            other: PLACES,
        },
        RelationField {
            key: "residence",
            group: "quickFacts",
            after: Some("circumstancesOfDeath"),
            kinds: &[RelationKind::ResidesIn],
            side: Side::Source,
            max: None,
            other: PLACES,
        },
        RelationField {
            key: "affiliations",
            group: "quickFacts",
            after: Some("titles"),
            kinds: &[RelationKind::MemberOf, RelationKind::LeaderOf],
            side: Side::Source,
            max: None,
            other: Endpoints::Only(&[PageKind::Generic]),
        },
        RelationField {
            key: "worshippers",
            group: "divine",
            after: Some("divineGoals"),
            kinds: &[RelationKind::Worships],
            side: Side::Target,
            max: None,
            other: Endpoints::Only(&[PageKind::Character, PageKind::Generic]),
        },
    ];
}

impl CharacterSheet {
    /// Whether the character's type is "deity" (the target rule of `worships`).
    pub fn is_deity(&self) -> bool {
        self.quick_facts
            .character_type
            .value
            .as_ref()
            .and_then(|choice| choice.key())
            == Some("deity")
    }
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
    use crate::fields::{DefaultAudience, FieldError, FieldType, SheetSections};
    use crate::kinds::{Sheet, SheetInputError};
    use crate::relations::RelationKindMeta;
    use crate::sheets::{self, RelationGate, SheetError};
    use crate::viewer::Viewer;

    const PLAYER_A: Uuid = Uuid::from_u128(0xA);
    const PLAYER_B: Uuid = Uuid::from_u128(0xB);

    fn player(id: Uuid) -> Viewer {
        Viewer::new(id, Role::Player)
    }

    fn dm() -> Viewer {
        Viewer::new(Uuid::from_u128(0xD), Role::Dm)
    }

    fn parse(value: Value) -> CharacterSheet {
        match Sheet::parse(PageKind::Character, value).unwrap() {
            Sheet::Character(sheet) => *sheet,
            other => panic!("{other:?}"),
        }
    }

    fn seen_by(sheet: &CharacterSheet, viewer: &Viewer) -> Value {
        serde_json::to_value(sheets::project_sheet(
            sheet,
            viewer,
            &Audience::AllPlayers,
            &|_| true,
        ))
        .unwrap()
    }

    fn doc(text: &str) -> Value {
        json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]})
    }

    fn only(players: &[Uuid]) -> Value {
        json!({"kind": "players", "players": players})
    }

    // ---- option constants ---------------------------------------------------------------------

    #[test]
    fn option_lists_are_unique_camel_case_keys_without_an_other_key() {
        for (name, options) in [
            ("types", CHARACTER_TYPES),
            ("statuses", STATUSES),
            ("alignments", ALIGNMENTS),
            ("traits", TRAITS),
        ] {
            let unique: BTreeSet<&str> = options.iter().copied().collect();
            assert_eq!(unique.len(), options.len(), "{name}: duplicate keys");
            for key in options {
                assert!(
                    key.starts_with(|c: char| c.is_ascii_lowercase())
                        && key.chars().all(|c| c.is_ascii_alphanumeric()),
                    "{name}: {key} isn't a camelCase key"
                );
                // "Other" is the select's custom choice, never a curated key (SPEC §6).
                assert!(!key.to_lowercase().starts_with("other"), "{name}: {key}");
            }
        }
        assert!(
            (140..=170).contains(&TRAITS.len()),
            "about 150 curated traits, not {}",
            TRAITS.len()
        );
        let mut sorted = TRAITS.to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, TRAITS, "traits stay in alphabetical order");
    }

    #[test]
    fn selects_allow_other_values_and_the_metadata_names_the_lists() {
        let field = |group: &str, key: &str| {
            CharacterSheet::GROUPS
                .iter()
                .find(|meta| meta.key == group)
                .and_then(|meta| meta.field(key))
                .map(|(_, meta)| *meta)
                .unwrap()
        };
        for (key, options) in [
            ("characterType", CHARACTER_TYPES),
            ("status", STATUSES),
            ("alignment", ALIGNMENTS),
        ] {
            let meta = field("quickFacts", key);
            assert_eq!(meta.ty, FieldType::Select);
            assert_eq!(meta.options, options);
            assert!(meta.custom, "{key} takes \"Other\"");
        }
        let traits = field("personality", "traits");
        assert_eq!(traits.ty, FieldType::MultiSelect);
        assert_eq!(traits.options, TRAITS);
        assert!(traits.custom, "custom traits are allowed");
        assert_eq!(field("quickFacts", "playerAccount").ty, FieldType::Account);
        assert_eq!(field("quickFacts", "dateOfBirth").ty, FieldType::Date);
        assert_eq!(field("naming", "otherNames").ty, FieldType::List);
    }

    #[test]
    fn the_groups_follow_the_brief() {
        let groups: Vec<&str> = CharacterSheet::GROUPS.iter().map(|group| group.key).collect();
        assert_eq!(
            groups,
            [
                "quickFacts",
                "naming",
                "appearance",
                "personality",
                "mindHistory",
                "social",
                "divine",
                "possessions",
                "dm"
            ]
        );
        // The canary relies on the account being the third slot (see `CharacterQuickFacts`).
        let quick: Vec<&str> = CharacterSheet::GROUPS[0]
            .fields
            .iter()
            .map(|field| field.key)
            .collect();
        assert_eq!(quick[..3], ["characterType", "status", "playerAccount"]);
        let dm_group = CharacterSheet::GROUPS.last().unwrap();
        assert!(dm_group.dm_only);
        let dm_fields: Vec<&str> = dm_group.fields.iter().map(|field| field.key).collect();
        assert_eq!(dm_fields, ["roleplaying", "secrets", "dmNotes"]);
        // The brief makes no character field DM-only by default: secrets live in the DM group.
        for group in CharacterSheet::GROUPS {
            for field in group.fields {
                assert_eq!(field.default_audience, DefaultAudience::Inherit, "{}", field.key);
            }
        }
        // Every prompt group holds rich-text prompts only (plus the traits tags).
        for group in &CharacterSheet::GROUPS[2..8] {
            for field in group.fields.iter().filter(|field| field.key != "traits") {
                assert_eq!(field.ty, FieldType::RichText, "{}.{}", group.key, field.key);
            }
        }
    }

    // ---- conditions ---------------------------------------------------------------------------

    #[test]
    fn the_player_account_is_only_for_player_characters() {
        let sheet_of = |character_type: Value| {
            parse(json!({"quickFacts": {
                "characterType": {"value": character_type},
                "playerAccount": {"value": PLAYER_A},
                "status": {"value": {"key": "alive"}},
            }}))
        };
        let open = sheet_of(json!({"key": "playerCharacter"}));
        for viewer in [player(PLAYER_A), player(PLAYER_B)] {
            let seen = seen_by(&open, &viewer);
            assert_eq!(seen["quickFacts"]["playerAccount"]["value"], json!(PLAYER_A));
        }
        for closed in [
            json!({"key": "npc"}),
            json!({"key": "deity"}),
            json!({"other": "Golem"}),
        ] {
            let sheet = sheet_of(closed.clone());
            for viewer in [player(PLAYER_A), player(PLAYER_B)] {
                let seen = seen_by(&sheet, &viewer);
                assert!(
                    seen["quickFacts"].get("playerAccount").is_none(),
                    "{closed}: the account is hidden from players"
                );
                assert_eq!(seen["quickFacts"]["status"]["value"], json!({"key": "alive"}));
            }
            // The DM keeps it, and a closed condition isn't "still hidden" (no reveal opens it).
            assert_eq!(
                sheets::project_sheet(&sheet, &dm(), &Audience::AllPlayers, &|_| true),
                sheet
            );
            assert!(sheets::hidden_slots(&sheet, &Audience::AllPlayers).is_empty());
        }
        // No type at all: closed too.
        let untyped = parse(json!({"quickFacts": {"playerAccount": {"value": PLAYER_A}}}));
        assert!(seen_by(&untyped, &player(PLAYER_A)).get("quickFacts").is_none());
    }

    #[test]
    fn the_deciding_type_narrows_the_player_account() {
        let sheet = parse(json!({"quickFacts": {
            "characterType": {"value": {"key": "playerCharacter"}, "audience": only(&[PLAYER_A])},
            "playerAccount": {"value": PLAYER_B},
        }}));
        let for_a = seen_by(&sheet, &player(PLAYER_A));
        let for_b = seen_by(&sheet, &player(PLAYER_B));
        assert_eq!(for_a["quickFacts"]["playerAccount"]["value"], json!(PLAYER_B));
        assert!(
            for_b.get("quickFacts").is_none(),
            "B can't see the type, so B can't see who plays the character"
        );
        // "Still hidden" lists the account field as narrowed to A.
        let hidden = sheets::hidden_slots(&sheet, &Audience::AllPlayers);
        let account = hidden
            .iter()
            .find(|slot| slot.slot.field == Some("playerAccount"))
            .unwrap();
        assert_eq!(account.effective, Audience::players([PLAYER_A]));
        // Narrowing the account itself to B leaves nobody but the DM.
        let both = parse(json!({"quickFacts": {
            "characterType": {"value": {"key": "playerCharacter"}, "audience": only(&[PLAYER_A])},
            "playerAccount": {"value": PLAYER_B, "audience": only(&[PLAYER_B])},
        }}));
        for viewer in [player(PLAYER_A), player(PLAYER_B)] {
            assert!(
                seen_by(&both, &viewer)["quickFacts"]
                    .get("playerAccount")
                    .is_none()
            );
        }
    }

    /// Audiences by index: inherit, DM only, A only, B only.
    fn audience(index: usize) -> Option<Value> {
        [
            None,
            Some(json!({"kind": "dm"})),
            Some(only(&[PLAYER_A])),
            Some(only(&[PLAYER_B])),
        ][index]
            .clone()
    }

    fn admits(index: usize, who: Uuid) -> bool {
        match index {
            0 => true,
            2 => who == PLAYER_A,
            3 => who == PLAYER_B,
            _ => false,
        }
    }

    fn slot(value: Value, audience_index: usize) -> Value {
        let mut slot = json!({"value": value});
        if let Some(audience) = audience(audience_index) {
            slot["audience"] = audience;
        }
        slot
    }

    proptest::proptest! {
        /// A player sees who plays the character exactly when the type is "player character" and
        /// the section, the type and the account are all visible to them (ADR-077).
        #[test]
        fn the_account_shows_exactly_when_the_rule_allows(
            choice in proptest::sample::select(vec!["npc", "playerCharacter", "deity", "other"]),
            section in 0..4_usize,
            type_audience in 0..4_usize,
            account_audience in 0..4_usize,
        ) {
            let type_value = if choice == "other" { json!({"other": "Golem"}) } else { json!({"key": choice}) };
            let mut quick_facts = json!({
                "characterType": slot(type_value, type_audience),
                "playerAccount": slot(json!(PLAYER_B), account_audience),
            });
            if let Some(audience) = audience(section) {
                quick_facts["audience"] = audience;
            }
            let sheet = parse(json!({"quickFacts": quick_facts}));
            for who in [PLAYER_A, PLAYER_B] {
                let expected = choice == "playerCharacter"
                    && admits(section, who)
                    && admits(type_audience, who)
                    && admits(account_audience, who);
                let seen = seen_by(&sheet, &player(who));
                proptest::prop_assert_eq!(
                    seen["quickFacts"]["playerAccount"].get("value").is_some(),
                    expected,
                    "{:?}", seen
                );
            }
            proptest::prop_assert_eq!(sheets::project_sheet(&sheet, &dm(), &Audience::AllPlayers, &|_| true), sheet);
        }
    }

    #[test]
    fn divine_opens_for_deities_narrowed_by_the_type() {
        let sheet_of = |character_type: Value| {
            parse(json!({
                "quickFacts": {"characterType": character_type},
                "divine": {"tenets": {"value": doc("mercy before law")}},
            }))
        };
        let open = sheet_of(json!({"value": {"key": "deity"}}));
        assert!(open.is_deity());
        assert!(
            seen_by(&open, &player(PLAYER_B))["divine"]["tenets"]
                .get("value")
                .is_some()
        );
        let closed = sheet_of(json!({"value": {"key": "creature"}}));
        assert!(!closed.is_deity());
        assert!(seen_by(&closed, &player(PLAYER_B)).get("divine").is_none());
        let narrowed = sheet_of(json!({"value": {"key": "deity"}, "audience": only(&[PLAYER_A])}));
        assert!(seen_by(&narrowed, &player(PLAYER_A))["divine"].is_object());
        assert!(seen_by(&narrowed, &player(PLAYER_B)).get("divine").is_none());
    }

    // ---- relation fields ----------------------------------------------------------------------

    /// An ADR-023 row: field, group, relation kinds, the character's side and the limit.
    type Row = (&'static str, &'static str, Vec<RelationKind>, Side, Option<u8>);

    #[test]
    fn relation_fields_are_the_adr_rows_and_match_the_catalogue() {
        let rows: Vec<Row> = CharacterSheet::RELATION_FIELDS
            .iter()
            .map(|field| {
                (
                    field.key,
                    field.group,
                    field.kinds.to_vec(),
                    field.side,
                    field.max,
                )
            })
            .collect();
        use RelationKind as K;
        assert_eq!(
            rows,
            [
                ("species", "quickFacts", vec![K::OfSpecies], Side::Source, None),
                (
                    "placeOfBirth",
                    "quickFacts",
                    vec![K::BornIn],
                    Side::Source,
                    Some(1)
                ),
                (
                    "placeOfDeath",
                    "quickFacts",
                    vec![K::DiedIn],
                    Side::Source,
                    Some(1)
                ),
                (
                    "currentLocation",
                    "quickFacts",
                    vec![K::CurrentlyAt],
                    Side::Source,
                    Some(1)
                ),
                ("residence", "quickFacts", vec![K::ResidesIn], Side::Source, None),
                (
                    "affiliations",
                    "quickFacts",
                    vec![K::MemberOf, K::LeaderOf],
                    Side::Source,
                    None
                ),
                ("worshippers", "divine", vec![K::Worships], Side::Target, None),
            ]
        );
        for field in CharacterSheet::RELATION_FIELDS {
            for kind in field.kinds {
                let meta: &RelationKindMeta = kind.meta();
                let (this_end, other_end, limit) = match field.side {
                    Side::Source => (meta.sources, meta.targets, meta.source_max),
                    Side::Target => (meta.targets, meta.sources, meta.target_max),
                };
                assert!(this_end.allows(PageKind::Character), "{}: {kind:?}", field.key);
                assert_eq!(field.max, limit, "{}: the limit mirrors the catalogue", field.key);
                // No row narrows the other end below the catalogue's (ADR-023).
                assert_eq!(field.other, other_end, "{}: {kind:?}", field.key);
            }
            // Each sits after a stored field of its own group, so the editor can place it.
            let group = CharacterSheet::GROUPS
                .iter()
                .find(|group| group.key == field.group)
                .unwrap();
            let after = field.after.unwrap();
            assert!(group.field(after).is_some(), "{}: after {after}", field.key);
        }
    }

    #[test]
    fn sections_gate_the_relations_of_their_fields() {
        // Quick facts for A only: every quick-facts relation kind is gated to A on its side.
        let sheet = Sheet::parse(
            PageKind::Character,
            json!({"quickFacts": {"audience": only(&[PLAYER_A])}}),
        )
        .unwrap();
        let gates = sheet.relation_gates();
        let quick: Vec<RelationKind> = CharacterSheet::RELATION_FIELDS
            .iter()
            .filter(|field| field.group == "quickFacts")
            .flat_map(|field| field.kinds.iter().copied())
            .collect();
        for kind in &quick {
            assert!(
                gates.contains(&RelationGate {
                    kind: *kind,
                    side: Side::Source,
                    audience: Audience::players([PLAYER_A]),
                }),
                "{kind:?}"
            );
        }
        // Divine is closed for a non-deity: its worshippers are the DM's alone.
        assert!(gates.contains(&RelationGate {
            kind: RelationKind::Worships,
            side: Side::Target,
            audience: Audience::Dm,
        }));
        assert_eq!(gates.len(), quick.len() + 1);

        // An open deity with nothing narrowed adds no gate at all.
        let deity = Sheet::parse(
            PageKind::Character,
            json!({"quickFacts": {"characterType": {"value": {"key": "deity"}}}}),
        )
        .unwrap();
        assert!(deity.relation_gates().is_empty());
        // A deity whose type only A may see: the worshippers are A's to see.
        let narrowed = Sheet::parse(
            PageKind::Character,
            json!({"quickFacts": {"characterType": {"value": {"key": "deity"}, "audience": only(&[PLAYER_A])}}}),
        )
        .unwrap();
        assert_eq!(
            narrowed.relation_gates(),
            [RelationGate {
                kind: RelationKind::Worships,
                side: Side::Target,
                audience: Audience::players([PLAYER_A]),
            }]
        );
    }

    // ---- input errors -------------------------------------------------------------------------

    #[test]
    fn parse_errors_name_the_field() {
        let field_error = |value: Value| match Sheet::parse(PageKind::Character, value) {
            Err(SheetInputError::Field(SheetError { group, field, error })) => (group, field, error),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            field_error(json!({"quickFacts": {"alignment": {"value": {"key": "lawfulAwesome"}}}})),
            ("quickFacts", "alignment", FieldError::UnknownOption)
        );
        assert_eq!(
            field_error(
                json!({"personality": {"traits": {"value": [{"key": "brave"}, {"key": "dragonish"}]}}})
            ),
            ("personality", "traits", FieldError::UnknownOption)
        );
        assert_eq!(
            field_error(json!({"personality": {"traits": {"value": [{"other": "x".repeat(101)}]}}})),
            ("personality", "traits", FieldError::InvalidText)
        );
        assert_eq!(
            field_error(json!({"naming": {"givenName": {"value": "x".repeat(201)}}})),
            ("naming", "givenName", FieldError::InvalidText)
        );
        assert_eq!(
            field_error(json!({"quickFacts": {"dateOfDeath": {"value": {"sortKey": 0, "display": " "}}}})),
            ("quickFacts", "dateOfDeath", FieldError::InvalidDate)
        );
        let too_many: Vec<String> = (0..51).map(|n| format!("tongue {n}")).collect();
        assert_eq!(
            field_error(json!({"quickFacts": {"languages": {"value": too_many}}})),
            ("quickFacts", "languages", FieldError::InvalidList)
        );
        match Sheet::parse(
            PageKind::Character,
            json!({"mindHistory": {"taboos": {"value": {"type": "doc", "content": [{"type": "script"}]}}}}),
        ) {
            Err(SheetInputError::RichText { group, field, .. }) => {
                assert_eq!((group, field), ("mindHistory", "taboos"));
            }
            other => panic!("{other:?}"),
        }
        match Sheet::parse(
            PageKind::Character,
            json!({"quickFacts": {"playerAccount": {"value": "not an id"}}}),
        ) {
            Err(SheetInputError::Shape { path }) => {
                assert!(path.contains("quickFacts.playerAccount"), "{path}");
            }
            other => panic!("{other:?}"),
        }
        // Relation-backed fields have no storage in the sheet.
        assert!(matches!(
            Sheet::parse(
                PageKind::Character,
                json!({"quickFacts": {"placeOfBirth": {"value": "Waterdeep"}}})
            ),
            Err(SheetInputError::Shape { .. })
        ));
    }

    #[test]
    fn a_filled_sheet_round_trips_and_keeps_free_values() {
        let sheet = parse(json!({
            "quickFacts": {
                "characterType": {"value": {"other": "Awakened tree"}},
                "alignment": {"value": {"other": "Loyal to the grove"}},
                "titles": {"value": [" Warden of the Vale ", ""]},
            },
            "naming": {"epithet": {"value": "the Wanderer"}, "epigraph": {"value": "Roots hold.\r\nBranches bend."}},
            "personality": {"traits": {"value": [{"key": "patient"}, {"other": "Hums to birds"}, {"key": "patient"}]}},
        }));
        assert_eq!(
            sheet.quick_facts.titles.value,
            Some(vec!["Warden of the Vale".to_owned()])
        );
        assert_eq!(
            sheet.naming.epigraph.value.as_deref(),
            Some("Roots hold.\nBranches bend.")
        );
        assert_eq!(
            sheet.personality.traits.value.as_ref().map(Vec::len),
            Some(2),
            "duplicates are dropped"
        );
        assert!(!sheet.is_deity());
        let again = parse(serde_json::to_value(&sheet).unwrap());
        assert_eq!(again, sheet);
    }
}

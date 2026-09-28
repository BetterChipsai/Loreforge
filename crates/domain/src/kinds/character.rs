//! Character (SPEC §6.1).

use crate::relations::RelationField;
use crate::sheets::{Condition, ListFact, SheetSpec};
use crate::{section, sheet};

/// Character types (SPEC §6.1 quick facts). "Deity" opens the Divine section.
pub const CHARACTER_TYPES: &[&str] = &["npc", "playerCharacter", "deity", "creature", "sentientObject"];

/// Life status (SPEC §6.1); "Other" takes a free value.
pub const STATUSES: &[&str] = &["alive", "dead", "undead", "missing", "unknown"];

section! {
    /// Quick facts (the infobox).
    pub struct CharacterQuickFacts {
        character_type "characterType": Select(CHARACTER_TYPES),
        status "status": Select(STATUSES),
    }
}

section! {
    /// Divine (only when the character type is deity).
    pub struct CharacterDivine {
        divine_domains "divineDomains": RichText,
    }
}

section! {
    /// DM (always DM-only): roleplaying notes, secrets and plot hooks, notes.
    dm pub struct CharacterDm {
        dm_notes "dmNotes": RichText,
    }
}

sheet! {
    /// The character sheet (SPEC §6.1).
    pub struct CharacterSheet {
        quick_facts "quickFacts": CharacterQuickFacts,
        divine "divine": CharacterDivine,
        dm "dm": CharacterDm,
    }
}

impl SheetSpec for CharacterSheet {
    const CONDITIONS: &'static [Condition] = &[Condition {
        group: "divine",
        field: None,
        when: ("quickFacts", "characterType"),
        equals: "deity",
    }];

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

    const RELATION_FIELDS: &'static [RelationField] = &[];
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

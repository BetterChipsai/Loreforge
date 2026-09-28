//! Region (SPEC §6.2).

use crate::relations::RelationField;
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

section! {
    /// Quick facts (the infobox).
    pub struct RegionQuickFacts {
        region_type "regionType": Select(REGION_TYPES),
    }
}

section! {
    /// DM (always DM-only): the truth behind the rumors, secrets, notes.
    dm pub struct RegionDm {
        dm_notes "dmNotes": RichText,
    }
}

sheet! {
    /// The region sheet (SPEC §6.2).
    pub struct RegionSheet {
        quick_facts "quickFacts": RegionQuickFacts,
        dm "dm": RegionDm,
    }
}

impl SheetSpec for RegionSheet {
    const LIST_FACTS: &'static [ListFact] = &[ListFact {
        group: "quickFacts",
        field: "regionType",
        filter: Some("type"),
    }];

    const RELATION_FIELDS: &'static [RelationField] = &[];
}

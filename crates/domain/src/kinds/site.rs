//! Site (SPEC §6.3).

use crate::fields::OptionGroup;
use crate::relations::RelationField;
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

section! {
    /// Quick facts (the infobox).
    pub struct SiteQuickFacts {
        site_type "siteType": Grouped(SITE_TYPES, SITE_TYPE_GROUPS),
        current_status "currentStatus": Select(SITE_STATUSES),
    }
}

section! {
    /// DM (always DM-only): secrets, notes.
    dm pub struct SiteDm {
        dm_notes "dmNotes": RichText,
    }
}

sheet! {
    /// The site sheet (SPEC §6.3).
    pub struct SiteSheet {
        quick_facts "quickFacts": SiteQuickFacts,
        dm "dm": SiteDm,
    }
}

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

    const RELATION_FIELDS: &'static [RelationField] = &[];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flat_site_types_follow_the_groups() {
        let flat: Vec<&str> = SITE_TYPE_GROUPS
            .iter()
            .flat_map(|group| group.options.iter().copied())
            .collect();
        assert_eq!(flat, SITE_TYPES);
    }
}

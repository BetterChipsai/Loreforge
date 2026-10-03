//! Session log (SPEC §6.4): what happened at the table. The recap is for the players; DM prep
//! lives in the DM group, and open threads stay DM-only until explicitly shared.

use crate::relations::{Endpoints, RelationField, RelationKind, Side};
use crate::sheets::{ListFact, SheetSpec};
use crate::{section, sheet};

section! {
    /// When the session was played and who was there.
    pub struct SessionLogSession {
        number "number": Number,
        played_on "playedOn": RealDate,
        in_world_start "inWorldStart": WorldDate,
        in_world_end "inWorldEnd": WorldDate,
        attendees "attendees": Accounts,
    }
}

section! {
    /// The story of the session.
    pub struct SessionLogStory {
        recap "recap": RichText,
        highlights "highlights": RichText,
        loot "loot": RichText,
        open_threads "openThreads": RichText @dm,
    }
}

section! {
    /// DM prep and notes (always DM-only).
    dm pub struct SessionLogDm {
        prep "prep": RichText,
    }
}

sheet! {
    /// The session log sheet (SPEC §6.4).
    pub struct SessionLogSheet {
        session "session": SessionLogSession,
        story "story": SessionLogStory,
        dm "dm": SessionLogDm,
    }
}

impl SheetSpec for SessionLogSheet {
    const LIST_FACTS: &'static [ListFact] = &[
        ListFact {
            group: "session",
            field: "number",
            filter: None,
        },
        ListFact {
            group: "session",
            field: "playedOn",
            filter: None,
        },
    ];

    const RELATION_FIELDS: &'static [RelationField] = &[RelationField {
        key: "pcsPresent",
        group: "session",
        after: Some("attendees"),
        kinds: &[RelationKind::FeaturesCharacter],
        side: Side::Source,
        max: None,
        other: Endpoints::Only(&[crate::pages::PageKind::Character]),
    }];
}

impl SessionLogSheet {
    /// The session number, if set (for ordering sessions).
    pub fn number(&self) -> Option<i64> {
        self.session.number.value
    }

    /// The recap (the players' story of the session), if set. Call it on a projected sheet to get
    /// what a viewer may see of it.
    pub fn recap(&self) -> Option<&crate::richtext::Doc> {
        self.story.recap.value.as_ref()
    }
}

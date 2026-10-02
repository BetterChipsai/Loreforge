//! Relations between pages (SPEC §5.3): one table, shown on both pages with direction-aware
//! labels. A relation's effective audience is its own narrowed by both endpoint pages and, where a
//! sheet field shows it, by that field's section on each side (INV-3, ADR-023).

mod catalogue;
mod record;
mod views;

use serde::Serialize;

pub use catalogue::{CATALOGUE, Endpoints, PanelGroup, RelationKind, RelationKindMeta, TargetRule};
pub use record::{
    RelationContent, RelationError, RelationInputError, RelationNotes, RelationRecord, check_endpoints,
    same_relation,
};
pub use views::{
    AttitudeView, Direction, RelationCandidate, RelationDmView, RelationEnd, RelationView, project_relation,
    project_relation_reply, sort_relations,
};

/// Which end of a relation a page is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum Side {
    Source,
    Target,
}

impl Side {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Target => "target",
        }
    }
}

/// A sheet field backed by relations (SPEC §5.3: "place of birth", "capital"…). It has no storage
/// in the sheet and no audience of its own: the relation rows are the values, and their audiences
/// are the field's. The section holding the field narrows those relations (ADR-023).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelationField {
    pub key: &'static str,
    /// The section group the field sits in.
    pub group: &'static str,
    /// Shown after this field of the group (`None`: first).
    pub after: Option<&'static str>,
    /// The relation kinds the field lists and creates (the first is the default).
    pub kinds: &'static [RelationKind],
    /// Which end of those relations this page is. Symmetric kinds match either end.
    pub side: Side,
    /// At most this many values (mirrors the catalogue's cardinality).
    pub max: Option<u8>,
    /// Kinds the page at the other end may have (narrower than the catalogue, e.g. a ruling
    /// organization is a generic page while a ruler is a character).
    pub other: Endpoints,
}

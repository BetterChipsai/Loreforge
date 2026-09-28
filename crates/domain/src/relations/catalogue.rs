//! The relation catalogue (SPEC §5.3): every kind with its inverse, group, allowed endpoints and
//! cardinality. Labels live in the locale files (`relations.<key>.forward` / `.inverse`).

use serde::{Deserialize, Serialize};

use crate::pages::PageKind;

/// The relations panel's groups, in display order (SPEC §6.1 "Relationships": Family / Friends
/// & allies / Rivals & enemies / Groups / Places / Other).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PanelGroup {
    Family,
    FriendsAllies,
    RivalsEnemies,
    Groups,
    Places,
    Other,
}

/// A check on the target beyond its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TargetRule {
    /// A character whose type is "deity" (e.g. `worships`).
    Deity,
    /// A page of the same kind as the source (e.g. `precededBy`).
    SameKind,
}

/// The relation kinds. Stored by [`RelationKind::key`]; the direction is always source → target
/// as read with the forward label ("A parent of B").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RelationKind {
    // Family.
    ParentOf,
    SiblingOf,
    SpouseOf,
    PartnerOf,
    RelativeOf,
    // Social.
    FriendOf,
    AllyOf,
    RivalOf,
    EnemyOf,
    MentorOf,
    EmployerOf,
    Serves,
    // Groups and power.
    MemberOf,
    LeaderOf,
    Rules,
    Owns,
    Founded,
    // Places.
    BornIn,
    DiedIn,
    ResidesIn,
    CurrentlyAt,
    WorksAt,
    CapitalOf,
    Borders,
    PrecededBy,
    // Faith.
    Worships,
    // Extras backing sheet fields (ADR, "field → relation kind").
    OfSpecies,
    NotableAt,
    PresentAt,
    FeaturesCharacter,
    // A free label and its inverse.
    Custom,
}

/// Which page kinds an endpoint may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Endpoints {
    Any,
    Only(&'static [PageKind]),
}

impl Endpoints {
    pub fn allows(self, kind: PageKind) -> bool {
        match self {
            Self::Any => true,
            Self::Only(kinds) => kinds.contains(&kind),
        }
    }
}

/// Static facts about one relation kind; exported to the web app (`meta.gen.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelationKindMeta {
    pub kind: RelationKind,
    pub group: PanelGroup,
    /// Read the same from both sides ("sibling of").
    pub symmetric: bool,
    pub sources: Endpoints,
    pub targets: Endpoints,
    /// At most this many relations of the kind per source page (e.g. one birthplace).
    pub source_max: Option<u8>,
    /// At most this many relations of the kind per target page (e.g. one capital per region).
    pub target_max: Option<u8>,
    pub target_rule: Option<TargetRule>,
}

use PageKind::{Character, Generic, Region, SessionLog, Site};

const CHARACTER: Endpoints = Endpoints::Only(&[Character]);
const PEOPLE_AND_GROUPS: Endpoints = Endpoints::Only(&[Character, Generic]);
const PLACES: Endpoints = Endpoints::Only(&[Region, Site]);
const GROUPS: Endpoints = Endpoints::Only(&[Generic]);

const fn meta(
    kind: RelationKind,
    group: PanelGroup,
    sources: Endpoints,
    targets: Endpoints,
) -> RelationKindMeta {
    RelationKindMeta {
        kind,
        group,
        symmetric: false,
        sources,
        targets,
        source_max: None,
        target_max: None,
        target_rule: None,
    }
}

const fn symmetric(mut meta: RelationKindMeta) -> RelationKindMeta {
    meta.symmetric = true;
    meta
}

const fn one_per_source(mut meta: RelationKindMeta) -> RelationKindMeta {
    meta.source_max = Some(1);
    meta
}

const fn one_per_target(mut meta: RelationKindMeta) -> RelationKindMeta {
    meta.target_max = Some(1);
    meta
}

const fn rule(mut meta: RelationKindMeta, rule: TargetRule) -> RelationKindMeta {
    meta.target_rule = Some(rule);
    meta
}

use PanelGroup as G;
use RelationKind as K;

/// Every relation kind, in the order the editor offers them.
pub const CATALOGUE: &[RelationKindMeta] = &[
    meta(K::ParentOf, G::Family, CHARACTER, CHARACTER),
    symmetric(meta(K::SiblingOf, G::Family, CHARACTER, CHARACTER)),
    symmetric(meta(K::SpouseOf, G::Family, CHARACTER, CHARACTER)),
    symmetric(meta(K::PartnerOf, G::Family, CHARACTER, CHARACTER)),
    symmetric(meta(K::RelativeOf, G::Family, CHARACTER, CHARACTER)),
    symmetric(meta(
        K::FriendOf,
        G::FriendsAllies,
        PEOPLE_AND_GROUPS,
        PEOPLE_AND_GROUPS,
    )),
    symmetric(meta(
        K::AllyOf,
        G::FriendsAllies,
        PEOPLE_AND_GROUPS,
        PEOPLE_AND_GROUPS,
    )),
    symmetric(meta(
        K::RivalOf,
        G::RivalsEnemies,
        PEOPLE_AND_GROUPS,
        PEOPLE_AND_GROUPS,
    )),
    symmetric(meta(
        K::EnemyOf,
        G::RivalsEnemies,
        PEOPLE_AND_GROUPS,
        PEOPLE_AND_GROUPS,
    )),
    meta(K::MentorOf, G::Other, CHARACTER, CHARACTER),
    meta(K::EmployerOf, G::Groups, PEOPLE_AND_GROUPS, CHARACTER),
    meta(K::Serves, G::Groups, CHARACTER, PEOPLE_AND_GROUPS),
    meta(K::MemberOf, G::Groups, CHARACTER, GROUPS),
    meta(K::LeaderOf, G::Groups, CHARACTER, GROUPS),
    meta(K::Rules, G::Groups, PEOPLE_AND_GROUPS, PLACES),
    meta(
        K::Owns,
        G::Groups,
        PEOPLE_AND_GROUPS,
        Endpoints::Only(&[Site, Generic]),
    ),
    meta(
        K::Founded,
        G::Groups,
        PEOPLE_AND_GROUPS,
        Endpoints::Only(&[Region, Site, Generic]),
    ),
    one_per_source(meta(K::BornIn, G::Places, CHARACTER, PLACES)),
    one_per_source(meta(K::DiedIn, G::Places, CHARACTER, PLACES)),
    meta(K::ResidesIn, G::Places, CHARACTER, PLACES),
    one_per_source(meta(K::CurrentlyAt, G::Places, CHARACTER, PLACES)),
    meta(K::WorksAt, G::Places, CHARACTER, PLACES),
    one_per_target(meta(
        K::CapitalOf,
        G::Places,
        Endpoints::Only(&[Site]),
        Endpoints::Only(&[Region]),
    )),
    symmetric(meta(
        K::Borders,
        G::Places,
        Endpoints::Only(&[Region]),
        Endpoints::Only(&[Region]),
    )),
    rule(
        meta(
            K::PrecededBy,
            G::Places,
            Endpoints::Only(&[Region, Site, Generic, Character]),
            Endpoints::Any,
        ),
        TargetRule::SameKind,
    ),
    rule(
        meta(K::Worships, G::Other, PEOPLE_AND_GROUPS, CHARACTER),
        TargetRule::Deity,
    ),
    meta(K::OfSpecies, G::Other, CHARACTER, GROUPS),
    meta(K::NotableAt, G::Places, CHARACTER, Endpoints::Only(&[Site])),
    meta(K::PresentAt, G::Groups, GROUPS, PLACES),
    meta(
        K::FeaturesCharacter,
        G::Other,
        Endpoints::Only(&[SessionLog]),
        CHARACTER,
    ),
    meta(K::Custom, G::Other, Endpoints::Any, Endpoints::Any),
];

impl RelationKind {
    pub fn meta(self) -> &'static RelationKindMeta {
        CATALOGUE
            .iter()
            .find(|meta| meta.kind == self)
            .unwrap_or(&CATALOGUE[CATALOGUE.len() - 1])
    }

    /// The stored key, e.g. `parentOf`.
    pub fn key(self) -> &'static str {
        match self {
            Self::ParentOf => "parentOf",
            Self::SiblingOf => "siblingOf",
            Self::SpouseOf => "spouseOf",
            Self::PartnerOf => "partnerOf",
            Self::RelativeOf => "relativeOf",
            Self::FriendOf => "friendOf",
            Self::AllyOf => "allyOf",
            Self::RivalOf => "rivalOf",
            Self::EnemyOf => "enemyOf",
            Self::MentorOf => "mentorOf",
            Self::EmployerOf => "employerOf",
            Self::Serves => "serves",
            Self::MemberOf => "memberOf",
            Self::LeaderOf => "leaderOf",
            Self::Rules => "rules",
            Self::Owns => "owns",
            Self::Founded => "founded",
            Self::BornIn => "bornIn",
            Self::DiedIn => "diedIn",
            Self::ResidesIn => "residesIn",
            Self::CurrentlyAt => "currentlyAt",
            Self::WorksAt => "worksAt",
            Self::CapitalOf => "capitalOf",
            Self::Borders => "borders",
            Self::PrecededBy => "precededBy",
            Self::Worships => "worships",
            Self::OfSpecies => "ofSpecies",
            Self::NotableAt => "notableAt",
            Self::PresentAt => "presentAt",
            Self::FeaturesCharacter => "featuresCharacter",
            Self::Custom => "custom",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        CATALOGUE
            .iter()
            .map(|meta| meta.kind)
            .find(|kind| kind.key() == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_is_catalogued_once_and_round_trips() {
        let mut seen = std::collections::BTreeSet::new();
        for meta in CATALOGUE {
            assert!(seen.insert(meta.kind), "{:?} twice", meta.kind);
            assert_eq!(RelationKind::parse(meta.kind.key()), Some(meta.kind));
            assert_eq!(
                serde_json::to_value(meta.kind).ok(),
                Some(serde_json::Value::String(meta.kind.key().to_owned()))
            );
            assert_eq!(meta.kind.meta().kind, meta.kind);
        }
        assert_eq!(seen.len(), 31);
    }

    #[test]
    fn a_character_has_one_birthplace_and_a_region_one_capital() {
        assert_eq!(RelationKind::BornIn.meta().source_max, Some(1));
        assert_eq!(RelationKind::CurrentlyAt.meta().source_max, Some(1));
        assert_eq!(RelationKind::CapitalOf.meta().target_max, Some(1));
        assert!(RelationKind::Borders.meta().symmetric);
        assert!(!RelationKind::Borders.meta().sources.allows(PageKind::Site));
    }
}

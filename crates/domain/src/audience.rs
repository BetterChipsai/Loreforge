//! Audiences (SPEC §4): who besides DMs may see an element.
//!
//! ```text
//! enum Audience { Dm, AllPlayers, Players(BTreeSet<UserId>) }
//! // Nested elements store Option<Audience>; None = inherit from the container.
//! ```
//!
//! The effective audience of an element is the intersection of its own audience with every
//! container's (INV-3), so a child can never widen its parent. `Players(∅)` is normalized to `Dm`
//! everywhere (ADR-013), which keeps "nobody but the DMs" to a single representation.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::viewer::Viewer;

/// Who besides DMs may see an element. Always normalized: never `Players` with an empty set.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "AudienceWire", from = "AudienceWire")]
pub enum Audience {
    /// Only DMs.
    Dm,
    /// Every active player (and DMs).
    AllPlayers,
    /// The listed players (and DMs).
    Players(BTreeSet<Uuid>),
}

impl Default for Audience {
    /// INV-6: new elements are DM-only until published.
    fn default() -> Self {
        Self::Dm
    }
}

impl Audience {
    /// The listed players; an empty list means DM-only.
    pub fn players(ids: impl IntoIterator<Item = Uuid>) -> Self {
        let set: BTreeSet<Uuid> = ids.into_iter().collect();
        if set.is_empty() {
            Self::Dm
        } else {
            Self::Players(set)
        }
    }

    /// Restores the `Players(∅) = Dm` invariant after any construction from raw parts.
    #[must_use]
    pub fn normalized(self) -> Self {
        match self {
            Self::Players(set) if set.is_empty() => Self::Dm,
            other => other,
        }
    }

    /// The elements visible to both audiences (INV-3).
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Dm, _) | (_, Self::Dm) => Self::Dm,
            (Self::AllPlayers, other) | (other, Self::AllPlayers) => other.clone(),
            (Self::Players(a), Self::Players(b)) => Self::players(a.intersection(b).copied()),
        }
    }

    /// Everyone in either audience. Used to merge several slots that reference the same target.
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::AllPlayers, _) | (_, Self::AllPlayers) => Self::AllPlayers,
            (Self::Dm, other) | (other, Self::Dm) => other.clone(),
            (Self::Players(a), Self::Players(b)) => Self::players(a.union(b).copied()),
        }
    }

    /// Effective audience of a nested element: its own audience (`None` = inherit) narrowed by
    /// its container's effective audience.
    #[must_use]
    pub fn narrow(own: Option<&Self>, container: &Self) -> Self {
        own.map_or_else(|| container.clone(), |own| own.intersect(container))
    }

    /// Whether `viewer` may see an element with this effective audience (SPEC §4). The viewer
    /// is always an active account: sessions of deactivated accounts don't resolve, and view-as
    /// only targets active players.
    pub fn admits(&self, viewer: &Viewer) -> bool {
        if viewer.is_dm() {
            return true;
        }
        match self {
            Self::Dm => false,
            Self::AllPlayers => true,
            Self::Players(set) => set.contains(&viewer.user_id),
        }
    }

    /// Whether every player admitted by `self` is also admitted by `other` (`self ⊆ other`).
    /// `AllPlayers` is treated as open-ended: no finite list contains it.
    pub fn is_within(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Dm, _) | (_, Self::AllPlayers) => true,
            (Self::AllPlayers, _) | (Self::Players(_), Self::Dm) => false,
            (Self::Players(a), Self::Players(b)) => a.is_subset(b),
        }
    }

    /// Whether changing an element from `self` to `to` lets at least one more player see it.
    pub fn widens_to(&self, to: &Self) -> bool {
        !to.is_within(self)
    }

    /// The listed players, if any (for storage and the editor's chips).
    pub fn player_ids(&self) -> Option<&BTreeSet<Uuid>> {
        match self {
            Self::Players(set) => Some(set),
            Self::Dm | Self::AllPlayers => None,
        }
    }

    /// The storage discriminator (ADR-013): `dm`, `all` or `players`.
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::Dm => "dm",
            Self::AllPlayers => "all",
            Self::Players(_) => "players",
        }
    }

    /// Rebuilds an audience from its storage columns. `None` for an unknown discriminator.
    pub fn from_parts(kind: &str, players: impl IntoIterator<Item = Uuid>) -> Option<Self> {
        match kind {
            "dm" => Some(Self::Dm),
            "all" => Some(Self::AllPlayers),
            "players" => Some(Self::players(players)),
            _ => None,
        }
    }
}

/// JSON form of an audience: `{"kind":"dm"}`, `{"kind":"allPlayers"}` or
/// `{"kind":"players","players":["…"]}`. Each variant carries a single-value tag, which keeps
/// the generated TypeScript a clean discriminated union.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum AudienceWire {
    // Empty structs rather than unit variants: serde ignores `deny_unknown_fields` on unit variants.
    Dm {},
    AllPlayers {},
    Players { players: Vec<Uuid> },
}

impl From<Audience> for AudienceWire {
    fn from(audience: Audience) -> Self {
        match audience {
            Audience::Dm => Self::Dm {},
            Audience::AllPlayers => Self::AllPlayers {},
            Audience::Players(set) => Self::Players {
                players: set.into_iter().collect(),
            },
        }
    }
}

impl From<AudienceWire> for Audience {
    fn from(wire: AudienceWire) -> Self {
        match wire {
            AudienceWire::Dm {} => Self::Dm,
            AudienceWire::AllPlayers {} => Self::AllPlayers,
            AudienceWire::Players { players } => Self::players(players),
        }
    }
}

#[cfg(feature = "openapi")]
impl utoipa::PartialSchema for Audience {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        <AudienceWire as utoipa::PartialSchema>::schema()
    }
}

#[cfg(feature = "openapi")]
impl utoipa::ToSchema for Audience {
    fn name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("Audience")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::accounts::Role;

    fn ids() -> [Uuid; 3] {
        [Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3)]
    }

    fn player(n: usize) -> Viewer {
        Viewer::new(ids()[n], Role::Player)
    }

    fn arb_audience() -> impl Strategy<Value = Audience> {
        prop_oneof![
            Just(Audience::Dm),
            Just(Audience::AllPlayers),
            proptest::collection::btree_set(0usize..3, 0..=3)
                .prop_map(|set| Audience::players(set.into_iter().map(|n| ids()[n]))),
        ]
    }

    fn arb_viewer() -> impl Strategy<Value = Viewer> {
        prop_oneof![
            Just(Viewer::new(Uuid::from_u128(99), Role::Dm)),
            (0usize..3).prop_map(player),
            Just(Viewer::new(Uuid::from_u128(42), Role::Player)),
        ]
    }

    #[test]
    fn empty_player_lists_are_dm_only() {
        assert_eq!(Audience::players([]), Audience::Dm);
        assert_eq!(Audience::Players(BTreeSet::new()).normalized(), Audience::Dm);
        let json: Audience = serde_json::from_str(r#"{"kind":"players","players":[]}"#).unwrap();
        assert_eq!(json, Audience::Dm);
    }

    #[test]
    fn json_shape_is_a_tagged_union() {
        let a = Audience::players([ids()[0]]);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            r#"{"kind":"players","players":["00000000-0000-0000-0000-000000000001"]}"#
        );
        assert_eq!(
            serde_json::to_string(&Audience::AllPlayers).unwrap(),
            r#"{"kind":"allPlayers"}"#
        );
        assert!(serde_json::from_str::<Audience>(r#"{"kind":"dm","extra":1}"#).is_err());
        assert!(serde_json::from_str::<Audience>(r#"{"kind":"everyone"}"#).is_err());
    }

    #[test]
    fn dms_see_everything_and_players_only_their_audience() {
        let dm = Viewer::new(Uuid::from_u128(99), Role::Dm);
        assert!(Audience::Dm.admits(&dm));
        assert!(!Audience::Dm.admits(&player(0)));
        assert!(Audience::AllPlayers.admits(&player(1)));
        let only_first = Audience::players([ids()[0]]);
        assert!(only_first.admits(&player(0)));
        assert!(!only_first.admits(&player(1)));
    }

    proptest! {
        #[test]
        fn intersection_admits_exactly_the_common_viewers(
            a in arb_audience(), b in arb_audience(), viewer in arb_viewer()
        ) {
            prop_assert_eq!(a.intersect(&b).admits(&viewer), a.admits(&viewer) && b.admits(&viewer));
        }

        #[test]
        fn union_admits_exactly_the_viewers_of_either(
            a in arb_audience(), b in arb_audience(), viewer in arb_viewer()
        ) {
            prop_assert_eq!(a.union(&b).admits(&viewer), a.admits(&viewer) || b.admits(&viewer));
        }

        #[test]
        fn intersection_is_commutative_associative_and_idempotent(
            a in arb_audience(), b in arb_audience(), c in arb_audience()
        ) {
            prop_assert_eq!(a.intersect(&b), b.intersect(&a));
            prop_assert_eq!(a.intersect(&b).intersect(&c), a.intersect(&b.intersect(&c)));
            prop_assert_eq!(a.intersect(&a), a.clone());
        }

        #[test]
        fn narrowing_never_widens_the_container(
            own in proptest::option::of(arb_audience()), container in arb_audience(), viewer in arb_viewer()
        ) {
            let effective = Audience::narrow(own.as_ref(), &container);
            prop_assert!(effective.is_within(&container));
            if effective.admits(&viewer) {
                prop_assert!(container.admits(&viewer));
            }
        }

        #[test]
        fn results_are_always_normalized(a in arb_audience(), b in arb_audience()) {
            for result in [a.intersect(&b), a.union(&b)] {
                prop_assert_ne!(result.player_ids().map(BTreeSet::len), Some(0));
            }
        }

        #[test]
        fn within_matches_admission_for_listed_players(
            a in arb_audience(), b in arb_audience(), n in 0usize..3
        ) {
            if a.is_within(&b) {
                prop_assert!(!a.admits(&player(n)) || b.admits(&player(n)));
            }
        }

        #[test]
        fn json_round_trips(a in arb_audience()) {
            let json = serde_json::to_string(&a).unwrap();
            prop_assert_eq!(serde_json::from_str::<Audience>(&json).unwrap(), a);
        }
    }
}

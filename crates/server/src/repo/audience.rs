//! Audience storage (ADR-013): an `audience_kind` column (`dm`, `all`, `players`) plus, for
//! `players`, a sorted JSON array of player-id strings.
//!
//! SQL visibility predicates bind the viewer as `(is_dm, player id text)`; see [`ViewerKey`].

use loreforge_domain::audience::Audience;
use loreforge_domain::viewer::Viewer;
use uuid::Uuid;

/// An audience as stored.
pub struct StoredAudience {
    pub kind: &'static str,
    pub players: Option<String>,
}

pub fn store(audience: &Audience) -> StoredAudience {
    StoredAudience {
        kind: audience.kind_str(),
        players: audience.player_ids().map(|ids| {
            let ids: Vec<String> = ids.iter().map(|id| id.hyphenated().to_string()).collect();
            serde_json::to_string(&ids).expect("a list of strings serializes")
        }),
    }
}

/// A slot audience that may be absent (`None` = inherit from the container).
pub fn store_optional(audience: Option<&Audience>) -> (Option<&'static str>, Option<String>) {
    audience.map_or((None, None), |audience| {
        let stored = store(audience);
        (Some(stored.kind), stored.players)
    })
}

#[derive(Debug, thiserror::Error)]
#[error("stored audience is malformed: kind {kind:?}")]
pub struct BadAudience {
    kind: String,
}

/// Rebuilds a stored audience. Anything malformed is an error, never a wider audience.
pub fn load(kind: &str, players: Option<&str>) -> Result<Audience, BadAudience> {
    let bad = || BadAudience {
        kind: kind.to_owned(),
    };
    let ids: Vec<Uuid> = match players {
        None => Vec::new(),
        Some(json) => {
            let raw: Vec<String> = serde_json::from_str(json).map_err(|_| bad())?;
            raw.iter()
                .map(|id| Uuid::parse_str(id).map_err(|_| bad()))
                .collect::<Result<_, _>>()?
        }
    };
    Audience::from_parts(kind, ids).ok_or_else(bad)
}

pub fn load_optional(kind: Option<&str>, players: Option<&str>) -> Result<Option<Audience>, BadAudience> {
    kind.map(|kind| load(kind, players)).transpose()
}

/// How SQL predicates see a viewer: DMs see everything; players are matched by id text.
pub struct ViewerKey {
    pub is_dm: bool,
    pub player: String,
}

impl ViewerKey {
    pub fn of(viewer: &Viewer) -> Self {
        Self {
            is_dm: viewer.is_dm(),
            player: viewer.user_id.hyphenated().to_string(),
        }
    }

    /// Any DM: for loading every candidate, so that the domain decides per viewer.
    pub fn dm() -> Self {
        Self {
            is_dm: true,
            player: String::new(),
        }
    }
}

impl From<BadAudience> for crate::http::ApiError {
    fn from(err: BadAudience) -> Self {
        Self::internal(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audiences_round_trip_through_storage() {
        let players = Audience::players([Uuid::from_u128(2), Uuid::from_u128(1)]);
        for audience in [Audience::Dm, Audience::AllPlayers, players] {
            let stored = store(&audience);
            assert_eq!(
                load(stored.kind, stored.players.as_deref()).expect("valid"),
                audience
            );
        }
        let stored = store(&Audience::players([Uuid::from_u128(2), Uuid::from_u128(1)]));
        assert_eq!(
            stored.players.as_deref(),
            Some(r#"["00000000-0000-0000-0000-000000000001","00000000-0000-0000-0000-000000000002"]"#)
        );
    }

    #[test]
    fn malformed_audiences_fail_closed() {
        assert!(load("everyone", None).is_err());
        assert!(load("players", Some("not json")).is_err());
        assert!(load("players", Some(r#"["not-a-uuid"]"#)).is_err());
        assert_eq!(load("players", Some("[]")).expect("valid"), Audience::Dm);
    }
}

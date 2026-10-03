//! The home screen (SPEC §7) and visits (ADR-039, ADR-119).
//!
//! A visit is a stretch of a player's own requests without a gap of [`VISIT_GAP_MS`]. "New for
//! you" lists the pages whose visible content changed after the player's `feed_since`: the start
//! of their previous visit, or the moment they last marked everything read, whichever is later.
//! A DM viewing as a player never counts as that player's activity.

use loreforge_domain::home::{
    CharacterCandidate, DashboardCandidate, FEED_LIMIT, FeedCandidate, HomeInput, HomeView, RecapCandidate,
    project_home,
};
use loreforge_domain::viewer::Viewer;
use loreforge_domain::visibility::Projected;
use sqlx::SqliteConnection;

use crate::clock::{HOUR_MS, SECOND_MS, datetime};
use crate::http::ApiError;
use crate::repo::audience::ViewerKey;
use crate::repo::{home, universes};
use crate::services::derive::state_key;

/// A request after this long without any starts a new visit (ADR-039).
pub const VISIT_GAP_MS: i64 = HOUR_MS / 2;

/// Activity is recorded at most this often per account, so gaps are measured to within it.
pub const ACTIVITY_INTERVAL_MS: i64 = 60 * SECOND_MS;

/// The home screen for `viewer`: their feed, or the DM's dashboard. A DM viewing as a player gets
/// exactly that player's feed.
pub async fn home_view(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
) -> Result<Projected<HomeView>, ApiError> {
    let key = ViewerKey::of(viewer);
    let universes = universes::list_visible(&mut *conn, &key)
        .await?
        .into_iter()
        .map(universes::UniverseRow::into_record)
        .collect::<Result<Vec<_>, _>>()?;

    let mut feed = Vec::new();
    let mut sessions = Vec::new();
    let mut characters = Vec::new();
    let mut pages = Vec::new();
    if viewer.is_dm() {
        for row in home::dashboard(&mut *conn).await? {
            pages.push(DashboardCandidate {
                node: row.node()?,
                universe_audience: row.universe_audience()?,
                universe_id: row.universe_id,
                universe_name: row.universe_name,
                updated_at: datetime(row.at),
            });
        }
    } else {
        let state = state_key(viewer);
        let since = home::feed_since(&mut *conn, viewer.user_id).await?;
        // One more than shown, so the view can tell that there are more.
        let limit = i64::try_from(FEED_LIMIT + 1).unwrap_or(i64::MAX);
        for row in home::feed(&mut *conn, &key, &state, since, limit).await? {
            feed.push(FeedCandidate {
                node: row.node()?,
                universe_audience: row.universe_audience()?,
                universe_id: row.universe_id,
                universe_name: row.universe_name,
                summary: row.summary,
                changed_at: datetime(row.at),
            });
        }
        for row in home::sessions(&mut *conn, &key, &state).await? {
            sessions.push(RecapCandidate {
                node: row.node()?,
                universe_audience: row.universe_audience()?,
                sheet: row.sheet()?,
                changed_at: row.changed_at.map(datetime),
            });
        }
        for row in home::characters_naming(&mut *conn, &key).await? {
            characters.push(CharacterCandidate {
                node: row.node()?,
                universe_audience: row.universe_audience()?,
                sheet: row.sheet()?,
            });
        }
    }
    Ok(project_home(
        viewer,
        &HomeInput {
            universes: &universes,
            feed: &feed,
            sessions: &sessions,
            characters: &characters,
            pages: &pages,
        },
    ))
}

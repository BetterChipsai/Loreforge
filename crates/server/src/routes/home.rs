//! The home screen (SPEC §7): a player's feed ("New for you", "Previously on…", their character,
//! the universes' home pages) or the DM's dashboard (DM-only drafts, recent edits), and "Mark all
//! read". A DM viewing as a player gets that player's feed, and can't mark it read.

use axum::extract::State;
use loreforge_domain::home::HomeView;
use loreforge_domain::views::ErrorEnvelope;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::AuthSession;
use crate::http::{ApiError, CurrentViewer, NoContent, Reply};
use crate::repo::home;
use crate::services::accounts::begin_account_write;
use crate::services::home::home_view;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(get_home))
        .routes(api_routes!(mark_feed_read))
}

/// The home screen: `feed` for players (and for DMs viewing as one), `dashboard` for DMs.
#[utoipa::path(
    get, path = "/home", tag = "home", operation_id = "getHome",
    security(("session" = [])),
    responses(
        (status = 200, description = "The viewer's home screen.", body = HomeView),
    ),
)]
pub async fn get_home(
    State(state): State<AppState>,
    current: CurrentViewer,
) -> Result<Reply<HomeView>, ApiError> {
    let mut tx = state.db.reader.begin().await?;
    Ok(Reply::ok(home_view(&mut tx, &current.viewer).await?))
}

/// Marks everything read: "New for you" starts over from now.
#[utoipa::path(
    post, path = "/home/read", tag = "home", operation_id = "markFeedRead",
    security(("session" = [])),
    responses(
        (status = 204, description = "The feed now starts from this moment."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
    ),
)]
pub async fn mark_feed_read(State(state): State<AppState>, auth: AuthSession) -> Result<NoContent, ApiError> {
    let mut tx = begin_account_write(&state, &auth).await?;
    home::mark_feed_read(&mut tx, auth.user_id, state.clock.now_ms()).await?;
    tx.commit().await?;
    Ok(NoContent::new())
}

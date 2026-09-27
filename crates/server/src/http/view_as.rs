//! "View as player" (SPEC §4): a DM request carrying `X-View-As: <playerId>` is projected for that
//! player and may not change anything. Checked for every `/api` request that carries the header:
//! - no session, or not a DM → 400 `view_as_not_allowed`
//! - not an active player's id → 400 `view_as_invalid`
//! - anything but GET/HEAD → 403 `view_as_read_only`

use axum::extract::{FromRequestParts, Request, State};
use axum::http::{HeaderName, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use loreforge_domain::accounts::Role;
use loreforge_domain::viewer::Viewer;
use uuid::Uuid;

use super::error::ApiError;
use crate::app::AppState;
use crate::auth::AuthSession;
use crate::repo::users;

pub const HEADER: HeaderName = HeaderName::from_static("x-view-as");

/// The player a DM is viewing as, placed in the request extensions by [`view_as`].
#[derive(Debug, Clone, Copy)]
pub struct ViewAs(pub Viewer);

pub async fn view_as(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if !request.headers().contains_key(HEADER) || !request.uri().path().starts_with("/api/") {
        return next.run(request).await;
    }
    let (mut parts, body) = request.into_parts();
    let target = parts
        .headers
        .get(HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value.trim()).ok());

    let session =
        match <AuthSession as axum::extract::OptionalFromRequestParts<AppState>>::from_request_parts(
            &mut parts, &state,
        )
        .await
        {
            Ok(session) => session,
            Err(err) => return err.into_response(),
        };
    if !session.is_some_and(|session| session.role == Role::Dm) {
        return ApiError::bad_request("view_as_not_allowed", "Only DMs can view the wiki as a player.")
            .into_response();
    }
    let valid = match target {
        Some(id) => match users::is_active_player(&state.db.reader, id).await {
            Ok(valid) => valid.then_some(id),
            Err(err) => return ApiError::from(err).into_response(),
        },
        None => None,
    };
    let Some(player) = valid else {
        return ApiError::bad_request("view_as_invalid", "Choose an active player to view the wiki as.")
            .into_response();
    };
    if !matches!(parts.method, Method::GET | Method::HEAD) {
        return ApiError::new(
            axum::http::StatusCode::FORBIDDEN,
            "view_as_read_only",
            "Viewing as a player is read-only. Switch back to your own view to make changes.",
        )
        .into_response();
    }
    parts.extensions.insert(ViewAs(Viewer::new(player, Role::Player)));
    next.run(Request::from_parts(parts, body)).await
}

/// The viewer a response is projected for: the signed-in account, or the player a DM is viewing
/// as. Rejects with 401 without a session.
#[derive(Debug, Clone)]
pub struct CurrentViewer {
    pub viewer: Viewer,
    pub session: AuthSession,
}

impl FromRequestParts<AppState> for CurrentViewer {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let session = <AuthSession as FromRequestParts<AppState>>::from_request_parts(parts, state).await?;
        let viewer = parts
            .extensions
            .get::<ViewAs>()
            .map_or_else(|| session.viewer(), |view_as| view_as.0);
        Ok(Self { viewer, session })
    }
}

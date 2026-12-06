//! "View as player" (SPEC §4): a DM request carrying `X-View-As: <playerId>` is projected for that
//! player and may not change anything. Checked for every `/api` request that carries the header:
//! - no session, or not a DM → 400 `view_as_not_allowed`
//! - not an active player's id → 400 `view_as_invalid`
//! - anything but GET/HEAD → 403 `view_as_read_only`, except the four writes of the DM's own
//!   assistant chat ([`writes_only_own_chat`], ADR-149)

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
    if !matches!(parts.method, Method::GET | Method::HEAD)
        && !writes_only_own_chat(&parts.method, parts.uri.path())
    {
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

/// The writes a DM may still make while viewing as a player: creating a conversation with the
/// assistant, sending it a message, stopping its answer and deleting a conversation. They change
/// only the DM's own chat rows, never wiki content (ADR-149); the handlers derive what the
/// assistant may read from the effective viewer, so the player's limits apply. Anything else,
/// including near-misses of these paths, stays read-only.
///
/// `path` is the request path without the query string. Segments must be non-empty and exactly as
/// listed (no `.`/`..` tricks, no trailing slash), and ids must be UUIDs.
pub fn writes_only_own_chat(method: &Method, path: &str) -> bool {
    let segments: Vec<&str> = path.split('/').collect();
    let clean = segments.len() >= 2
        && segments[0].is_empty()
        && segments[1..]
            .iter()
            .all(|segment| !segment.is_empty() && *segment != "." && *segment != "..");
    if !clean {
        return false;
    }
    let is_id = |segment: &str| Uuid::parse_str(segment).is_ok();
    match (method, &segments[1..]) {
        (&Method::POST, ["api", "v1", "chat", "conversations"]) => true,
        (&Method::POST, ["api", "v1", "chat", "conversations", id, "messages" | "stop"]) => is_id(id),
        (&Method::DELETE, ["api", "v1", "chat", "conversations", id]) => is_id(id),
        _ => false,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0190a7a0-0000-7000-8000-000000000001";

    #[test]
    fn the_chat_writes_are_allowed() {
        assert!(writes_only_own_chat(&Method::POST, "/api/v1/chat/conversations"));
        for tail in ["messages", "stop"] {
            assert!(writes_only_own_chat(
                &Method::POST,
                &format!("/api/v1/chat/conversations/{ID}/{tail}")
            ));
        }
        assert!(writes_only_own_chat(
            &Method::DELETE,
            &format!("/api/v1/chat/conversations/{ID}")
        ));
    }

    #[test]
    fn near_misses_stay_read_only() {
        let near = [
            (Method::POST, "/api/v1/chat/conversations/".to_owned()),
            (Method::POST, format!("/api/v1/chat/conversations/{ID}/messages/")),
            (Method::POST, "/api/v1/chat/conversations/x/messages".to_owned()),
            (
                Method::POST,
                "/api/v1/chat/conversations/x/messages/../../pages".to_owned(),
            ),
            (
                Method::POST,
                format!("/api/v1/chat/conversations/{ID}/messages/extra"),
            ),
            (Method::POST, format!("/api/v1/chat/conversations/{ID}")),
            (Method::DELETE, "/api/v1/chat/conversations".to_owned()),
            (
                Method::DELETE,
                format!("/api/v1/chat/conversations/{ID}/messages"),
            ),
            (Method::PATCH, format!("/api/v1/chat/conversations/{ID}")),
            (Method::PUT, "/api/v1/chat/conversations".to_owned()),
            (Method::POST, "/api/v1/chat/status".to_owned()),
            // Confirming or declining a card changes the wiki: never as a viewed player.
            (
                Method::POST,
                format!("/api/v1/chat/conversations/{ID}/actions/{ID}/confirm"),
            ),
            (
                Method::POST,
                format!("/api/v1/chat/conversations/{ID}/actions/{ID}/decline"),
            ),
            (Method::POST, "/api/v1/pages".to_owned()),
            (Method::POST, "/chat/conversations".to_owned()),
            (Method::POST, "/api/v2/chat/conversations".to_owned()),
            (Method::POST, "/api//v1/chat/conversations".to_owned()),
            (Method::POST, "/api/v1/chat/./conversations".to_owned()),
            (
                Method::POST,
                "/api/v1/chat/conversations/%2e%2e/messages".to_owned(),
            ),
            (Method::POST, "api/v1/chat/conversations".to_owned()),
            (Method::POST, String::new()),
        ];
        for (method, path) in near {
            assert!(!writes_only_own_chat(&method, &path), "{method} {path}");
        }
    }
}

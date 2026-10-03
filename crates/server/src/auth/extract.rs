//! Request extractors for the signed-in user.

use std::time::Duration;

use axum::extract::{FromRequestParts, OptionalFromRequestParts};
use axum::http::request::Parts;
use loreforge_domain::accounts::Role;
use loreforge_domain::viewer::Viewer;
use uuid::Uuid;

use super::session::{self, CookieRefresh, TOUCH_INTERVAL_MS};
use crate::app::AppState;
use crate::clock::now_ms;
use crate::http::ApiError;
use crate::repo::{home, sessions};
use crate::services::home::{ACTIVITY_INTERVAL_MS, VISIT_GAP_MS};

/// How long a request waits for the writer to extend its session before skipping that for now.
const TOUCH_WRITER_WAIT: Duration = Duration::from_millis(50);

/// The signed-in user of this request. Rejects with 401 when there is no valid session; a
/// deactivated account's sessions stop working on the very next request.
#[derive(Debug, Clone)]
pub struct AuthSession {
    pub user_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub token_hash: [u8; 32],
}

impl AuthSession {
    pub fn viewer(&self) -> Viewer {
        Viewer::new(self.user_id, self.role)
    }
}

impl FromRequestParts<AppState> for AuthSession {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        <Self as OptionalFromRequestParts<AppState>>::from_request_parts(parts, state)
            .await?
            .ok_or_else(ApiError::unauthenticated)
    }
}

impl OptionalFromRequestParts<AppState> for AuthSession {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Option<Self>, Self::Rejection> {
        if let Some(cached) = parts.extensions.get::<Self>() {
            return Ok(Some(cached.clone()));
        }
        let Some((raw_token, token_hash)) = session::read_token(&parts.headers, &state.config) else {
            return Ok(None);
        };
        let now = now_ms();
        let Some(row) = sessions::find_active(&state.db.reader, &token_hash, now).await? else {
            return Ok(None);
        };
        let Some(role) = Role::parse(&row.role) else {
            return Err(ApiError::internal(format!("unknown role {:?}", row.role)));
        };

        // Sliding expiry, written at most once per TOUCH_INTERVAL_MS per session. A read waits only
        // briefly for the single writer: if it is busy, a later request extends the session.
        if now - row.last_seen_at >= TOUCH_INTERVAL_MS
            && let Ok(Ok(mut conn)) = tokio::time::timeout(TOUCH_WRITER_WAIT, state.db.writer.acquire()).await
        {
            let expires_at = now.saturating_add(session::ttl_ms(&state.config));
            match sessions::touch(&mut conn, &token_hash, row.user_id, now, expires_at).await {
                Ok(()) => {
                    if let Some(refresh) = parts.extensions.get::<CookieRefresh>() {
                        refresh.request(session::set_cookie(&state.config, &raw_token));
                    }
                }
                Err(err) => tracing::warn!(error = %err, "could not extend a session"),
            }
        }

        // A player's own requests make their visits (ADR-119); a DM viewing as a player is the
        // DM's session, so it never counts. Recorded at most once a minute, waiting as briefly.
        if role == Role::Player {
            let now = state.clock.now_ms();
            if row
                .active_at
                .is_none_or(|at| now - at >= ACTIVITY_INTERVAL_MS || now < at)
                && let Ok(Ok(mut conn)) =
                    tokio::time::timeout(TOUCH_WRITER_WAIT, state.db.writer.acquire()).await
                && let Err(err) = home::record_activity(&mut conn, row.user_id, now, VISIT_GAP_MS).await
            {
                tracing::warn!(error = %err, "could not record a visit");
            }
        }

        let session = Self {
            user_id: row.user_id,
            username: row.username,
            display_name: row.display_name,
            role,
            token_hash,
        };
        parts.extensions.insert(session.clone());
        Ok(Some(session))
    }
}

/// A signed-in DM. The role is checked before the handler looks anything up, so a player gets the
/// same 403 whatever the target (no existence oracle).
#[derive(Debug, Clone)]
pub struct RequireDm(pub AuthSession);

impl FromRequestParts<AppState> for RequireDm {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let session = <AuthSession as FromRequestParts<AppState>>::from_request_parts(parts, state).await?;
        // A DM viewing as a player gets exactly what that player would: DM-only endpoints refuse.
        let viewing_as = parts.extensions.get::<crate::http::view_as::ViewAs>().is_some();
        if session.role == Role::Dm && !viewing_as {
            Ok(Self(session))
        } else {
            Err(ApiError::forbidden())
        }
    }
}

//! CSRF protection (SPEC §11): state-changing API requests must carry an `Origin` header equal to
//! `PUBLIC_URL`'s origin (ADR-030). Browsers always send `Origin` on such requests; other clients
//! (the CLI, tests) must set it explicitly. Reads that only the app itself should start (the backup
//! and export downloads) also take [`SameOriginFetch`].

use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::error::ApiError;
use crate::app::AppState;

/// Refuses a GET that another site started. A link or redirect on another site is a top-level
/// navigation, which carries the `SameSite=Lax` session cookie; the browser's `Sec-Fetch-Site`
/// header tells it apart. Only `same-origin` (the app's own links), `none` (an address the person
/// typed or bookmarked) and no header at all (older browsers, the CLI, tests) pass.
#[derive(Debug, Clone, Copy)]
pub struct SameOriginFetch;

impl<S: Send + Sync> FromRequestParts<S> for SameOriginFetch {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        match parts.headers.get("sec-fetch-site").map(|value| value.as_bytes()) {
            None | Some(b"same-origin" | b"none") => Ok(Self),
            Some(_) => Err(ApiError::csrf_rejected()),
        }
    }
}

pub async fn require_same_origin(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let safe = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE
    );
    if safe || !request.uri().path().starts_with("/api/") {
        return next.run(request).await;
    }
    let origin_ok = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|origin| origin == state.config.public_origin);
    if origin_ok {
        next.run(request).await
    } else {
        ApiError::csrf_rejected().into_response()
    }
}

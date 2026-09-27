//! CSRF protection (SPEC §11): state-changing API requests must carry an `Origin` header equal to
//! `PUBLIC_URL`'s origin (ADR-030). Browsers always send `Origin` on such requests; other clients
//! (the CLI, tests) must set it explicitly.

use axum::extract::{Request, State};
use axum::http::{Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::error::ApiError;
use crate::app::AppState;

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

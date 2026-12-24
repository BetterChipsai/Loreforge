//! The manager's HTTP API, for Loreforge only: on an internal network, with a bearer token.
//!
//! - `GET /v1/health` (no token): the container's health check.
//! - `GET /v1/modules`, `GET /v1/modules/{key}`: state, containers, data, the current or last job.
//! - `GET /v1/modules/{key}/preflight[?modelBytes=n]`: Docker, GPU, the space an install needs.
//! - `POST /v1/modules/{key}/install` `{ "token"?: string, "model"?: string, "modelBytes"?: n }`:
//!   202 with the job. `model` names the language model to download instead of the module's
//!   default (ADR-161: the one the Assistant and Sourcebooks share); `modelBytes` is its size, sent
//!   when Loreforge knows it is missing.
//! - `POST /v1/modules/{key}/uninstall` `{ "deleteLibrary": bool, "deleteModels": bool }`: 202.
//!
//! Errors are `{ "error": { "code", "message" } }`.

// This is a separate service, not Loreforge's API: the INV-2 rules for `/api` routes (Reply,
// api_routes!) don't apply, and its replies are plain JSON.
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "the module manager's own small API, outside Loreforge's projection layer"
)]

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::auth::Token;
use crate::docker::Runner;
use crate::manager::{Error, Manager, ModelRequest};

struct Api<R> {
    manager: Arc<Manager<R>>,
    token: Token,
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({ "error": { "code": code, "message": message } })),
    )
        .into_response()
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = match self {
            Self::UnknownModule => StatusCode::NOT_FOUND,
            Self::Busy => StatusCode::CONFLICT,
            Self::TokenRequired | Self::InvalidToken | Self::ModelNotAllowed | Self::InvalidModel => {
                StatusCode::BAD_REQUEST
            }
            Self::Docker(_) | Self::ProjectUnknown => StatusCode::SERVICE_UNAVAILABLE,
        };
        error(status, self.code(), &self.to_string())
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct InstallBody {
    token: Option<String>,
    model: Option<String>,
    model_bytes: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PreflightQuery {
    model_bytes: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct UninstallBody {
    #[serde(default)]
    delete_library: bool,
    #[serde(default)]
    delete_models: bool,
}

/// A JSON object, or no body at all.
fn body<T: Default + DeserializeOwned>(bytes: &Bytes) -> Result<T, String> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(bytes).map_err(|err| format!("the body isn't valid: {err}"))
}

fn bad_request(message: &str) -> Response {
    error(StatusCode::BAD_REQUEST, "bad_request", message)
}

pub fn router<R: Runner>(manager: Arc<Manager<R>>, token: Token) -> Router {
    let api = Arc::new(Api { manager, token });
    let protected = Router::new()
        .route("/v1/modules", get(list::<R>))
        .route("/v1/modules/{key}", get(status::<R>))
        .route("/v1/modules/{key}/preflight", get(preflight::<R>))
        .route("/v1/modules/{key}/install", post(install::<R>))
        .route("/v1/modules/{key}/uninstall", post(uninstall::<R>))
        .route_layer(middleware::from_fn_with_state(Arc::clone(&api), authorize::<R>));
    Router::new()
        .route("/v1/health", get(|| async { Json(json!({ "ok": true })) }))
        .merge(protected)
        .fallback(|| async { error(StatusCode::NOT_FOUND, "not_found", "no such endpoint") })
        .layer(DefaultBodyLimit::max(4096))
        .with_state(api)
}

async fn authorize<R: Runner>(
    State(api): State<Arc<Api<R>>>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Response {
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    match presented {
        Some(token) if api.token.matches(token) => next.run(request).await,
        _ => error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "a valid bearer token is required",
        ),
    }
}

async fn list<R: Runner>(State(api): State<Arc<Api<R>>>) -> Result<Response, Error> {
    let modules = api.manager.statuses().await?;
    Ok(Json(json!({ "modules": modules })).into_response())
}

async fn status<R: Runner>(
    State(api): State<Arc<Api<R>>>,
    Path(key): Path<String>,
) -> Result<Response, Error> {
    Ok(Json(api.manager.status(&key).await?).into_response())
}

async fn preflight<R: Runner>(
    State(api): State<Arc<Api<R>>>,
    Path(key): Path<String>,
    query: Result<Query<PreflightQuery>, QueryRejection>,
) -> Result<Response, Error> {
    let Ok(Query(query)) = query else {
        return Ok(bad_request("the query isn't valid"));
    };
    Ok(Json(api.manager.preflight_for(&key, query.model_bytes).await?).into_response())
}

async fn install<R: Runner>(
    State(api): State<Arc<Api<R>>>,
    Path(key): Path<String>,
    bytes: Bytes,
) -> Response {
    let request: InstallBody = match body(&bytes) {
        Ok(request) => request,
        Err(message) => return bad_request(&message),
    };
    let model = match (request.model.as_deref(), request.model_bytes) {
        (Some(name), bytes) => match ModelRequest::new(name, bytes) {
            Ok(model) => Some(model),
            Err(err) => return err.into_response(),
        },
        (None, None) => None,
        (None, Some(_)) => return bad_request("modelBytes needs a model"),
    };
    match api.manager.install_with(&key, request.token.as_deref(), model) {
        Ok(job) => (StatusCode::ACCEPTED, Json(job)).into_response(),
        Err(err) => err.into_response(),
    }
}

async fn uninstall<R: Runner>(
    State(api): State<Arc<Api<R>>>,
    Path(key): Path<String>,
    bytes: Bytes,
) -> Response {
    let request: UninstallBody = match body(&bytes) {
        Ok(request) => request,
        Err(message) => return bad_request(&message),
    };
    match api
        .manager
        .uninstall(&key, request.delete_library, request.delete_models)
    {
        Ok(job) => (StatusCode::ACCEPTED, Json(job)).into_response(),
        Err(err) => err.into_response(),
    }
}

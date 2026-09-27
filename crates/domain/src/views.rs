//! View DTOs: the only shapes that are ever serialized to clients (SPEC §4, INV-2).
//! JSON is camelCase (SPEC §2).
//!
//! Non-content views (see `visibility::NON_CONTENT_TYPES`) hold only `&'static str`, so they
//! structurally cannot carry data read from the database.

use serde::Serialize;

/// Liveness and readiness of the server.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HealthView {
    pub status: HealthStatus,
    pub product: &'static str,
    pub version: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum HealthStatus {
    Ok,
}

/// The one error shape used by every endpoint (SPEC §2).
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    /// Stable machine-readable code, e.g. `not_found`. Clients localize by code.
    pub code: &'static str,
    /// Short English description. Never contains internals.
    pub message: &'static str,
    /// For validation errors: the request field at fault (camelCase).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<&'static str>,
}

/// Whether the instance still needs its first DM account (SPEC §3 first run).
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SetupStatusView {
    pub needs_setup: bool,
}

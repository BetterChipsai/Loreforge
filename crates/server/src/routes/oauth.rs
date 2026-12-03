//! The consent screen's API (ADR-151). The SPA page `/oauth/authorize` hands the raw query string
//! of an authorization request to the server, which validates all of it on every call (nothing the
//! browser sent earlier is trusted) and answers what to show, or where to send the person next.
//! Both calls are POSTs under `/api`, so they carry the CSRF origin check, and a request made
//! while viewing as a player is refused by the view-as guard: consent is always the signed-in
//! person's own.

use axum::extract::State;
use loreforge_domain::agents::{AgentScope, AgentScopes};
use loreforge_domain::oauth::{
    OAuthConsentDecisionView, OAuthConsentPreview, project_consent_decision, project_consent_preview,
};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::AuthSession;
use crate::http::{ApiError, ApiJson, Reply};
use crate::services::oauth;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(preview_oauth_consent))
        .routes(api_routes!(decide_oauth_consent))
}

/// The longest query string the consent screen forwards.
const MAX_QUERY_BYTES: usize = 8 * 1024;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OAuthConsentPreviewRequest {
    /// The raw query string of the `/oauth/authorize` page, without the leading `?`.
    pub query: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum OAuthDecision {
    Approve,
    Deny,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OAuthConsentDecisionRequest {
    /// The raw query string of the `/oauth/authorize` page, as in the preview.
    pub query: String,
    pub decision: OAuthDecision,
    /// What the person grants when approving. `read` is always included and `publish` includes
    /// `write`; players can grant only `read`.
    #[serde(default)]
    pub scopes: Vec<AgentScope>,
}

fn query_checked(query: &str) -> Result<(), ApiError> {
    if query.len() > MAX_QUERY_BYTES {
        return Err(oauth::oauth_request_invalid());
    }
    Ok(())
}

fn scope_refused() -> ApiError {
    ApiError::invalid_field(
        "invalid_token_scope",
        "Only a DM can create a token that writes or publishes.",
        "scopes",
    )
}

/// Checks an authorization request and describes what the consent screen shows.
#[utoipa::path(
    post, path = "/oauth/consent/preview", tag = "oauth", operation_id = "previewOAuthConsent",
    security(("session" = [])),
    request_body = OAuthConsentPreviewRequest,
    responses(
        (status = 200, description = "Ready to decide, or rejected with the error to hand back to the app.", body = OAuthConsentPreview),
        (status = 400, description = "The client or redirect URI is not valid. Nothing is redirected.", body = ErrorEnvelope),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 409, description = "OAuth is off (agent access switched off, or the site is not on HTTPS), or the person already holds 20 connected apps.", body = ErrorEnvelope),
    ),
)]
pub async fn preview_oauth_consent(
    State(state): State<AppState>,
    auth: AuthSession,
    ApiJson(request): ApiJson<OAuthConsentPreviewRequest>,
) -> Result<Reply<OAuthConsentPreview>, ApiError> {
    query_checked(&request.query)?;
    let preview = oauth::preview(&state, &auth, &request.query).await?;
    Ok(Reply::ok(project_consent_preview(preview)))
}

/// Approves or denies an authorization request and returns where to send the person.
#[utoipa::path(
    post, path = "/oauth/consent/decision", tag = "oauth", operation_id = "decideOAuthConsent",
    security(("session" = [])),
    request_body = OAuthConsentDecisionRequest,
    responses(
        (status = 200, description = "The app's redirect URI carrying the code (approved) or access_denied.", body = OAuthConsentDecisionView),
        (status = 400, description = "The request is not valid.", body = ErrorEnvelope),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 409, description = "OAuth is off, or the person already holds 20 connected apps.", body = ErrorEnvelope),
        (status = 422, description = "A player asked to grant write or publish.", body = ErrorEnvelope),
    ),
)]
pub async fn decide_oauth_consent(
    State(state): State<AppState>,
    auth: AuthSession,
    ApiJson(request): ApiJson<OAuthConsentDecisionRequest>,
) -> Result<Reply<OAuthConsentDecisionView>, ApiError> {
    query_checked(&request.query)?;
    let redirect_url = match request.decision {
        OAuthDecision::Deny => oauth::deny(&state, &request.query).await?,
        OAuthDecision::Approve => {
            let scopes = AgentScopes::normalize(&request.scopes);
            oauth::approve(&state, &auth, &request.query, &scopes, scope_refused).await?
        }
    };
    Ok(Reply::ok(project_consent_decision(redirect_url)))
}

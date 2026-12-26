//! The Plothole finder (ADR-162): a DM starts a check from the Assistant page, follows its progress
//! and reads, dismisses or deletes what it found. The pages are read in the background
//! (`crate::plot_holes`).
//!
//! DM only, in the DM's own view: `RequireDm` refuses players and view-as, and every DM sees every
//! check. A page or map a plot hole names is a link only while the DM can open it now.

use std::collections::HashSet;

use axum::extract::State;
use loreforge_domain::chat::StepTarget;
use loreforge_domain::plot_holes::{
    FindingRecord, KEEP_CHECKS, PlotHoleCheckView, PlotHoleScope, PlotHoleView, PlotHolesFacts,
    PlotHolesGrant, PlotHolesView, authorize_plot_holes, finding_refs, project_check, project_plot_hole,
    project_plot_holes,
};
use loreforge_domain::suggestions::SuggestionLanguage;
use loreforge_domain::views::ErrorEnvelope;
use loreforge_domain::visibility::Projected;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::{AuthSession, RequireDm};
use crate::chat::ActiveSource;
use crate::http::{ApiError, ApiJson, ApiPath, NoContent, Reply};
use crate::plot_holes::{self, Start};
use crate::repo::audience::ViewerKey;
use crate::repo::chat::{visible_map_ids, visible_page_ids};
use crate::repo::plot_holes::{self as repo, FindingRow};
use crate::services::accounts::begin_dm_write;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(get_plot_holes))
        .routes(api_routes!(start_plot_hole_check))
        .routes(api_routes!(get_plot_hole_check, delete_plot_hole_check))
        .routes(api_routes!(stop_plot_hole_check))
        .routes(api_routes!(update_plot_hole))
}

/// What to check.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartPlotHoleCheckRequest {
    /// The universe whose pages are read.
    pub universe_id: Uuid,
    /// The pages changed since the universe's last finished check (the default), or every page.
    #[serde(default)]
    pub scope: PlotHoleScope,
    /// The language the plot holes are written in (the DM's).
    #[serde(default)]
    pub language: SuggestionLanguage,
}

/// A plot hole dismissed, or brought back.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdatePlotHoleRequest {
    pub dismissed: bool,
}

fn grant(auth: &AuthSession) -> Result<PlotHolesGrant, ApiError> {
    authorize_plot_holes(&auth.viewer()).map_err(|_| ApiError::forbidden())
}

/// The pages and maps some plot holes name that the DM can open now.
struct Openable {
    pages: HashSet<Uuid>,
    maps: HashSet<Uuid>,
}

impl Openable {
    /// One batched check of everything `findings` name, as the DM, now.
    async fn of(state: &AppState, auth: &AuthSession, findings: &[FindingRecord]) -> Result<Self, ApiError> {
        let (mut pages, mut maps) = (Vec::new(), Vec::new());
        for (kind, id) in findings.iter().flat_map(finding_refs) {
            match kind {
                StepTarget::Page => pages.push(id),
                StepTarget::Map => maps.push(id),
            }
        }
        let viewer = ViewerKey::of(&auth.viewer());
        Ok(Self {
            pages: visible_page_ids(&state.db.reader, &viewer, &pages).await?,
            maps: visible_map_ids(&state.db.reader, &viewer, &maps).await?,
        })
    }

    fn can_open(&self, kind: StepTarget, id: Uuid) -> bool {
        match kind {
            StepTarget::Page => self.pages.contains(&id),
            StepTarget::Map => self.maps.contains(&id),
        }
    }
}

async fn check_view(
    state: &AppState,
    auth: &AuthSession,
    grant: &PlotHolesGrant,
    id: Uuid,
) -> Result<Projected<PlotHoleCheckView>, ApiError> {
    let row = repo::find_check(&state.db.reader, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let record = row.record(state.plot_holes.running() == Some(id))?;
    let findings = repo::list_findings(&state.db.reader, id)
        .await?
        .into_iter()
        .map(FindingRow::record)
        .collect::<Result<Vec<_>, _>>()?;
    let open = Openable::of(state, auth, &findings).await?;
    Ok(project_check(grant, &record, &findings, |kind, id| {
        open.can_open(kind, id)
    }))
}

/// Whether a check can start, the one running, and the latest checks (DM only).
#[utoipa::path(
    get, path = "/plot-holes", tag = "plotHoles", operation_id = "getPlotHoles",
    security(("session" = [])),
    responses(
        (status = 200, description = "The finder's state and the latest checks, newest first.", body = PlotHolesView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use the Plothole finder.", body = ErrorEnvelope),
    ),
)]
pub async fn get_plot_holes(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<PlotHolesView>, ApiError> {
    let grant = grant(&auth)?;
    let running = state.plot_holes.running();
    let rows = repo::list_checks(&state.db.reader, KEEP_CHECKS as i64).await?;
    let checks = rows
        .into_iter()
        .map(|row| {
            let id = row.id;
            row.record(running == Some(id))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let active = state.chat.active();
    let facts = PlotHolesFacts {
        available: active.available,
        cloud: active.answering_source() == ActiveSource::Cloud,
        running,
    };
    Ok(Reply::ok(project_plot_holes(&grant, facts, &checks)))
}

/// Starts a check: the pages are read in the background, one at a time (DM only).
#[utoipa::path(
    post, path = "/plot-holes/checks", tag = "plotHoles", operation_id = "startPlotHoleCheck",
    security(("session" = [])),
    request_body = StartPlotHoleCheckRequest,
    responses(
        (status = 201, description = "The check, running.", body = PlotHoleCheckView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use the Plothole finder.", body = ErrorEnvelope),
        (status = 404, description = "No such universe.", body = ErrorEnvelope),
        (status = 409, description = "A check is running already.", body = ErrorEnvelope),
        (status = 422, description = "The request is invalid, or no page is to be checked.", body = ErrorEnvelope),
        (status = 429, description = "Too many requests.", body = ErrorEnvelope),
        (status = 503, description = "The Assistant is not available.", body = ErrorEnvelope),
    ),
)]
pub async fn start_plot_hole_check(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<StartPlotHoleCheckRequest>,
) -> Result<Reply<PlotHoleCheckView>, ApiError> {
    let grant = grant(&auth)?;
    // The chat's quota: both spend the same model.
    state.limits.check_chat(auth.user_id)?;
    let id = plot_holes::start(
        &state,
        &auth,
        Start {
            universe: request.universe_id,
            scope: request.scope,
            language: request.language,
        },
    )
    .await?;
    Ok(Reply::created(check_view(&state, &auth, &grant, id).await?))
}

/// One check, with the plot holes found so far (DM only).
#[utoipa::path(
    get, path = "/plot-holes/checks/{id}", tag = "plotHoles", operation_id = "getPlotHoleCheck",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Check id")),
    responses(
        (status = 200, description = "The check and its plot holes, in the order they were found.", body = PlotHoleCheckView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use the Plothole finder.", body = ErrorEnvelope),
        (status = 404, description = "No such check.", body = ErrorEnvelope),
    ),
)]
pub async fn get_plot_hole_check(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<PlotHoleCheckView>, ApiError> {
    let grant = grant(&auth)?;
    Ok(Reply::ok(check_view(&state, &auth, &grant, id).await?))
}

/// Deletes a check that isn't running, with its plot holes (DM only).
#[utoipa::path(
    delete, path = "/plot-holes/checks/{id}", tag = "plotHoles", operation_id = "deletePlotHoleCheck",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Check id")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use the Plothole finder.", body = ErrorEnvelope),
        (status = 404, description = "No such check.", body = ErrorEnvelope),
        (status = 409, description = "The check is running: stop it first.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_plot_hole_check(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    grant(&auth)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    // Checked under the write lock: a running check gives up its slot only after its last write.
    if state.plot_holes.running() == Some(id) {
        return Err(ApiError::plot_holes_running());
    }
    if !repo::delete_check(&mut tx, id).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    Ok(NoContent::new())
}

/// Stops a running check and drops the page it is reading; what it found so far is kept. A check that
/// already ended is returned as it is (DM only).
#[utoipa::path(
    post, path = "/plot-holes/checks/{id}/stop", tag = "plotHoles", operation_id = "stopPlotHoleCheck",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Check id")),
    responses(
        (status = 200, description = "The check; it reads as stopped once its last write is done.", body = PlotHoleCheckView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use the Plothole finder.", body = ErrorEnvelope),
        (status = 404, description = "No such check.", body = ErrorEnvelope),
    ),
)]
pub async fn stop_plot_hole_check(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<PlotHoleCheckView>, ApiError> {
    let grant = grant(&auth)?;
    if state.plot_holes.stop(id) {
        tracing::info!(user = %auth.user_id, check = %id, "plot hole check stopped");
    }
    Ok(Reply::ok(check_view(&state, &auth, &grant, id).await?))
}

/// Dismisses a plot hole, or brings it back. A dismissed plot hole is not reported again by later
/// checks of the universe (DM only).
#[utoipa::path(
    put, path = "/plot-holes/findings/{id}", tag = "plotHoles", operation_id = "updatePlotHole",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Plot hole id")),
    request_body = UpdatePlotHoleRequest,
    responses(
        (status = 200, description = "The plot hole.", body = PlotHoleView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use the Plothole finder.", body = ErrorEnvelope),
        (status = 404, description = "No such plot hole.", body = ErrorEnvelope),
        (status = 422, description = "The request is invalid.", body = ErrorEnvelope),
    ),
)]
pub async fn update_plot_hole(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdatePlotHoleRequest>,
) -> Result<Reply<PlotHoleView>, ApiError> {
    let grant = grant(&auth)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let row = repo::set_dismissed(&mut tx, id, request.dismissed, state.clock.now_ms())
        .await?
        .ok_or_else(ApiError::not_found)?;
    tx.commit().await?;
    let finding = row.record()?;
    let open = Openable::of(&state, &auth, std::slice::from_ref(&finding)).await?;
    Ok(Reply::ok(project_plot_hole(&grant, &finding, |kind, id| {
        open.can_open(kind, id)
    })))
}

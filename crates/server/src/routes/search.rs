//! Search (SPEC §7). Until M7 adds full text, `mode=full` searches titles too; the contract stays
//! the same. Results come only from pages the viewer can see (INV-8).

use axum::extract::{Query, State};
use loreforge_domain::pages::{PageKind, SearchCandidate, SearchHitView, project_search};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::http::{ApiError, CurrentViewer, Reply};
use crate::repo::audience::ViewerKey;
use crate::repo::pages;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(api_routes!(search_pages))
}

#[derive(Debug, Clone, Copy, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum SearchMode {
    #[default]
    Titles,
    Full,
}

#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SearchQuery {
    /// What to look for. Matching ignores case and accents.
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    #[param(inline)]
    pub mode: SearchMode,
    /// Only pages of this kind.
    #[param(inline)]
    pub kind: Option<PageKind>,
    /// Only pages of this universe.
    pub universe: Option<Uuid>,
    /// At most this many hits (1–50, default 20).
    pub limit: Option<u8>,
}

/// Pages whose titles match the query, among those the viewer can see.
#[utoipa::path(
    get, path = "/search", tag = "search", operation_id = "searchPages",
    security(("session" = [])),
    params(SearchQuery),
    responses(
        (status = 200, description = "Matching pages, best first.", body = Vec<SearchHitView>),
        (status = 422, description = "The search parameters are not valid.", body = loreforge_domain::views::ErrorEnvelope),
    ),
)]
pub async fn search_pages(
    State(state): State<AppState>,
    current: CurrentViewer,
    query: Result<Query<SearchQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Reply<Vec<SearchHitView>>, ApiError> {
    let Query(query) = query.map_err(|_| {
        ApiError::new(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_query",
            "The search parameters are not valid.",
        )
    })?;
    let limit = usize::from(query.limit.unwrap_or(20).clamp(1, 50));
    let viewer = current.viewer;
    let rows = pages::search_candidates(
        &state.db.reader,
        &ViewerKey::of(&viewer),
        query.universe,
        query.kind.map(PageKind::as_str),
    )
    .await?;
    let candidates = rows
        .into_iter()
        .map(|row| {
            Ok(SearchCandidate {
                node: row.node()?,
                universe_id: row.universe_id,
                universe_audience: row.universe_audience()?,
                summary: row.summary,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    Ok(Reply::ok(project_search(&viewer, &query.q, &candidates, limit)))
}

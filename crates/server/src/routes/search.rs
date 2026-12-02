//! Search (SPEC §7): titles first, then (with `mode=full`) full text with snippets. Titles match
//! among the pages the viewer can see; full text matches in the viewer's own index, built from
//! their projection of each page, joined with the page's live visibility (INV-8, ADR-118). The
//! mention picker uses `mode=titles`.

use axum::extract::{Query, State};
use loreforge_domain::pages::{PageKind, SearchHitView};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::http::{ApiError, CurrentViewer, Reply};
use crate::services::catalog::{self, SearchParams};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(api_routes!(search_pages))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum SearchMode {
    /// Titles only (the mention picker).
    #[default]
    Titles,
    /// Titles first, then full text with snippets (the search palette).
    Full,
}

#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SearchQuery {
    /// What to look for. Matching ignores case and accents; full text matches every word, the last
    /// one as a prefix.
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

/// Pages matching the query among those the viewer can see: titles first, best first; with
/// `mode=full`, then pages whose text matches, each with a snippet.
#[utoipa::path(
    get, path = "/search", tag = "search", operation_id = "searchPages",
    security(("session" = [])),
    params(SearchQuery),
    responses(
        (status = 200, description = "Matching pages: title matches first, then (mode=full) text matches with snippets.", body = Vec<SearchHitView>),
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
    let mut conn = state.db.reader.begin().await?;
    let params = SearchParams {
        query: query.q,
        mode: match query.mode {
            SearchMode::Titles => catalog::SearchMode::Titles,
            SearchMode::Full => catalog::SearchMode::Full,
        },
        kind: query.kind,
        universe: query.universe,
        limit: query.limit,
    };
    Ok(Reply::ok(
        catalog::search(&mut conn, &current.viewer, &params).await?,
    ))
}

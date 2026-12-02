//! Listings shared by the REST routes and the agent tools (INV-2: one code path). Each function
//! takes the viewer and returns only what the projection layer built for them.

use loreforge_domain::pages::{
    PageKind, SearchCandidate, SearchHitView, TextHitCandidate, match_expression, project_full_search,
    project_search,
};
use loreforge_domain::universes::{UniverseView, project_universes};
use loreforge_domain::viewer::Viewer;
use loreforge_domain::visibility::Projected;
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::http::ApiError;
use crate::repo::audience::ViewerKey;
use crate::repo::{derived, pages, universes};
use crate::services::derive::state_key;

/// The most hits a search returns, and what it returns without a limit.
pub const SEARCH_MAX_LIMIT: u8 = 50;
pub const SEARCH_DEFAULT_LIMIT: u8 = 20;

/// The universes the viewer can see, by name.
pub async fn universe_list(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
) -> Result<Projected<Vec<UniverseView>>, ApiError> {
    let rows = universes::list_visible(&mut *conn, &ViewerKey::of(viewer)).await?;
    let records = rows
        .into_iter()
        .map(universes::UniverseRow::into_record)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(project_universes(viewer, &records))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SearchMode {
    /// Titles only.
    #[default]
    Titles,
    /// Titles first, then full text with snippets.
    Full,
}

#[derive(Debug, Clone, Default)]
pub struct SearchParams {
    pub query: String,
    pub mode: SearchMode,
    pub kind: Option<PageKind>,
    pub universe: Option<Uuid>,
    /// Clamped to 1–50; 20 when absent.
    pub limit: Option<u8>,
}

fn candidate(row: pages::CandidateRow) -> Result<SearchCandidate, ApiError> {
    Ok(SearchCandidate {
        node: row.node()?,
        universe_id: row.universe_id,
        universe_audience: row.universe_audience()?,
        summary: row.summary,
    })
}

/// Pages matching the query among those the viewer can see: titles first, best first; in full
/// mode, then pages whose text matches in the viewer's own index, each with a snippet (INV-8).
pub async fn search(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    params: &SearchParams,
) -> Result<Projected<Vec<SearchHitView>>, ApiError> {
    let limit = usize::from(
        params
            .limit
            .unwrap_or(SEARCH_DEFAULT_LIMIT)
            .clamp(1, SEARCH_MAX_LIMIT),
    );
    let key = ViewerKey::of(viewer);
    let kind = params.kind.map(PageKind::as_str);
    let candidates = pages::search_candidates(&mut *conn, &key, params.universe, kind)
        .await?
        .into_iter()
        .map(candidate)
        .collect::<Result<Vec<_>, ApiError>>()?;
    if params.mode == SearchMode::Titles {
        return Ok(project_search(viewer, &params.query, &candidates, limit));
    }

    let mut text_hits = Vec::new();
    if let Some(expression) = match_expression(&params.query)
        && let Some(table) = derived::slot_of(&mut *conn, &state_key(viewer)).await?
    {
        // Enough to fill the list after the title hits drop out.
        let wanted = i64::try_from(limit * 2).unwrap_or(100);
        for row in derived::text_hits(
            &mut *conn,
            table,
            &expression,
            &key,
            params.universe,
            kind,
            wanted,
        )
        .await?
        {
            text_hits.push(TextHitCandidate {
                candidate: candidate(row.candidate)?,
                snippet: row.snippet,
            });
        }
    }
    Ok(project_full_search(
        viewer,
        &params.query,
        &candidates,
        &text_hits,
        limit,
    ))
}

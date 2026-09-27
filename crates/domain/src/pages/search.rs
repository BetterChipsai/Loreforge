//! Title search (SPEC §7) over the pages a viewer can see. Used by the mention picker and, until
//! M7 adds full text, by search. Matching happens only on visible candidates (INV-8).

use serde::Serialize;
use uuid::Uuid;

use super::tree::PageNode;
use super::{PageKind, page_visible};
use crate::audience::Audience;
use crate::viewer::Viewer;
use crate::visibility::Projected;

/// A page the search may consider.
#[derive(Debug, Clone)]
pub struct SearchCandidate {
    pub node: PageNode,
    pub universe_id: Uuid,
    pub universe_audience: Audience,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SearchHitView {
    pub id: Uuid,
    pub title: String,
    pub slug: String,
    pub kind: PageKind,
    pub universe_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// Case- and accent-insensitive form used for matching ("Ä" matches "a").
fn fold(text: &str) -> String {
    deunicode::deunicode(text).to_lowercase()
}

/// Titles starting with the query come first, then titles with a word starting with it, then
/// titles containing it; ties go by title.
fn rank(title: &str, query: &str) -> Option<u8> {
    let title = fold(title);
    if title.starts_with(query) {
        Some(0)
    } else if title
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.starts_with(query))
    {
        Some(1)
    } else if title.contains(query) {
        Some(2)
    } else {
        None
    }
}

/// Up to `limit` visible pages whose titles match `query`.
pub fn project_search(
    viewer: &Viewer,
    query: &str,
    candidates: &[SearchCandidate],
    limit: usize,
) -> Projected<Vec<SearchHitView>> {
    let query = fold(query.trim());
    if query.is_empty() {
        return Projected::new(Vec::new());
    }
    let mut hits: Vec<(u8, &SearchCandidate)> = candidates
        .iter()
        .filter(|candidate| {
            page_visible(
                viewer,
                &candidate.universe_audience,
                &candidate.node.audience,
                candidate.node.deleted,
            )
        })
        .filter_map(|candidate| rank(&candidate.node.title, &query).map(|rank| (rank, candidate)))
        .collect();
    hits.sort_by(|(rank_a, a), (rank_b, b)| {
        rank_a
            .cmp(rank_b)
            .then_with(|| a.node.title.to_lowercase().cmp(&b.node.title.to_lowercase()))
            .then_with(|| a.node.id.cmp(&b.node.id))
    });
    Projected::new(
        hits.into_iter()
            .take(limit)
            .map(|(_, candidate)| SearchHitView {
                id: candidate.node.id,
                title: candidate.node.title.clone(),
                slug: candidate.node.slug.clone(),
                kind: candidate.node.kind,
                universe_id: candidate.universe_id,
                summary: candidate.summary.clone(),
            })
            .collect(),
    )
}

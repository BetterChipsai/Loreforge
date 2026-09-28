//! Page lists (SPEC §10: characters with filters, sessions by number, regions and sites). Every
//! item and every filter is worked out from the viewer's own projection, never from stored values,
//! so a hidden status neither shows nor matches a filter (ADR-016, INV-8).

use serde::Serialize;
use uuid::Uuid;

use super::tree::PageNode;
use super::views::TagView;
use super::{PageKind, TagRecord, effective_audience, page_visible};
use crate::fields::FactValue;
use crate::kinds::Sheet;
use crate::sheets::FactView;
use crate::universes::UniverseRecord;
use crate::viewer::Viewer;
use crate::visibility::Projected;

/// A page in a list, as the viewer may see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageListItemView {
    pub id: Uuid,
    pub title: String,
    pub slug: String,
    pub kind: PageKind,
    /// Quick facts the viewer may see (e.g. `quickFacts.status`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub facts: Vec<FactView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<TagView>,
}

/// A page that may belong in a list.
#[derive(Debug, Clone)]
pub struct ListCandidate {
    pub node: PageNode,
    pub sheet: Option<Sheet>,
    pub tags: Vec<TagRecord>,
}

/// What to list. `kind_filter` values (`type`, `status`) match a fact's option key or free value.
#[derive(Debug, Clone, Default)]
pub struct ListFilter {
    pub kind: Option<PageKind>,
    pub type_: Option<String>,
    pub status: Option<String>,
    /// A tag name (case-insensitive), among the tags the viewer may see.
    pub tag: Option<String>,
}

fn matches(fact: Option<FactValue>, wanted: Option<&str>) -> bool {
    let Some(wanted) = wanted else { return true };
    match fact {
        Some(FactValue::Choice(choice)) => match choice {
            crate::fields::Choice::Key(key) => key == wanted,
            crate::fields::Choice::Other(value) => value.eq_ignore_ascii_case(wanted),
        },
        Some(FactValue::Text(text)) => text.eq_ignore_ascii_case(wanted),
        Some(FactValue::Number(number)) => number.to_string() == wanted,
        None => false,
    }
}

/// The pages of `universe` the viewer may see that pass `filter`: session logs by the number the
/// viewer may see (unnumbered last), everything else by title. `None` if the viewer may not see
/// the universe.
pub fn project_page_list(
    viewer: &Viewer,
    universe: &UniverseRecord,
    candidates: &[ListCandidate],
    filter: &ListFilter,
) -> Option<Projected<Vec<PageListItemView>>> {
    if !universe.audience.admits(viewer) {
        return None;
    }
    let tag = filter.tag.as_deref().map(str::to_lowercase);
    let none_visible = |_: Uuid| false;
    let mut items: Vec<(Option<i64>, PageListItemView)> = Vec::new();
    for candidate in candidates {
        let node = &candidate.node;
        if !page_visible(viewer, &universe.audience, &node.audience, node.deleted)
            || filter.kind.is_some_and(|kind| kind != node.kind)
        {
            continue;
        }
        let page_audience = effective_audience(&universe.audience, &node.audience);
        let sheet = candidate
            .sheet
            .as_ref()
            .map(|sheet| sheet.project(viewer, &page_audience, &none_visible));
        let fact = |name: &str| sheet.as_ref().and_then(|sheet| sheet.filter_value(name));
        if !matches(fact("type"), filter.type_.as_deref())
            || !matches(fact("status"), filter.status.as_deref())
        {
            continue;
        }
        let tags: Vec<TagView> = candidate
            .tags
            .iter()
            .filter(|tag| viewer.is_dm() || tag.player_visible)
            .map(|tag| TagView {
                name: tag.name.clone(),
                player_visible: viewer.is_dm().then_some(tag.player_visible),
            })
            .collect();
        if let Some(wanted) = &tag
            && !tags.iter().any(|tag| tag.name.to_lowercase() == *wanted)
        {
            continue;
        }
        let number = sheet.as_ref().and_then(Sheet::session_number);
        items.push((
            number,
            PageListItemView {
                id: node.id,
                title: node.title.clone(),
                slug: node.slug.clone(),
                kind: node.kind,
                facts: sheet.as_ref().map(Sheet::facts).unwrap_or_default(),
                tags,
            },
        ));
    }
    items.sort_by(|(a_number, a), (b_number, b)| {
        (a_number.is_none(), *a_number, a.title.to_lowercase(), a.id).cmp(&(
            b_number.is_none(),
            *b_number,
            b.title.to_lowercase(),
            b.id,
        ))
    });
    Some(Projected::new(items.into_iter().map(|(_, item)| item).collect()))
}

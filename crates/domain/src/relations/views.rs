//! Relations as one viewer sees them from one page (SPEC §5.3, INV-3, INV-5).
//!
//! A relation's effective audience is its own, narrowed by both endpoint pages (each narrowed by
//! its universe) and by the gate each endpoint's sheet puts on relations of that kind (ADR-023).
//! A relation with a trashed or hidden endpoint doesn't exist for the viewer (INV-5).

use serde::Serialize;
use uuid::Uuid;

use super::record::{RelationNotes, RelationRecord};
use super::{RelationKind, Side};
use crate::audience::Audience;
use crate::dates::InWorldDate;
use crate::fields::SectionFields;
use crate::pages::{PageLinkView, PageNode, effective_audience};
use crate::viewer::Viewer;

/// One end of a relation, with what decides its visibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationEnd {
    pub node: PageNode,
    pub universe_audience: Audience,
    /// The gate this page's sheet puts on relations of this kind at this end, if any.
    pub gate: Option<Audience>,
}

/// A relation with both ends loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationCandidate {
    pub record: RelationRecord,
    pub source: RelationEnd,
    pub target: RelationEnd,
}

impl RelationCandidate {
    /// The relation's effective audience; `None` when an endpoint is in the trash.
    pub fn effective(&self) -> Option<Audience> {
        if self.source.node.deleted || self.target.node.deleted {
            return None;
        }
        let mut audience = self.record.audience.clone();
        for end in [&self.source, &self.target] {
            audience = audience.intersect(&effective_audience(&end.universe_audience, &end.node.audience));
            if let Some(gate) = &end.gate {
                audience = audience.intersect(gate);
            }
        }
        Some(audience)
    }

    pub fn visible_to(&self, viewer: &Viewer) -> bool {
        self.effective().is_some_and(|audience| audience.admits(viewer))
    }

    /// The end of the relation that is `page` (for symmetric kinds, whichever end it is).
    pub fn side_of(&self, page: Uuid) -> Option<Side> {
        if self.record.source == page {
            Some(Side::Source)
        } else if self.record.target == page {
            Some(Side::Target)
        } else {
            None
        }
    }
}

/// Which way a relation reads from the viewed page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    /// The viewed page is the source: read with the forward label ("parent of").
    Outgoing,
    /// The viewed page is the target: read with the inverse label ("child of").
    Incoming,
}

/// Attitudes relative to the viewed page (SPEC §5.3: −3…+3 each way).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AttitudeView {
    /// The viewed page's attitude toward the other page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toward_other: Option<i8>,
    /// The other page's attitude toward the viewed page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_other: Option<i8>,
}

/// What only DMs see about a relation: its audiences and the raw stored orientation, for editing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RelationDmView {
    pub version: i64,
    pub audience: Audience,
    /// Own ∩ both pages ∩ the sections showing it on each page.
    pub effective_audience: Audience,
    pub source_page_id: Uuid,
    pub target_page_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_inverse: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attitude_forward: Option<i8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attitude_backward: Option<i8>,
}

/// A relation as one viewer sees it from one page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RelationView {
    pub id: Uuid,
    pub kind: RelationKind,
    pub direction: Direction,
    /// Custom relations: the label for this direction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub other: PageLinkView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub descriptor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attitude: Option<AttitudeView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<InWorldDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<InWorldDate>,
    #[serde(skip_serializing_if = "crate::fields::section_is_empty")]
    pub notes: RelationNotes,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dm: Option<RelationDmView>,
}

/// Projects a relation for `viewer` as seen from `page`. `None` when the viewer may not see it
/// or `page` isn't one of its ends.
pub fn project_relation(viewer: &Viewer, page: Uuid, candidate: &RelationCandidate) -> Option<RelationView> {
    let effective = candidate.effective()?;
    if !effective.admits(viewer) {
        return None;
    }
    let side = candidate.side_of(page)?;
    let record = &candidate.record;
    let content = &record.content;
    let (direction, other, label, toward, from) = match side {
        Side::Source => (
            Direction::Outgoing,
            &candidate.target,
            &content.custom_label,
            content.attitude_forward,
            content.attitude_backward,
        ),
        Side::Target => (
            Direction::Incoming,
            &candidate.source,
            &content.custom_inverse,
            content.attitude_backward,
            content.attitude_forward,
        ),
    };
    let mut notes = content.notes.clone();
    if !viewer.is_dm() {
        let none_visible = |_: Uuid| false;
        for (slot, meta) in SectionFields::slots_mut(&mut notes)
            .into_iter()
            .zip(RelationNotes::FIELDS)
        {
            slot.project(meta, viewer, &effective, &none_visible);
        }
    }
    let attitude = (toward.is_some() || from.is_some()).then_some(AttitudeView {
        toward_other: toward,
        from_other: from,
    });
    Some(RelationView {
        id: record.id,
        kind: record.kind,
        direction,
        label: label.clone(),
        other: PageLinkView::from_node(&other.node),
        descriptor: content.descriptor.clone(),
        attitude,
        since: content.since.clone(),
        until: content.until.clone(),
        notes,
        dm: viewer.is_dm().then(|| RelationDmView {
            version: record.version,
            audience: record.audience.clone(),
            effective_audience: effective.clone(),
            source_page_id: record.source,
            target_page_id: record.target,
            custom_label: content.custom_label.clone(),
            custom_inverse: content.custom_inverse.clone(),
            attitude_forward: content.attitude_forward,
            attitude_backward: content.attitude_backward,
        }),
    })
}

/// A relation as the reply to a DM's write, seen from `page` (INV-2: through the projector).
pub fn project_relation_reply(
    viewer: &Viewer,
    page: Uuid,
    candidate: &RelationCandidate,
) -> Option<crate::visibility::Projected<RelationView>> {
    project_relation(viewer, page, candidate).map(crate::visibility::Projected::new)
}

/// Orders relations for display: by kind, then the other page's title, then id.
pub fn sort_relations(relations: &mut [RelationView]) {
    relations.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.other.title.to_lowercase().cmp(&b.other.title.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
}

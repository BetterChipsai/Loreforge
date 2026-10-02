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
    /// What contains the relation: both endpoint pages (each narrowed by its universe) and the
    /// gate each end puts on it. `None` when an endpoint is in the trash.
    pub fn container(&self) -> Option<Audience> {
        if self.source.node.deleted || self.target.node.deleted {
            return None;
        }
        let mut audience = Audience::AllPlayers;
        for end in [&self.source, &self.target] {
            audience = audience.intersect(&effective_audience(&end.universe_audience, &end.node.audience));
            if let Some(gate) = &end.gate {
                audience = audience.intersect(gate);
            }
        }
        Some(audience)
    }

    /// The relation's effective audience: its own within its container; `None` when an endpoint
    /// is in the trash.
    pub fn effective(&self) -> Option<Audience> {
        self.container()
            .map(|container| self.record.audience.intersect(&container))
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
    /// Both pages ∩ the sections showing it on each page, without its own audience: the editor
    /// shows how a draft audience would be narrowed (INV-3).
    pub container_audience: Audience,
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
    let container = candidate.container()?;
    let effective = candidate.record.audience.intersect(&container);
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
            container_audience: container,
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

#[cfg(test)]
mod tests {
    use time::OffsetDateTime;

    use super::*;
    use crate::accounts::Role;
    use crate::pages::PageKind;
    use crate::relations::RelationContent;

    fn end(id: u128, audience: Audience, gate: Option<Audience>) -> RelationEnd {
        RelationEnd {
            node: PageNode {
                id: Uuid::from_u128(id),
                parent_id: None,
                kind: PageKind::Character,
                title: format!("page {id}"),
                slug: format!("page-{id}"),
                audience,
                deleted: false,
            },
            universe_audience: Audience::AllPlayers,
            gate,
        }
    }

    fn candidate(own: Audience, source: RelationEnd, target: RelationEnd) -> RelationCandidate {
        RelationCandidate {
            record: RelationRecord {
                id: Uuid::from_u128(100),
                source: source.node.id,
                target: target.node.id,
                kind: RelationKind::SiblingOf,
                content: RelationContent::default(),
                audience: own,
                version: 1,
                created_at: OffsetDateTime::UNIX_EPOCH,
                updated_at: OffsetDateTime::UNIX_EPOCH,
            },
            source,
            target,
        }
    }

    fn dm() -> Viewer {
        Viewer::new(Uuid::from_u128(99), Role::Dm)
    }

    #[test]
    fn the_container_is_both_pages_and_gates_without_the_relations_own_audience() {
        let a = Uuid::from_u128(7);
        let b = Uuid::from_u128(8);
        // Own DM-only (the default) between a page all players see and one only A and B see,
        // gated to A on the target's sheet.
        let relation = candidate(
            Audience::Dm,
            end(1, Audience::AllPlayers, None),
            end(2, Audience::players([a, b]), Some(Audience::players([a]))),
        );
        let view = project_relation(&dm(), Uuid::from_u128(1), &relation).expect("DMs see every relation");
        let dm_view = view.dm.expect("DMs get the DM block");
        assert_eq!(dm_view.audience, Audience::Dm);
        assert_eq!(dm_view.effective_audience, Audience::Dm);
        // The editor narrows a draft "All players" to A, not to the stored "DM only".
        assert_eq!(dm_view.container_audience, Audience::players([a]));
        assert_eq!(
            dm_view.effective_audience,
            dm_view.audience.intersect(&dm_view.container_audience)
        );
    }

    #[test]
    fn the_effective_audience_is_the_own_audience_within_the_container() {
        let a = Uuid::from_u128(7);
        let relation = candidate(
            Audience::AllPlayers,
            end(1, Audience::players([a]), None),
            end(2, Audience::AllPlayers, None),
        );
        assert_eq!(relation.container(), Some(Audience::players([a])));
        assert_eq!(relation.effective(), Some(Audience::players([a])));
        let mut trashed = relation;
        trashed.target.node.deleted = true;
        assert_eq!(trashed.container(), None);
        assert_eq!(trashed.effective(), None);
    }

    #[test]
    fn players_get_no_dm_block_and_so_no_container() {
        let player = Viewer::new(Uuid::from_u128(7), Role::Player);
        let relation = candidate(
            Audience::AllPlayers,
            end(1, Audience::AllPlayers, None),
            end(2, Audience::AllPlayers, None),
        );
        let view = project_relation(&player, Uuid::from_u128(2), &relation)
            .expect("the relation is open to all players");
        assert!(view.dm.is_none());
        assert_eq!(view.direction, Direction::Incoming);
    }
}

//! Revisions (SPEC §5.1, ADR-025): snapshots of a page's content, line diffs, and the checks that
//! make restoring a revision that would reveal hidden content (or a relation the sheet hides) an
//! explicit decision.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::{NotPermitted, Role};
use crate::audience::Audience;
use crate::fields::SectionFields;
use crate::kinds::{Sheet, StoredSheet};
use crate::relations::{RelationCandidate, RelationKind, Side};
use crate::richtext::{self, Doc, extract_text_lines, extract_text_units, image_label};
use crate::viewer::Viewer;
use crate::visibility::Projected;

use super::PageImage;

const SNAPSHOT_SCHEMA: u32 = 1;

const fn snapshot_schema() -> u32 {
    SNAPSHOT_SCHEMA
}

/// The content a revision captures. Audiences of the page itself and its place in the tree are not
/// part of it, so restoring never moves or re-publishes a page (ADR-025).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionSnapshot {
    #[serde(default = "snapshot_schema")]
    pub schema_version: u32,
    pub title: String,
    #[serde(default)]
    pub summary: Option<String>,
    pub body: Doc,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<PageImage>,
    /// The sheet of kinds that have one (absent in snapshots of generic pages).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<StoredSheet>,
}

impl RevisionSnapshot {
    pub fn new(
        title: String,
        summary: Option<String>,
        body: Doc,
        tags: Vec<String>,
        image: Option<PageImage>,
        sheet: Option<Sheet>,
    ) -> Self {
        Self {
            schema_version: SNAPSHOT_SCHEMA,
            title,
            summary,
            body,
            tags,
            image,
            sheet: sheet.map(StoredSheet),
        }
    }

    pub fn sheet(&self) -> Option<&Sheet> {
        self.sheet.as_ref().map(|stored| &stored.0)
    }

    fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("# {}", self.title)];
        if let Some(summary) = &self.summary {
            lines.push(format!("> {summary}"));
        }
        if !self.tags.is_empty() {
            lines.push(format!("Tags: {}", self.tags.join(", ")));
        }
        if let Some(image) = &self.image {
            let alt = image.alt.as_deref().unwrap_or("");
            lines.push(
                format!("Image {}: {alt}", image_label(image.asset_id))
                    .trim_end()
                    .to_owned(),
            );
        }
        lines.extend(extract_text_lines(&self.body));
        if let Some(sheet) = self.sheet() {
            lines.extend(sheet.diff_lines());
        }
        lines
    }
}

/// A stored revision.
#[derive(Debug, Clone)]
pub struct RevisionRecord {
    pub id: Uuid,
    pub page_id: Uuid,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub author: Option<String>,
    /// The name of the agent token the revision was written through, as it was then (ADR-146).
    pub via_token_name: Option<String>,
    pub snapshot: RevisionSnapshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum DiffKind {
    Unchanged,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DiffLineView {
    pub kind: DiffKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RevisionSummaryView {
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Autosaves by the same person within 10 minutes update one revision.
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// The agent token this revision came through, by the name it had then (DMs only; ADR-146).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_token_name: Option<String>,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RevisionDetailView {
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// The agent token this revision came through, by the name it had then (DMs only; ADR-146).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_token_name: Option<String>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub body: Doc,
    pub tags: Vec<String>,
    /// What restoring this revision would change, line by line, from the current content.
    pub changes: Vec<DiffLineView>,
    /// Restoring would let some player see content, or a relation the sheet gates, that is hidden
    /// from them now.
    pub widens_audience: bool,
}

/// Line diff from `from` to `to`.
pub fn diff_snapshots(from: &RevisionSnapshot, to: &RevisionSnapshot) -> Vec<DiffLineView> {
    let old = from.lines();
    let new = to.lines();
    let old: Vec<&str> = old.iter().map(String::as_str).collect();
    let new: Vec<&str> = new.iter().map(String::as_str).collect();
    TextDiff::from_slices(&old, &new)
        .iter_all_changes()
        .map(|change| DiffLineView {
            kind: match change.tag() {
                ChangeTag::Equal => DiffKind::Unchanged,
                ChangeTag::Insert => DiffKind::Added,
                ChangeTag::Delete => DiffKind::Removed,
            },
            text: (*change.value_ref()).to_owned(),
        })
        .collect()
}

/// Counts every mentioned page and every map named in a field as visible: the widening check
/// compares the slots' own audiences, so a reference must never drop out of both sides (a map
/// field read as hidden could never widen).
struct AllVisible;

impl richtext::MentionVisibility for AllVisible {
    fn is_visible(&self, _page_id: Uuid) -> bool {
        true
    }

    fn map_visible(&self, _map_id: Uuid) -> bool {
        true
    }
}

/// What `player` can see of a snapshot's content, as units: body text, sheet text, and sheet
/// values keyed by their slot.
fn visible_units(snapshot: &RevisionSnapshot, player: &Viewer) -> HashSet<String> {
    let body = richtext::project(&snapshot.body, player, &Audience::AllPlayers, &AllVisible);
    let mut units: HashSet<String> = extract_text_units(&body).into_iter().collect();
    units.extend(image_units(&body, snapshot.image.as_ref()));
    if let Some(sheet) = snapshot.sheet() {
        units.extend(sheet.visible_units(player, &Audience::AllPlayers, &AllVisible));
    }
    units
}

/// Images as units, unkeyed like text (the sheet's use the same form): an image moved from a
/// hidden slot into the page's image, its body or its sheet reads as the same unit.
fn image_units(body: &Doc, image: Option<&PageImage>) -> impl Iterator<Item = String> {
    body.images()
        .into_iter()
        .map(|image| image.asset_id)
        .chain(image.map(|image| image.asset_id))
        .map(|id| format!("image:{id}"))
        .collect::<Vec<_>>()
        .into_iter()
}

/// Whether replacing `current` with `restored` would let any player see content that is hidden
/// from them now: text of the body or the sheet, or a sheet value in the same slot. Checked per
/// player named in either version (secret blocks, sheet audiences and account fields), plus a
/// player named in neither. Content that doesn't exist in `current` at all is restored content,
/// not a widening.
pub fn restore_widens(current: &RevisionSnapshot, restored: &RevisionSnapshot) -> bool {
    let mut players: BTreeSet<Uuid> = BTreeSet::from([Uuid::nil()]);
    for snapshot in [current, restored] {
        for secret in snapshot.body.secret_blocks() {
            if let Some(ids) = secret.audience.player_ids() {
                players.extend(ids.iter().copied());
            }
        }
        if let Some(sheet) = snapshot.sheet() {
            players.extend(sheet.player_ids());
        }
    }
    // Everything the current version holds, hidden or not, secret-block labels included.
    let mut existing: HashSet<String> = extract_text_units(&current.body).into_iter().collect();
    existing.extend(image_units(&current.body, current.image.as_ref()));
    if let Some(sheet) = current.sheet() {
        existing.extend(sheet.all_units());
    }
    players.into_iter().any(|id| {
        let player = Viewer::new(id, Role::Player);
        let seen_now = visible_units(current, &player);
        visible_units(restored, &player)
            .into_iter()
            .any(|unit| !seen_now.contains(&unit) && existing.contains(&unit))
    })
}

/// What differs between two versions of a page's content for the players who can see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SightChange {
    /// The body or the page image shows a player something different.
    pub body: bool,
    /// The sheet's values, or the gates it puts on relations, show a player something different.
    pub sheet: bool,
}

/// Whether any player, whoever they are, would read something different in `after` than in
/// `before`: text, images and sheet values, additions and removals alike. Checked per player named
/// in either version, plus one named in neither. Reordering visible text counts as a change.
pub(super) fn sight_change(before: &RevisionSnapshot, after: &RevisionSnapshot) -> SightChange {
    let mut players: BTreeSet<Uuid> = BTreeSet::from([Uuid::nil()]);
    for snapshot in [before, after] {
        for secret in snapshot.body.secret_blocks() {
            if let Some(ids) = secret.audience.player_ids() {
                players.extend(ids.iter().copied());
            }
        }
        if let Some(sheet) = snapshot.sheet() {
            players.extend(sheet.player_ids());
        }
    }
    let body_units = |snapshot: &RevisionSnapshot, player: &Viewer| {
        let body = richtext::project(&snapshot.body, player, &Audience::AllPlayers, &AllVisible);
        let mut units = extract_text_units(&body);
        units.extend(image_units(&body, snapshot.image.as_ref()));
        units
    };
    let sheet_units = |snapshot: &RevisionSnapshot, player: &Viewer| {
        snapshot
            .sheet()
            .map(|sheet| sheet.visible_units(player, &Audience::AllPlayers, &AllVisible))
            .unwrap_or_default()
    };
    let gates = |snapshot: &RevisionSnapshot| {
        snapshot
            .sheet()
            .map(|sheet| format!("{:?}", sheet.relation_gates()))
            .unwrap_or_default()
    };
    let mut change = SightChange {
        body: false,
        sheet: gates(before) != gates(after),
    };
    for id in players {
        let player = Viewer::new(id, Role::Player);
        change.body |= body_units(before, &player) != body_units(after, &player);
        change.sheet |= sheet_units(before, &player) != sheet_units(after, &player);
    }
    change
}

fn extend_players(players: &mut BTreeSet<Uuid>, audience: &Audience) {
    if let Some(ids) = audience.player_ids() {
        players.extend(ids.iter().copied());
    }
}

/// Whether replacing `current` with `restored` would let any player see a relation of `page` that
/// is hidden from them now. The sheet gates the page's relations by the section holding each
/// relation-backed field, conditions included (ADR-023), and those gates are not units of content:
/// a restore that reopens a section (or a condition, such as Divine for a deity) brings back every
/// relation it gated. `relations` are the relations at `page` as stored now; only this page's end
/// of each changes. A snapshot without a sheet of the page's kind leaves the sheet, and so its
/// gates, as they are (ADR-025).
pub fn restore_widens_relations(
    page: Uuid,
    current: &RevisionSnapshot,
    restored: &RevisionSnapshot,
    relations: &[RelationCandidate],
) -> bool {
    let (Some(now), Some(sheet)) = (current.sheet(), restored.sheet()) else {
        return false;
    };
    if now.kind() != sheet.kind() {
        return false;
    }
    let gates: BTreeMap<(RelationKind, Side), Audience> = sheet
        .relation_gates()
        .into_iter()
        .map(|gate| ((gate.kind, gate.side), gate.audience))
        .collect();
    // Who could tell the difference: a player named nowhere (nil), and every player named in a
    // gate, a relation's audience or notes, or an end page or universe.
    let mut players: BTreeSet<Uuid> = BTreeSet::from([Uuid::nil()]);
    for audience in gates.values() {
        extend_players(&mut players, audience);
    }
    let mut pairs: Vec<(&RelationCandidate, RelationCandidate)> = Vec::new();
    for candidate in relations {
        let Some(side) = candidate.side_of(page) else {
            continue;
        };
        let mut after = candidate.clone();
        let end = match side {
            Side::Source => &mut after.source,
            Side::Target => &mut after.target,
        };
        end.gate = gates.get(&(candidate.record.kind, side)).cloned();
        extend_players(&mut players, &candidate.record.audience);
        for slot in SectionFields::slots(&candidate.record.content.notes) {
            for audience in slot.audiences() {
                extend_players(&mut players, &audience);
            }
        }
        for end in [&candidate.source, &candidate.target] {
            extend_players(&mut players, &end.node.audience);
            extend_players(&mut players, &end.universe_audience);
            if let Some(gate) = &end.gate {
                extend_players(&mut players, gate);
            }
        }
        pairs.push((candidate, after));
    }
    players.into_iter().any(|id| {
        let player = Viewer::new(id, Role::Player);
        pairs
            .iter()
            .any(|(now, after)| after.visible_to(&player) && !now.visible_to(&player))
    })
}

pub fn project_revisions(
    viewer: &Viewer,
    revisions: &[RevisionRecord],
) -> Result<Projected<Vec<RevisionSummaryView>>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(
        revisions
            .iter()
            .map(|revision| RevisionSummaryView {
                id: revision.id,
                created_at: revision.created_at,
                updated_at: revision.updated_at,
                author: revision.author.clone(),
                via_token_name: revision.via_token_name.clone(),
                title: revision.snapshot.title.clone(),
            })
            .collect(),
    ))
}

/// One revision with what restoring it would change relative to `current`; `relations` are the
/// page's relations as stored now (for [`restore_widens_relations`]).
pub fn project_revision(
    viewer: &Viewer,
    revision: &RevisionRecord,
    current: &RevisionSnapshot,
    relations: &[RelationCandidate],
) -> Result<Projected<RevisionDetailView>, NotPermitted> {
    viewer.require_dm()?;
    let snapshot = &revision.snapshot;
    let widens_audience = restore_widens(current, snapshot)
        || restore_widens_relations(revision.page_id, current, snapshot, relations);
    Ok(Projected::new(RevisionDetailView {
        id: revision.id,
        created_at: revision.created_at,
        updated_at: revision.updated_at,
        author: revision.author.clone(),
        via_token_name: revision.via_token_name.clone(),
        title: snapshot.title.clone(),
        summary: snapshot.summary.clone(),
        body: snapshot.body.clone(),
        tags: snapshot.tags.clone(),
        changes: diff_snapshots(current, snapshot),
        widens_audience,
    }))
}

//! Revisions (SPEC §5.1, ADR-025): snapshots of a page's content, line diffs, and the check that
//! makes restoring a revision that would reveal hidden content an explicit decision.

use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::{NotPermitted, Role};
use crate::audience::Audience;
use crate::richtext::{self, Block, Doc, extract_text_lines};
use crate::viewer::Viewer;
use crate::visibility::Projected;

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
}

impl RevisionSnapshot {
    pub fn new(title: String, summary: Option<String>, body: Doc, tags: Vec<String>) -> Self {
        Self {
            schema_version: SNAPSHOT_SCHEMA,
            title,
            summary,
            body,
            tags,
        }
    }

    fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("# {}", self.title)];
        if let Some(summary) = &self.summary {
            lines.push(format!("> {summary}"));
        }
        if !self.tags.is_empty() {
            lines.push(format!("Tags: {}", self.tags.join(", ")));
        }
        lines.extend(extract_text_lines(&self.body));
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
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub body: Doc,
    pub tags: Vec<String>,
    /// What restoring this revision would change, line by line, from the current content.
    pub changes: Vec<DiffLineView>,
    /// Restoring would let some player see content that is hidden from them now.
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

/// Whether replacing `current` with `restored` would let any player see text that is hidden
/// from them now. Checked per player named in either document, plus a player named in neither.
/// Text that doesn't exist in `current` at all is restored content, not a widening.
pub fn restore_widens(current: &Doc, restored: &Doc) -> bool {
    let mut players: BTreeSet<Uuid> = BTreeSet::from([Uuid::nil()]);
    for secret in current.secret_blocks().chain(restored.secret_blocks()) {
        if let Some(ids) = secret.audience.player_ids() {
            players.extend(ids.iter().copied());
        }
    }
    let existing: HashSet<String> = extract_text_lines(&unwrap_secrets(current)).into_iter().collect();
    let all_visible = |_: Uuid| true;
    players.into_iter().any(|id| {
        let player = Viewer::new(id, Role::Player);
        let seen_now: HashSet<String> = extract_text_lines(&richtext::project(
            current,
            &player,
            &Audience::AllPlayers,
            &all_visible,
        ))
        .into_iter()
        .collect();
        extract_text_lines(&richtext::project(
            restored,
            &player,
            &Audience::AllPlayers,
            &all_visible,
        ))
        .into_iter()
        .any(|line| !line.trim().is_empty() && !seen_now.contains(&line) && existing.contains(&line))
    })
}

/// The document with every secret block's content spliced in as plain content.
fn unwrap_secrets(doc: &Doc) -> Doc {
    let mut blocks = Vec::with_capacity(doc.blocks.len());
    for block in &doc.blocks {
        match block {
            Block::Secret(secret) => blocks.extend(secret.content.iter().cloned()),
            other => blocks.push(other.clone()),
        }
    }
    Doc { blocks }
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
                title: revision.snapshot.title.clone(),
            })
            .collect(),
    ))
}

/// One revision with what restoring it would change relative to `current`.
pub fn project_revision(
    viewer: &Viewer,
    revision: &RevisionRecord,
    current: &RevisionSnapshot,
) -> Result<Projected<RevisionDetailView>, NotPermitted> {
    viewer.require_dm()?;
    let snapshot = &revision.snapshot;
    Ok(Projected::new(RevisionDetailView {
        id: revision.id,
        created_at: revision.created_at,
        updated_at: revision.updated_at,
        author: revision.author.clone(),
        title: snapshot.title.clone(),
        summary: snapshot.summary.clone(),
        body: snapshot.body.clone(),
        tags: snapshot.tags.clone(),
        changes: diff_snapshots(current, snapshot),
        widens_audience: restore_widens(&current.body, &snapshot.body),
    }))
}

//! The no-widening rule for agent edits, and the merge that makes it enforceable.
//!
//! An agent that writes Lore Markdown can't say everything a stored document holds: ids of secret
//! blocks, image sizes, column widths, spans and the like have no Markdown form. [`merge_preserving`]
//! carries them over from the previous version, so an edit never loses them. [`doc_widening`] then
//! compares the merged document with the previous one: a token without the publish scope may not
//! show anything to players that they couldn't see before (INV-6: agents create, a DM publishes).
//!
//! Matching is fail-closed. A secret block that can't be matched with an old one counts as new, and
//! a new block must be DM-only; so a failed match can only cause a refusal, never a widening.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::Serialize;
use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};
use uuid::Uuid;

use super::{RevisionSnapshot, revisions::sight_change};
use crate::audience::Audience;
use crate::fields::SectionFields;
use crate::relations::{RelationContent, RelationNotes};
use crate::richtext::{
    Block, Doc, Inline, ListItem, MarkdownOptions, SecretBlock, TableCell, TableRow, to_markdown_with,
};

/// What a change would show to players.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WidenKind {
    /// The secret block at this position (counted among the page's secret blocks, from 0).
    SecretBlock { index: usize },
    /// A player-visible tag added to a page players can see.
    Tag { name: String },
    /// A sheet slot (`group.field`).
    SheetSlot { path: String },
    /// A relation note slot.
    RelationNote { slot: String },
    /// A restore that brings back content players couldn't see.
    Restore,
    /// Something players can already see would change (the live-page rule).
    Live { part: LivePart },
}

/// What a player can see that a change would touch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LivePart {
    Title,
    Summary,
    Parent,
    /// The text, images or secret-free parts of the body.
    Body,
    /// A sheet value, or a gate the sheet puts on relations.
    Sheet,
    /// A tag players can see.
    Tags,
    /// A relation players can see.
    Relation,
    /// A pin players can see.
    Pin,
    /// An area players can see.
    Area,
}

impl LivePart {
    /// A phrase for what a player can see ("the title").
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Title => "the title",
            Self::Summary => "the summary",
            Self::Parent => "the parent",
            Self::Body => "text players can read",
            Self::Sheet => "sheet fields players can read",
            Self::Tags => "tags players can see",
            Self::Relation => "a relation players can see",
            Self::Pin => "a pin players can see",
            Self::Area => "an area players can see",
        }
    }
}

/// The verdict of a no-widening check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WidenCheck {
    Ok,
    Widens(Vec<WidenKind>),
}

impl WidenCheck {
    pub const fn is_ok(&self) -> bool {
        matches!(self, Self::Ok)
    }

    /// What would be widened (empty when nothing would).
    pub fn kinds(&self) -> &[WidenKind] {
        match self {
            Self::Ok => &[],
            Self::Widens(kinds) => kinds,
        }
    }

    /// The verdict for both checks together.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        let mut kinds = self.kinds().to_vec();
        kinds.extend_from_slice(other.kinds());
        if kinds.is_empty() {
            Self::Ok
        } else {
            Self::Widens(kinds)
        }
    }
}

/// Whether `new` lets someone see what `old` hid. DM-only is the narrowest, then a set of players
/// (ordered by inclusion), then all players.
pub fn audience_widens(old: &Audience, new: &Audience) -> bool {
    match (old, new) {
        (_, Audience::Dm) | (Audience::AllPlayers, _) => false,
        (Audience::Dm, _) | (Audience::Players(_), Audience::AllPlayers) => true,
        (Audience::Players(before), Audience::Players(after)) => !after.is_subset(before),
    }
}

/// Whether `new`'s secret blocks show more than `old`'s. A block matches an old one by id; a
/// block without a match is new and must be DM-only. `secret_ids` are the ids the author claimed
/// for `new`'s top-level secret blocks, in order (as [`crate::richtext::ParsedDoc`] has them): a
/// claim that names an existing block (once) stands in for the block's own id, so a document
/// straight from the parser can be checked before it is merged. `old` is `None` for a page that
/// doesn't exist yet.
pub fn doc_widening(old: Option<&Doc>, new: &Doc, secret_ids: &[Option<Uuid>]) -> WidenCheck {
    let before: HashMap<Uuid, &Audience> = old
        .into_iter()
        .flat_map(Doc::secret_blocks)
        .map(|secret| (secret.id, &secret.audience))
        .collect();
    let mut matched: HashSet<Uuid> = HashSet::new();
    let mut kinds = Vec::new();
    for (index, secret) in new.secret_blocks().enumerate() {
        let claimed = secret_ids
            .get(index)
            .copied()
            .flatten()
            .filter(|id| before.contains_key(id) && !matched.contains(id));
        let key = claimed.unwrap_or(secret.id);
        let widens = match before.get(&key).filter(|_| matched.insert(key)) {
            Some(old_audience) => audience_widens(old_audience, &secret.audience),
            None => secret.audience != Audience::Dm,
        };
        if widens {
            kinds.push(WidenKind::SecretBlock { index });
        }
    }
    if kinds.is_empty() {
        WidenCheck::Ok
    } else {
        WidenCheck::Widens(kinds)
    }
}

/// The live-page rule: a token without `publish` may not change what a player can read. `reach` is
/// the page's effective audience (its own within its universe's); on a page no player can see,
/// nothing is live. Otherwise the title, summary, parent, the player-visible tags (by key in
/// `visible_tags`), and everything a player is shown of the body and sheet must stay as they were:
/// adding, editing or removing DM-only secret blocks and DM-only fields is fine.
pub fn live_page_changes(
    reach: &Audience,
    before: &RevisionSnapshot,
    after: &RevisionSnapshot,
    parent_changed: bool,
    visible_tags: &BTreeSet<String>,
) -> WidenCheck {
    if *reach == Audience::Dm {
        return WidenCheck::Ok;
    }
    let mut parts = Vec::new();
    if before.title != after.title {
        parts.push(LivePart::Title);
    }
    if before.summary != after.summary {
        parts.push(LivePart::Summary);
    }
    if parent_changed {
        parts.push(LivePart::Parent);
    }
    let shown = |snapshot: &RevisionSnapshot| -> BTreeSet<String> {
        snapshot
            .tags
            .iter()
            .map(|tag| tag.to_lowercase())
            .filter(|key| visible_tags.contains(key))
            .collect()
    };
    if shown(before) != shown(after) {
        parts.push(LivePart::Tags);
    }
    let sight = sight_change(before, after);
    if sight.body {
        parts.push(LivePart::Body);
    }
    if sight.sheet {
        parts.push(LivePart::Sheet);
    }
    if parts.is_empty() {
        WidenCheck::Ok
    } else {
        WidenCheck::Widens(parts.into_iter().map(|part| WidenKind::Live { part }).collect())
    }
}

/// Whether a note slot is DM-only whatever the relation's audience is.
fn note_is_dm_only(notes: &RelationNotes, index: usize) -> bool {
    let slot = SectionFields::slots(notes)[index];
    SectionFields::audience(notes) == Some(&Audience::Dm)
        || slot.own_audience() == Some(&Audience::Dm)
        || RelationNotes::FIELDS[index].key == "sharedSecrets"
}

/// The live-page rule for relations: `effective` is the relation's effective audience. A relation
/// some player can see may change only in note slots that are DM-only (before and after).
pub fn live_relation_changes(
    effective: &Audience,
    before: &RelationContent,
    after: &RelationContent,
    kind_or_direction_changed: bool,
) -> WidenCheck {
    if *effective == Audience::Dm {
        return WidenCheck::Ok;
    }
    let mut changed = kind_or_direction_changed;
    let mut rest = after.clone();
    rest.notes = before.notes.clone();
    changed |= rest != *before;
    let (old, new) = (
        SectionFields::slots(&before.notes),
        SectionFields::slots(&after.notes),
    );
    changed |= SectionFields::audience(&before.notes) != SectionFields::audience(&after.notes);
    for index in 0..old.len().min(new.len()) {
        let same = old[index].value_units() == new[index].value_units()
            && old[index].own_audience() == new[index].own_audience();
        if !same && !(note_is_dm_only(&before.notes, index) && note_is_dm_only(&after.notes, index)) {
            changed = true;
        }
    }
    if changed {
        WidenCheck::Widens(vec![WidenKind::Live {
            part: LivePart::Relation,
        }])
    } else {
        WidenCheck::Ok
    }
}

/// The live-part rule for map pins and areas (ADR-148): a token without `publish` may not change
/// a part some player sees, nor make one visible. `before` and `after` are the part's effective
/// audiences (its own within its group, floor, map and universe), so a part that is DM-only only
/// because of a DM-only group or floor stays hidden when it moves into a visible one.
pub fn live_part_changes(part: LivePart, before: &Audience, after: &Audience) -> WidenCheck {
    if *before == Audience::Dm && *after == Audience::Dm {
        WidenCheck::Ok
    } else {
        WidenCheck::Widens(vec![WidenKind::Live { part }])
    }
}

/// What a diff may take before it settles for a coarser answer.
const DIFF_BUDGET: Duration = Duration::from_secs(2);

/// Merges an edit (`new`, parsed from Markdown) into the document it was written from (`old`),
/// keeping what Markdown can't carry: the ids of secret blocks, image sizes, table column widths,
/// spans and header cells, and whether a link opens in a new tab.
///
/// Blocks whose Markdown is unchanged come back exactly as they were. A secret block is matched by
/// the id its fence claimed (`secret_ids`, one per top-level secret block of `new`, in order), else
/// by position among the blocks that changed; what can't be matched is new and gets a fresh id.
pub fn merge_preserving(old: &Doc, new: Doc, secret_ids: &[Option<Uuid>]) -> Doc {
    let old_ids: HashSet<Uuid> = old.secret_blocks().map(|secret| secret.id).collect();
    let mut claims: HashMap<usize, Uuid> = HashMap::new();
    let mut claimed: HashSet<Uuid> = HashSet::new();
    let mut ordinal = 0;
    for (index, block) in new.blocks.iter().enumerate() {
        if matches!(block, Block::Secret(_)) {
            if let Some(id) = secret_ids.get(ordinal).copied().flatten()
                && old_ids.contains(&id)
                && claimed.insert(id)
            {
                claims.insert(index, id);
            }
            ordinal += 1;
        }
    }
    Doc {
        blocks: merge_blocks(&old.blocks, new.blocks, &claims),
    }
}

/// A block's Markdown with nothing that differs between two reads of the same block (ids stay out
/// and names are ids).
fn fingerprint(block: &Block) -> String {
    let doc = Doc {
        blocks: vec![block.clone()],
    };
    to_markdown_with(
        &doc,
        &|id| Some(id.to_string()),
        &MarkdownOptions { secret_ids: false },
    )
}

fn merge_blocks(old: &[Block], new: Vec<Block>, claims: &HashMap<usize, Uuid>) -> Vec<Block> {
    let by_id: HashMap<Uuid, usize> = old
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            Block::Secret(secret) => Some((secret.id, index)),
            _ => None,
        })
        .collect();
    let claimed: HashSet<usize> = claims.values().filter_map(|id| by_id.get(id).copied()).collect();
    let old_prints: Vec<String> = old.iter().map(fingerprint).collect();
    let new_prints: Vec<String> = new.iter().map(fingerprint).collect();
    // Blocks that show nothing (an empty paragraph, say) can't be edited by an author who never
    // saw them: they stay where they were and out of the diff.
    let is_visible: Vec<bool> = (0..old.len())
        .map(|index| claimed.contains(&index) || !old_prints[index].is_empty())
        .collect();
    let visible: Vec<usize> = (0..old.len()).filter(|index| is_visible[*index]).collect();
    let old_keys: Vec<String> = visible
        .iter()
        .map(|&index| match &old[index] {
            Block::Secret(secret) if claimed.contains(&index) => format!("id:{}", secret.id),
            _ => old_prints[index].clone(),
        })
        .collect();
    let new_keys: Vec<String> = new_prints
        .iter()
        .enumerate()
        .map(|(index, print)| match claims.get(&index) {
            Some(id) => format!("id:{id}"),
            None => print.clone(),
        })
        .collect();
    let deadline = Instant::now() + DIFF_BUDGET;
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &old_keys, &new_keys, Some(deadline));

    let mut merge = Merge {
        old,
        new: new.into_iter().map(Some).collect(),
        claims,
        by_id,
        is_visible,
        out: Vec::new(),
        next_hidden: 0,
    };
    for op in ops {
        match op {
            DiffOp::Equal {
                old_index,
                new_index,
                len,
            } => {
                for step in 0..len {
                    let at = visible[old_index + step];
                    merge.pass(at);
                    if old_prints[at] == new_prints[new_index + step] {
                        // Unchanged: the old block as it was, with everything Markdown can't say.
                        merge.new[new_index + step] = None;
                        merge.out.push(old[at].clone());
                    } else {
                        merge.take_new(new_index + step, Some(at));
                    }
                }
            }
            DiffOp::Delete {
                old_index, old_len, ..
            } => {
                for step in 0..old_len {
                    merge.pass(visible[old_index + step]);
                }
            }
            DiffOp::Insert {
                old_index,
                new_index,
                new_len,
            } => {
                // New text goes in front of the next block that shows, after the invisible ones.
                merge.flush(visible.get(old_index).copied().unwrap_or(old.len()));
                for step in 0..new_len {
                    merge.take_new(new_index + step, None);
                }
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                let hunk: Vec<usize> = (0..old_len).map(|step| visible[old_index + step]).collect();
                let mut used: HashSet<usize> = HashSet::new();
                for step in 0..new_len {
                    let index = new_index + step;
                    let paired = match (&merge.new[index], claims.contains_key(&index)) {
                        (Some(block), false) => pick(old, &hunk, &used, &claimed, block),
                        _ => None,
                    };
                    if let Some(at) = paired {
                        used.insert(at);
                        merge.pass(at);
                    }
                    merge.take_new(index, paired);
                }
                if let Some(&last) = hunk.last() {
                    merge.pass(last);
                }
            }
        }
    }
    merge.flush(old.len());
    merge.out
}

struct Merge<'a> {
    old: &'a [Block],
    new: Vec<Option<Block>>,
    claims: &'a HashMap<usize, Uuid>,
    by_id: HashMap<Uuid, usize>,
    is_visible: Vec<bool>,
    out: Vec<Block>,
    /// The first old block not yet written or passed over.
    next_hidden: usize,
}

impl Merge<'_> {
    /// Writes the invisible old blocks that sit before old block `upto`.
    fn flush(&mut self, upto: usize) {
        while self.next_hidden < upto {
            if !self.is_visible[self.next_hidden] {
                self.out.push(self.old[self.next_hidden].clone());
            }
            self.next_hidden += 1;
        }
    }

    /// Moves past old block `at` (kept, replaced or deleted).
    fn pass(&mut self, at: usize) {
        self.flush(at);
        self.next_hidden = self.next_hidden.max(at + 1);
    }

    /// Writes new block `index`, merged with the old block it edits: the one it was paired with,
    /// else the one its fence claims.
    fn take_new(&mut self, index: usize, paired: Option<usize>) {
        let Some(block) = self.new[index].take() else {
            return;
        };
        let target = paired.or_else(|| self.claims.get(&index).and_then(|id| self.by_id.get(id).copied()));
        self.out.push(match target {
            Some(at) => merge_pair(&self.old[at], block),
            None => block,
        });
    }
}

/// The old block of a changed hunk that `block` is an edit of: the next unused one of the same
/// kind; secret blocks prefer one with the same label.
fn pick(
    old: &[Block],
    hunk: &[usize],
    used: &HashSet<usize>,
    claimed: &HashSet<usize>,
    block: &Block,
) -> Option<usize> {
    let free = |at: &&usize| !used.contains(*at) && !claimed.contains(*at);
    let same_kind = |at: &&usize| std::mem::discriminant(&old[**at]) == std::mem::discriminant(block);
    if let Block::Secret(new) = block
        && new.label.is_some()
        && let Some(at) = hunk
            .iter()
            .filter(free)
            .filter(same_kind)
            .find(|at| matches!(&old[**at], Block::Secret(secret) if secret.label == new.label))
    {
        return Some(*at);
    }
    hunk.iter().filter(free).find(same_kind).copied()
}

/// An edited block with what Markdown can't carry taken from the block it replaces.
fn merge_pair(old: &Block, new: Block) -> Block {
    match (old, new) {
        (Block::Paragraph(before), Block::Paragraph(after)) => Block::Paragraph(merge_inlines(before, after)),
        (Block::Heading { .. }, Block::Heading { level, content }) => {
            let before = match old {
                Block::Heading { content, .. } => content.as_slice(),
                _ => &[],
            };
            Block::Heading {
                level,
                content: merge_inlines(before, content),
            }
        }
        (Block::BulletList(before), Block::BulletList(after)) => {
            Block::BulletList(merge_items(before, after))
        }
        (Block::OrderedList { items: before, .. }, Block::OrderedList { start, items }) => {
            Block::OrderedList {
                start,
                items: merge_items(before, items),
            }
        }
        (Block::Blockquote(before), Block::Blockquote(after)) => {
            Block::Blockquote(merge_blocks(before, after, &HashMap::new()))
        }
        (Block::Image(before), Block::Image(mut after)) => {
            if before.asset_id == after.asset_id {
                after.size = before.size;
            }
            Block::Image(after)
        }
        (Block::Table(before), Block::Table(after)) => Block::Table(merge_table(before, after)),
        (Block::Secret(before), Block::Secret(after)) => Block::Secret(SecretBlock {
            id: before.id,
            audience: after.audience,
            label: after.label,
            content: merge_blocks(&before.content, after.content, &HashMap::new()),
        }),
        (_, new) => new,
    }
}

fn merge_items(old: &[ListItem], new: Vec<ListItem>) -> Vec<ListItem> {
    new.into_iter()
        .enumerate()
        .map(|(index, item)| match old.get(index) {
            Some(before) => ListItem(merge_blocks(&before.0, item.0, &HashMap::new())),
            None => item,
        })
        .collect()
}

/// Cells keep their header flag, spans and width when the grid has the shape it had; a cell whose
/// text is unchanged keeps its blocks too.
fn merge_table(old: &[TableRow], new: Vec<TableRow>) -> Vec<TableRow> {
    let same_shape = old.len() == new.len()
        && old
            .iter()
            .zip(&new)
            .all(|(before, after)| before.0.len() == after.0.len());
    if !same_shape {
        return new;
    }
    old.iter()
        .zip(new)
        .map(|(before, after)| {
            TableRow(
                before
                    .0
                    .iter()
                    .zip(after.0)
                    .map(|(was, now)| {
                        let unchanged = fingerprint(&Block::Table(vec![TableRow(vec![was.clone()])]))
                            == fingerprint(&Block::Table(vec![TableRow(vec![now.clone()])]));
                        if unchanged {
                            return was.clone();
                        }
                        TableCell {
                            header: was.header,
                            colspan: was.colspan,
                            rowspan: was.rowspan,
                            colwidth: was.colwidth.clone(),
                            content: now.content,
                        }
                    })
                    .collect(),
            )
        })
        .collect()
}

/// Links keep whether they open in a new tab when the address is the same.
fn merge_inlines(old: &[Inline], new: Vec<Inline>) -> Vec<Inline> {
    let mut new_tabs: HashMap<&str, bool> = HashMap::new();
    for inline in old {
        let marks = match inline {
            Inline::Text { marks, .. } | Inline::HardBreak { marks } => marks,
            Inline::Mention(mention) => &mention.marks,
        };
        if let Some(link) = &marks.link {
            new_tabs.entry(link.href.as_str()).or_insert(link.new_tab);
        }
    }
    let fix = |marks: &mut crate::richtext::Marks| {
        if let Some(link) = marks.link.as_mut()
            && let Some(new_tab) = new_tabs.get(link.href.as_str())
        {
            link.new_tab = *new_tab;
        }
    };
    new.into_iter()
        .map(|mut inline| {
            match &mut inline {
                Inline::Text { marks, .. } | Inline::HardBreak { marks } => fix(marks),
                Inline::Mention(mention) => fix(&mut mention.marks),
            }
            inline
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::json;

    use super::*;
    use crate::richtext::{Image, ImageSize, Marks, Profile, validate};

    const A: Uuid = Uuid::from_u128(0xA);
    const B: Uuid = Uuid::from_u128(0xB);
    const C: Uuid = Uuid::from_u128(0xC);

    fn players(ids: &[Uuid]) -> Audience {
        Audience::players(ids.iter().copied())
    }

    #[test]
    fn audiences_widen_by_who_gains_sight() {
        let all = [
            Audience::Dm,
            players(&[A]),
            players(&[A, B]),
            players(&[B]),
            Audience::AllPlayers,
        ];
        // (old, new) -> widens?
        let table = [
            (0, 0, false),
            (0, 1, true),
            (0, 4, true),
            (1, 0, false),
            (1, 1, false),
            (1, 2, true),
            (2, 1, false),
            (1, 3, true),
            (3, 1, true),
            (2, 4, true),
            (4, 0, false),
            (4, 1, false),
            (4, 4, false),
        ];
        for (old, new, widens) in table {
            assert_eq!(
                audience_widens(&all[old], &all[new]),
                widens,
                "{:?} -> {:?}",
                all[old],
                all[new]
            );
        }
    }

    fn secret(id: u128, audience: Audience, text: &str) -> Block {
        Block::Secret(SecretBlock {
            id: Uuid::from_u128(id),
            audience,
            label: None,
            content: vec![Block::Paragraph(vec![Inline::Text {
                text: text.to_owned(),
                marks: Marks::default(),
            }])],
        })
    }

    fn para(text: &str) -> Block {
        Block::Paragraph(vec![Inline::Text {
            text: text.to_owned(),
            marks: Marks::default(),
        }])
    }

    #[test]
    fn widening_compares_matched_blocks_and_holds_new_ones_to_dm() {
        let old = Doc {
            blocks: vec![secret(1, Audience::Dm, "a"), secret(2, players(&[A]), "b")],
        };
        let check = |blocks: Vec<Block>, ids: &[Option<Uuid>]| doc_widening(Some(&old), &Doc { blocks }, ids);
        // Unchanged, narrowed, and moved: fine.
        assert!(check(old.blocks.clone(), &[]).is_ok());
        assert!(
            check(
                vec![secret(2, Audience::Dm, "b"), secret(1, Audience::Dm, "a")],
                &[]
            )
            .is_ok()
        );
        // A matched block that gains readers.
        assert_eq!(
            check(
                vec![
                    secret(1, Audience::AllPlayers, "a"),
                    secret(2, players(&[A]), "b")
                ],
                &[]
            )
            .kinds(),
            [WidenKind::SecretBlock { index: 0 }]
        );
        assert_eq!(
            check(
                vec![secret(1, Audience::Dm, "a"), secret(2, players(&[A, B]), "b")],
                &[]
            )
            .kinds(),
            [WidenKind::SecretBlock { index: 1 }]
        );
        // A new block must be DM-only, whatever its text says.
        assert!(check(vec![secret(9, Audience::Dm, "a")], &[]).is_ok());
        assert_eq!(
            check(vec![secret(9, players(&[A]), "a")], &[]).kinds(),
            [WidenKind::SecretBlock { index: 0 }]
        );
        // Claims stand in for ids of a document straight from the parser, but only once each.
        let fresh = |audience: Audience| secret(0x77, audience, "a");
        assert!(check(vec![fresh(Audience::Dm)], &[Some(Uuid::from_u128(1))]).is_ok());
        assert_eq!(
            check(vec![fresh(Audience::AllPlayers)], &[Some(Uuid::from_u128(1))]).kinds(),
            [WidenKind::SecretBlock { index: 0 }]
        );
        assert_eq!(
            check(
                vec![fresh(Audience::Dm), secret(0x78, Audience::AllPlayers, "c")],
                &[Some(Uuid::from_u128(2)), Some(Uuid::from_u128(2))]
            )
            .kinds(),
            [WidenKind::SecretBlock { index: 1 }]
        );
        // A claim for a block that doesn't exist matches nothing.
        assert_eq!(
            check(vec![fresh(Audience::AllPlayers)], &[Some(Uuid::from_u128(500))]).kinds(),
            [WidenKind::SecretBlock { index: 0 }]
        );
        // A page that doesn't exist yet has nothing to match.
        assert!(
            doc_widening(
                None,
                &Doc {
                    blocks: vec![secret(1, Audience::Dm, "a")]
                },
                &[]
            )
            .is_ok()
        );
        assert!(
            !doc_widening(
                None,
                &Doc {
                    blocks: vec![secret(1, Audience::AllPlayers, "a")]
                },
                &[]
            )
            .is_ok()
        );
        assert!(WidenCheck::Ok.and(WidenCheck::Ok).is_ok());
        assert_eq!(
            WidenCheck::Ok
                .and(WidenCheck::Widens(vec![WidenKind::Restore]))
                .kinds(),
            [WidenKind::Restore]
        );
        let _: BTreeSet<Uuid> = BTreeSet::from([C]);
    }

    fn doc_of(value: serde_json::Value) -> Doc {
        validate(&json!({"type": "doc", "content": value}), Profile::Full).unwrap()
    }

    #[test]
    fn a_merge_keeps_what_markdown_cannot_say() {
        let asset = Uuid::from_u128(0xa55e7);
        let old = doc_of(json!([
            {"type": "paragraph", "content": [{"type": "text", "text": "see", "marks": [
                {"type": "link", "attrs": {"href": "https://example.com/", "target": "_blank"}}]}]},
            {"type": "image", "attrs": {"assetId": asset, "alt": "tower", "size": "full"}},
            {"type": "table", "content": [{"type": "tableRow", "content": [
                {"type": "tableHeader", "attrs": {"colspan": 1, "rowspan": 1, "colwidth": [120]}, "content": [
                    {"type": "paragraph", "content": [{"type": "text", "text": "Name"}]}]},
                {"type": "tableHeader", "attrs": {"colspan": 1, "rowspan": 1, "colwidth": [80]}, "content": [
                    {"type": "paragraph", "content": [{"type": "text", "text": "Role"}]}]},
            ]}, {"type": "tableRow", "content": [
                {"type": "tableCell", "attrs": {"colspan": 1, "rowspan": 1, "colwidth": null}, "content": [
                    {"type": "paragraph", "content": [{"type": "text", "text": "Mira"}]}]},
                {"type": "tableCell", "attrs": {"colspan": 1, "rowspan": 1, "colwidth": null}, "content": [
                    {"type": "paragraph", "content": [{"type": "text", "text": "Spy"}]}]},
            ]}]},
            {"type": "secretBlock", "attrs": {"id": Uuid::from_u128(5), "audience": {"kind": "players", "players": [A]}, "label": "Plot"},
             "content": [{"type": "paragraph", "content": [{"type": "text", "text": "hush"}]}]},
        ]));
        let names = |_: Uuid| None;
        let write = |doc: &Doc| to_markdown_with(doc, &names, &MarkdownOptions { secret_ids: true });
        let read = |md: &str| {
            let parsed = crate::richtext::parse_markdown(
                md,
                &crate::richtext::ParseOptions {
                    profile: Profile::Full,
                    audience_names: &|name| match Uuid::parse_str(name) {
                        Ok(id) => crate::richtext::NameLookup::One(id),
                        Err(_) => crate::richtext::NameLookup::Unknown,
                    },
                },
            )
            .unwrap();
            (parsed.doc, parsed.secret_ids)
        };
        let md = write(&old);
        // Untouched: identical.
        let (new, ids) = read(&md);
        assert_eq!(merge_preserving(&old, new, &ids), old);

        // Edit the table's first body cell and the secret's text; everything else stays.
        let edited = md.replace("Mira", "Mira Vell").replace("hush", "louder hush");
        let (new, ids) = read(&edited);
        let merged = merge_preserving(&old, new, &ids);
        assert_eq!(merged.blocks[0], old.blocks[0], "link tab flag");
        assert_eq!(merged.blocks[1], old.blocks[1], "image size");
        let (Block::Table(rows), Block::Table(was)) = (&merged.blocks[2], &old.blocks[2]) else {
            panic!("tables");
        };
        assert_eq!(rows[0], was[0], "header row and widths");
        assert_eq!(
            rows[1].0[0].content,
            doc_of(json!([{"type": "paragraph", "content": [{"type": "text", "text": "Mira Vell"}]}])).blocks
        );
        assert!(rows[1].0.iter().all(|cell| !cell.header));
        let (Block::Secret(now), Block::Secret(before)) = (&merged.blocks[3], &old.blocks[3]) else {
            panic!("secrets");
        };
        assert_eq!(
            (now.id, &now.audience, &now.label),
            (before.id, &before.audience, &before.label)
        );
        assert_ne!(now.content, before.content);
        assert!(doc_widening(Some(&old), &merged, &[]).is_ok());

        // Without the ids the same edit still matches by position and label.
        let plain =
            to_markdown_with(&old, &names, &MarkdownOptions::default()).replace("hush", "louder hush");
        let (new, ids) = read(&plain);
        let merged = merge_preserving(&old, new, &ids);
        let Block::Secret(now) = &merged.blocks[3] else {
            panic!("secret")
        };
        assert_eq!(now.id, Uuid::from_u128(5));

        // A new image of the same asset keeps its size; another asset starts at the default.
        let (new, ids) = read(&md.replace("tower", "a tower"));
        let merged = merge_preserving(&old, new, &ids);
        let Block::Image(image) = &merged.blocks[1] else {
            panic!("image")
        };
        assert_eq!(
            (image.alt.as_deref(), image.size),
            (Some("a tower"), ImageSize::Full)
        );
        let (new, ids) = read(&md.replace(&asset.to_string(), &Uuid::from_u128(0xbeef).to_string()));
        let merged = merge_preserving(&old, new, &ids);
        let Block::Image(Image { size, .. }) = &merged.blocks[1] else {
            panic!("image")
        };
        assert_eq!(*size, ImageSize::Medium);
    }

    #[test]
    fn invisible_blocks_stay_where_they_were() {
        let old = Doc {
            blocks: vec![
                para("a"),
                Block::Paragraph(Vec::new()),
                para("b"),
                Block::Paragraph(Vec::new()),
            ],
        };
        let new = Doc {
            blocks: vec![para("a"), para("b"), para("c")],
        };
        let merged = merge_preserving(&old, new, &[]);
        assert_eq!(
            merged.blocks,
            vec![
                para("a"),
                Block::Paragraph(Vec::new()),
                para("b"),
                Block::Paragraph(Vec::new()),
                para("c")
            ]
        );
    }

    #[test]
    fn a_secret_block_the_author_dropped_is_gone_and_a_new_one_is_new() {
        let old = Doc {
            blocks: vec![secret(1, Audience::AllPlayers, "a"), para("x")],
        };
        // Rewritten from scratch with another text: nothing claims the old id.
        let new = Doc {
            blocks: vec![para("x"), secret(0x99, Audience::AllPlayers, "different")],
        };
        let merged = merge_preserving(&old, new, &[None]);
        assert_eq!(merged.secret_blocks().count(), 1);
        assert_eq!(
            doc_widening(Some(&old), &merged, &[]).kinds().len(),
            usize::from(merged.secret_blocks().next().unwrap().id != Uuid::from_u128(1)),
            "a block that kept the old id is an edit, any other is new"
        );
    }

    fn snap(title: &str, blocks: Vec<Block>) -> RevisionSnapshot {
        RevisionSnapshot::new(title.to_owned(), None, Doc { blocks }, Vec::new(), None, None)
    }

    #[test]
    fn a_page_no_player_sees_is_not_live() {
        let before = snap("a", vec![para("x")]);
        let after = snap("b", vec![para("y")]);
        let none = BTreeSet::new();
        assert!(live_page_changes(&Audience::Dm, &before, &after, true, &none).is_ok());
    }

    #[test]
    fn a_live_page_keeps_what_players_read() {
        let none = BTreeSet::new();
        let base = snap("t", vec![para("shown"), secret(1, Audience::Dm, "hidden")]);
        let check = |after: &RevisionSnapshot, parent: bool| {
            live_page_changes(&Audience::AllPlayers, &base, after, parent, &none)
        };
        assert!(check(&base, false).is_ok());
        // DM-only secret blocks may be added, edited and removed.
        for blocks in [
            vec![para("shown"), secret(1, Audience::Dm, "other")],
            vec![
                para("shown"),
                secret(1, Audience::Dm, "hidden"),
                secret(2, Audience::Dm, "new"),
            ],
            vec![para("shown")],
        ] {
            assert!(check(&snap("t", blocks), false).is_ok());
        }
        // Text a player reads, the title and the parent may not change.
        let text = check(
            &snap("t", vec![para("edited"), secret(1, Audience::Dm, "hidden")]),
            false,
        );
        assert_eq!(text.kinds(), [WidenKind::Live { part: LivePart::Body }]);
        let title = check(&snap("u", base.body.blocks.clone()), false);
        assert_eq!(
            title.kinds(),
            [WidenKind::Live {
                part: LivePart::Title
            }]
        );
        assert_eq!(
            check(&base, true).kinds(),
            [WidenKind::Live {
                part: LivePart::Parent
            }]
        );
        // Removing a block a player reads, or showing one to them, is a change.
        assert!(!check(&snap("t", vec![secret(1, Audience::Dm, "hidden")]), false).is_ok());
        assert!(
            !check(
                &snap(
                    "t",
                    vec![para("shown"), secret(1, Audience::AllPlayers, "hidden")]
                ),
                false
            )
            .is_ok()
        );
    }

    #[test]
    fn a_secret_block_one_player_reads_is_live_for_that_player_only() {
        let none = BTreeSet::new();
        let base = snap("t", vec![para("x"), secret(1, players(&[A]), "for a")]);
        let edited = snap("t", vec![para("x"), secret(1, players(&[A]), "changed")]);
        assert!(!live_page_changes(&Audience::AllPlayers, &base, &edited, false, &none).is_ok());
    }

    #[test]
    fn only_visible_tags_count() {
        let mut before = snap("t", vec![para("x")]);
        let mut after = before.clone();
        before.tags = vec!["Seen".to_owned()];
        after.tags = vec!["Seen".to_owned(), "Quiet".to_owned()];
        let visible = BTreeSet::from(["seen".to_owned()]);
        assert!(live_page_changes(&Audience::AllPlayers, &before, &after, false, &visible).is_ok());
        after.tags = vec!["Quiet".to_owned()];
        assert_eq!(
            live_page_changes(&Audience::AllPlayers, &before, &after, false, &visible).kinds(),
            [WidenKind::Live { part: LivePart::Tags }]
        );
    }

    #[test]
    fn a_visible_relation_changes_only_in_dm_notes() {
        let before = RelationContent::default();
        let mut secrets = before.clone();
        secrets.notes.shared_secrets.value = Some("plot".into());
        assert!(live_relation_changes(&Audience::AllPlayers, &before, &secrets, false).is_ok());
        let mut label = before.clone();
        label.descriptor = Some("rival".into());
        assert!(!live_relation_changes(&Audience::AllPlayers, &before, &label, false).is_ok());
        assert!(live_relation_changes(&Audience::Dm, &before, &label, false).is_ok());
        let mut nick = before.clone();
        nick.notes.nicknames.value = Some("Ace".into());
        assert!(!live_relation_changes(&Audience::AllPlayers, &before, &nick, false).is_ok());
        assert!(!live_relation_changes(&Audience::AllPlayers, &before, &before, true).is_ok());
    }

    proptest::proptest! {
        #[test]
        fn dm_only_text_never_makes_a_page_live(text in "\\PC{0,40}", other in "\\PC{0,40}") {
            let none = BTreeSet::new();
            let before = snap("t", vec![para("fixed"), secret(1, Audience::Dm, &text)]);
            let after = snap("t", vec![para("fixed"), secret(1, Audience::Dm, &other), secret(2, Audience::Dm, &text)]);
            proptest::prop_assert!(live_page_changes(&Audience::AllPlayers, &before, &after, false, &none).is_ok());
        }
    }

    #[test]
    fn a_part_players_see_or_would_see_is_live() {
        let ps = players(&[A]);
        for (before, after, ok) in [
            (Audience::Dm, Audience::Dm, true),
            (Audience::Dm, Audience::AllPlayers, false),
            (Audience::Dm, ps.clone(), false),
            (Audience::AllPlayers, Audience::Dm, false),
            (ps.clone(), ps.clone(), false),
            (Audience::AllPlayers, Audience::AllPlayers, false),
        ] {
            let check = live_part_changes(LivePart::Pin, &before, &after);
            assert_eq!(check.is_ok(), ok, "{before:?} -> {after:?}");
            if !ok {
                assert_eq!(check.kinds(), [WidenKind::Live { part: LivePart::Pin }]);
            }
        }
        assert_eq!(LivePart::Area.describe(), "an area players can see");
    }

    proptest::proptest! {
        #[test]
        fn a_part_edit_is_allowed_only_when_nobody_sees_it_before_or_after(
            before in 0usize..3, after in 0usize..3
        ) {
            let pick = |n: usize| match n { 0 => Audience::Dm, 1 => Audience::AllPlayers, _ => players(&[A]) };
            let (b, a) = (pick(before), pick(after));
            let hidden = |x: &Audience| *x == Audience::Dm;
            proptest::prop_assert_eq!(
                live_part_changes(LivePart::Area, &b, &a).is_ok(),
                hidden(&b) && hidden(&a)
            );
        }
    }
}

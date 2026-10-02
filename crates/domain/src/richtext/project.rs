//! Per-viewer projection of rich text (INV-1, INV-3, INV-5).
//!
//! DMs get the stored document unchanged, so "the DM projection equals the stored content"
//! holds by construction. Players get:
//! - secret blocks they may see, unwrapped into ordinary content (ADR-018);
//! - secret blocks they may not see, removed;
//! - mentions of pages they may not see, turned into the plain-text label (INV-5).
//!
//! Adjacent text runs are merged afterwards, so a document with hidden parts removed is
//! byte-identical to one where those parts never existed (ADR-017).

use uuid::Uuid;

use super::model::{Block, Doc, Inline, ListItem, TableCell, TableRow};
use super::validate::push_inline;
use crate::audience::Audience;
use crate::viewer::Viewer;

/// Answers whether the viewer may see a mentioned page (its live effective audience, not trashed).
pub trait MentionVisibility {
    fn is_visible(&self, page_id: Uuid) -> bool;

    /// Whether the viewer may see a map named in a sheet field. Only the page projector knows
    /// maps; everywhere else a map reads as hidden.
    fn map_visible(&self, _map_id: Uuid) -> bool {
        false
    }
}

impl<F: Fn(Uuid) -> bool> MentionVisibility for F {
    fn is_visible(&self, page_id: Uuid) -> bool {
        self(page_id)
    }
}

/// Projects `doc` for `viewer`. `container` is the effective audience of the slot holding the
/// document (e.g. page ∩ universe); the caller has already checked that it admits the viewer.
pub fn project(
    doc: &Doc,
    viewer: &Viewer,
    container: &Audience,
    mentions: &(impl MentionVisibility + ?Sized),
) -> Doc {
    if viewer.is_dm() {
        return doc.clone();
    }
    if !container.admits(viewer) {
        return Doc::default();
    }
    let mut blocks = Vec::with_capacity(doc.blocks.len());
    for block in &doc.blocks {
        match block {
            Block::Secret(secret) => {
                if Audience::narrow(Some(&secret.audience), container).admits(viewer) {
                    blocks.extend(secret.content.iter().map(|inner| project_block(inner, mentions)));
                }
            }
            other => blocks.push(project_block(other, mentions)),
        }
    }
    Doc { blocks }
}

fn project_block(block: &Block, mentions: &(impl MentionVisibility + ?Sized)) -> Block {
    match block {
        Block::Paragraph(content) => Block::Paragraph(project_inlines(content, mentions)),
        Block::Heading { level, content } => Block::Heading {
            level: *level,
            content: project_inlines(content, mentions),
        },
        Block::BulletList(items) => Block::BulletList(project_items(items, mentions)),
        Block::OrderedList { start, items } => Block::OrderedList {
            start: *start,
            items: project_items(items, mentions),
        },
        Block::Blockquote(content) => Block::Blockquote(project_blocks(content, mentions)),
        Block::HorizontalRule => Block::HorizontalRule,
        // Its file is served to whoever can see a slot using it, so the node stays as it is.
        Block::Image(image) => Block::Image(image.clone()),
        Block::Table(rows) => Block::Table(
            rows.iter()
                .map(|row| {
                    TableRow(
                        row.0
                            .iter()
                            .map(|cell| TableCell {
                                content: project_blocks(&cell.content, mentions),
                                ..cell.clone()
                            })
                            .collect(),
                    )
                })
                .collect(),
        ),
        // Secret blocks only occur at the top level (the validator enforces it); a nested one
        // would be a bug, so fail closed.
        Block::Secret(_) => Block::Paragraph(Vec::new()),
    }
}

fn project_blocks(blocks: &[Block], mentions: &(impl MentionVisibility + ?Sized)) -> Vec<Block> {
    blocks
        .iter()
        .map(|block| project_block(block, mentions))
        .collect()
}

fn project_items(items: &[ListItem], mentions: &(impl MentionVisibility + ?Sized)) -> Vec<ListItem> {
    items
        .iter()
        .map(|item| ListItem(project_blocks(&item.0, mentions)))
        .collect()
}

fn project_inlines(inlines: &[Inline], mentions: &(impl MentionVisibility + ?Sized)) -> Vec<Inline> {
    let mut projected = Vec::with_capacity(inlines.len());
    for inline in inlines {
        let next = match inline {
            // The label keeps the mention's formatting, so it reads like text typed that way.
            Inline::Mention(mention) if !mentions.is_visible(mention.page_id) => Inline::Text {
                text: mention.label.clone(),
                marks: mention.marks.clone(),
            },
            other => other.clone(),
        };
        push_inline(&mut projected, next);
    }
    projected
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::accounts::Role;
    use crate::richtext::{Profile, validate};

    const A: Uuid = Uuid::from_u128(1);
    const B: Uuid = Uuid::from_u128(2);
    const HIDDEN_PAGE: Uuid = Uuid::from_u128(0x0a);
    const SHOWN_PAGE: Uuid = Uuid::from_u128(0x0b);

    fn player(id: Uuid) -> Viewer {
        Viewer::new(id, Role::Player)
    }

    fn visible(page: Uuid) -> bool {
        page == SHOWN_PAGE
    }

    fn doc(value: serde_json::Value) -> Doc {
        validate(&value, Profile::Full).unwrap()
    }

    fn secret_for(players: &[Uuid], text: &str) -> serde_json::Value {
        json!({
            "type": "secretBlock",
            "attrs": {"id": Uuid::now_v7(), "audience": {"kind": "players", "players": players}, "label": "x"},
            "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]
        })
    }

    #[test]
    fn secret_blocks_are_unwrapped_or_removed() {
        let stored = doc(json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "open"}]},
            secret_for(&[A], "for a"),
        ]}));
        let all = Audience::AllPlayers;
        let for_a = project(&stored, &player(A), &all, &visible);
        let for_b = project(&stored, &player(B), &all, &visible);
        assert_eq!(
            for_a.to_json(),
            json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "open"}]},
                {"type": "paragraph", "content": [{"type": "text", "text": "for a"}]},
            ]})
        );
        assert_eq!(
            for_b.to_json(),
            json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "open"}]},
            ]})
        );
    }

    #[test]
    fn a_secret_block_cannot_widen_its_container() {
        let stored = doc(json!({"type": "doc", "content": [
            {"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "allPlayers"}, "label": null},
             "content": [{"type": "paragraph", "content": [{"type": "text", "text": "wide"}]}]},
        ]}));
        let only_a = Audience::players([A]);
        assert!(project(&stored, &player(B), &only_a, &visible).is_blank());
        assert!(!project(&stored, &player(A), &only_a, &visible).is_blank());
    }

    #[test]
    fn hidden_mentions_become_indistinguishable_plain_text() {
        let with_mention = doc(
            json!({"type": "doc", "content": [{"type": "paragraph", "content": [
                {"type": "text", "text": "Ask "},
                {"type": "pageMention", "attrs": {"pageId": HIDDEN_PAGE, "label": "Mirela"}},
                {"type": "text", "text": " about "},
                {"type": "pageMention", "attrs": {"pageId": SHOWN_PAGE, "label": "the bridge"}},
            ]}]}),
        );
        let typed = doc(
            json!({"type": "doc", "content": [{"type": "paragraph", "content": [
                {"type": "text", "text": "Ask Mirela about "},
                {"type": "pageMention", "attrs": {"pageId": SHOWN_PAGE, "label": "the bridge"}},
            ]}]}),
        );
        let projected = project(&with_mention, &player(A), &Audience::AllPlayers, &visible);
        assert_eq!(projected, typed);
        let text = serde_json::to_string(&projected).unwrap();
        assert!(!text.contains(&HIDDEN_PAGE.to_string()));
    }

    #[test]
    fn dms_get_the_stored_document() {
        let stored = doc(json!({"type": "doc", "content": [secret_for(&[A], "s")]}));
        let dm = Viewer::new(Uuid::from_u128(99), Role::Dm);
        assert_eq!(project(&stored, &dm, &Audience::Dm, &visible), stored);
    }
}

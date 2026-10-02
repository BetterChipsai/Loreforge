//! Text and reference extraction (SPEC §5.2): revision diffs, backlinks and (from M7) search.

use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use super::model::{Block, Doc, Image, Inline, collect_images};
use crate::audience::Audience;

/// A page referenced from a document, with the audience of the slot it sits in *inside* the
/// document: `None` for plain content (inherits the container), the secret block's audience
/// otherwise. When a page is mentioned in several slots, their audiences are merged (union).
///
/// Only slot-local audiences are stored (ADR-019); readers intersect them with the owner's live
/// visibility, so a stale row can hide a backlink but never reveal one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionRef {
    pub target: Uuid,
    pub slot: Option<Audience>,
}

/// Every mentioned page, once, with its merged slot audience.
pub fn extract_refs(doc: &Doc) -> Vec<MentionRef> {
    let mut merged: BTreeMap<Uuid, Option<Audience>> = BTreeMap::new();
    for block in &doc.blocks {
        let (slot, blocks) = match block {
            Block::Secret(secret) => (Some(&secret.audience), secret.content.as_slice()),
            other => (None, std::slice::from_ref(other)),
        };
        let mut targets = BTreeSet::new();
        collect_mentions(blocks, &mut targets);
        for target in targets {
            merged
                .entry(target)
                .and_modify(|existing| {
                    *existing = match (existing.take(), slot) {
                        // Plain content is visible to the whole container: the widest slot.
                        (None, _) | (_, None) => None,
                        (Some(a), Some(b)) => Some(a.union(b)),
                    };
                })
                .or_insert_with(|| slot.cloned());
        }
    }
    merged
        .into_iter()
        .map(|(target, slot)| MentionRef { target, slot })
        .collect()
}

/// An uploaded image used in a document (or a sheet, or as a page's image), with the audience of
/// its slot inside the owner, merged per asset like [`MentionRef`]. A viewer may fetch the asset's
/// files if some slot using it admits them (SPEC §9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    pub asset: Uuid,
    pub slot: Option<Audience>,
}

/// Every image used, once per asset, with its merged slot audience.
pub fn extract_image_refs(doc: &Doc) -> Vec<ImageRef> {
    let mut refs = Vec::new();
    for block in &doc.blocks {
        let (slot, blocks) = match block {
            Block::Secret(secret) => (Some(&secret.audience), secret.content.as_slice()),
            other => (None, std::slice::from_ref(other)),
        };
        let mut images = Vec::new();
        collect_images(blocks, &mut images);
        refs.extend(images.into_iter().map(|image| ImageRef {
            asset: image.asset_id,
            slot: slot.cloned(),
        }));
    }
    merge_image_refs(refs)
}

/// Merges references to the same asset, keeping the widest slot: plain content (`None`) beats any
/// audience, and two audiences combine by union (ADR-019).
pub fn merge_image_refs(refs: impl IntoIterator<Item = ImageRef>) -> Vec<ImageRef> {
    let mut merged: BTreeMap<Uuid, Option<Audience>> = BTreeMap::new();
    for reference in refs {
        merged
            .entry(reference.asset)
            .and_modify(|existing| {
                *existing = match (existing.take(), &reference.slot) {
                    (None, _) | (_, None) => None,
                    (Some(a), Some(b)) => Some(a.union(b)),
                };
            })
            .or_insert(reference.slot);
    }
    merged
        .into_iter()
        .map(|(asset, slot)| ImageRef { asset, slot })
        .collect()
}

/// Ids of every mentioned page (for resolving previews and DM highlights).
pub fn mentioned_pages(doc: &Doc) -> BTreeSet<Uuid> {
    let mut targets = BTreeSet::new();
    collect_mentions(&doc.blocks, &mut targets);
    targets
}

fn collect_mentions(blocks: &[Block], out: &mut BTreeSet<Uuid>) {
    for block in blocks {
        match block {
            Block::Paragraph(content) | Block::Heading { content, .. } => {
                for inline in content {
                    if let Inline::Mention(mention) = inline {
                        out.insert(mention.page_id);
                    }
                }
            }
            Block::BulletList(items) | Block::OrderedList { items, .. } => {
                for item in items {
                    collect_mentions(&item.0, out);
                }
            }
            Block::Blockquote(content) => collect_mentions(content, out),
            Block::Table(rows) => {
                for cell in rows.iter().flat_map(|row| &row.0) {
                    collect_mentions(&cell.content, out);
                }
            }
            Block::Secret(secret) => collect_mentions(&secret.content, out),
            Block::HorizontalRule | Block::Image(_) => {}
        }
    }
}

/// The inline text of every paragraph, heading and table cell (and secret-block labels), without
/// list numbers, quote markers or other structure. Moving text between a paragraph, a list, a
/// quote or a table doesn't change its units, so comparisons see through reorganizing.
pub fn extract_text_units(doc: &Doc) -> Vec<String> {
    let mut units = Vec::new();
    collect_units(&doc.blocks, &mut units);
    units
}

fn collect_units(blocks: &[Block], out: &mut Vec<String>) {
    for block in blocks {
        match block {
            Block::Paragraph(content) | Block::Heading { content, .. } => {
                let text = inline_text(content);
                let text = text.trim();
                if !text.is_empty() {
                    out.push(text.to_owned());
                }
            }
            Block::BulletList(items) | Block::OrderedList { items, .. } => {
                for item in items {
                    collect_units(&item.0, out);
                }
            }
            Block::Blockquote(content) => collect_units(content, out),
            Block::Table(rows) => {
                for cell in rows.iter().flat_map(|row| &row.0) {
                    collect_units(&cell.content, out);
                }
            }
            Block::Secret(secret) => {
                if let Some(label) = &secret.label {
                    out.push(label.clone());
                }
                collect_units(&secret.content, out);
            }
            Block::Image(image) => out.extend(image.alt.iter().chain(&image.caption).cloned()),
            Block::HorizontalRule => {}
        }
    }
}

/// The document as lines of plain text, one per paragraph-like block, for diffs and search.
/// Secret blocks are introduced by a marker line naming their audience kind.
pub fn extract_text_lines(doc: &Doc) -> Vec<String> {
    let mut lines = Vec::new();
    for block in &doc.blocks {
        block_lines(block, "", &mut lines);
    }
    lines
}

fn block_lines(block: &Block, prefix: &str, out: &mut Vec<String>) {
    match block {
        Block::Paragraph(content) => out.push(format!("{prefix}{}", inline_text(content))),
        Block::Heading { level, content } => {
            out.push(format!(
                "{prefix}{} {}",
                "#".repeat(usize::from(*level)),
                inline_text(content)
            ));
        }
        Block::BulletList(items) => {
            for item in items {
                for (index, inner) in item.0.iter().enumerate() {
                    let marker = if index == 0 { "- " } else { "  " };
                    block_lines(inner, &format!("{prefix}{marker}"), out);
                }
            }
        }
        Block::OrderedList { start, items } => {
            for (number, item) in (*start..).zip(items) {
                for (index, inner) in item.0.iter().enumerate() {
                    let marker = if index == 0 {
                        format!("{number}. ")
                    } else {
                        "   ".to_owned()
                    };
                    block_lines(inner, &format!("{prefix}{marker}"), out);
                }
            }
        }
        Block::Blockquote(content) => {
            for inner in content {
                block_lines(inner, &format!("{prefix}> "), out);
            }
        }
        Block::HorizontalRule => out.push(format!("{prefix}---")),
        Block::Image(image) => out.push(format!("{prefix}{}", image_line(image))),
        Block::Table(rows) => {
            for row in rows {
                let cells: Vec<String> = row
                    .0
                    .iter()
                    .map(|cell| {
                        let mut inner = Vec::new();
                        for block in &cell.content {
                            block_lines(block, "", &mut inner);
                        }
                        inner.join(" ")
                    })
                    .collect();
                out.push(format!("{prefix}| {} |", cells.join(" | ")));
            }
        }
        Block::Secret(secret) => {
            let label = secret.label.as_deref().unwrap_or("");
            out.push(
                format!("{prefix}[secret: {}] {label}", secret.audience.kind_str())
                    .trim_end()
                    .to_owned(),
            );
            for inner in &secret.content {
                block_lines(inner, &format!("{prefix}  "), out);
            }
        }
    }
}

/// How revision diffs name an image: 8 hex digits of its asset id, taken from the id's random end
/// (a UUIDv7 starts with its timestamp, which images uploaded within a minute share).
pub fn image_label(asset: Uuid) -> String {
    let hex = asset.simple().to_string();
    hex[hex.len() - 8..].to_owned()
}

/// An image as a line of a revision diff: `[image <label>: <alt>] <caption>`.
pub fn image_line(image: &Image) -> String {
    let alt = image.alt.as_deref().unwrap_or("");
    let caption = image.caption.as_deref().unwrap_or("");
    format!("[image {}: {alt}] {caption}", image_label(image.asset_id))
        .trim_end()
        .to_owned()
}

fn inline_text(inlines: &[Inline]) -> String {
    let mut text = String::new();
    for inline in inlines {
        match inline {
            Inline::Text { text: run, .. } => text.push_str(run),
            Inline::HardBreak { .. } => text.push(' '),
            Inline::Mention(mention) => text.push_str(&mention.label),
        }
    }
    text
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::richtext::{Profile, validate};

    const A: Uuid = Uuid::from_u128(1);
    const B: Uuid = Uuid::from_u128(2);
    const P: Uuid = Uuid::from_u128(0x10);
    const Q: Uuid = Uuid::from_u128(0x11);

    fn mention(page: Uuid) -> serde_json::Value {
        json!({"type": "paragraph", "content": [{"type": "pageMention", "attrs": {"pageId": page, "label": "x"}}]})
    }

    fn secret(players: &[Uuid], inner: serde_json::Value) -> serde_json::Value {
        json!({"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "players", "players": players}, "label": null}, "content": [inner]})
    }

    #[test]
    fn refs_carry_slot_local_audiences_merged_per_target() {
        let doc = validate(
            &json!({"type": "doc", "content": [
                secret(&[A], mention(P)),
                secret(&[B], mention(P)),
                secret(&[A], mention(Q)),
                mention(Q),
            ]}),
            Profile::Full,
        )
        .unwrap();
        assert_eq!(
            extract_refs(&doc),
            vec![
                MentionRef {
                    target: P,
                    slot: Some(Audience::players([A, B]))
                },
                MentionRef {
                    target: Q,
                    slot: None
                },
            ]
        );
    }

    #[test]
    fn text_lines_cover_every_block() {
        let doc = validate(
            &json!({"type": "doc", "content": [
                {"type": "heading", "attrs": {"level": 2}, "content": [{"type": "text", "text": "Title"}]},
                {"type": "bulletList", "content": [{"type": "listItem", "content": [
                    {"type": "paragraph", "content": [{"type": "text", "text": "one"}]}
                ]}]},
                secret(&[A], json!({"type": "paragraph", "content": [{"type": "text", "text": "hidden"}]})),
            ]}),
            Profile::Full,
        )
        .unwrap();
        assert_eq!(
            extract_text_lines(&doc),
            vec!["## Title", "- one", "[secret: players]", "  hidden"]
        );
    }

    #[test]
    fn images_are_named_by_a_short_label() {
        let asset = Uuid::from_u128(0x0199_8a3c_0000_7000_8000_0000_4455_6677);
        let image = |alt: Option<&str>, caption: Option<&str>| json!({"type": "image", "attrs": {"assetId": asset, "alt": alt, "caption": caption, "size": "medium"}});
        let doc = validate(
            &json!({"type": "doc", "content": [
                image(Some("A tower"), Some("Seen from the bay")),
                secret(&[A], image(None, None)),
            ]}),
            Profile::Full,
        )
        .unwrap();
        assert_eq!(
            extract_text_lines(&doc),
            vec![
                "[image 44556677: A tower] Seen from the bay",
                "[secret: players]",
                "  [image 44556677: ]"
            ]
        );
    }
}

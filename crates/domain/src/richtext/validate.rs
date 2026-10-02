//! Allowlist validation (INV-7): TipTap JSON in, canonical [`Doc`] out, anything else rejected.
//!
//! Two phases per node: first the generic ProseMirror shape (only `type`, `attrs`, `content`,
//! `marks` and `text` keys), then the allowlist for the node type under the chosen [`Profile`].
//! Attributes the pinned TipTap version emits with harmless defaults are accepted and dropped;
//! any other attribute, node or mark is an error. Errors carry a JSON path for logs.

use std::collections::HashSet;
use std::fmt;

use serde_json::{Map, Value};
use url::Url;
use uuid::Uuid;

use super::model::{
    Block, Doc, Image, ImageSize, Inline, Link, ListItem, Marks, Mention, SecretBlock, TableCell, TableRow,
};
use crate::audience::Audience;

/// Which subset of the schema a document may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// Page bodies and rich-text fields: everything in SPEC §5.2.
    Full,
    /// Map pin descriptions (SPEC §8): paragraphs, emphasis, links and page mentions.
    PinDescription,
    /// Map descriptions: everything but images, since a map is an image already (ADR-110).
    MapDescription,
}

impl Profile {
    const fn allows_structure(self) -> bool {
        matches!(self, Self::Full | Self::MapDescription)
    }

    const fn allows_images(self) -> bool {
        matches!(self, Self::Full)
    }
}

const MAX_DEPTH: usize = 24;
const MAX_NODES: usize = 50_000;
const MAX_TEXT_CHARS: usize = 100_000;
const MAX_LABEL_CHARS: usize = 200;
const MAX_SECRET_LABEL_CHARS: usize = 100;
const MAX_IMAGE_TEXT_CHARS: usize = 500;
const MAX_HREF_CHARS: usize = 2_048;
const MAX_SPAN: u64 = 100;
const MAX_COLWIDTH: u64 = 10_000;
const MAX_AUDIENCE_PLAYERS: usize = 100;

/// Why a document was rejected. `code` is stable and safe to send; `path` is for logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichTextError {
    pub code: &'static str,
    pub path: String,
}

impl RichTextError {
    /// Every code a rejection can carry.
    pub const CODES: [&str; 3] = [
        "rich_text_invalid",
        "rich_text_too_large",
        "rich_text_unsafe_link",
    ];

    /// A short English description for the error body. Never includes the offending content.
    pub fn message(&self) -> &'static str {
        match self.code {
            "rich_text_unsafe_link" => "Links must start with http://, https:// or mailto:.",
            "rich_text_too_large" => "This text is too long or too deeply nested.",
            _ => "This text contains formatting that isn't supported.",
        }
    }
}

impl fmt::Display for RichTextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.code, self.path)
    }
}

impl std::error::Error for RichTextError {}

/// Validates a TipTap JSON document and returns its canonical form.
///
/// Secret blocks without an id (or with an id already used earlier in the document, e.g. after
/// copy and paste) get a fresh one.
pub fn validate(value: &Value, profile: Profile) -> Result<Doc, RichTextError> {
    let mut validator = Validator {
        profile,
        nodes: 0,
        secret_ids: HashSet::new(),
    };
    let object = validator.node(value, "$", "doc")?;
    attrs(object, "$", &[])?;
    let blocks = validator.children(object, "$", 0, Context::Doc)?;
    Ok(Doc { blocks })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Context {
    Doc,
    Nested,
}

struct Validator {
    profile: Profile,
    nodes: usize,
    secret_ids: HashSet<Uuid>,
}

fn error(code: &'static str, path: &str) -> RichTextError {
    RichTextError {
        code,
        path: path.to_owned(),
    }
}

fn invalid(path: &str) -> RichTextError {
    error("rich_text_invalid", path)
}

impl Validator {
    /// Checks the generic node shape and the expected `type`; returns the node's object.
    fn node<'v>(
        &mut self,
        value: &'v Value,
        path: &str,
        expected: &str,
    ) -> Result<&'v Map<String, Value>, RichTextError> {
        let object = self.any_node(value, path)?;
        if type_of(object, path)? != expected {
            return Err(invalid(path));
        }
        Ok(object)
    }

    fn any_node<'v>(
        &mut self,
        value: &'v Value,
        path: &str,
    ) -> Result<&'v Map<String, Value>, RichTextError> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(error("rich_text_too_large", path));
        }
        let Value::Object(object) = value else {
            return Err(invalid(path));
        };
        if object
            .keys()
            .any(|key| !matches!(key.as_str(), "type" | "attrs" | "content" | "marks" | "text"))
        {
            return Err(invalid(path));
        }
        Ok(object)
    }

    /// The block children of a container node.
    fn children(
        &mut self,
        object: &Map<String, Value>,
        path: &str,
        depth: usize,
        context: Context,
    ) -> Result<Vec<Block>, RichTextError> {
        if depth > MAX_DEPTH {
            return Err(error("rich_text_too_large", path));
        }
        no_marks_or_text(object, path)?;
        let mut blocks = Vec::new();
        for (index, child) in content(object, path)?.iter().enumerate() {
            let child_path = format!("{path}.content[{index}]");
            blocks.push(self.block(child, &child_path, depth + 1, context)?);
        }
        Ok(blocks)
    }

    fn block(
        &mut self,
        value: &Value,
        path: &str,
        depth: usize,
        context: Context,
    ) -> Result<Block, RichTextError> {
        let object = self.any_node(value, path)?;
        let kind = type_of(object, path)?;
        let structure = self.profile.allows_structure();
        match kind {
            "paragraph" => {
                attrs(object, path, &[("textAlign", AttrRule::Null)])?;
                Ok(Block::Paragraph(self.inlines(object, path)?))
            }
            "heading" if structure => {
                let attrs = attrs(
                    object,
                    path,
                    &[("level", AttrRule::Keep), ("textAlign", AttrRule::Null)],
                )?;
                let level = attrs
                    .get("level")
                    .and_then(Value::as_u64)
                    .filter(|level| (2..=4).contains(level))
                    .ok_or_else(|| invalid(path))?;
                Ok(Block::Heading {
                    level: u8::try_from(level).map_err(|_| invalid(path))?,
                    content: self.inlines(object, path)?,
                })
            }
            "bulletList" if structure => {
                attrs(object, path, &[])?;
                Ok(Block::BulletList(self.items(object, path, depth)?))
            }
            "orderedList" if structure => {
                let attrs = attrs(
                    object,
                    path,
                    &[("start", AttrRule::Keep), ("type", AttrRule::AnyScalar)],
                )?;
                let start = match attrs.get("start") {
                    None | Some(Value::Null) => 1,
                    Some(value) => value
                        .as_u64()
                        .and_then(|start| u32::try_from(start).ok())
                        .ok_or_else(|| invalid(path))?,
                };
                Ok(Block::OrderedList {
                    start,
                    items: self.items(object, path, depth)?,
                })
            }
            "blockquote" if structure => {
                attrs(object, path, &[])?;
                let content = self.children(object, path, depth, Context::Nested)?;
                non_empty(&content, path)?;
                Ok(Block::Blockquote(content))
            }
            "horizontalRule" if structure => {
                attrs(object, path, &[])?;
                no_marks_or_text(object, path)?;
                if object.contains_key("content") {
                    return Err(invalid(path));
                }
                Ok(Block::HorizontalRule)
            }
            "table" if structure => {
                attrs(object, path, &[])?;
                no_marks_or_text(object, path)?;
                let mut rows = Vec::new();
                for (index, row) in content(object, path)?.iter().enumerate() {
                    let row_path = format!("{path}.content[{index}]");
                    rows.push(self.row(row, &row_path, depth + 1)?);
                }
                non_empty(&rows, path)?;
                Ok(Block::Table(rows))
            }
            "secretBlock" if structure && context == Context::Doc => {
                let attrs = attrs(
                    object,
                    path,
                    &[
                        ("id", AttrRule::Keep),
                        ("audience", AttrRule::Keep),
                        ("label", AttrRule::Keep),
                    ],
                )?;
                let audience: Audience = attrs
                    .get("audience")
                    .filter(|value| !value.is_null())
                    .and_then(|value| serde_json::from_value(value.clone()).ok())
                    .ok_or_else(|| invalid(path))?;
                if audience
                    .player_ids()
                    .is_some_and(|ids| ids.len() > MAX_AUDIENCE_PLAYERS)
                {
                    return Err(error("rich_text_too_large", path));
                }
                let label = match attrs.get("label") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(label)) => {
                        let label = label.trim();
                        if label.chars().count() > MAX_SECRET_LABEL_CHARS {
                            return Err(error("rich_text_too_large", path));
                        }
                        (!label.is_empty()).then(|| label.to_owned())
                    }
                    Some(_) => return Err(invalid(path)),
                };
                let requested = match attrs.get("id") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(id)) => Some(Uuid::parse_str(id).map_err(|_| invalid(path))?),
                    Some(_) => return Err(invalid(path)),
                };
                let id = match requested {
                    Some(id) if !id.is_nil() && self.secret_ids.insert(id) => id,
                    _ => {
                        let id = Uuid::now_v7();
                        self.secret_ids.insert(id);
                        id
                    }
                };
                let content = self.children(object, path, depth, Context::Nested)?;
                non_empty(&content, path)?;
                Ok(Block::Secret(SecretBlock {
                    id,
                    audience,
                    label,
                    content,
                }))
            }
            "image" if self.profile.allows_images() => {
                let attrs = attrs(
                    object,
                    path,
                    &[
                        ("assetId", AttrRule::Keep),
                        ("alt", AttrRule::Keep),
                        ("caption", AttrRule::Keep),
                        ("size", AttrRule::Keep),
                    ],
                )?;
                no_marks_or_text(object, path)?;
                if object.contains_key("content") {
                    return Err(invalid(path));
                }
                let asset_id = attrs
                    .get("assetId")
                    .and_then(Value::as_str)
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .filter(|id| !id.is_nil())
                    .ok_or_else(|| invalid(path))?;
                let size = match attrs.get("size") {
                    None | Some(Value::Null) => ImageSize::default(),
                    Some(Value::String(size)) => ImageSize::parse(size).ok_or_else(|| invalid(path))?,
                    Some(_) => return Err(invalid(path)),
                };
                Ok(Block::Image(Image {
                    asset_id,
                    alt: image_text(attrs.get("alt"), path)?,
                    caption: image_text(attrs.get("caption"), path)?,
                    size,
                }))
            }
            _ => Err(invalid(path)),
        }
    }

    fn items(
        &mut self,
        object: &Map<String, Value>,
        path: &str,
        depth: usize,
    ) -> Result<Vec<ListItem>, RichTextError> {
        no_marks_or_text(object, path)?;
        let mut items = Vec::new();
        for (index, item) in content(object, path)?.iter().enumerate() {
            let item_path = format!("{path}.content[{index}]");
            let item_object = self.node(item, &item_path, "listItem")?;
            attrs(item_object, &item_path, &[])?;
            let blocks = self.children(item_object, &item_path, depth + 1, Context::Nested)?;
            // ProseMirror's list item content is `paragraph block*`.
            if !matches!(blocks.first(), Some(Block::Paragraph(_))) {
                return Err(invalid(&item_path));
            }
            items.push(ListItem(blocks));
        }
        non_empty(&items, path)?;
        Ok(items)
    }

    fn row(&mut self, value: &Value, path: &str, depth: usize) -> Result<TableRow, RichTextError> {
        let object = self.node(value, path, "tableRow")?;
        attrs(object, path, &[])?;
        no_marks_or_text(object, path)?;
        let mut cells = Vec::new();
        for (index, cell) in content(object, path)?.iter().enumerate() {
            let cell_path = format!("{path}.content[{index}]");
            let cell_object = self.any_node(cell, &cell_path)?;
            let header = match type_of(cell_object, &cell_path)? {
                "tableCell" => false,
                "tableHeader" => true,
                _ => return Err(invalid(&cell_path)),
            };
            let attrs = attrs(
                cell_object,
                &cell_path,
                &[
                    ("colspan", AttrRule::Keep),
                    ("rowspan", AttrRule::Keep),
                    ("colwidth", AttrRule::Keep),
                    // TipTap serializes a cell alignment; the editor offers none, so only null.
                    ("align", AttrRule::Null),
                ],
            )?;
            let span = |key: &str| -> Result<u32, RichTextError> {
                match attrs.get(key) {
                    None | Some(Value::Null) => Ok(1),
                    Some(value) => value
                        .as_u64()
                        .filter(|span| (1..=MAX_SPAN).contains(span))
                        .and_then(|span| u32::try_from(span).ok())
                        .ok_or_else(|| invalid(&cell_path)),
                }
            };
            let colspan = span("colspan")?;
            let rowspan = span("rowspan")?;
            let colwidth = match attrs.get("colwidth") {
                None | Some(Value::Null) => None,
                Some(Value::Array(widths)) => {
                    let widths = widths
                        .iter()
                        .map(|width| {
                            width
                                .as_u64()
                                .filter(|width| *width <= MAX_COLWIDTH)
                                .and_then(|width| u32::try_from(width).ok())
                                .ok_or_else(|| invalid(&cell_path))
                        })
                        .collect::<Result<Vec<u32>, _>>()?;
                    if widths.len() != colspan as usize {
                        return Err(invalid(&cell_path));
                    }
                    Some(widths)
                }
                Some(_) => return Err(invalid(&cell_path)),
            };
            let content = self.children(cell_object, &cell_path, depth + 1, Context::Nested)?;
            non_empty(&content, &cell_path)?;
            cells.push(TableCell {
                header,
                colspan,
                rowspan,
                colwidth,
                content,
            });
        }
        Ok(TableRow(cells))
    }

    fn inlines(&mut self, object: &Map<String, Value>, path: &str) -> Result<Vec<Inline>, RichTextError> {
        no_marks_or_text(object, path)?;
        let mut inlines: Vec<Inline> = Vec::new();
        for (index, child) in content(object, path)?.iter().enumerate() {
            let child_path = format!("{path}.content[{index}]");
            let child_object = self.any_node(child, &child_path)?;
            let inline = match type_of(child_object, &child_path)? {
                "text" => {
                    attrs(child_object, &child_path, &[])?;
                    if child_object.contains_key("content") {
                        return Err(invalid(&child_path));
                    }
                    let text = child_object
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty() && !text.contains('\0'))
                        .ok_or_else(|| invalid(&child_path))?;
                    if text.chars().count() > MAX_TEXT_CHARS {
                        return Err(error("rich_text_too_large", &child_path));
                    }
                    let marks = self.marks(child_object, &child_path)?;
                    Inline::Text {
                        text: text.to_owned(),
                        marks,
                    }
                }
                "hardBreak" => {
                    attrs(child_object, &child_path, &[])?;
                    if child_object.contains_key("content") || child_object.contains_key("text") {
                        return Err(invalid(&child_path));
                    }
                    Inline::HardBreak {
                        marks: self.marks(child_object, &child_path)?,
                    }
                }
                "pageMention" => {
                    let attrs = attrs(
                        child_object,
                        &child_path,
                        &[("pageId", AttrRule::Keep), ("label", AttrRule::Keep)],
                    )?;
                    if child_object.contains_key("content") || child_object.contains_key("text") {
                        return Err(invalid(&child_path));
                    }
                    let page_id = attrs
                        .get("pageId")
                        .and_then(Value::as_str)
                        .and_then(|id| Uuid::parse_str(id).ok())
                        .ok_or_else(|| invalid(&child_path))?;
                    let label = attrs
                        .get("label")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|label| !label.is_empty() && !label.contains('\0'))
                        .ok_or_else(|| invalid(&child_path))?;
                    if label.chars().count() > MAX_LABEL_CHARS {
                        return Err(error("rich_text_too_large", &child_path));
                    }
                    Inline::Mention(Mention {
                        page_id,
                        label: label.to_owned(),
                        marks: self.marks(child_object, &child_path)?,
                    })
                }
                _ => return Err(invalid(&child_path)),
            };
            push_inline(&mut inlines, inline);
        }
        Ok(inlines)
    }

    fn marks(&mut self, object: &Map<String, Value>, path: &str) -> Result<Marks, RichTextError> {
        let mut marks = Marks::default();
        let Some(list) = object.get("marks") else {
            return Ok(marks);
        };
        let Value::Array(list) = list else {
            return Err(invalid(path));
        };
        let full = self.profile.allows_structure();
        for (index, mark) in list.iter().enumerate() {
            let mark_path = format!("{path}.marks[{index}]");
            let Value::Object(mark) = mark else {
                return Err(invalid(&mark_path));
            };
            if mark.keys().any(|key| !matches!(key.as_str(), "type" | "attrs")) {
                return Err(invalid(&mark_path));
            }
            let kind = type_of(mark, &mark_path)?;
            if kind == "link" {
                let attrs = attrs(
                    mark,
                    &mark_path,
                    &[
                        ("href", AttrRule::Keep),
                        ("target", AttrRule::Keep),
                        ("rel", AttrRule::AnyScalar),
                        ("class", AttrRule::AnyScalar),
                        ("title", AttrRule::AnyScalar),
                    ],
                )?;
                let href = attrs
                    .get("href")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid(&mark_path))?;
                // Any other target (e.g. a pasted "_self") just opens in the same tab.
                let new_tab = match attrs.get("target") {
                    None | Some(Value::Null) => false,
                    Some(Value::String(target)) => target == "_blank",
                    Some(_) => return Err(invalid(&mark_path)),
                };
                if marks.link.is_some() {
                    return Err(invalid(&mark_path));
                }
                marks.link = Some(Link {
                    href: safe_href(href).ok_or_else(|| error("rich_text_unsafe_link", &mark_path))?,
                    new_tab,
                });
                continue;
            }
            let (flag, allowed): (&mut bool, &[(&str, AttrRule)]) = match kind {
                "bold" => (&mut marks.bold, &[]),
                "italic" => (&mut marks.italic, &[]),
                "underline" if full => (&mut marks.underline, &[]),
                "strike" if full => (&mut marks.strike, &[]),
                "code" if full => (&mut marks.code, &[]),
                "highlight" if full => (&mut marks.highlight, &[("color", AttrRule::Null)]),
                _ => return Err(invalid(&mark_path)),
            };
            attrs(mark, &mark_path, allowed)?;
            if *flag {
                return Err(invalid(&mark_path));
            }
            *flag = true;
        }
        Ok(marks)
    }
}

/// An image's alt text or caption: one line, each run of whitespace (a pasted tab or line break)
/// read as one space, like a page image's alt; empty reads as none.
fn image_text(value: Option<&Value>, path: &str) -> Result<Option<String>, RichTextError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if text.chars().any(char::is_control) {
                return Err(invalid(path));
            }
            if text.chars().count() > MAX_IMAGE_TEXT_CHARS {
                return Err(error("rich_text_too_large", path));
            }
            Ok((!text.is_empty()).then_some(text))
        }
        Some(_) => Err(invalid(path)),
    }
}

/// Appends an inline, merging it into the previous run when both are text with the same marks
/// (ProseMirror's own normal form).
pub(super) fn push_inline(inlines: &mut Vec<Inline>, inline: Inline) {
    if let (
        Some(Inline::Text { text, marks }),
        Inline::Text {
            text: next,
            marks: next_marks,
        },
    ) = (inlines.last_mut(), &inline)
        && marks == next_marks
    {
        text.push_str(next);
        return;
    }
    inlines.push(inline);
}

/// Only absolute http, https and mailto links survive; the stored form is the parser's
/// normalization, so whitespace or case tricks in the scheme can't slip through.
fn safe_href(href: &str) -> Option<String> {
    if href.len() > MAX_HREF_CHARS {
        return None;
    }
    let url = Url::parse(href.trim()).ok()?;
    matches!(url.scheme(), "http" | "https" | "mailto").then(|| url.to_string())
}

fn type_of<'v>(object: &'v Map<String, Value>, path: &str) -> Result<&'v str, RichTextError> {
    object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(path))
}

fn content<'v>(object: &'v Map<String, Value>, path: &str) -> Result<&'v [Value], RichTextError> {
    match object.get("content") {
        None => Ok(&[]),
        Some(Value::Array(children)) => Ok(children),
        Some(_) => Err(invalid(path)),
    }
}

fn no_marks_or_text(object: &Map<String, Value>, path: &str) -> Result<(), RichTextError> {
    if object.contains_key("marks") || object.contains_key("text") {
        return Err(invalid(path));
    }
    Ok(())
}

fn non_empty<T>(items: &[T], path: &str) -> Result<(), RichTextError> {
    if items.is_empty() {
        Err(invalid(path))
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
enum AttrRule {
    /// The caller reads and checks the value.
    Keep,
    /// Must be null (TipTap emits it with a null default); dropped.
    Null,
    /// Null, a string, number or boolean; dropped. For attributes TipTap copies verbatim from
    /// pasted HTML (link `class`/`title`/`rel`, list `type`), which we never store.
    AnyScalar,
}

/// Checks a node's `attrs` against the allowed keys. Returns the attrs to read (empty if none).
fn attrs(
    object: &Map<String, Value>,
    path: &str,
    allowed: &[(&str, AttrRule)],
) -> Result<Map<String, Value>, RichTextError> {
    let attrs = match object.get("attrs") {
        None | Some(Value::Null) => return Ok(Map::new()),
        Some(Value::Object(attrs)) => attrs,
        Some(_) => return Err(invalid(path)),
    };
    for (key, value) in attrs {
        let Some((_, rule)) = allowed.iter().find(|(name, _)| name == key) else {
            return Err(invalid(path));
        };
        let ok = match rule {
            AttrRule::Keep => true,
            AttrRule::Null => value.is_null(),
            AttrRule::AnyScalar => match value {
                Value::Null | Value::Bool(_) | Value::Number(_) => true,
                Value::String(s) => s.len() <= 512,
                Value::Array(_) | Value::Object(_) => false,
            },
        };
        if !ok {
            return Err(invalid(path));
        }
    }
    Ok(attrs.clone())
}

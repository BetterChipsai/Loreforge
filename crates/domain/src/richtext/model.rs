//! The canonical rich-text tree and its TipTap JSON form.
//!
//! The tree can only express what the allowlist permits, so anything built from it serializes
//! to JSON the editor understands and the validator accepts again (a round-trip property test
//! checks this). Marks are a fixed set of flags, so two runs with the same formatting always
//! compare equal and serialize identically.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::validate::{Profile, validate};
use crate::audience::Audience;

/// A rich-text document: top-level blocks, including secret blocks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Doc {
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Paragraph(Vec<Inline>),
    /// Levels 2–4 (the page title is the only level-1 heading).
    Heading {
        level: u8,
        content: Vec<Inline>,
    },
    BulletList(Vec<ListItem>),
    OrderedList {
        start: u32,
        items: Vec<ListItem>,
    },
    Blockquote(Vec<Block>),
    HorizontalRule,
    Table(Vec<TableRow>),
    /// Only ever a direct child of the document; never nested.
    Secret(SecretBlock),
    /// An uploaded image. Its file is served only to viewers who can see a slot using it
    /// (`asset_refs`, SPEC §9).
    Image(Image),
}

/// An image block (SPEC §5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub asset_id: Uuid,
    /// The text read out in place of the image; `None` marks it as decorative.
    pub alt: Option<String>,
    pub caption: Option<String>,
    pub size: ImageSize,
}

/// How wide an image shows in the text column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImageSize {
    Small,
    #[default]
    Medium,
    Full,
}

impl ImageSize {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Full => "full",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        [Self::Small, Self::Medium, Self::Full]
            .into_iter()
            .find(|size| size.key() == key)
    }
}

/// A block of content with its own audience (SPEC §5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretBlock {
    /// Stable identity across saves, so revisions can tell a widened block from a new one.
    pub id: Uuid,
    pub audience: Audience,
    /// Optional DM-facing caption ("What the innkeeper knows").
    pub label: Option<String>,
    pub content: Vec<Block>,
}

/// A list item: a paragraph, then any further blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem(pub Vec<Block>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRow(pub Vec<TableCell>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableCell {
    pub header: bool,
    pub colspan: u32,
    pub rowspan: u32,
    pub colwidth: Option<Vec<u32>>,
    pub content: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text { text: String, marks: Marks },
    HardBreak { marks: Marks },
    Mention(Mention),
}

/// A mention of a page. `label` is stored as inserted and is what renders (SPEC §5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    pub page_id: Uuid,
    pub label: String,
    /// Formatting applied over the mention (e.g. a bold sentence that contains it).
    pub marks: Marks,
}

/// The marks on a run of text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    pub highlight: bool,
    pub link: Option<Link>,
}

/// An external link. `rel` is never stored: the renderer always adds
/// `noopener noreferrer nofollow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// An absolute `http`, `https` or `mailto` URL, normalized by the URL parser.
    pub href: String,
    pub new_tab: bool,
}

impl Doc {
    /// Whether the document shows nothing: no blocks, or only empty paragraphs. Blank and hidden
    /// slots are omitted alike (ADR-017).
    pub fn is_blank(&self) -> bool {
        self.blocks
            .iter()
            .all(|block| matches!(block, Block::Paragraph(content) if content.is_empty()))
    }

    /// Every image in the document, secret blocks included, in document order.
    pub fn images(&self) -> Vec<&Image> {
        let mut images = Vec::new();
        collect_images(&self.blocks, &mut images);
        images
    }

    /// Top-level secret blocks in document order.
    pub fn secret_blocks(&self) -> impl Iterator<Item = &SecretBlock> {
        self.blocks.iter().filter_map(|block| match block {
            Block::Secret(secret) => Some(secret),
            _ => None,
        })
    }

    pub fn to_json(&self) -> Value {
        json!({ "type": "doc", "content": blocks_json(&self.blocks) })
    }

    /// A copy where the top-level secret block `id` has `audience` and nothing else changed;
    /// `None` when no top-level block has that id.
    pub fn set_secret_audience(&self, id: Uuid, audience: Audience) -> Option<Doc> {
        let mut doc = self.clone();
        let secret = doc.blocks.iter_mut().find_map(|block| match block {
            Block::Secret(secret) if secret.id == id => Some(secret),
            _ => None,
        })?;
        secret.audience = audience.normalized();
        Some(doc)
    }
}

impl Marks {
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }

    fn to_json(&self) -> Option<Value> {
        let mut marks = Vec::new();
        if let Some(link) = &self.link {
            marks.push(json!({
                "type": "link",
                "attrs": { "href": link.href, "target": if link.new_tab { Value::from("_blank") } else { Value::Null } },
            }));
        }
        for (on, name) in [
            (self.bold, "bold"),
            (self.italic, "italic"),
            (self.underline, "underline"),
            (self.strike, "strike"),
            (self.code, "code"),
            (self.highlight, "highlight"),
        ] {
            if on {
                marks.push(json!({ "type": name }));
            }
        }
        (!marks.is_empty()).then_some(Value::Array(marks))
    }
}

pub(super) fn collect_images<'d>(blocks: &'d [Block], out: &mut Vec<&'d Image>) {
    for block in blocks {
        match block {
            Block::Image(image) => out.push(image),
            Block::BulletList(items) | Block::OrderedList { items, .. } => {
                for item in items {
                    collect_images(&item.0, out);
                }
            }
            Block::Blockquote(content) => collect_images(content, out),
            Block::Table(rows) => {
                for cell in rows.iter().flat_map(|row| &row.0) {
                    collect_images(&cell.content, out);
                }
            }
            Block::Secret(secret) => collect_images(&secret.content, out),
            Block::Paragraph(_) | Block::Heading { .. } | Block::HorizontalRule => {}
        }
    }
}

fn node(kind: &str, attrs: Option<Value>, content: Option<Vec<Value>>) -> Value {
    let mut object = Map::new();
    object.insert("type".to_owned(), Value::from(kind));
    if let Some(attrs) = attrs {
        object.insert("attrs".to_owned(), attrs);
    }
    if let Some(content) = content.filter(|content| !content.is_empty()) {
        object.insert("content".to_owned(), Value::Array(content));
    }
    Value::Object(object)
}

fn blocks_json(blocks: &[Block]) -> Vec<Value> {
    blocks.iter().map(block_json).collect()
}

fn block_json(block: &Block) -> Value {
    match block {
        Block::Paragraph(content) => node("paragraph", None, Some(inlines_json(content))),
        Block::Heading { level, content } => node(
            "heading",
            Some(json!({ "level": level })),
            Some(inlines_json(content)),
        ),
        Block::BulletList(items) => node("bulletList", None, Some(items.iter().map(item_json).collect())),
        Block::OrderedList { start, items } => node(
            "orderedList",
            Some(json!({ "start": start })),
            Some(items.iter().map(item_json).collect()),
        ),
        Block::Blockquote(content) => node("blockquote", None, Some(blocks_json(content))),
        Block::HorizontalRule => node("horizontalRule", None, None),
        Block::Table(rows) => node(
            "table",
            None,
            Some(
                rows.iter()
                    .map(|row| node("tableRow", None, Some(row.0.iter().map(cell_json).collect())))
                    .collect(),
            ),
        ),
        Block::Secret(secret) => node(
            "secretBlock",
            Some(json!({
                "id": secret.id,
                "audience": secret.audience,
                "label": secret.label,
            })),
            Some(blocks_json(&secret.content)),
        ),
        Block::Image(image) => node(
            "image",
            Some(json!({
                "assetId": image.asset_id,
                "alt": image.alt,
                "caption": image.caption,
                "size": image.size.key(),
            })),
            None,
        ),
    }
}

fn item_json(item: &ListItem) -> Value {
    node("listItem", None, Some(blocks_json(&item.0)))
}

fn cell_json(cell: &TableCell) -> Value {
    node(
        if cell.header { "tableHeader" } else { "tableCell" },
        Some(json!({ "colspan": cell.colspan, "rowspan": cell.rowspan, "colwidth": cell.colwidth })),
        Some(blocks_json(&cell.content)),
    )
}

fn inlines_json(inlines: &[Inline]) -> Vec<Value> {
    inlines
        .iter()
        .map(|inline| match inline {
            Inline::Text { text, marks } => {
                let mut object = Map::new();
                object.insert("type".to_owned(), Value::from("text"));
                object.insert("text".to_owned(), Value::from(text.as_str()));
                if let Some(marks) = marks.to_json() {
                    object.insert("marks".to_owned(), marks);
                }
                Value::Object(object)
            }
            Inline::HardBreak { marks } => {
                let mut object = Map::new();
                object.insert("type".to_owned(), Value::from("hardBreak"));
                if let Some(marks) = marks.to_json() {
                    object.insert("marks".to_owned(), marks);
                }
                Value::Object(object)
            }
            Inline::Mention(mention) => {
                let mut object = Map::new();
                object.insert("type".to_owned(), Value::from("pageMention"));
                object.insert(
                    "attrs".to_owned(),
                    json!({ "pageId": mention.page_id, "label": mention.label }),
                );
                if let Some(marks) = mention.marks.to_json() {
                    object.insert("marks".to_owned(), marks);
                }
                Value::Object(object)
            }
        })
        .collect()
}

impl Serialize for Doc {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_json().serialize(serializer)
    }
}

/// Stored documents are read back through the same validator, so a stored document can never
/// hold anything the allowlist rejects.
impl<'de> Deserialize<'de> for Doc {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        validate(&value, Profile::Full).map_err(|err| D::Error::custom(err.to_string()))
    }
}

#[cfg(feature = "openapi")]
impl utoipa::PartialSchema for Doc {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{AdditionalProperties, ObjectBuilder, Type};
        ObjectBuilder::new()
            .schema_type(Type::Object)
            .description(Some(
                "A TipTap/ProseMirror JSON document restricted to the rich-text allowlist (SPEC §5.2).",
            ))
            .additional_properties(Some(AdditionalProperties::FreeForm(true)))
            .into()
    }
}

#[cfg(feature = "openapi")]
impl utoipa::ToSchema for Doc {
    fn name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("RichTextDoc")
    }
}

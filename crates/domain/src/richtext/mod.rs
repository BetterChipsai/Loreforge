//! Rich text (SPEC §5.2, INV-7). Content is TipTap/ProseMirror JSON, never HTML.
//!
//! Incoming JSON is validated against an allowlist of nodes, marks and attributes
//! ([`validate`]) and turned into a canonical typed tree ([`Doc`]). Only that tree is stored and
//! sent, serialized back to TipTap's JSON shape. [`project`] removes what a viewer may not see,
//! and [`extract`] derives text and references for revisions, backlinks and search.

mod extract;
mod markdown;
mod markdown_parse;
mod model;
mod project;
mod validate;

pub use extract::{
    ImageRef, MentionRef, extract_image_refs, extract_refs, extract_text_lines, extract_text_units,
    image_label, image_line, mentioned_pages, merge_image_refs,
};
pub use markdown::{MarkdownOptions, to_markdown, to_markdown_with};
pub(crate) use markdown::{audience_label, escape_text, humanize};
pub use markdown_parse::{MarkdownError, NameLookup, ParseOptions, ParsedDoc, parse_markdown};
pub use model::{
    Block, Doc, Image, ImageSize, Inline, Link, ListItem, Marks, Mention, SecretBlock, TableCell, TableRow,
};
pub use project::{MentionVisibility, project};
pub use validate::{Profile, RichTextError, validate};

#[cfg(test)]
mod tests;

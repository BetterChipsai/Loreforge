//! Lore Markdown in: the parser behind the agent write tools.
//!
//! The dialect is the one [`super::to_markdown`] writes (CommonMark plus pipe tables, `++x++`,
//! `==x==`, `[[Label|page:<uuid>]]`, `asset:` images and `:::secret{…}` fences), read leniently:
//! hard-wrapped paragraphs, `*`/`+` bullets, `1)` lists and `_em_` all work. Nothing outside the
//! dialect is guessed at. Code blocks, HTML, reference links, setext headings and the like fail
//! with the line they are on, so an agent learns what to change.
//!
//! The parser only builds TipTap JSON. [`validate`] is the one gate (INV-7): whatever the parser
//! produces goes through the same allowlist as an editor save, so parsing can never yield a
//! document the allowlist would reject. The parser never decides who may see what: the audience
//! of a secret block is parsed as written, and refusing to widen is the caller's job
//! ([`crate::pages::doc_widening`]).
//!
//! The parser is bounded: input over 256 KiB, or blocks nested deeper than 24 levels, fail with
//! [`MarkdownError::TooLarge`], and every scan is linear or logarithmic per character.

use std::collections::{BTreeSet, HashMap};

use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::model::Doc;
use super::validate::{Profile, RichTextError, validate};
use crate::audience::Audience;

const MAX_INPUT_BYTES: usize = 256 * 1024;
const MAX_BLOCK_DEPTH: usize = 24;
/// How far a link destination, image or mention may stretch before it is read as plain text.
const MAX_CONSTRUCT_CHARS: usize = 4_096;

/// What the parser needs besides the text.
pub struct ParseOptions<'a> {
    /// The profile the result is validated against. Pages use [`Profile::Full`].
    pub profile: Profile,
    /// Resolves a player's display name or username (exact, case-insensitive) to an id. Only
    /// active players may be returned; a DM or an unknown name is [`NameLookup::Unknown`].
    pub audience_names: &'a dyn Fn(&str) -> NameLookup,
}

/// The answer of [`ParseOptions::audience_names`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameLookup {
    One(Uuid),
    Unknown,
    /// Two players answer to the name: never guessed.
    Ambiguous,
}

/// A parsed, validated document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDoc {
    pub doc: Doc,
    /// One entry per top-level secret block, in order: the `id="…"` the fence carried. Ids are
    /// never taken from the input (validate assigns fresh ones); the caller uses these claims to
    /// match blocks against the previous version ([`crate::pages::merge_preserving`]).
    pub secret_ids: Vec<Option<Uuid>>,
}

/// Why Lore Markdown was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MarkdownError {
    /// Syntax outside the dialect or malformed. `line` and `col` are 1-based.
    #[error("line {line}, column {col}: {message}")]
    Invalid {
        line: usize,
        col: usize,
        message: String,
    },
    #[error("this text is too long or too deeply nested")]
    TooLarge,
    #[error("links must start with http://, https:// or mailto:")]
    UnsafeLink,
    #[error("line {line}: no player is called \"{name}\"")]
    UnknownAudience { name: String, line: usize },
    #[error("line {line}: more than one player is called \"{name}\"; use the player's user id")]
    AmbiguousAudience { name: String, line: usize },
    /// Anything else the allowlist rejects.
    #[error(transparent)]
    Doc(RichTextError),
}

/// Parses Lore Markdown into a validated document.
pub fn parse_markdown(md: &str, opts: &ParseOptions<'_>) -> Result<ParsedDoc, MarkdownError> {
    if md.len() > MAX_INPUT_BYTES {
        return Err(MarkdownError::TooLarge);
    }
    let lines = split_lines(md);
    let mut parser = Parser {
        opts,
        secret_ids: Vec::new(),
    };
    let blocks = parser.blocks(&lines, 0, true)?;
    let value = json!({ "type": "doc", "content": blocks });
    let doc = validate(&value, opts.profile).map_err(|error| match error.code {
        "rich_text_too_large" => MarkdownError::TooLarge,
        "rich_text_unsafe_link" => MarkdownError::UnsafeLink,
        _ => MarkdownError::Doc(error),
    })?;
    Ok(ParsedDoc {
        doc,
        secret_ids: parser.secret_ids,
    })
}

type Res<T> = Result<T, MarkdownError>;

fn invalid<T>(line: usize, col: usize, message: impl Into<String>) -> Res<T> {
    Err(MarkdownError::Invalid {
        line,
        col,
        message: message.into(),
    })
}

#[derive(Debug, Clone)]
struct Line {
    text: String,
    /// The 1-based line in the input.
    no: usize,
}

fn split_lines(md: &str) -> Vec<Line> {
    let md = md.strip_prefix('\u{feff}').unwrap_or(md);
    let md = md.replace("\r\n", "\n").replace('\r', "\n");
    md.split('\n')
        .enumerate()
        .map(|(index, text)| Line {
            text: expand_leading_tabs(text),
            no: index + 1,
        })
        .collect()
}

fn expand_leading_tabs(text: &str) -> String {
    let lead = text.len() - text.trim_start_matches([' ', '\t']).len();
    if !text[..lead].contains('\t') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text[..lead].chars() {
        if ch == '\t' {
            out.push_str("    ");
        } else {
            out.push(ch);
        }
    }
    out.push_str(&text[lead..]);
    out
}

fn indent(text: &str) -> usize {
    text.bytes().take_while(|byte| *byte == b' ').count()
}

fn is_blank(text: &str) -> bool {
    text.trim().is_empty()
}

fn node(kind: &str, attrs: Option<Value>, content: Vec<Value>) -> Value {
    let mut object = Map::new();
    object.insert("type".to_owned(), Value::from(kind));
    if let Some(attrs) = attrs {
        object.insert("attrs".to_owned(), attrs);
    }
    if !content.is_empty() {
        object.insert("content".to_owned(), Value::Array(content));
    }
    Value::Object(object)
}

fn empty_paragraph() -> Value {
    node("paragraph", None, Vec::new())
}

fn kind_of(value: &Value) -> &str {
    value.get("type").and_then(Value::as_str).unwrap_or("")
}

// ---- block structure ------------------------------------------------------------------------

struct Parser<'a> {
    opts: &'a ParseOptions<'a>,
    secret_ids: Vec<Option<Uuid>>,
}

/// A list marker at the start of a line.
struct Marker {
    ordered: bool,
    /// `-`, `*`, `+`, `.` or `)`.
    delimiter: char,
    number: u32,
    /// Columns from the line start to the item's content.
    content_indent: usize,
    /// Byte offset in the line where the content starts.
    rest: usize,
    empty: bool,
}

fn list_marker(text: &str) -> Option<Marker> {
    let ind = indent(text);
    if ind > 3 {
        return None;
    }
    let body = &text[ind..];
    let first = body.chars().next()?;
    let (ordered, delimiter, number, width) = if matches!(first, '-' | '*' | '+') {
        (false, first, 0, 1)
    } else if first.is_ascii_digit() {
        let digits = body.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 9 {
            return None;
        }
        let delimiter = body[digits..]
            .chars()
            .next()
            .filter(|ch| matches!(ch, '.' | ')'))?;
        (true, delimiter, body[..digits].parse().ok()?, digits + 1)
    } else {
        return None;
    };
    let after = &body[width..];
    let gap = after
        .bytes()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count();
    if !after.is_empty() && gap == 0 {
        return None;
    }
    let empty = after.trim().is_empty();
    let content_indent = ind + width + if (1..=4).contains(&gap) && !empty { gap } else { 1 };
    Some(Marker {
        ordered,
        delimiter,
        number,
        content_indent,
        rest: ind + width + gap.min(after.len()),
        empty,
    })
}

fn is_hr(text: &str) -> bool {
    let compact: String = text.chars().filter(|ch| !matches!(ch, ' ' | '\t')).collect();
    let mut chars = compact.chars();
    let Some(first) = chars.next() else { return false };
    matches!(first, '-' | '*' | '_') && compact.chars().count() >= 3 && chars.all(|ch| ch == first)
}

/// The number of `#` and what follows, when the line is an ATX heading (of any level).
fn heading_parts(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.bytes().take_while(|byte| *byte == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed[hashes..];
    (rest.is_empty() || rest.starts_with([' ', '\t'])).then_some((hashes, rest))
}

/// A code fence: three backticks (with no backtick after them, or it is a code span) or tildes.
fn is_code_fence(trimmed: &str) -> bool {
    trimmed.starts_with("~~~")
        || trimmed
            .strip_prefix("```")
            .is_some_and(|rest| !rest.contains('`'))
}

fn setext_underline(text: &str) -> bool {
    if indent(text) > 3 {
        return false;
    }
    let trimmed = text.trim();
    !trimmed.is_empty() && (trimmed.chars().all(|ch| ch == '=') || trimmed.chars().all(|ch| ch == '-'))
}

/// Whether a line begins a block that may interrupt a paragraph.
fn starts_block(text: &str) -> bool {
    if indent(text) >= 4 {
        return false;
    }
    let trimmed = text.trim_start();
    trimmed.starts_with(":::")
        || is_code_fence(trimmed)
        || trimmed.starts_with('>')
        || heading_parts(trimmed).is_some()
        || is_hr(trimmed)
        || list_marker(text).is_some_and(|marker| !marker.empty)
}

/// Splits a table row on its unescaped pipes. `\|` stays in the cell (the inline pass reads it as
/// a literal pipe).
fn split_row(text: &str) -> Vec<String> {
    let line = text.trim();
    let mut chars = line.chars().peekable();
    if line.starts_with('|') {
        chars.next();
    }
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut ended_with_pipe = false;
    while let Some(ch) = chars.next() {
        ended_with_pipe = false;
        match ch {
            '\\' => {
                cell.push('\\');
                if let Some(next) = chars.next() {
                    cell.push(next);
                }
            }
            '|' => {
                cells.push(cell.trim().to_owned());
                cell = String::new();
                ended_with_pipe = true;
            }
            _ => cell.push(ch),
        }
    }
    if !(ended_with_pipe && cell.trim().is_empty()) {
        cells.push(cell.trim().to_owned());
    }
    cells
}

fn has_unescaped_pipe(text: &str) -> bool {
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                chars.next();
            }
            '|' => return true,
            _ => {}
        }
    }
    false
}

fn is_separator_cell(cell: &str) -> bool {
    let core = cell.strip_prefix(':').unwrap_or(cell);
    let core = core.strip_suffix(':').unwrap_or(core);
    !core.is_empty() && core.chars().all(|ch| ch == '-')
}

fn table_at(lines: &[Line], index: usize) -> bool {
    let (Some(head), Some(separator)) = (lines.get(index), lines.get(index + 1)) else {
        return false;
    };
    if indent(&head.text) > 3 || !has_unescaped_pipe(&head.text) || !has_unescaped_pipe(&separator.text) {
        return false;
    }
    let cells = split_row(&separator.text);
    !cells.is_empty() && cells.iter().all(|cell| is_separator_cell(cell))
}

impl Parser<'_> {
    fn blocks(&mut self, lines: &[Line], depth: usize, top: bool) -> Res<Vec<Value>> {
        if depth > MAX_BLOCK_DEPTH {
            return Err(MarkdownError::TooLarge);
        }
        let mut out = Vec::new();
        let mut index = 0;
        while index < lines.len() {
            let line = &lines[index];
            if is_blank(&line.text) {
                index += 1;
                continue;
            }
            let ind = indent(&line.text);
            let trimmed = line.text.trim_start();
            if trimmed.starts_with(":::") {
                if ind != 0 {
                    return invalid(line.no, ind + 1, "a ::: fence must start at column 0");
                }
                if !top {
                    return invalid(
                        line.no,
                        1,
                        "secret blocks can only sit at the top level of the text, not inside a list, quote, table or another secret block",
                    );
                }
                index = self.secret(lines, index, depth, &mut out)?;
                continue;
            }
            if ind >= 4 {
                return invalid(
                    line.no,
                    ind + 1,
                    "indented code blocks aren't supported; remove the indentation",
                );
            }
            if is_code_fence(trimmed) {
                return invalid(line.no, ind + 1, "code blocks aren't supported");
            }
            if let Some((hashes, rest)) = heading_parts(trimmed) {
                if !(2..=4).contains(&hashes) {
                    return invalid(
                        line.no,
                        ind + 1,
                        "headings run from ## to ####; the page title is the only top-level heading",
                    );
                }
                out.push(self.heading(hashes, rest, line)?);
                index += 1;
                continue;
            }
            if is_hr(trimmed) {
                out.push(node("horizontalRule", None, Vec::new()));
                index += 1;
                continue;
            }
            if trimmed.starts_with('>') {
                index = self.quote(lines, index, depth, &mut out)?;
                continue;
            }
            if list_marker(&line.text).is_some() {
                index = self.list(lines, index, depth, &mut out)?;
                continue;
            }
            if table_at(lines, index) {
                index = self.table(lines, index, &mut out)?;
                continue;
            }
            index = self.paragraph(lines, index, &mut out)?;
        }
        Ok(out)
    }

    fn heading(&mut self, level: usize, rest: &str, line: &Line) -> Res<Value> {
        let mut content = rest.trim();
        if content.ends_with('#') {
            let stripped = content.trim_end_matches('#');
            if stripped.is_empty() {
                content = "";
            } else if stripped.ends_with([' ', '\t']) {
                content = stripped.trim_end();
            }
        }
        let items = parse_inline(content, line.no, false)?;
        let mut inlines = Vec::new();
        for item in items {
            match item {
                Item::Image(_) => return invalid(line.no, 1, "headings can't contain images"),
                Item::Break => inlines.push(text_json(" ", &Mk::default())),
                other => inlines.push(item_json(&other)),
            }
        }
        Ok(node("heading", Some(json!({ "level": level })), inlines))
    }

    fn paragraph(&mut self, lines: &[Line], start: usize, out: &mut Vec<Value>) -> Res<usize> {
        let first = lines[start].text.trim_start();
        if is_reference_definition(first) {
            return invalid(
                lines[start].no,
                1,
                "reference definitions aren't supported; write links as [text](https://…)",
            );
        }
        let mut text = first.to_owned();
        let mut index = start + 1;
        while let Some(line) = lines.get(index) {
            if is_blank(&line.text) {
                break;
            }
            if setext_underline(&line.text) {
                return invalid(
                    line.no,
                    1,
                    "setext headings aren't supported; start the heading line with ## instead",
                );
            }
            if starts_block(&line.text) || table_at(lines, index) {
                break;
            }
            text.push('\n');
            text.push_str(line.text.trim_start());
            index += 1;
        }
        let items = parse_inline(text.trim_end(), lines[start].no, false)?;
        paragraph_blocks(items, out);
        Ok(index)
    }

    fn quote(&mut self, lines: &[Line], start: usize, depth: usize, out: &mut Vec<Value>) -> Res<usize> {
        let mut inner: Vec<Line> = Vec::new();
        let mut index = start;
        while let Some(line) = lines.get(index) {
            let trimmed = line.text.trim_start();
            if indent(&line.text) <= 3 && trimmed.starts_with('>') {
                let rest = &trimmed[1..];
                let rest = rest.strip_prefix(' ').unwrap_or(rest);
                inner.push(Line {
                    text: rest.to_owned(),
                    no: line.no,
                });
                index += 1;
                continue;
            }
            // A paragraph's lazy continuation line, as CommonMark allows.
            let continues = inner.last().is_some_and(|last| !is_blank(&last.text))
                && !is_blank(&line.text)
                && !starts_block(&line.text)
                && list_marker(&line.text).is_none()
                && !table_at(lines, index);
            if continues {
                inner.push(Line {
                    text: trimmed.to_owned(),
                    no: line.no,
                });
                index += 1;
                continue;
            }
            break;
        }
        let mut blocks = self.blocks(&inner, depth + 1, false)?;
        if blocks.is_empty() {
            blocks.push(empty_paragraph());
        }
        out.push(node("blockquote", None, blocks));
        Ok(index)
    }

    fn list(&mut self, lines: &[Line], start: usize, depth: usize, out: &mut Vec<Value>) -> Res<usize> {
        let Some(first) = list_marker(&lines[start].text) else {
            return Ok(start + 1);
        };
        let same_list = |text: &str| {
            !is_hr(text.trim_start())
                && list_marker(text).is_some_and(|marker| {
                    marker.ordered == first.ordered && marker.delimiter == first.delimiter
                })
        };
        let mut items = Vec::new();
        let mut index = start;
        while index < lines.len() {
            let Some(marker) = list_marker(&lines[index].text) else {
                break;
            };
            let head = &lines[index];
            let rest = head.text.get(marker.rest..).unwrap_or("").to_owned();
            if is_task_item(&rest) {
                return invalid(head.no, marker.rest + 1, "task lists aren't supported");
            }
            let mut item_lines = vec![Line {
                text: rest,
                no: head.no,
            }];
            let need = marker.content_indent;
            let threshold = need.min(2);
            index += 1;
            while let Some(line) = lines.get(index) {
                if is_blank(&line.text) {
                    let mut next = index;
                    while lines.get(next).is_some_and(|line| is_blank(&line.text)) {
                        next += 1;
                    }
                    match lines.get(next) {
                        Some(after) if indent(&after.text) >= threshold => {
                            for blank in &lines[index..next] {
                                item_lines.push(Line {
                                    text: String::new(),
                                    no: blank.no,
                                });
                            }
                            index = next;
                            continue;
                        }
                        _ => break,
                    }
                }
                let ind = indent(&line.text);
                if ind >= threshold {
                    let strip = ind.min(need);
                    item_lines.push(Line {
                        text: line.text[strip..].to_owned(),
                        no: line.no,
                    });
                    index += 1;
                    continue;
                }
                let lazy = item_lines.last().is_some_and(|last| !is_blank(&last.text))
                    && !starts_block(&line.text)
                    && list_marker(&line.text).is_none()
                    && !table_at(lines, index);
                if lazy {
                    item_lines.push(Line {
                        text: line.text.trim_start().to_owned(),
                        no: line.no,
                    });
                    index += 1;
                    continue;
                }
                break;
            }
            let mut blocks = self.blocks(&item_lines, depth + 1, false)?;
            if kind_of(blocks.first().unwrap_or(&Value::Null)) != "paragraph" {
                blocks.insert(0, empty_paragraph());
            }
            items.push(node("listItem", None, blocks));
            // The next item may follow blank lines.
            let mut next = index;
            while lines.get(next).is_some_and(|line| is_blank(&line.text)) {
                next += 1;
            }
            if next < lines.len() && same_list(&lines[next].text) {
                index = next;
            } else {
                break;
            }
        }
        out.push(if first.ordered {
            node("orderedList", Some(json!({ "start": first.number })), items)
        } else {
            node("bulletList", None, items)
        });
        Ok(index)
    }

    fn table(&mut self, lines: &[Line], start: usize, out: &mut Vec<Value>) -> Res<usize> {
        let head = split_row(&lines[start].text);
        let separator = &lines[start + 1];
        if split_row(&separator.text).len() != head.len() {
            return invalid(
                separator.no,
                1,
                format!(
                    "the table header has {} cells, so the --- row needs {}",
                    head.len(),
                    head.len()
                ),
            );
        }
        let columns = head.len();
        let mut rows = vec![self.row(&head, true, lines[start].no)?];
        let mut index = start + 2;
        while let Some(line) = lines.get(index) {
            if is_blank(&line.text) || starts_block(&line.text) {
                break;
            }
            let mut cells = split_row(&line.text);
            if cells.len() > columns {
                return invalid(
                    line.no,
                    1,
                    format!(
                        "this row has {} cells but the table has {columns} columns",
                        cells.len()
                    ),
                );
            }
            cells.resize(columns, String::new());
            rows.push(self.row(&cells, false, line.no)?);
            index += 1;
        }
        out.push(node("table", None, rows));
        Ok(index)
    }

    fn row(&mut self, cells: &[String], header: bool, line: usize) -> Res<Value> {
        let mut out = Vec::new();
        for cell in cells {
            let items = parse_inline(cell, line, true)?;
            let mut blocks = Vec::new();
            paragraph_blocks(items, &mut blocks);
            if blocks.is_empty() {
                blocks.push(empty_paragraph());
            }
            out.push(node(
                if header { "tableHeader" } else { "tableCell" },
                None,
                blocks,
            ));
        }
        Ok(node("tableRow", None, out))
    }

    fn secret(&mut self, lines: &[Line], start: usize, depth: usize, out: &mut Vec<Value>) -> Res<usize> {
        let open = &lines[start];
        let attrs = parse_fence(&open.text, open.no)?;
        let mut end = None;
        for (index, line) in lines.iter().enumerate().skip(start + 1) {
            if line.text.trim_end() == ":::" {
                end = Some(index);
                break;
            }
            if line.text.trim_start().starts_with(":::") {
                return invalid(
                    line.no,
                    1,
                    "secret blocks can't be nested or run together; close the block with a line containing only :::",
                );
            }
        }
        let Some(end) = end else {
            return invalid(
                open.no,
                1,
                "this secret block is never closed; end it with a line containing only :::",
            );
        };
        let audience = self.audience(&attrs.audience, open.no)?;
        let content = self.blocks(&lines[start + 1..end], depth + 1, false)?;
        if content.is_empty() {
            return invalid(open.no, 1, "secret blocks can't be empty");
        }
        self.secret_ids.push(attrs.id);
        let mut node_attrs = Map::new();
        node_attrs.insert(
            "audience".to_owned(),
            serde_json::to_value(&audience).unwrap_or(Value::Null),
        );
        if let Some(label) = attrs.label {
            node_attrs.insert("label".to_owned(), Value::from(label));
        }
        out.push(node("secretBlock", Some(Value::Object(node_attrs)), content));
        Ok(end + 1)
    }

    /// The inverse of the renderer's audience label: `dm`, `all players` or `players: A, "B, C"`.
    fn audience(&self, label: &str, line: usize) -> Res<Audience> {
        let label = label.trim();
        let lower = label.to_lowercase();
        if lower == "dm" {
            return Ok(Audience::Dm);
        }
        if lower == "all players" {
            return Ok(Audience::AllPlayers);
        }
        let Some(list) = lower.strip_prefix("players:").map(|_| &label["players:".len()..]) else {
            return invalid(
                line,
                1,
                "the audience must be dm, all players or players: Name, Name",
            );
        };
        let mut ids = BTreeSet::new();
        for name in split_names(list, line)? {
            match (self.opts.audience_names)(&name) {
                NameLookup::One(id) => {
                    ids.insert(id);
                }
                NameLookup::Unknown => return Err(MarkdownError::UnknownAudience { name, line }),
                NameLookup::Ambiguous => return Err(MarkdownError::AmbiguousAudience { name, line }),
            }
        }
        Ok(Audience::players(ids))
    }
}

fn split_names(list: &str, line: usize) -> Res<Vec<String>> {
    let mut names = Vec::new();
    let mut chars = list.chars().peekable();
    loop {
        while chars.peek().is_some_and(|ch| ch.is_whitespace()) {
            chars.next();
        }
        let mut name = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            loop {
                match chars.next() {
                    Some('\\') => match chars.next() {
                        Some(ch @ ('"' | '\\')) => name.push(ch),
                        Some(ch) => {
                            name.push('\\');
                            name.push(ch);
                        }
                        None => return invalid(line, 1, "a quoted player name is not closed"),
                    },
                    Some('"') => break,
                    Some(ch) => name.push(ch),
                    None => return invalid(line, 1, "a quoted player name is not closed"),
                }
            }
            while chars.peek().is_some_and(|ch| ch.is_whitespace()) {
                chars.next();
            }
            match chars.next() {
                None => {
                    names.push(name);
                    break;
                }
                Some(',') => {}
                Some(_) => return invalid(line, 1, "expected a comma after a quoted player name"),
            }
        } else {
            let mut ended = true;
            for ch in chars.by_ref() {
                if ch == ',' {
                    ended = false;
                    break;
                }
                name.push(ch);
            }
            name = name.trim().to_owned();
            if name.is_empty() {
                return invalid(line, 1, "a player name is empty");
            }
            names.push(name);
            if ended {
                break;
            }
            continue;
        }
        if name.is_empty() {
            return invalid(line, 1, "a player name is empty");
        }
        names.push(name);
    }
    if names.is_empty() {
        return invalid(line, 1, "players: needs at least one name");
    }
    Ok(names)
}

struct FenceAttrs {
    audience: String,
    label: Option<String>,
    id: Option<Uuid>,
}

fn parse_fence(text: &str, line: usize) -> Res<FenceAttrs> {
    const MISSING: &str = "secret blocks need an audience attribute; use audience=\"dm\"";
    let Some(rest) = text.strip_prefix(":::secret") else {
        return invalid(line, 1, "the only supported fence is :::secret{audience=\"dm\"}");
    };
    let rest = rest.trim_end();
    if rest.is_empty() {
        return invalid(line, 1, MISSING);
    }
    let Some(rest) = rest.strip_prefix('{') else {
        return invalid(line, 1, "the only supported fence is :::secret{audience=\"dm\"}");
    };
    let mut chars = rest.chars().peekable();
    let mut audience = None;
    let mut label = None;
    let mut id = None;
    loop {
        while chars.peek().is_some_and(|ch| ch.is_whitespace()) {
            chars.next();
        }
        match chars.peek() {
            None => return invalid(line, 1, "the secret fence is missing its closing }"),
            Some('}') => {
                chars.next();
                break;
            }
            _ => {}
        }
        let mut key = String::new();
        while let Some(ch) = chars.peek().copied().filter(|ch| ch.is_ascii_alphabetic()) {
            key.push(ch);
            chars.next();
        }
        if chars.next() != Some('=') || chars.next() != Some('"') {
            return invalid(line, 1, "secret fence attributes look like audience=\"dm\"");
        }
        let mut value = String::new();
        loop {
            match chars.next() {
                Some('\\') => match chars.next() {
                    Some(ch @ ('"' | '\\')) => value.push(ch),
                    Some(ch) => {
                        value.push('\\');
                        value.push(ch);
                    }
                    None => return invalid(line, 1, "a secret fence attribute is not closed"),
                },
                Some('"') => break,
                Some(ch) => value.push(ch),
                None => return invalid(line, 1, "a secret fence attribute is not closed"),
            }
        }
        let duplicate = match key.as_str() {
            "audience" => audience.replace(value).is_some(),
            "label" => label.replace(value).is_some(),
            "id" => {
                let Ok(parsed) = Uuid::parse_str(&value) else {
                    return invalid(line, 1, "the id of a secret block must be a UUID");
                };
                id.replace(parsed).is_some()
            }
            other => {
                return invalid(
                    line,
                    1,
                    format!("unknown secret fence attribute \"{other}\"; use audience, label or id"),
                );
            }
        };
        if duplicate {
            return invalid(line, 1, format!("the secret fence repeats {key}"));
        }
    }
    if chars.any(|ch| !ch.is_whitespace()) {
        return invalid(line, 1, "nothing may follow the secret fence's }");
    }
    let Some(audience) = audience else {
        return invalid(line, 1, MISSING);
    };
    Ok(FenceAttrs { audience, label, id })
}

fn is_task_item(rest: &str) -> bool {
    let bytes = rest.as_bytes();
    bytes.len() >= 3
        && bytes[0] == b'['
        && matches!(bytes[1], b' ' | b'x' | b'X')
        && bytes[2] == b']'
        && bytes.get(3).is_none_or(|byte| *byte == b' ')
}

/// `[label]: destination` at the start of a paragraph.
fn is_reference_definition(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('[') else {
        return false;
    };
    let Some(close) = rest.find("]:") else {
        return false;
    };
    let after = &rest[close + 2..];
    !rest[..close].is_empty()
        && !rest[..close].contains(['[', ']', '\\', '`'])
        && (after.is_empty() || after.starts_with([' ', '\t']))
}

// ---- inline content ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Mk {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    highlight: bool,
    link: Option<String>,
}

impl Mk {
    fn json(&self) -> Option<Value> {
        let mut marks = Vec::new();
        if let Some(href) = &self.link {
            marks.push(json!({ "type": "link", "attrs": { "href": href, "target": Value::Null } }));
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

    /// Adds `outer` (emphasis from around a construct) to these marks.
    fn with(&self, outer: &Self) -> Self {
        Self {
            bold: self.bold || outer.bold,
            italic: self.italic || outer.italic,
            underline: self.underline || outer.underline,
            strike: self.strike || outer.strike,
            code: self.code || outer.code,
            highlight: self.highlight || outer.highlight,
            link: self.link.clone().or_else(|| outer.link.clone()),
        }
    }
}

#[derive(Debug, Clone)]
enum Item {
    Text(String, Mk),
    Break,
    Mention { page: Uuid, label: String, marks: Mk },
    Image(Value),
}

fn text_json(text: &str, marks: &Mk) -> Value {
    let mut object = Map::new();
    object.insert("type".to_owned(), Value::from("text"));
    object.insert("text".to_owned(), Value::from(text));
    if let Some(marks) = marks.json() {
        object.insert("marks".to_owned(), marks);
    }
    Value::Object(object)
}

fn item_json(item: &Item) -> Value {
    match item {
        Item::Text(text, marks) => text_json(text, marks),
        Item::Break => json!({ "type": "hardBreak" }),
        Item::Mention { page, label, marks } => {
            let mut object = Map::new();
            object.insert("type".to_owned(), Value::from("pageMention"));
            object.insert("attrs".to_owned(), json!({ "pageId": page, "label": label }));
            if let Some(marks) = marks.json() {
                object.insert("marks".to_owned(), marks);
            }
            Value::Object(object)
        }
        Item::Image(value) => value.clone(),
    }
}

/// Turns inline items into blocks: an image becomes a block of its own and splits the text
/// around it. Empty runs are dropped.
fn paragraph_blocks(items: Vec<Item>, out: &mut Vec<Value>) {
    let mut run: Vec<Item> = Vec::new();
    let mut after_image = false;
    for item in items {
        if let Item::Image(image) = item {
            flush_run(&mut run, after_image, true, out);
            out.push(image);
            after_image = true;
        } else {
            run.push(item);
        }
    }
    flush_run(&mut run, after_image, false, out);
}

/// Writes the pending run as a paragraph; whitespace beside an image doesn't count.
fn flush_run(run: &mut Vec<Item>, trim_start: bool, trim_end: bool, out: &mut Vec<Value>) {
    let mut items = std::mem::take(run);
    if trim_start && matches!(items.first(), Some(Item::Break)) {
        items.remove(0);
    }
    if trim_end && matches!(items.last(), Some(Item::Break)) {
        items.pop();
    }
    if trim_start && let Some(Item::Text(text, _)) = items.first_mut() {
        *text = text.trim_start().to_owned();
    }
    if trim_end && let Some(Item::Text(text, _)) = items.last_mut() {
        *text = text.trim_end().to_owned();
    }
    items.retain(|item| !matches!(item, Item::Text(text, _) if text.is_empty()));
    if items
        .iter()
        .all(|item| matches!(item, Item::Text(text, _) if text.trim().is_empty()))
    {
        return;
    }
    out.push(node("paragraph", None, items.iter().map(item_json).collect()));
}

struct Src<'a> {
    chars: &'a [char],
    base_line: usize,
    table: bool,
}

impl Src<'_> {
    fn err<T>(&self, at: usize, message: impl Into<String>) -> Res<T> {
        let at = at.min(self.chars.len());
        let before = &self.chars[..at];
        let newlines = before.iter().filter(|ch| **ch == '\n').count();
        let line_start = before.iter().rposition(|ch| *ch == '\n').map_or(0, |pos| pos + 1);
        invalid(self.base_line + newlines, at - line_start + 1, message)
    }
}

fn parse_inline(text: &str, base_line: usize, table: bool) -> Res<Vec<Item>> {
    let chars: Vec<char> = text.chars().collect();
    let src = Src {
        chars: &chars,
        base_line,
        table,
    };
    let mut items = scan_scope(&src, 0, chars.len(), false)?;
    merge_text(&mut items);
    Ok(items)
}

fn merge_text(items: &mut Vec<Item>) {
    let mut merged: Vec<Item> = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        match (merged.last_mut(), item) {
            (_, Item::Text(text, _)) if text.is_empty() => {}
            (Some(Item::Text(last, marks)), Item::Text(next, next_marks)) if *marks == next_marks => {
                last.push_str(&next);
            }
            (_, item) => merged.push(item),
        }
    }
    *items = merged;
}

enum Tok {
    Text(String),
    Atom(Vec<Item>),
    Break,
    Delim {
        ch: char,
        len: usize,
        open: bool,
        close: bool,
    },
}

/// Per-scope lookups, computed in one pass: the matching `]` of every `[` and the closing
/// backtick run of every code span.
struct Prep {
    lo: usize,
    close_of: Vec<usize>,
    code_end: HashMap<usize, usize>,
}

const NONE: usize = usize::MAX;

fn prepare(src: &Src<'_>, lo: usize, hi: usize) -> Prep {
    let chars = src.chars;
    let mut runs: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut index = lo;
    while index < hi {
        if chars[index] == '`' {
            let start = index;
            while index < hi && chars[index] == '`' {
                index += 1;
            }
            runs.entry(index - start).or_default().push(start);
        } else {
            index += 1;
        }
    }
    let mut prep = Prep {
        lo,
        close_of: vec![NONE; hi - lo],
        code_end: HashMap::new(),
    };
    let mut open: Vec<usize> = Vec::new();
    let mut index = lo;
    while index < hi {
        match chars[index] {
            '\\' => index += 2,
            '!' => {
                // An image is one unit: its alt text and caption may hold backticks.
                if let Some(shape) = image_shape(src, index, hi) {
                    index = shape.end;
                } else {
                    index += 1;
                }
            }
            '`' => {
                let start = index;
                while index < hi && chars[index] == '`' {
                    index += 1;
                }
                let len = index - start;
                let closer = runs.get(&len).and_then(|starts| {
                    let at = starts.partition_point(|candidate| *candidate <= start);
                    starts.get(at).copied()
                });
                if let Some(closer) = closer {
                    prep.code_end.insert(start, closer);
                    index = closer + len;
                }
            }
            '[' => {
                // A mention is one unit: its label may hold backticks and brackets of its own.
                if chars.get(index + 1) == Some(&'[')
                    && let Ok(Some((end, _, _))) = parse_mention(src, index, hi)
                {
                    index = end;
                    continue;
                }
                open.push(index);
                index += 1;
            }
            ']' => {
                if let Some(start) = open.pop() {
                    prep.close_of[start - lo] = index;
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    prep
}

fn flush(buffer: &mut String, toks: &mut Vec<Tok>) {
    if !buffer.is_empty() {
        toks.push(Tok::Text(std::mem::take(buffer)));
    }
}

fn scan_scope(src: &Src<'_>, lo: usize, hi: usize, in_link: bool) -> Res<Vec<Item>> {
    let chars = src.chars;
    let prep = prepare(src, lo, hi);
    let mut toks: Vec<Tok> = Vec::new();
    let mut buffer = String::new();
    let mut index = lo;
    while index < hi {
        let ch = chars[index];
        match ch {
            '\\' => match chars.get(index + 1).copied().filter(|_| index + 1 < hi) {
                Some('\n') => {
                    flush(&mut buffer, &mut toks);
                    toks.push(Tok::Break);
                    index += 2;
                }
                Some(next) if next.is_ascii_punctuation() => {
                    buffer.push(next);
                    index += 2;
                }
                _ => {
                    buffer.push('\\');
                    index += 1;
                }
            },
            '\n' => {
                let trimmed_len = buffer.trim_end_matches(' ').len();
                let hard = buffer.len() - trimmed_len >= 2;
                buffer.truncate(trimmed_len);
                if hard {
                    flush(&mut buffer, &mut toks);
                    toks.push(Tok::Break);
                } else {
                    buffer.push(' ');
                }
                index += 1;
            }
            '`' => {
                let start = index;
                while index < hi && chars[index] == '`' {
                    index += 1;
                }
                let len = index - start;
                if let Some(&closer) = prep.code_end.get(&start) {
                    flush(&mut buffer, &mut toks);
                    let mut content: String = chars[start + len..closer]
                        .iter()
                        .map(|ch| if *ch == '\n' { ' ' } else { *ch })
                        .collect();
                    if src.table {
                        content = content.replace("\\|", "|");
                    }
                    if content.starts_with(' ')
                        && content.ends_with(' ')
                        && content.len() >= 2
                        && !content.trim().is_empty()
                    {
                        content = content[1..content.len() - 1].to_owned();
                    }
                    let marks = Mk {
                        code: true,
                        ..Mk::default()
                    };
                    toks.push(Tok::Atom(vec![Item::Text(content, marks)]));
                    index = closer + len;
                } else {
                    buffer.extend(std::iter::repeat_n('`', len));
                }
            }
            '[' => {
                if chars.get(index + 1) == Some(&'[')
                    && index + 1 < hi
                    && let Some((end, page, label)) = parse_mention(src, index, hi)?
                {
                    flush(&mut buffer, &mut toks);
                    toks.push(Tok::Atom(vec![Item::Mention {
                        page,
                        label,
                        marks: Mk::default(),
                    }]));
                    index = end;
                    continue;
                }
                let close = prep.close_of[index - prep.lo];
                if close != NONE {
                    match chars.get(close + 1).copied().filter(|_| close + 1 < hi) {
                        Some('(') => {
                            if let Some((href, end)) = parse_destination(chars, close + 2, hi) {
                                if in_link {
                                    return src.err(index, "links can't be nested");
                                }
                                let mut inner = scan_scope(src, index + 1, close, true)?;
                                let mut linked = Vec::with_capacity(inner.len());
                                for item in inner.drain(..) {
                                    match item {
                                        Item::Image(_) => {
                                            return src.err(index, "an image can't be a link");
                                        }
                                        Item::Text(text, marks) => linked.push(Item::Text(
                                            text,
                                            Mk {
                                                link: Some(href.clone()),
                                                ..marks
                                            },
                                        )),
                                        Item::Mention { page, label, marks } => linked.push(Item::Mention {
                                            page,
                                            label,
                                            marks: Mk {
                                                link: Some(href.clone()),
                                                ..marks
                                            },
                                        }),
                                        Item::Break => linked.push(Item::Break),
                                    }
                                }
                                flush(&mut buffer, &mut toks);
                                toks.push(Tok::Atom(linked));
                                index = end;
                                continue;
                            }
                        }
                        Some('[') if prep.close_of.get(close + 1 - prep.lo).is_some_and(|c| *c != NONE) => {
                            return src.err(
                                index,
                                "reference-style links aren't supported; write [text](https://…)",
                            );
                        }
                        _ => {}
                    }
                }
                buffer.push('[');
                index += 1;
            }
            '!' => {
                if chars.get(index + 1) == Some(&'[')
                    && index + 1 < hi
                    && let Some((end, image)) = parse_image(src, index, hi)?
                {
                    flush(&mut buffer, &mut toks);
                    toks.push(Tok::Atom(vec![Item::Image(image)]));
                    index = end;
                    continue;
                }
                buffer.push('!');
                index += 1;
            }
            '<' => {
                if src.table
                    && let Some(end) = line_break_tag(chars, index, hi)
                {
                    flush(&mut buffer, &mut toks);
                    toks.push(Tok::Break);
                    index = end;
                    continue;
                }
                if looks_like_html(chars, index, hi) {
                    return src.err(
                        index,
                        "HTML and autolinks aren't supported; write a literal < as \\<",
                    );
                }
                buffer.push('<');
                index += 1;
            }
            '*' | '_' | '+' | '=' | '~' => {
                let start = index;
                while index < hi && chars[index] == ch {
                    index += 1;
                }
                let len = index - start;
                if !matches!(ch, '*' | '_') && !len.is_multiple_of(2) {
                    buffer.extend(std::iter::repeat_n(ch, len));
                    continue;
                }
                let before = if start > lo { chars[start - 1] } else { ' ' };
                let after = if index < hi { chars[index] } else { ' ' };
                let mut open = !after.is_whitespace();
                let mut close = !before.is_whitespace();
                if ch == '_' {
                    open = open && !before.is_alphanumeric();
                    close = close && !after.is_alphanumeric();
                }
                if !open && !close {
                    buffer.extend(std::iter::repeat_n(ch, len));
                    continue;
                }
                flush(&mut buffer, &mut toks);
                if matches!(ch, '*' | '_') {
                    toks.push(Tok::Delim { ch, len, open, close });
                } else {
                    // `~~~~` is the end of one run and the start of the next, not one marker.
                    for pair in 0..len / 2 {
                        toks.push(Tok::Delim {
                            ch,
                            len: 2,
                            open: open || pair > 0,
                            close: close || pair + 1 < len / 2,
                        });
                    }
                }
            }
            _ => {
                buffer.push(ch);
                index += 1;
            }
        }
    }
    flush(&mut buffer, &mut toks);
    Ok(assemble(toks))
}

fn mark_of(ch: char, width: usize) -> Mk {
    let mut marks = Mk::default();
    match (ch, width) {
        ('*' | '_', 1) => marks.italic = true,
        ('*' | '_', _) => marks.bold = true,
        ('+', _) => marks.underline = true,
        ('=', _) => marks.highlight = true,
        _ => marks.strike = true,
    }
    marks
}

/// Pairs the delimiter runs and applies the emphasis they delimit to the items between them.
fn assemble(toks: Vec<Tok>) -> Vec<Item> {
    struct Entry {
        tok: usize,
        ch: char,
        rem: usize,
    }
    let mut stack: Vec<Entry> = Vec::new();
    let mut counts: HashMap<char, usize> = HashMap::new();
    let mut used = vec![0_usize; toks.len()];
    // (is_open, mark) per token.
    let mut events: Vec<Vec<(bool, Mk)>> = vec![Vec::new(); toks.len()];
    for (at, tok) in toks.iter().enumerate() {
        let Tok::Delim { ch, len, open, close } = tok else {
            continue;
        };
        let mut rem = *len;
        if *close {
            while rem > 0 && counts.get(ch).copied().unwrap_or(0) > 0 {
                let Some(pos) = stack.iter().rposition(|entry| entry.ch == *ch) else {
                    break;
                };
                for dropped in stack.drain(pos + 1..) {
                    if let Some(count) = counts.get_mut(&dropped.ch) {
                        *count -= 1;
                    }
                }
                let entry = &mut stack[pos];
                let width = if matches!(ch, '*' | '_') && rem >= 2 && entry.rem >= 2 {
                    2
                } else if matches!(ch, '*' | '_') {
                    1
                } else {
                    2
                };
                let width = width.min(rem).min(entry.rem);
                let mark = mark_of(*ch, width);
                events[entry.tok].push((true, mark.clone()));
                events[at].push((false, mark));
                used[entry.tok] += width;
                used[at] += width;
                entry.rem -= width;
                rem -= width;
                if entry.rem == 0 {
                    stack.remove(pos);
                    if let Some(count) = counts.get_mut(ch) {
                        *count -= 1;
                    }
                }
            }
        }
        if rem > 0 && *open {
            stack.push(Entry {
                tok: at,
                ch: *ch,
                rem,
            });
            *counts.entry(*ch).or_default() += 1;
        }
    }
    let mut depth = Counters::default();
    let mut items: Vec<Item> = Vec::new();
    for (at, tok) in toks.into_iter().enumerate() {
        match tok {
            Tok::Text(text) => items.push(Item::Text(text, depth.marks())),
            Tok::Break => items.push(Item::Break),
            Tok::Atom(atom) => {
                let outer = depth.marks();
                for item in atom {
                    items.push(match item {
                        Item::Text(text, marks) => Item::Text(text, marks.with(&outer)),
                        Item::Mention { page, label, marks } => Item::Mention {
                            page,
                            label,
                            marks: marks.with(&outer),
                        },
                        other => other,
                    });
                }
            }
            Tok::Delim { ch, len, .. } => {
                for (is_open, mark) in &events[at] {
                    if !*is_open {
                        depth.apply(mark, -1);
                    }
                }
                let literal = len - used[at];
                if literal > 0 {
                    items.push(Item::Text(ch.to_string().repeat(literal), depth.marks()));
                }
                for (is_open, mark) in &events[at] {
                    if *is_open {
                        depth.apply(mark, 1);
                    }
                }
            }
        }
    }
    items
}

#[derive(Default)]
struct Counters {
    bold: i32,
    italic: i32,
    underline: i32,
    strike: i32,
    highlight: i32,
}

impl Counters {
    fn apply(&mut self, mark: &Mk, by: i32) {
        for (on, counter) in [
            (mark.bold, &mut self.bold),
            (mark.italic, &mut self.italic),
            (mark.underline, &mut self.underline),
            (mark.strike, &mut self.strike),
            (mark.highlight, &mut self.highlight),
        ] {
            if on {
                *counter += by;
            }
        }
    }

    fn marks(&self) -> Mk {
        Mk {
            bold: self.bold > 0,
            italic: self.italic > 0,
            underline: self.underline > 0,
            strike: self.strike > 0,
            highlight: self.highlight > 0,
            ..Mk::default()
        }
    }
}

/// `<br>`, `<br/>` or `<br />` at `at`; returns the index after it.
fn line_break_tag(chars: &[char], at: usize, hi: usize) -> Option<usize> {
    let mut end = at + 1;
    let mut word = String::new();
    while end < hi && chars[end] != '>' && word.len() < 8 {
        word.push(chars[end].to_ascii_lowercase());
        end += 1;
    }
    (end < hi && chars[end] == '>' && matches!(word.as_str(), "br" | "br/" | "br /")).then_some(end + 1)
}

/// Whether `<` at `at` opens an HTML tag, comment or autolink: it is followed by a letter, `/`,
/// `!` or `?` and a `>` before any other `<` on the line.
fn looks_like_html(chars: &[char], at: usize, hi: usize) -> bool {
    let Some(next) = chars.get(at + 1).copied().filter(|_| at + 1 < hi) else {
        return false;
    };
    if !(next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?')) {
        return false;
    }
    for ch in chars[at + 1..hi.min(at + 1 + MAX_CONSTRUCT_CHARS)].iter() {
        match ch {
            '>' => return true,
            '<' | '\n' => return false,
            _ => {}
        }
    }
    false
}

/// `[[Label|page:<uuid>]]` at `at` (which holds the first `[`). `Ok(None)` when the text isn't a
/// mention (it then reads as a link or plain text); an error when it is one with a bad page id.
fn parse_mention(src: &Src<'_>, at: usize, hi: usize) -> Res<Option<(usize, Uuid, String)>> {
    let chars = src.chars;
    let limit = hi.min(at + MAX_CONSTRUCT_CHARS);
    let mut index = at + 2;
    let mut label = String::new();
    let separator;
    loop {
        if index >= limit {
            return Ok(None);
        }
        match chars[index] {
            '\\' => {
                let Some(next) = chars.get(index + 1).copied().filter(|_| index + 1 < hi) else {
                    return Ok(None);
                };
                if next == '|' && src.table && starts_with_at(chars, index + 2, "page:") {
                    separator = index + 2;
                    break;
                }
                if !next.is_ascii_punctuation() {
                    return Ok(None);
                }
                label.push(next);
                index += 2;
            }
            '|' => {
                separator = index + 1;
                break;
            }
            '[' | ']' | '\n' => return Ok(None),
            ch => {
                label.push(ch);
                index += 1;
            }
        }
    }
    if !starts_with_at(chars, separator, "page:") {
        return Ok(None);
    }
    let id_start = separator + 5;
    let mut id_end = id_start;
    while id_end < limit && chars[id_end] != ']' && chars[id_end] != '\n' && id_end - id_start < 64 {
        id_end += 1;
    }
    if id_end + 1 >= hi || chars.get(id_end) != Some(&']') || chars.get(id_end + 1) != Some(&']') {
        return Ok(None);
    }
    let id: String = chars[id_start..id_end].iter().collect();
    match Uuid::parse_str(id.trim()) {
        Ok(page) => Ok(Some((id_end + 2, page, label.trim().to_owned()))),
        Err(_) => src.err(at, "a page mention must be [[Label|page:<page id>]] with a UUID"),
    }
}

fn starts_with_at(chars: &[char], at: usize, needle: &str) -> bool {
    needle
        .chars()
        .enumerate()
        .all(|(offset, ch)| chars.get(at + offset) == Some(&ch))
}

/// A link destination after `(`: `url`, `<url>` or either with a `"title"`, up to the `)`.
/// Returns the href and the index after the `)`.
fn parse_destination(chars: &[char], from: usize, hi: usize) -> Option<(String, usize)> {
    let limit = hi.min(from + MAX_CONSTRUCT_CHARS);
    let mut index = from;
    while index < limit && chars[index] == ' ' {
        index += 1;
    }
    let mut dest = String::new();
    if chars.get(index) == Some(&'<') && index < limit {
        index += 1;
        loop {
            if index >= limit {
                return None;
            }
            match chars[index] {
                '>' => {
                    index += 1;
                    break;
                }
                '\n' | '<' => return None,
                '\\' if chars.get(index + 1).is_some_and(char::is_ascii_punctuation) => {
                    dest.push(chars[index + 1]);
                    index += 2;
                }
                ch => {
                    dest.push(ch);
                    index += 1;
                }
            }
        }
    } else {
        let mut depth = 0_usize;
        while index < limit {
            match chars[index] {
                ' ' | '\n' => break,
                ')' if depth == 0 => break,
                ')' => {
                    depth -= 1;
                    dest.push(')');
                    index += 1;
                }
                '(' => {
                    depth += 1;
                    dest.push('(');
                    index += 1;
                }
                '\\' if chars.get(index + 1).is_some_and(char::is_ascii_punctuation) => {
                    dest.push(chars[index + 1]);
                    index += 2;
                }
                ch => {
                    dest.push(ch);
                    index += 1;
                }
            }
        }
    }
    while index < limit && chars[index] == ' ' {
        index += 1;
    }
    if chars.get(index) == Some(&'"') && index < limit {
        index += 1;
        loop {
            if index >= limit {
                return None;
            }
            match chars[index] {
                '\\' => index += 2,
                '"' => {
                    index += 1;
                    break;
                }
                _ => index += 1,
            }
        }
        while index < limit && chars[index] == ' ' {
            index += 1;
        }
    }
    (index < limit && chars[index] == ')').then_some((dest, index + 1))
}

/// The parts of an image `![alt](dest "caption")` that starts at `at`.
struct ImageShape {
    /// Index of the `]` that ends the alt text.
    close: usize,
    dest: String,
    caption: Option<String>,
    /// The index after the closing `)`.
    end: usize,
}

/// Reads the shape of an image without judging its destination. Needs no lookups of its own, so
/// the bracket pass can skip an image whole (its caption may hold backticks).
fn image_shape(src: &Src<'_>, at: usize, hi: usize) -> Option<ImageShape> {
    let chars = src.chars;
    let limit = hi.min(at + MAX_CONSTRUCT_CHARS);
    if chars.get(at + 1) != Some(&'[') || at + 1 >= hi {
        return None;
    }
    let mut index = at + 2;
    let mut depth = 0_usize;
    let close = loop {
        if index >= limit {
            return None;
        }
        match chars[index] {
            '\\' => index += 1,
            '[' => depth += 1,
            ']' if depth == 0 => break index,
            ']' => depth -= 1,
            '\n' => return None,
            _ => {}
        }
        index += 1;
    };
    if chars.get(close + 1) != Some(&'(') || close + 1 >= hi {
        return None;
    }
    index = close + 2;
    let mut dest = String::new();
    while index < limit && !matches!(chars[index], ' ' | ')' | '\n') {
        dest.push(chars[index]);
        index += 1;
    }
    let mut caption = None;
    while index < limit && chars[index] == ' ' {
        index += 1;
    }
    if chars.get(index) == Some(&'"') && index < limit {
        index += 1;
        let mut text = String::new();
        loop {
            if index >= limit {
                return None;
            }
            match chars[index] {
                '\\' => match chars.get(index + 1) {
                    Some(next @ ('"' | '\\')) => {
                        text.push(*next);
                        index += 2;
                    }
                    Some('|') if src.table => {
                        text.push('|');
                        index += 2;
                    }
                    _ => {
                        text.push('\\');
                        index += 1;
                    }
                },
                '"' => {
                    index += 1;
                    break;
                }
                ch => {
                    text.push(ch);
                    index += 1;
                }
            }
        }
        caption = Some(text);
        while index < limit && chars[index] == ' ' {
            index += 1;
        }
    }
    (index < limit && chars[index] == ')').then_some(ImageShape {
        close,
        dest,
        caption,
        end: index + 1,
    })
}

/// `![alt](asset:<uuid> "caption")` at `at`.
fn parse_image(src: &Src<'_>, at: usize, hi: usize) -> Res<Option<(usize, Value)>> {
    let chars = src.chars;
    let Some(shape) = image_shape(src, at, hi) else {
        return Ok(None);
    };
    let Some(asset) = shape
        .dest
        .strip_prefix("asset:")
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return src.err(
            at,
            "images must point at an uploaded asset: ![alt](asset:<asset id>)",
        );
    };
    let mut alt = String::new();
    let mut cursor = at + 2;
    while cursor < shape.close {
        if chars[cursor] == '\\' && cursor + 1 < shape.close && chars[cursor + 1].is_ascii_punctuation() {
            alt.push(chars[cursor + 1]);
            cursor += 2;
        } else {
            alt.push(chars[cursor]);
            cursor += 1;
        }
    }
    let mut attrs = Map::new();
    attrs.insert("assetId".to_owned(), json!(asset));
    attrs.insert("alt".to_owned(), Value::from(alt));
    attrs.insert(
        "caption".to_owned(),
        shape.caption.map_or(Value::Null, Value::from),
    );
    Ok(Some((
        shape.end,
        node("image", Some(Value::Object(attrs)), Vec::new()),
    )))
}

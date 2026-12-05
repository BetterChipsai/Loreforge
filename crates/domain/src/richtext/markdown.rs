//! "Lore Markdown": rich text rendered as Markdown for AI agents (MCP).
//!
//! The input is a document that has already been projected for one viewer, so nothing here
//! decides visibility (INV-2): a mention of a page the viewer can't see is already plain text, and
//! secret blocks only remain in a DM's projection. The dialect is CommonMark plus GFM pipe tables
//! and a few extensions:
//!
//! - `++underline++`, `==highlight==`, `~~strike~~`;
//! - `[[Label|page:<uuid>]]` for a page mention;
//! - `![alt](asset:<uuid> "caption")` for an image;
//! - a `:::secret{audience="…" label="…"}` … `:::` container for a secret block (DMs only).
//!
//! Text is escaped so that content can never turn into syntax of the dialect (INV-7: content is
//! data). The output is deterministic.

use uuid::Uuid;

use super::model::{Block, Doc, Image, Inline, ListItem, Marks, Mention, SecretBlock, TableCell, TableRow};
use crate::audience::Audience;

/// Renders `doc` as Lore Markdown. `names` resolves player ids to display names for the audience
/// of secret blocks (the id itself stands in when it returns `None`).
pub fn to_markdown(doc: &Doc, names: &dyn Fn(Uuid) -> Option<String>) -> String {
    blocks_markdown(&doc.blocks, Ctx::default(), names)
}

#[derive(Clone, Copy, Default)]
struct Ctx {
    /// Inside a table cell: no raw newlines and pipes are escaped.
    table: bool,
}

fn blocks_markdown(blocks: &[Block], ctx: Ctx, names: &dyn Fn(Uuid) -> Option<String>) -> String {
    let rendered: Vec<String> = blocks
        .iter()
        .filter_map(|block| block_markdown(block, ctx, names))
        .collect();
    rendered.join("\n\n")
}

fn block_markdown(block: &Block, ctx: Ctx, names: &dyn Fn(Uuid) -> Option<String>) -> Option<String> {
    let text = match block {
        Block::Paragraph(content) => paragraph(content, ctx),
        Block::Heading { level, content } => {
            let text = inlines_markdown(content, ctx, true);
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            format!("{} {text}", "#".repeat(usize::from((*level).clamp(2, 4))))
        }
        Block::BulletList(items) => list(items, None, ctx, names),
        Block::OrderedList { start, items } => list(items, Some(*start), ctx, names),
        Block::Blockquote(content) => {
            let inner = blocks_markdown(content, ctx, names);
            if inner.is_empty() {
                return None;
            }
            inner
                .lines()
                .map(|line| {
                    if line.is_empty() {
                        ">".to_owned()
                    } else {
                        format!("> {line}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        Block::HorizontalRule => "---".to_owned(),
        Block::Table(rows) => table(rows, names)?,
        Block::Secret(secret) => secret_block(secret, ctx, names),
        Block::Image(image) => image_markdown(image, ctx),
    };
    (!text.is_empty()).then_some(text)
}

fn paragraph(content: &[Inline], ctx: Ctx) -> String {
    let text = inlines_markdown(content, ctx, false);
    if text.trim().is_empty() {
        return String::new();
    }
    if ctx.table {
        return text.trim().to_owned();
    }
    text.lines()
        .map(|line| fix_line_start(line.trim()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Keeps a line of text from reading as a list marker, rule or container fence.
fn fix_line_start(line: &str) -> String {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&digits) && matches!(line.as_bytes().get(digits), Some(b'.' | b')')) {
        return format!("{}\\{}", &line[..digits], &line[digits..]);
    }
    if line.starts_with('-') || line.starts_with(":::") {
        return format!("\\{line}");
    }
    line.to_owned()
}

fn list(items: &[ListItem], start: Option<u32>, ctx: Ctx, names: &dyn Fn(Uuid) -> Option<String>) -> String {
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let marker = match start {
            None => "- ".to_owned(),
            Some(start) => format!("{}. ", u64::from(start) + index as u64),
        };
        let indent = " ".repeat(marker.len());
        let mut text = String::new();
        for block in &item.0 {
            let Some(rendered) = block_markdown(block, ctx, names) else {
                continue;
            };
            if !text.is_empty() {
                let tight = matches!(block, Block::BulletList(_) | Block::OrderedList { .. });
                text.push_str(if tight { "\n" } else { "\n\n" });
            }
            text.push_str(&rendered);
        }
        let mut lines = text.lines();
        let first = lines.next().unwrap_or("");
        let mut rendered = format!("{marker}{first}").trim_end().to_owned();
        for line in lines {
            rendered.push('\n');
            if !line.is_empty() {
                rendered.push_str(&indent);
                rendered.push_str(line);
            }
        }
        out.push(rendered);
    }
    out.join("\n")
}

fn table(rows: &[TableRow], names: &dyn Fn(Uuid) -> Option<String>) -> Option<String> {
    let ctx = Ctx { table: true };
    // Pipe tables have no spans, so the cells are laid out on a grid: a cell that spans columns or
    // rows leaves the slots it covers empty, and every later cell stays under its own column.
    // The first row is the header row, as pipe tables require one.
    let mut grid: Vec<Vec<String>> = Vec::new();
    // Per column, how many more rows a cell from a row above still covers.
    let mut covered: Vec<u32> = Vec::new();
    for row in rows {
        let mut line = Vec::new();
        let mut cells = row.0.iter();
        loop {
            let column = line.len();
            if covered.get(column).is_some_and(|rows| *rows > 0) {
                line.push(String::new());
                continue;
            }
            let Some(cell) = cells.next() else { break };
            let colspan = cell.colspan.max(1) as usize;
            if covered.len() < column + colspan {
                covered.resize(column + colspan, 0);
            }
            covered[column..column + colspan].fill(cell.rowspan.max(1));
            line.push(cell_markdown(cell, ctx, names));
            line.resize(column + colspan, String::new());
        }
        for rows in &mut covered {
            *rows = rows.saturating_sub(1);
        }
        if !line.is_empty() {
            grid.push(line);
        }
    }
    let columns = grid.iter().map(Vec::len).max()?;
    let line = |row: &Vec<String>| {
        let mut cells = row.clone();
        cells.resize(columns, String::new());
        format!("| {} |", cells.join(" | "))
    };
    let mut out = vec![line(&grid[0])];
    out.push(format!("|{}", " --- |".repeat(columns)));
    out.extend(grid[1..].iter().map(line));
    Some(out.join("\n"))
}

/// One cell's blocks on a single line, joined by `<br>`.
fn cell_markdown(cell: &TableCell, ctx: Ctx, names: &dyn Fn(Uuid) -> Option<String>) -> String {
    let parts: Vec<String> = cell
        .content
        .iter()
        .filter_map(|block| block_markdown(block, ctx, names))
        .map(|text| {
            text.split('\n')
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join("<br>")
        })
        .collect();
    parts.join("<br>")
}

fn secret_block(secret: &SecretBlock, ctx: Ctx, names: &dyn Fn(Uuid) -> Option<String>) -> String {
    let mut open = format!(
        ":::secret{{audience=\"{}\"",
        attr(&audience_label(&secret.audience, names))
    );
    if let Some(label) = &secret.label {
        open.push_str(&format!(" label=\"{}\"", attr(label)));
    }
    open.push('}');
    let inner = blocks_markdown(&secret.content, ctx, names);
    if inner.is_empty() {
        format!("{open}\n:::")
    } else {
        format!("{open}\n{inner}\n:::")
    }
}

fn image_markdown(image: &Image, ctx: Ctx) -> String {
    let mut alt = String::new();
    for ch in image.alt.as_deref().unwrap_or("").chars() {
        match ch {
            '\\' | '[' | ']' => {
                alt.push('\\');
                alt.push(ch);
            }
            '|' if ctx.table => alt.push_str("\\|"),
            '\n' | '\r' => alt.push(' '),
            _ => alt.push(ch),
        }
    }
    match image.caption.as_deref().filter(|caption| !caption.is_empty()) {
        Some(caption) => {
            let mut title = attr(caption);
            if ctx.table {
                title = title.replace('|', "\\|");
            }
            format!("![{alt}](asset:{} \"{title}\")", image.asset_id)
        }
        None => format!("![{alt}](asset:{})", image.asset_id),
    }
}

// ---- inline content -----------------------------------------------------------------------

enum Piece<'a> {
    Text(&'a str),
    Mention(&'a Mention),
}

fn marks_of(inline: &Inline) -> Option<&Marks> {
    match inline {
        Inline::Text { marks, .. } => Some(marks),
        Inline::Mention(mention) => Some(&mention.marks),
        Inline::HardBreak { .. } => None,
    }
}

/// `flat`: hard breaks become spaces (headings).
fn inlines_markdown(inlines: &[Inline], ctx: Ctx, flat: bool) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index < inlines.len() {
        let Some(marks) = marks_of(&inlines[index]) else {
            out.push_str(if flat {
                " "
            } else if ctx.table {
                "<br>"
            } else {
                "\\\n"
            });
            index += 1;
            continue;
        };
        // One run: neighbours with identical marks share their markers.
        let mut pieces = Vec::new();
        while let Some(inline) = inlines.get(index) {
            if marks_of(inline) != Some(marks) {
                break;
            }
            pieces.push(match inline {
                Inline::Text { text, .. } => Piece::Text(text),
                Inline::Mention(mention) => Piece::Mention(mention),
                Inline::HardBreak { .. } => break,
            });
            index += 1;
        }
        out.push_str(&run_markdown(&pieces, marks, ctx));
    }
    out
}

fn run_markdown(pieces: &[Piece<'_>], marks: &Marks, ctx: Ctx) -> String {
    let body = if marks.code {
        let raw: String = pieces
            .iter()
            .map(|piece| match piece {
                Piece::Text(text) => (*text).to_owned(),
                Piece::Mention(mention) => mention.label.clone(),
            })
            .collect();
        code_span(&raw, ctx)
    } else {
        pieces
            .iter()
            .map(|piece| match piece {
                Piece::Text(text) => escape_text(text),
                Piece::Mention(mention) => mention_markdown(mention),
            })
            .collect()
    };
    wrap(&body, marks, ctx)
}

fn mention_markdown(mention: &Mention) -> String {
    let mut label = String::new();
    for ch in mention.label.chars() {
        match ch {
            '\\' | '|' | '[' | ']' => {
                label.push('\\');
                label.push(ch);
            }
            '\n' | '\r' => label.push(' '),
            _ => label.push(ch),
        }
    }
    format!("[[{label}|page:{}]]", mention.page_id)
}

fn code_span(text: &str, ctx: Ctx) -> String {
    let mut text: String = text.replace(['\n', '\r'], " ");
    if ctx.table {
        text = text.replace('|', "\\|");
    }
    let mut longest = 0;
    let mut run = 0;
    for ch in text.chars() {
        run = if ch == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest + 1);
    let pad = text.starts_with('`')
        || text.ends_with('`')
        || (text.starts_with(' ') && text.ends_with(' ') && !text.trim().is_empty());
    if pad {
        format!("{fence} {text} {fence}")
    } else {
        format!("{fence}{text}{fence}")
    }
}

/// Applies the marks around `body`, keeping surrounding whitespace outside the markers (`** a**`
/// is not emphasis).
fn wrap(body: &str, marks: &Marks, ctx: Ctx) -> String {
    let core = body.trim_matches(char::is_whitespace);
    if core.is_empty() {
        return body.to_owned();
    }
    let start = body.len() - body.trim_start_matches(char::is_whitespace).len();
    let end = start + core.len();
    let mut text = core.to_owned();
    for (on, marker) in [
        (marks.highlight, "=="),
        (marks.underline, "++"),
        (marks.strike, "~~"),
        (marks.italic, "*"),
        (marks.bold, "**"),
    ] {
        if on {
            text = format!("{marker}{text}{marker}");
        }
    }
    if let Some(link) = &marks.link {
        text = format!("[{text}]({})", link_destination(&link.href, ctx));
    }
    format!("{}{text}{}", &body[..start], &body[end..])
}

/// In a table cell a pipe would end the cell, so it is percent-encoded.
fn link_destination(href: &str, ctx: Ctx) -> String {
    let mut out = String::with_capacity(href.len());
    for ch in href.chars() {
        match ch {
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '|' if ctx.table => out.push_str("%7C"),
            '\n' | '\r' => {}
            _ => out.push(ch),
        }
    }
    out
}

// ---- shared helpers (crate only) ------------------------------------------------------------

/// Escapes Markdown-significant characters of plain text. Newlines read as spaces.
pub(crate) fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' | '*' | '_' | '[' | ']' | '`' | '#' | '>' | '|' | '~' | '=' | '+' | '<' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' | '\r' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

/// Escapes a value inside a double-quoted attribute or link title.
pub(crate) fn attr(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' | '"' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' | '\r' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

/// `physicalCondition` as "Physical condition".
pub(crate) fn humanize(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 4);
    let mut previous_lower = false;
    for ch in key.chars() {
        if ch == '_' || ch == '-' {
            out.push(' ');
            previous_lower = false;
            continue;
        }
        if ch.is_uppercase() && previous_lower {
            out.push(' ');
        }
        previous_lower = ch.is_lowercase() || ch.is_ascii_digit();
        for lower in ch.to_lowercase() {
            out.push(lower);
        }
    }
    let mut chars = out.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => out,
    }
}

/// "dm", "all players" or "players: Name, Name" (the id when a name is unknown).
pub(crate) fn audience_label(audience: &Audience, names: &dyn Fn(Uuid) -> Option<String>) -> String {
    match audience {
        Audience::Dm => "dm".to_owned(),
        Audience::AllPlayers => "all players".to_owned(),
        Audience::Players(ids) => {
            let list: Vec<String> = ids
                .iter()
                .map(|id| names(*id).unwrap_or_else(|| id.to_string()))
                .collect();
            format!("players: {}", list.join(", "))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::richtext::{Profile, validate};

    const P1: Uuid = Uuid::from_u128(0x101);
    const ASSET: Uuid = Uuid::from_u128(0xa55e7);

    fn none(_: Uuid) -> Option<String> {
        None
    }

    fn render(content: Vec<Value>) -> String {
        let doc = validate(&json!({"type": "doc", "content": content}), Profile::Full).unwrap();
        to_markdown(&doc, &none)
    }

    fn para(inlines: Vec<Value>) -> Value {
        json!({"type": "paragraph", "content": inlines})
    }

    fn text(value: &str) -> Value {
        json!({"type": "text", "text": value})
    }

    fn marked(value: &str, marks: Vec<Value>) -> Value {
        json!({"type": "text", "text": value, "marks": marks})
    }

    fn mark(name: &str) -> Value {
        json!({"type": name})
    }

    fn one(inline: Value) -> String {
        render(vec![para(vec![inline])])
    }

    #[test]
    fn paragraphs_are_separated_by_blank_lines_and_empty_ones_skipped() {
        let out = render(vec![
            para(vec![text("one")]),
            para(vec![]),
            para(vec![text("two")]),
        ]);
        assert_eq!(out, "one\n\ntwo");
        assert_eq!(render(vec![]), "");
    }

    #[test]
    fn headings_use_levels_two_to_four() {
        let out = render(vec![
            json!({"type": "heading", "attrs": {"level": 2}, "content": [text("A")]}),
            json!({"type": "heading", "attrs": {"level": 3}, "content": [text("B")]}),
            json!({"type": "heading", "attrs": {"level": 4}, "content": [text("C"), {"type": "hardBreak"}, text("D")]}),
        ]);
        assert_eq!(out, "## A\n\n### B\n\n#### C D");
    }

    #[test]
    fn marks_wrap_text() {
        assert_eq!(one(marked("x", vec![mark("bold")])), "**x**");
        assert_eq!(one(marked("x", vec![mark("italic")])), "*x*");
        assert_eq!(one(marked("x", vec![mark("strike")])), "~~x~~");
        assert_eq!(one(marked("x", vec![mark("underline")])), "++x++");
        assert_eq!(one(marked("x", vec![mark("highlight")])), "==x==");
        assert_eq!(one(marked("x", vec![mark("code")])), "`x`");
        assert_eq!(one(marked("x", vec![mark("bold"), mark("italic")])), "***x***");
    }

    #[test]
    fn links_render_with_their_marked_text() {
        let link = json!({"type": "link", "attrs": {"href": "https://example.com/a(b)"}});
        assert_eq!(
            one(marked("site", vec![link.clone(), mark("bold")])),
            "[**site**](https://example.com/a%28b%29)"
        );
    }

    #[test]
    fn link_hrefs_in_table_cells_cannot_break_the_row() {
        let link = json!({"type": "link", "attrs": {"href": "https://example.com/a|b"}});
        let cell = |kind: &str, blocks: Vec<Value>| json!({"type": kind, "content": blocks});
        let out = render(vec![json!({"type": "table", "content": [
            {"type": "tableRow", "content": [
                cell("tableCell", vec![para(vec![marked("x", vec![link.clone()])])]),
            ]},
        ]})]);
        assert!(out.contains("(https://example.com/a%7Cb)"), "{out}");
        assert_eq!(out.lines().next().unwrap().matches('|').count(), 2, "{out}");
        // Outside tables the href is left alone.
        assert_eq!(one(marked("x", vec![link])), "[x](https://example.com/a|b)");
    }

    #[test]
    fn whitespace_stays_outside_the_markers() {
        let out = render(vec![para(vec![
            text("a"),
            marked(" b ", vec![mark("bold")]),
            text("c"),
        ])]);
        assert_eq!(out, "a **b** c");
    }

    #[test]
    fn adjacent_runs_with_equal_marks_share_markers() {
        let out = render(vec![para(vec![
            marked("a", vec![mark("bold")]),
            marked("b", vec![mark("bold")]),
        ])]);
        assert_eq!(out, "**ab**");
    }

    #[test]
    fn code_uses_a_longer_fence_for_backticks() {
        assert_eq!(one(marked("a`b", vec![mark("code")])), "``a`b``");
        assert_eq!(one(marked("a``b", vec![mark("code")])), "```a``b```");
        assert_eq!(one(marked("`a", vec![mark("code")])), "`` `a ``");
        // Markdown characters inside code are not escaped.
        assert_eq!(one(marked("*_x", vec![mark("code")])), "`*_x`");
    }

    #[test]
    fn plain_text_is_escaped() {
        assert_eq!(
            one(text("\\ * _ [ ] ` # > | ~ = + <")),
            "\\\\ \\* \\_ \\[ \\] \\` \\# \\> \\| \\~ \\= \\+ \\<"
        );
        assert_eq!(one(text("1. not a list")), "1\\. not a list");
        assert_eq!(one(text("12) nope")), "12\\) nope");
        assert_eq!(one(text("- nope")), "\\- nope");
        assert_eq!(one(text("---")), "\\---");
        assert_eq!(one(text(":::secret{}")), "\\:::secret{}");
        assert_eq!(one(text("fine 1. mid - dash")), "fine 1. mid - dash");
    }

    #[test]
    fn hard_breaks_are_backslash_newlines_and_restart_the_line() {
        let out = render(vec![para(vec![
            text("a"),
            json!({"type": "hardBreak"}),
            text("- b"),
        ])]);
        assert_eq!(out, "a\\\n\\- b");
    }

    #[test]
    fn mentions_use_the_page_scheme() {
        let mention = json!({"type": "pageMention", "attrs": {"pageId": P1, "label": "The [Old] Tower|x"}});
        assert_eq!(
            one(mention.clone()),
            format!("[[The \\[Old\\] Tower\\|x|page:{P1}]]")
        );
        let bold =
            json!({"type": "pageMention", "attrs": {"pageId": P1, "label": "T"}, "marks": [mark("bold")]});
        assert_eq!(one(bold), format!("**[[T|page:{P1}]]**"));
    }

    #[test]
    fn bullet_and_ordered_lists_nest_and_indent() {
        let item = |blocks: Vec<Value>| json!({"type": "listItem", "content": blocks});
        let out = render(vec![json!({"type": "bulletList", "content": [
            item(vec![para(vec![text("a")]), json!({"type": "orderedList", "attrs": {"start": 9}, "content": [
                item(vec![para(vec![text("x")])]),
                item(vec![para(vec![text("y")]), para(vec![text("more")])]),
            ]})]),
            item(vec![para(vec![text("b")])]),
        ]})]);
        assert_eq!(out, "- a\n  9. x\n  10. y\n\n      more\n- b");
    }

    #[test]
    fn ordered_lists_respect_their_start() {
        let out = render(vec![
            json!({"type": "orderedList", "attrs": {"start": 3}, "content": [
                {"type": "listItem", "content": [para(vec![text("c")])]},
                {"type": "listItem", "content": [para(vec![text("d")])]},
            ]}),
        ]);
        assert_eq!(out, "3. c\n4. d");
    }

    #[test]
    fn blockquotes_prefix_every_line_and_nest() {
        let out = render(vec![json!({"type": "blockquote", "content": [
            para(vec![text("a")]),
            json!({"type": "blockquote", "content": [para(vec![text("b")])]}),
        ]})]);
        assert_eq!(out, "> a\n>\n> > b");
    }

    #[test]
    fn rules_render_as_dashes() {
        let out = render(vec![para(vec![text("a")]), json!({"type": "horizontalRule"})]);
        assert_eq!(out, "a\n\n---");
    }

    #[test]
    fn tables_get_a_separator_and_join_cell_blocks() {
        let cell = |kind: &str, blocks: Vec<Value>| json!({"type": kind, "content": blocks});
        let out = render(vec![json!({"type": "table", "content": [
            {"type": "tableRow", "content": [
                cell("tableHeader", vec![para(vec![text("H1")])]),
                cell("tableHeader", vec![para(vec![text("H|2")])]),
            ]},
            {"type": "tableRow", "content": [
                cell("tableCell", vec![para(vec![text("a")]), para(vec![text("b")])]),
                cell("tableCell", vec![para(vec![marked("c|d", vec![mark("code")]), json!({"type": "hardBreak"}), text("e")])]),
            ]},
        ]})]);
        assert_eq!(out, "| H1 | H\\|2 |\n| --- | --- |\n| a<br>b | `c\\|d`<br>e |");
    }

    #[test]
    fn spanning_cells_keep_later_cells_under_their_own_column() {
        let cell = |text_: &str, colspan: u32, rowspan: u32| {
            json!({"type": "tableCell", "attrs": {"colspan": colspan, "rowspan": rowspan, "colwidth": null},
                   "content": [para(vec![text(text_)])]})
        };
        let header = |text_: &str| json!({"type": "tableHeader", "content": [para(vec![text(text_)])]});
        let out = render(vec![json!({"type": "table", "content": [
            {"type": "tableRow", "content": [header("Name"), header("Role"), header("Notes")]},
            {"type": "tableRow", "content": [cell("Guards", 2, 1), cell("none", 1, 1)]},
            {"type": "tableRow", "content": [cell("Tall", 1, 2), cell("a", 1, 1), cell("b", 1, 1)]},
            {"type": "tableRow", "content": [cell("c", 1, 1), cell("d", 1, 1)]},
        ]})]);
        assert_eq!(
            out,
            "| Name | Role | Notes |\n| --- | --- | --- |\n| Guards |  | none |\n| Tall | a | b |\n|  | c | d |"
        );
    }

    #[test]
    fn single_row_tables_still_get_a_separator() {
        let out = render(vec![json!({"type": "table", "content": [
            {"type": "tableRow", "content": [{"type": "tableCell", "content": [para(vec![text("x")])]}]},
        ]})]);
        assert_eq!(out, "| x |\n| --- |");
    }

    #[test]
    fn images_carry_asset_alt_and_caption() {
        let image = |attrs: Value| json!({"type": "image", "attrs": attrs});
        assert_eq!(
            render(vec![image(json!({"assetId": ASSET, "alt": "A [tower]"}))]),
            format!("![A \\[tower\\]](asset:{ASSET})")
        );
        assert_eq!(
            render(vec![image(
                json!({"assetId": ASSET, "alt": "t", "caption": "Say \"hi\""})
            )]),
            format!("![t](asset:{ASSET} \"Say \\\"hi\\\"\")")
        );
        assert_eq!(
            render(vec![image(json!({"assetId": ASSET}))]),
            format!("![](asset:{ASSET})")
        );
    }

    #[test]
    fn secret_blocks_become_containers() {
        let player = Uuid::from_u128(7);
        let secret = |audience: Value, label: Value| {
            json!({"type": "secretBlock", "attrs": {"id": null, "audience": audience, "label": label},
                   "content": [para(vec![text("hush")])]})
        };
        assert_eq!(
            render(vec![secret(json!({"kind": "dm"}), json!("Who \"knows\""))]),
            ":::secret{audience=\"dm\" label=\"Who \\\"knows\\\"\"}\nhush\n:::"
        );
        assert_eq!(
            render(vec![secret(json!({"kind": "allPlayers"}), Value::Null)]),
            ":::secret{audience=\"all players\"}\nhush\n:::"
        );
        let doc = validate(
            &json!({"type": "doc", "content": [secret(json!({"kind": "players", "players": [player]}), Value::Null)]}),
            Profile::Full,
        )
        .unwrap();
        assert_eq!(
            to_markdown(&doc, &|id| (id == player).then(|| "Mira".to_owned())),
            ":::secret{audience=\"players: Mira\"}\nhush\n:::"
        );
        assert_eq!(
            to_markdown(&doc, &none),
            format!(":::secret{{audience=\"players: {player}\"}}\nhush\n:::")
        );
    }

    #[test]
    fn rendering_is_deterministic() {
        let content = vec![para(vec![text("a"), marked("b", vec![mark("bold")])])];
        assert_eq!(render(content.clone()), render(content));
    }
}

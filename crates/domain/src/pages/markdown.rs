//! Pages as Lore Markdown for AI agents (see [`crate::richtext::to_markdown`] for the dialect).
//!
//! Everything comes from a [`Projected<PageView>`], so the output contains exactly what the
//! viewer may see (INV-2, INV-4, INV-5); the DM-only block is only there when the view has one.
//!
//! The sheet is walked generically: it is serialized to JSON (the same shape the API sends), and
//! the kind's static metadata ([`crate::kinds::meta`]) supplies the order of groups and fields and
//! each field's type. Slots without a value are skipped, so hidden and empty read alike.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use super::lists::PageListItemView;
use super::search::SearchHitView;
use super::views::{PageDmView, PageLinkView, PageView, TreeNodeView};
use super::{PageKind, SNIPPET_END, SNIPPET_START};
use crate::audience::Audience;
use crate::fields::{Choice, FactValue, FieldMeta, FieldType};
use crate::kinds;
use crate::maps::MapLinkView;
use crate::pages::{HiddenKind, MentionStatus};
use crate::relations::{Direction, RelationView};
use crate::richtext::{Doc, MarkdownOptions, audience_label, escape_text, humanize, to_markdown_with};
use crate::universes::UniverseView;
use crate::visibility::Projected;

type Names<'a> = &'a dyn Fn(Uuid) -> Option<String>;

/// One `## Heading` of the page.
struct Section {
    heading: String,
    /// Lower-cased names a `sections` filter may use besides the heading.
    keys: Vec<String>,
    body: String,
}

/// Renders a page for an agent. `sections` limits the output to the named `##` sections (matched
/// case-insensitively against the humanized heading or the camelCase key, e.g. `Physical
/// condition` or `physicalCondition`; unknown names are ignored). The title, facts line and
/// summary always come first. Sections, in order: Overview, one per sheet group, Relations,
/// Parent, Children, Referenced by, Maps, Sessions, Residents, Tags and (DMs only) DM info.
pub fn page_markdown(view: &Projected<PageView>, names: Names<'_>, sections: Option<&[String]>) -> String {
    page_markdown_with(view, names, sections, &MarkdownOptions::default())
}

/// [`page_markdown`] with options: a DM's agent that may write asks for secret-block ids, so an
/// edit can hand them back (see [`crate::pages::merge_preserving`]).
pub fn page_markdown_with(
    view: &Projected<PageView>,
    names: Names<'_>,
    sections: Option<&[String]>,
    options: &MarkdownOptions,
) -> String {
    let page = view.get();
    let mut out = page_head(page);
    let wanted: Option<Vec<String>> =
        sections.map(|names| names.iter().map(|name| name.trim().to_lowercase()).collect());
    for section in page_sections(page, names, options) {
        if section.body.trim().is_empty() {
            continue;
        }
        if let Some(wanted) = &wanted
            && !wanted.iter().any(|name| section.is_named(name))
        {
            continue;
        }
        write_section(&mut out, &section);
    }
    out.push('\n');
    out
}

/// [`page_markdown`] limited to `sections`, written in the order given rather than the page's, so
/// a reader that keeps only the start of the text keeps the sections named first. Names match as
/// in [`page_markdown`]; a section named twice is written once.
pub fn page_markdown_in_order(view: &Projected<PageView>, names: Names<'_>, sections: &[&str]) -> String {
    let page = view.get();
    let mut out = page_head(page);
    let mut all = page_sections(page, names, &MarkdownOptions::default());
    all.retain(|section| !section.body.trim().is_empty());
    let mut written = vec![false; all.len()];
    for name in sections {
        let name = name.trim().to_lowercase();
        for (index, section) in all.iter().enumerate() {
            if !written[index] && section.is_named(&name) {
                written[index] = true;
                write_section(&mut out, section);
            }
        }
    }
    out.push('\n');
    out
}

/// The title, the facts line, the summary and the image: what every rendering starts with.
fn page_head(page: &PageView) -> String {
    let mut out = format!("# {}\n\n", escape_text(&page.title));
    let _ = write!(
        out,
        "**Kind:** {} · **Universe:** {} · **Id:** `{}`",
        humanize(page.kind.as_str()),
        escape_text(&page.universe.name),
        page.id
    );
    if let Some(summary) = page.summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let _ = write!(out, "\n\n{}", escape_lines(summary));
    }
    if let Some(image) = &page.image {
        let alt = image.alt.as_deref().unwrap_or(&page.title);
        let _ = write!(out, "\n\n![{}](asset:{})", escape_alt(alt), image.asset_id);
    }
    out
}

fn write_section(out: &mut String, section: &Section) {
    let _ = write!(out, "\n\n## {}\n\n{}", section.heading, section.body.trim_end());
}

impl Section {
    /// Whether a lower-cased `sections` name means this section.
    fn is_named(&self, name: &str) -> bool {
        self.heading.to_lowercase() == name || self.keys.iter().any(|key| key == name)
    }
}

fn section(heading: &str, key: &str, body: String) -> Section {
    Section {
        heading: heading.to_owned(),
        keys: vec![key.to_lowercase()],
        body,
    }
}

fn page_sections(page: &PageView, names: Names<'_>, opts: &MarkdownOptions) -> Vec<Section> {
    let mut out = Vec::new();
    if let Some(body) = &page.body {
        out.push(section(
            "Overview",
            "overview",
            to_markdown_with(body, names, opts),
        ));
    }
    out.extend(sheet_sections(page, names, opts));
    out.push(section("Relations", "relations", relations(&page.relations)));
    out.push(section("Parent", "parent", parent(&page.ancestors)));
    out.push(section("Children", "children", links(&page.children, true)));
    out.push(section(
        "Referenced by",
        "referencedBy",
        links(&page.backlinks, true),
    ));
    out.push(section("Maps", "maps", maps(page)));
    out.push(section("Sessions", "sessions", sessions(page)));
    out.push(section("Residents", "residents", residents(page)));
    out.push(section("Tags", "tags", tags(page)));
    if let Some(dm) = &page.dm {
        out.push(section("DM info", "dmInfo", dm_info(dm, names)));
    }
    out
}

// ---- links and small helpers ----------------------------------------------------------------

pub(crate) fn mention(title: &str, id: Uuid) -> String {
    format!("[[{}|page:{id}]]", link_label(title))
}

/// `[[Label|map:<id>]]`: a map, with the same label escaping as a page mention.
pub(crate) fn map_mention(title: &str, id: Uuid) -> String {
    format!("[[{}|map:{id}]]", link_label(title))
}

fn link_label(title: &str) -> String {
    let mut label = String::new();
    for ch in title.chars() {
        match ch {
            '\\' | '|' | '[' | ']' => {
                label.push('\\');
                label.push(ch);
            }
            '\n' | '\r' => label.push(' '),
            _ => label.push(ch),
        }
    }
    label
}

fn page_link(link: &PageLinkView) -> String {
    mention(&link.title, link.id)
}

fn map_link(map: &MapLinkView) -> String {
    format!("[{}](map:{})", escape_text(&map.title), map.id)
}

fn escape_alt(alt: &str) -> String {
    alt.replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
        .replace(['\n', '\r'], " ")
}

/// Plain text with Markdown escaped; line breaks are kept as hard breaks.
pub(crate) fn escape_lines(text: &str) -> String {
    text.lines()
        .map(|line| {
            let escaped = escape_text(line.trim());
            // A line must not read as a list marker, rule or fence.
            let digits = escaped.bytes().take_while(u8::is_ascii_digit).count();
            if (1..=9).contains(&digits) && matches!(escaped.as_bytes().get(digits), Some(b'.' | b')')) {
                format!("{}\\{}", &escaped[..digits], &escaped[digits..])
            } else if escaped.starts_with('-') || escaped.starts_with(":::") {
                format!("\\{escaped}")
            } else {
                escaped
            }
        })
        .collect::<Vec<_>>()
        .join("  \n")
}

fn bullets(lines: impl IntoIterator<Item = String>) -> String {
    lines
        .into_iter()
        .map(|line| format!("- {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn links(items: &[PageLinkView], with_kind: bool) -> String {
    bullets(items.iter().map(|link| {
        if with_kind && link.kind != PageKind::Generic {
            format!(
                "{} ({})",
                page_link(link),
                humanize(link.kind.as_str()).to_lowercase()
            )
        } else {
            page_link(link)
        }
    }))
}

fn parent(ancestors: &[PageLinkView]) -> String {
    let Some(parent) = ancestors.last() else {
        return String::new();
    };
    let path: Vec<String> = ancestors.iter().map(page_link).collect();
    format!("Parent: {}\n\nPath: {}", page_link(parent), path.join(" > "))
}

fn tags(page: &PageView) -> String {
    bullets(page.tags.iter().map(|tag| {
        let name = escape_text(&tag.name);
        match tag.player_visible {
            Some(true) => format!("{name} (visible to players)"),
            Some(false) => format!("{name} (DM only)"),
            None => name,
        }
    }))
}

fn date_text(date: &crate::dates::InWorldDate) -> String {
    escape_text(&date.display)
}

fn signed(value: i8) -> String {
    format!("{value:+}")
}

fn relations(relations: &[RelationView]) -> String {
    let mut lines = Vec::new();
    for relation in relations {
        let label = relation
            .label
            .as_deref()
            .map_or_else(|| humanize(relation.kind.key()).to_lowercase(), escape_text);
        let mut line = format!("{label} {}", page_link(&relation.other));
        if relation.direction == Direction::Incoming {
            line.push_str(" (incoming)");
        }
        let mut details = Vec::new();
        if let Some(descriptor) = relation.descriptor.as_deref().filter(|d| !d.trim().is_empty()) {
            details.push(escape_text(descriptor.trim()));
        }
        if let Some(attitude) = &relation.attitude {
            if let Some(value) = attitude.toward_other {
                details.push(format!("attitude toward them {}", signed(value)));
            }
            if let Some(value) = attitude.from_other {
                details.push(format!("their attitude toward this page {}", signed(value)));
            }
        }
        if let Some(since) = &relation.since {
            details.push(format!("since {}", date_text(since)));
        }
        if let Some(until) = &relation.until {
            details.push(format!("until {}", date_text(until)));
        }
        if !details.is_empty() {
            let _ = write!(line, " — {}", details.join("; "));
        }
        let mut item = format!("- {line}");
        if let Ok(Value::Object(notes)) = serde_json::to_value(&relation.notes) {
            for (key, slot) in &notes {
                if let Some(text) = slot
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                {
                    let _ = write!(
                        item,
                        "\n  - {}: {}",
                        humanize(key),
                        escape_lines(text).replace('\n', " ")
                    );
                }
            }
        }
        lines.push(item);
    }
    lines.join("\n")
}

fn maps(page: &PageView) -> String {
    let mut lines = Vec::new();
    let mut seen = Vec::new();
    for map in &page.derived.maps {
        seen.push(map.id);
        lines.push(format!("{} (depicts this page)", map_link(map)));
    }
    for map in page.maps.iter().filter(|map| !seen.contains(&map.id)) {
        lines.push(map_link(map));
    }
    for pin in &page.derived.pins {
        lines.push(format!(
            "Pin \"{}\" on {} (pin `{}`)",
            escape_text(&pin.label),
            map_link(&pin.map),
            pin.pin_id
        ));
    }
    for area in &page.derived.areas {
        lines.push(format!(
            "Area \"{}\" on {} (area `{}`)",
            escape_text(&area.label),
            map_link(&area.map),
            area.area_id
        ));
    }
    bullets(lines)
}

fn sessions(page: &PageView) -> String {
    bullets(page.derived.sessions.iter().map(|session| match session.number {
        Some(number) => format!("Session {number}: {}", page_link(&session.page)),
        None => page_link(&session.page),
    }))
}

fn residents(page: &PageView) -> String {
    bullets(page.derived.residents.iter().map(|resident| {
        let kinds: Vec<String> = resident
            .kinds
            .iter()
            .map(|kind| humanize(kind.key()).to_lowercase())
            .collect();
        format!(
            "{} — {} {}",
            page_link(&resident.character),
            kinds.join(", "),
            page_link(&resident.place)
        )
    }))
}

// ---- the sheet -------------------------------------------------------------------------------

enum Rendered {
    /// A `- **Label:** value` line.
    Line(String),
    /// A `- **Label:**` line with sub-bullets.
    List(Vec<String>),
    /// A `### Label` block.
    Block(String),
}

fn sheet_sections(page: &PageView, names: Names<'_>, opts: &MarkdownOptions) -> Vec<Section> {
    let Some(sheet) = &page.sheet else {
        return Vec::new();
    };
    let Ok(Value::Object(sheet_json)) = serde_json::to_value(sheet) else {
        return Vec::new();
    };
    let meta = kinds::meta();
    let Some(kind_meta) = meta.kinds.iter().find(|meta| meta.kind == sheet.kind()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for group in kind_meta.groups {
        let Some(Value::Object(slots)) = sheet_json.get(group.key) else {
            continue;
        };
        let mut parts: Vec<String> = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        let flush = |pending: &mut Vec<String>, parts: &mut Vec<String>| {
            if !pending.is_empty() {
                parts.push(pending.join("\n"));
                pending.clear();
            }
        };
        for field in group.fields {
            let Some(value) = slots.get(field.key).and_then(|slot| slot.get("value")) else {
                continue;
            };
            let Some(rendered) = field_markdown(field, value, page, names, opts) else {
                continue;
            };
            let label = humanize(field.key);
            match rendered {
                Rendered::Line(text) => pending.push(format!("- **{label}:** {text}")),
                Rendered::List(items) => {
                    let mut item = format!("- **{label}:**");
                    for entry in items {
                        let _ = write!(item, "\n  - {entry}");
                    }
                    pending.push(item);
                }
                Rendered::Block(text) => {
                    flush(&mut pending, &mut parts);
                    parts.push(format!("### {label}\n\n{text}"));
                }
            }
        }
        flush(&mut pending, &mut parts);
        let heading = if group.dm_only {
            "DM".to_owned()
        } else {
            humanize(group.key)
        };
        out.push(Section {
            heading,
            keys: vec![group.key.to_lowercase()],
            body: parts.join("\n\n"),
        });
    }
    out
}

fn choice(value: &Value) -> Option<String> {
    let object = value.as_object()?;
    if let Some(key) = object.get("key").and_then(Value::as_str) {
        return Some(humanize(key));
    }
    object
        .get("other")
        .and_then(Value::as_str)
        .map(|other| escape_text(other.trim()))
        .filter(|text| !text.is_empty())
}

fn account(value: &Value, page: &PageView, names: Names<'_>) -> Option<String> {
    let id: Uuid = value.as_str()?.parse().ok()?;
    let name = page
        .accounts
        .iter()
        .find(|account| account.id == id)
        .map(|account| account.display_name.clone())
        .or_else(|| names(id))
        .unwrap_or_else(|| id.to_string());
    Some(escape_text(&name))
}

fn field_markdown(
    field: &FieldMeta,
    value: &Value,
    page: &PageView,
    names: Names<'_>,
    opts: &MarkdownOptions,
) -> Option<Rendered> {
    if value.is_null() {
        return None;
    }
    let list_of = |items: Vec<String>| (!items.is_empty()).then_some(Rendered::List(items));
    match field.ty {
        FieldType::Text => {
            let text = value.as_str()?.trim();
            (!text.is_empty()).then(|| Rendered::Line(escape_text(text)))
        }
        FieldType::LongText => {
            let text = value.as_str()?.trim();
            (!text.is_empty()).then(|| Rendered::Block(escape_lines(text)))
        }
        FieldType::RichText => {
            let doc: Doc = serde_json::from_value(value.clone()).ok()?;
            let text = to_markdown_with(&doc, names, opts);
            (!text.trim().is_empty()).then_some(Rendered::Block(text))
        }
        FieldType::Number => value.as_i64().map(|number| Rendered::Line(number.to_string())),
        FieldType::Select => choice(value).map(Rendered::Line),
        FieldType::MultiSelect => list_of(value.as_array()?.iter().filter_map(choice).collect()),
        FieldType::List => list_of(
            value
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(escape_text)
                .collect(),
        ),
        FieldType::Date => {
            let display = value.get("display").and_then(Value::as_str)?.trim();
            (!display.is_empty()).then(|| Rendered::Line(escape_text(display)))
        }
        FieldType::RealDate => {
            let text = value.as_str()?.trim();
            (!text.is_empty()).then(|| Rendered::Line(escape_text(text)))
        }
        FieldType::Account => account(value, page, names).map(Rendered::Line),
        FieldType::Accounts => list_of(
            value
                .as_array()?
                .iter()
                .filter_map(|item| account(item, page, names))
                .collect(),
        ),
        FieldType::Maps => list_of(
            value
                .as_array()?
                .iter()
                .filter_map(|item| {
                    let id: Uuid = item.as_str()?.parse().ok()?;
                    match page.maps.iter().find(|map| map.id == id) {
                        Some(map) => Some(map_link(map)),
                        // The projection already dropped what a player can't see; a DM's stored
                        // map that no longer exists is shown by id. Anyone else gets nothing.
                        None if page.dm.is_some() => Some(format!("map:{id}")),
                        None => None,
                    }
                })
                .collect(),
        ),
    }
}

// ---- the DM block ----------------------------------------------------------------------------

fn time_text(time: OffsetDateTime) -> String {
    time.format(&Rfc3339).unwrap_or_default()
}

fn status_text(status: MentionStatus) -> &'static str {
    match status {
        MentionStatus::Ok => "ok",
        MentionStatus::Narrower => "hidden from some viewers of the mention",
        MentionStatus::Deleted => "in the trash",
        MentionStatus::Missing => "missing",
    }
}

fn hidden_text(kind: HiddenKind) -> &'static str {
    match kind {
        HiddenKind::Page => "page",
        HiddenKind::SecretBlock => "secret block",
        HiddenKind::Section => "section",
        HiddenKind::Field => "field",
        HiddenKind::Relation => "relation",
        HiddenKind::RelationNote => "relation note",
    }
}

fn dm_info(dm: &PageDmView, names: Names<'_>) -> String {
    let label = |audience: &Audience| audience_label(audience, names);
    let mut lines = vec![
        format!("**Version:** {}", dm.version),
        format!("**Audience:** {}", escape_text(&label(&dm.audience))),
        format!(
            "**Effective audience:** {}",
            escape_text(&label(&dm.effective_audience))
        ),
        format!(
            "**Universe audience:** {}",
            escape_text(&label(&dm.universe_audience))
        ),
    ];
    if let Some(parent) = dm.parent_id {
        lines.push(format!("**Stored parent:** `{parent}`"));
    }
    lines.push(format!("**Created:** {}", time_text(dm.created_at)));
    if let Some(by) = &dm.created_by {
        lines.push(format!("**Created by:** {}", escape_text(by)));
    }
    lines.push(format!("**Updated:** {}", time_text(dm.updated_at)));
    if let Some(by) = &dm.updated_by {
        lines.push(format!("**Updated by:** {}", escape_text(by)));
    }
    let mut out = bullets(lines);
    if !dm.secret_blocks.is_empty() {
        let items = dm.secret_blocks.iter().map(|block| {
            let place = block.slot.map_or_else(
                || "body".to_owned(),
                |slot| match slot.field {
                    Some(field) => format!("{}.{field}", slot.group),
                    None => slot.group.to_owned(),
                },
            );
            format!(
                "`{}` in {} — visible to {}",
                block.id,
                escape_text(&place),
                escape_text(&label(&block.effective_audience))
            )
        });
        let _ = write!(out, "\n\n### Secret blocks\n\n{}", bullets(items));
    }
    if !dm.mentions.is_empty() {
        let items = dm
            .mentions
            .iter()
            .map(|mention| format!("`{}`: {}", mention.page_id, status_text(mention.status)));
        let _ = write!(out, "\n\n### Mentions\n\n{}", bullets(items));
    }
    if !dm.still_hidden.is_empty() {
        let items = dm.still_hidden.iter().map(|hidden| {
            let mut line = format!("{} `{}`", hidden_text(hidden.kind), hidden.id);
            if let Some(name) = &hidden.label {
                let _ = write!(line, " \"{}\"", escape_text(name));
            }
            let _ = write!(
                line,
                " — visible to {}",
                escape_text(&label(&hidden.effective_audience))
            );
            if let Some(excerpt) = &hidden.excerpt {
                let _ = write!(line, " — \"{}\"", escape_text(excerpt));
            }
            line
        });
        let _ = write!(out, "\n\n### Still hidden\n\n{}", bullets(items));
    }
    if !dm.relation_conflicts.is_empty() {
        let items = dm.relation_conflicts.iter().map(|id| format!("`{id}`"));
        let _ = write!(out, "\n\n### Relation conflicts\n\n{}", bullets(items));
    }
    out
}

// ---- search results --------------------------------------------------------------------------

/// Search hits as a numbered Markdown list, `[[Title|page:<id>]] (kind) — snippet`, best first.
/// The titles and snippets come from the projected hits, so nothing hidden can be in it.
pub fn search_markdown(hits: &Projected<Vec<SearchHitView>>) -> String {
    let hits = hits.get();
    if hits.is_empty() {
        return "No pages found.\n".to_owned();
    }
    let mut out = String::new();
    for (index, hit) in hits.iter().enumerate() {
        let _ = write!(
            out,
            "{}. {} ({})",
            index + 1,
            mention(&hit.title, hit.id),
            hit.kind.as_str()
        );
        let detail = match (&hit.snippet, &hit.summary) {
            (Some(snippet), _) => Some(snippet_markdown(snippet)),
            (None, Some(summary)) => Some(escape_lines(summary.trim())),
            (None, None) => None,
        };
        if let Some(detail) = detail.filter(|detail| !detail.trim().is_empty()) {
            let _ = write!(
                out,
                " — {}",
                detail.split_whitespace().collect::<Vec<_>>().join(" ")
            );
        }
        out.push('\n');
    }
    out
}

/// The universes a viewer can see, as a bullet list with ids (agents pass them to other tools).
pub fn universes_markdown(universes: &Projected<Vec<UniverseView>>) -> String {
    let universes = universes.get();
    if universes.is_empty() {
        return "No universes yet.\n".to_owned();
    }
    let mut out = String::new();
    for universe in universes {
        let _ = write!(
            out,
            "- **{}** — id `{}`",
            escape_text(&universe.name),
            universe.id
        );
        if let Some(home) = &universe.home_page {
            let _ = write!(out, " — home page {}", mention(&home.title, home.id));
        }
        if let Some(summary) = universe
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let _ = write!(
                out,
                " — {}",
                escape_lines(summary)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
        out.push('\n');
    }
    out
}

// ---- tree and lists --------------------------------------------------------------------------

/// The navigation tree as an indented bullet list, `- [[Title|page:<id>]] (kind)`, in the order
/// the projection gave (children under their nearest visible ancestor).
pub fn tree_markdown(tree: &Projected<Vec<TreeNodeView>>) -> String {
    let nodes = tree.get();
    if nodes.is_empty() {
        return "No pages yet.\n".to_owned();
    }
    let mut children: HashMap<Option<Uuid>, Vec<&TreeNodeView>> = HashMap::new();
    for node in nodes {
        children.entry(node.parent_id).or_default().push(node);
    }
    let mut out = String::new();
    let mut seen = HashSet::new();
    let roots = children.get(&None).cloned().unwrap_or_default();
    for root in roots {
        write_tree(&mut out, root, 0, &children, &mut seen);
    }
    out
}

fn write_tree(
    out: &mut String,
    node: &TreeNodeView,
    depth: usize,
    children: &HashMap<Option<Uuid>, Vec<&TreeNodeView>>,
    seen: &mut HashSet<Uuid>,
) {
    if !seen.insert(node.id) {
        return;
    }
    let _ = writeln!(
        out,
        "{}- {} ({})",
        "  ".repeat(depth),
        mention(&node.title, node.id),
        node.kind.as_str()
    );
    for child in children.get(&Some(node.id)).into_iter().flatten() {
        write_tree(out, child, depth + 1, children, seen);
    }
}

fn fact_value(value: &FactValue) -> String {
    match value {
        FactValue::Choice(Choice::Key(key)) => humanize(key),
        FactValue::Choice(Choice::Other(text)) | FactValue::Text(text) => escape_lines(text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        FactValue::Number(number) => number.to_string(),
    }
}

/// A list of pages with their quick facts and tags, one bullet each.
pub fn page_list_markdown(pages: &Projected<Vec<PageListItemView>>) -> String {
    let pages = pages.get();
    if pages.is_empty() {
        return "No pages match.\n".to_owned();
    }
    let mut out = String::new();
    for page in pages {
        let _ = write!(
            out,
            "- {} ({})",
            mention(&page.title, page.id),
            page.kind.as_str()
        );
        for fact in &page.facts {
            let label = fact.key.rsplit('.').next().unwrap_or(&fact.key);
            let _ = write!(out, " · {}: {}", humanize(label), fact_value(&fact.value));
        }
        if !page.tags.is_empty() {
            let tags: Vec<String> = page.tags.iter().map(|tag| escape_text(&tag.name)).collect();
            let _ = write!(out, " · tags: {}", tags.join(", "));
        }
        out.push('\n');
    }
    out
}

// ---- search snippets -------------------------------------------------------------------------

/// A search snippet as Markdown: the match markers (U+E000, U+E001) become `**`, the rest is
/// escaped. An unclosed match is closed at the end; stray end markers are dropped.
pub fn snippet_markdown(snippet: &str) -> String {
    let mut out = String::with_capacity(snippet.len() + 8);
    let mut segment = String::new();
    let mut open = false;
    let flush = |segment: &mut String, out: &mut String, open: bool| {
        if segment.is_empty() {
            return;
        }
        let escaped = escape_text(segment);
        if open && !escaped.trim().is_empty() {
            let core = escaped.trim();
            let start = escaped.len() - escaped.trim_start().len();
            let _ = write!(
                out,
                "{}**{core}**{}",
                &escaped[..start],
                &escaped[start + core.len()..]
            );
        } else {
            out.push_str(&escaped);
        }
        segment.clear();
    };
    for ch in snippet.chars() {
        match ch {
            SNIPPET_START => {
                flush(&mut segment, &mut out, open);
                open = true;
            }
            SNIPPET_END => {
                flush(&mut segment, &mut out, open);
                open = false;
            }
            _ => segment.push(ch),
        }
    }
    flush(&mut segment, &mut out, open);
    out
}

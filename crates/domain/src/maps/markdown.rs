//! Maps as Lore Markdown for AI agents (see [`crate::richtext::to_markdown`] for the dialect).
//!
//! Everything comes from a [`Projected<MapView>`], so hidden layers, groups, pins and links are
//! simply not there (INV-2, INV-4, INV-5). A pin whose linked page is hidden shows only its own
//! label and description. Maps have floors and overlays (layers) and pins; there are no area
//! shapes in the map model, so none are rendered.

use std::fmt::Write as _;

use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use super::views::{MapDmView, MapHiddenKind, MapView, PinView};
use super::{LayerKind, MapLinkView};
use crate::audience::Audience;
use crate::richtext::{attr, audience_label, escape_text, to_markdown};
use crate::visibility::Projected;

type Names<'a> = &'a dyn Fn(Uuid) -> Option<String>;

fn map_link(map: &MapLinkView) -> String {
    format!("[{}](map:{})", escape_text(&map.title), map.id)
}

fn page_mention(title: &str, id: Uuid) -> String {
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
    format!("[[{label}|page:{id}]]")
}

fn bullets(lines: impl IntoIterator<Item = String>) -> String {
    lines
        .into_iter()
        .map(|line| format!("- {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("  {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Renders a map for an agent: title and facts, depicted page, description, scale, layers, pin
/// groups and pins, then (DMs only) a `## DM info` section.
pub fn map_markdown(view: &Projected<MapView>, names: Names<'_>) -> String {
    let map = view.get();
    let mut out = format!(
        "# {}\n\n**Kind:** Map · **Universe:** {} · **Id:** `{}`",
        escape_text(&map.title),
        escape_text(&map.universe.name),
        map.id
    );
    if let Some(depicts) = &map.depicts {
        let _ = write!(
            out,
            "\n\n**Depicts:** {}",
            page_mention(&depicts.title, depicts.id)
        );
    }
    let mut section = |heading: &str, body: String| {
        if !body.trim().is_empty() {
            let _ = write!(out, "\n\n## {heading}\n\n{}", body.trim_end());
        }
    };
    if let Some(description) = &map.description {
        section("Description", to_markdown(description, names));
    }
    if let Some(scale) = &map.scale {
        section(
            "Scale",
            format!(
                "One image pixel is {} {}.",
                scale.distance,
                escape_text(&scale.unit)
            ),
        );
    }
    let mut layers = Vec::new();
    if let Some(base) = &map.base_label {
        layers.push(format!("Base image: {}", escape_text(base)));
    }
    for layer in &map.layers {
        let kind = match layer.kind {
            LayerKind::Floor => "floor",
            LayerKind::Overlay => "overlay",
        };
        let mut line = format!("{} ({kind}", escape_text(&layer.name));
        if layer.default_on {
            line.push_str(", on by default");
        }
        if layer.kind == LayerKind::Overlay {
            let _ = write!(line, ", opacity {}", layer.opacity);
        }
        line.push(')');
        layers.push(line);
    }
    section("Layers", bullets(layers));
    section(
        "Pin groups",
        bullets(map.groups.iter().map(|group| {
            format!(
                "{} ({}, {}{})",
                escape_text(&group.name),
                group.color.key(),
                group.icon.key(),
                if group.default_on { ", on by default" } else { "" }
            )
        })),
    );
    section(
        "Pins",
        map.pins
            .iter()
            .map(|pin| pin_markdown(map, pin, names))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    if let Some(dm) = &map.dm {
        section("DM info", dm_info(dm, names));
    }
    out.push('\n');
    out
}

fn pin_markdown(map: &MapView, pin: &PinView, names: Names<'_>) -> String {
    let mut line = format!("- **{}** (x {}, y {}", escape_text(&pin.label), pin.x, pin.y);
    if let Some(group) = pin
        .group_id
        .and_then(|id| map.groups.iter().find(|group| group.id == id))
    {
        let _ = write!(line, "; group {}", escape_text(&group.name));
    }
    if let Some(floor) = pin
        .floor_id
        .and_then(|id| map.layers.iter().find(|layer| layer.id == id))
    {
        let _ = write!(line, "; floor {}", escape_text(&floor.name));
    }
    line.push(')');
    if let Some(page) = &pin.link_page {
        let _ = write!(line, " → {}", page_mention(&page.title, page.id));
    }
    if let Some(link) = &pin.link_map {
        let _ = write!(line, " → {}", map_link(link));
    }
    if let Some(dm) = &pin.dm {
        let _ = write!(
            line,
            " [visible to {}]",
            escape_text(&audience_label(&dm.effective_audience, names))
        );
    }
    if let Some(description) = &pin.description {
        let text = to_markdown(description, names);
        if !text.is_empty() {
            let _ = write!(line, "\n{}", indent(&text));
        }
    }
    line
}

fn dm_info(dm: &MapDmView, names: Names<'_>) -> String {
    let label = |audience: &Audience| escape_text(&audience_label(audience, names));
    let time = |time: time::OffsetDateTime| time.format(&Rfc3339).unwrap_or_default();
    let mut lines = vec![
        format!("**Audience:** {}", label(&dm.audience)),
        format!("**Effective audience:** {}", label(&dm.effective_audience)),
        format!("**Universe audience:** {}", label(&dm.universe_audience)),
    ];
    if let Some(page) = dm.depicts_page_id {
        lines.push(format!("**Stored depicted page:** `{page}`"));
    }
    lines.push(format!("**Created:** {}", time(dm.created_at)));
    lines.push(format!("**Updated:** {}", time(dm.updated_at)));
    let mut out = bullets(lines);
    if !dm.secret_blocks.is_empty() {
        let items = dm
            .secret_blocks
            .iter()
            .map(|block| format!("`{}` — visible to {}", block.id, label(&block.effective_audience)));
        let _ = write!(out, "\n\n### Secret blocks\n\n{}", bullets(items));
    }
    if !dm.still_hidden.is_empty() {
        let items = dm.still_hidden.iter().map(|hidden| {
            let kind = match hidden.kind {
                MapHiddenKind::Map => "map",
                MapHiddenKind::Layer => "layer",
                MapHiddenKind::Group => "pin group",
                MapHiddenKind::Pin => "pin",
                MapHiddenKind::SecretBlock => "secret block",
            };
            let mut line = format!("{kind} `{}`", hidden.id);
            if let Some(name) = &hidden.label {
                let _ = write!(line, " \"{}\"", attr(name));
            }
            let _ = write!(line, " — visible to {}", label(&hidden.effective_audience));
            line
        });
        let _ = write!(out, "\n\n### Still hidden\n\n{}", bullets(items));
    }
    out
}

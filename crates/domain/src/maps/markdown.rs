//! Maps as Lore Markdown for AI agents (see [`crate::richtext::to_markdown`] for the dialect).
//!
//! Everything comes from a [`Projected<MapView>`], so hidden layers, groups, pins and links are
//! simply not there (INV-2, INV-4, INV-5). A pin whose linked page is hidden shows only its own
//! label and description. Areas (ADR-134) render like pins, with their shape instead of a point.

use std::fmt::Write as _;

use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use super::views::{AreaView, MapDmView, MapHiddenKind, MapSummaryView, MapView, PinView};
use super::{AreaShape, MapPoint};
use super::{LayerKind, MapLinkView};
use crate::audience::Audience;
use crate::pages::MentionStatus;
use crate::richtext::{audience_label, escape_text, to_markdown};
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

/// The maps of a universe, one bullet each with the page the map depicts. The id is what
/// `get_map` takes.
pub fn map_list_markdown(maps: &Projected<Vec<MapSummaryView>>) -> String {
    let maps = maps.get();
    if maps.is_empty() {
        return "No maps yet.\n".to_owned();
    }
    let mut out = String::new();
    for map in maps {
        let _ = write!(out, "- [{}](map:{})", escape_text(&map.title), map.id);
        if let Some(page) = &map.depicts {
            let _ = write!(out, " — depicts {}", page_mention(&page.title, page.id));
        }
        out.push('\n');
    }
    out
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
        if layer.dm.is_some() {
            let _ = write!(line, " · id `{}`", layer.id);
        }
        layers.push(line);
    }
    section("Layers", bullets(layers));
    section(
        "Pin groups",
        bullets(map.groups.iter().map(|group| {
            format!(
                "{} ({}, {}{}){}",
                escape_text(&group.name),
                group.color.key(),
                group.icon.key(),
                if group.default_on { ", on by default" } else { "" },
                // Ids are what the DM's map tools take, so only the DM block carries them.
                if group.dm.is_some() {
                    format!(" · id `{}`", group.id)
                } else {
                    String::new()
                }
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
    section(
        "Areas",
        map.areas
            .iter()
            .map(|area| area_markdown(map, area, names))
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
    let place = format!("x {}, y {}", pin.x, pin.y);
    part_markdown(
        map,
        &Part {
            id: pin.dm.as_ref().map(|_| pin.id),
            label: &pin.label,
            place,
            group_id: pin.group_id,
            floor_id: pin.floor_id,
            link_page: pin.link_page.as_ref().map(|page| (page.title.as_str(), page.id)),
            link_map: pin.link_map.as_ref(),
            visible_to: pin.dm.as_ref().map(|dm| &dm.effective_audience),
            description: pin.description.as_ref(),
        },
        names,
    )
}

fn area_markdown(map: &MapView, area: &AreaView, names: Names<'_>) -> String {
    part_markdown(
        map,
        &Part {
            id: area.dm.as_ref().map(|_| area.id),
            label: &area.label,
            place: shape_text(&area.shape),
            group_id: area.group_id,
            floor_id: area.floor_id,
            link_page: area.link_page.as_ref().map(|page| (page.title.as_str(), page.id)),
            link_map: area.link_map.as_ref(),
            visible_to: area.dm.as_ref().map(|dm| &dm.effective_audience),
            description: area.description.as_ref(),
        },
        names,
    )
}

fn shape_text(shape: &AreaShape) -> String {
    match shape {
        AreaShape::Rectangle { x, y, width, height } => {
            format!("rectangle at x {x}, y {y}, {width} wide, {height} high")
        }
        AreaShape::Circle { x, y, radius } => format!("circle at x {x}, y {y}, radius {radius}"),
        AreaShape::Polygon { points } => {
            let corners: Vec<String> = points
                .iter()
                .map(|MapPoint { x, y }| format!("({x}, {y})"))
                .collect();
            format!("polygon {}", corners.join(" "))
        }
    }
}

/// What a pin and an area have in common.
struct Part<'a> {
    /// Printed for DMs only (the id their map tools take).
    id: Option<Uuid>,
    label: &'a str,
    place: String,
    group_id: Option<Uuid>,
    floor_id: Option<Uuid>,
    link_page: Option<(&'a str, Uuid)>,
    link_map: Option<&'a MapLinkView>,
    visible_to: Option<&'a Audience>,
    description: Option<&'a crate::richtext::Doc>,
}

fn part_markdown(map: &MapView, part: &Part<'_>, names: Names<'_>) -> String {
    let mut line = format!("- **{}** ({}", escape_text(part.label), part.place);
    if let Some(group) = part
        .group_id
        .and_then(|id| map.groups.iter().find(|group| group.id == id))
    {
        let _ = write!(line, "; group {}", escape_text(&group.name));
    }
    if let Some(floor) = part
        .floor_id
        .and_then(|id| map.layers.iter().find(|layer| layer.id == id))
    {
        let _ = write!(line, "; floor {}", escape_text(&floor.name));
    }
    line.push(')');
    if let Some(id) = part.id {
        let _ = write!(line, " · id `{id}`");
    }
    if let Some((title, id)) = part.link_page {
        let _ = write!(line, " → {}", page_mention(title, id));
    }
    if let Some(link) = part.link_map {
        let _ = write!(line, " → {}", map_link(link));
    }
    if let Some(audience) = part.visible_to {
        let _ = write!(
            line,
            " [visible to {}]",
            escape_text(&audience_label(audience, names))
        );
    }
    if let Some(description) = part.description {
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
                MapHiddenKind::Area => "area",
                MapHiddenKind::SecretBlock => "secret block",
            };
            let mut line = format!("{kind} `{}`", hidden.id);
            if let Some(name) = &hidden.label {
                let _ = write!(line, " \"{}\"", escape_text(name));
            }
            let _ = write!(line, " — visible to {}", label(&hidden.effective_audience));
            line
        });
        let _ = write!(out, "\n\n### Still hidden\n\n{}", bullets(items));
    }
    out
}

/// A pin or an area of a map, to render on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartRef {
    Pin(Uuid),
    Area(Uuid),
}

/// One pin of the map, projected for the same viewer as the map.
pub fn project_pin_part(view: &Projected<MapView>, id: Uuid) -> Option<Projected<PinView>> {
    let pin = view.get().pins.iter().find(|pin| pin.id == id)?;
    Some(Projected::new(pin.clone()))
}

/// One area of the map, projected for the same viewer as the map.
pub fn project_area_part(view: &Projected<MapView>, id: Uuid) -> Option<Projected<AreaView>> {
    let area = view.get().areas.iter().find(|area| area.id == id)?;
    Some(Projected::new(area.clone()))
}

/// A pin or an area as the DM sees it after a write: where it is, its group and floor, its link
/// and whether that link narrows who can follow it, who sees it, and its description as Lore
/// Markdown. `None` when the part is not on the map.
pub fn map_part_markdown(view: &Projected<MapView>, part: PartRef, names: Names<'_>) -> Option<String> {
    let map = view.get();
    let (kind, line, dm_audience, status, label) = match part {
        PartRef::Pin(id) => {
            let pin = map.pins.iter().find(|pin| pin.id == id)?;
            let dm = pin.dm.as_ref();
            (
                "Pin",
                pin_markdown(map, pin, names),
                dm.map(|dm| (dm.audience.clone(), dm.effective_audience.clone())),
                dm.and_then(|dm| dm.link_status),
                pin.label.as_str(),
            )
        }
        PartRef::Area(id) => {
            let area = map.areas.iter().find(|area| area.id == id)?;
            let dm = area.dm.as_ref();
            (
                "Area",
                area_markdown(map, area, names),
                dm.map(|dm| (dm.audience.clone(), dm.effective_audience.clone())),
                dm.and_then(|dm| dm.link_status),
                area.label.as_str(),
            )
        }
    };
    let mut out = format!(
        "{kind} \"{}\" on map \"{}\":\n\n{line}\n",
        escape_text(label),
        escape_text(&map.title)
    );
    if let Some((own, effective)) = dm_audience {
        let name = |audience: &Audience| escape_text(&audience_label(audience, names));
        let _ = write!(out, "\nAudience set: {}.", name(&own));
        if own != effective {
            let _ = write!(
                out,
                " Effective audience: {} (a container narrows it).",
                name(&effective)
            );
        }
        out.push('\n');
    }
    match status {
        Some(MentionStatus::Narrower) => {
            out.push_str("\nIts link goes to something some of its viewers cannot see.\n");
        }
        Some(MentionStatus::Deleted) => out.push_str("\nIts link goes to something in the trash.\n"),
        Some(MentionStatus::Missing) => out.push_str("\nIts link goes to something that no longer exists.\n"),
        Some(MentionStatus::Ok) | None => {}
    }
    Some(out)
}

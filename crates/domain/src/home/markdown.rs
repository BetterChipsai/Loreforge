//! The home screen as Lore Markdown for AI agents ("what's new"). Built only from a
//! [`Projected<HomeView>`]: the feed is the viewer's own, so a change a viewer cannot see is not in
//! it (INV-8). Rendering never marks anything read.

use std::fmt::Write as _;

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::{DashboardItemView, HomeView};
use crate::pages::{escape_lines, mention, universes_markdown};
use crate::richtext::{escape_text, humanize};
use crate::visibility::Projected;

fn stamp(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).unwrap_or_default()
}

fn dashboard_items(out: &mut String, heading: &str, items: &[DashboardItemView]) {
    let _ = write!(out, "\n## {heading}\n\n");
    if items.is_empty() {
        out.push_str("Nothing.\n");
    }
    for item in items {
        let _ = writeln!(
            out,
            "- {} ({}) in {} — changed {}",
            mention(&item.page.title, item.page.id),
            item.page.kind.as_str(),
            escape_text(&item.universe.name),
            stamp(item.updated_at)
        );
    }
}

/// What's new for the viewer: changed pages with when they changed, the latest recap, their
/// characters and the universes; DMs get the dashboard (drafts and recent edits) instead.
pub fn home_markdown(home: &Projected<HomeView>) -> String {
    let home = home.get();
    let mut out = String::from("# What's new\n");
    if let Some(feed) = &home.feed {
        out.push_str("\n## New for you\n\n");
        if feed.new_for_you.is_empty() {
            out.push_str("Nothing has changed since your last visit.\n");
        }
        for item in &feed.new_for_you {
            let _ = write!(
                out,
                "- {} ({}) in {} — changed {}",
                mention(&item.page.title, item.page.id),
                item.page.kind.as_str(),
                escape_text(&item.universe.name),
                stamp(item.updated_at)
            );
            if let Some(summary) = item.summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let _ = write!(
                    out,
                    " — {}",
                    escape_text(summary)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                );
            }
            out.push('\n');
        }
        if feed.more {
            out.push_str("\nMore pages changed than are listed.\n");
        }
        if let Some(recap) = &feed.previously_on {
            out.push_str("\n## Previously on…\n\n");
            let _ = write!(out, "{}", mention(&recap.page.title, recap.page.id));
            if let Some(number) = recap.number {
                let _ = write!(out, " (session {number})");
            }
            // The excerpt is page text: it must not read as a list, rule or fence.
            let _ = write!(out, "\n\n{}\n", escape_lines(&recap.excerpt));
        }
        if !feed.your_characters.is_empty() {
            out.push_str("\n## Your characters\n\n");
            for page in &feed.your_characters {
                let _ = writeln!(
                    out,
                    "- {} ({})",
                    mention(&page.title, page.id),
                    humanize(page.kind.as_str()).to_lowercase()
                );
            }
        }
    }
    if let Some(dashboard) = &home.dashboard {
        dashboard_items(
            &mut out,
            "Drafts (no player can see these yet)",
            &dashboard.drafts,
        );
        dashboard_items(&mut out, "Recent edits", &dashboard.recent_edits);
    }
    out.push_str("\n## Universes\n\n");
    out.push_str(&universes_markdown(&Projected::new(home.universes.clone())));
    out
}

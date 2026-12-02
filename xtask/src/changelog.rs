//! `CHANGELOG.md` ([Keep a Changelog](https://keepachangelog.com/en/1.1.0/)), as the release
//! tooling reads it (ADR-142).
//!
//! ```text
//! # Changelog                          free text up to the first entry
//!
//! ## [Unreleased]                      optional, and first
//! ## [1.2.3] - 2026-12-01              newest first; the date is optional
//!
//! Update: in-app                       how the release reaches installs (below)
//!
//! ### Added
//! - …                                  the notes DMs see
//!
//! [1.2.3]: https://…                   link definitions are left out of the notes
//! ```
//!
//! Every release's entry has its `Update:` marker, a line of its own at the start of a line:
//! - `Update: in-app`: both builds install in the app;
//! - `Update: image: <why>`: both need the new image, and DMs read `<why>` (`imageRequired`);
//! - `Update: image (base): <why>` or `Update: image (rag): <why>`: only that build (the base one,
//!   or the one with Sourcebooks) needs the new image; the other installs in the app. The two can
//!   stand together.
//!
//! The notes are the entry without its marker and link definitions, as plain text: headings lose
//! their `#`, bold and code their marks, and a link keeps its text (and its address, when it is an
//! absolute one). A line wrapped in the source continues the list item or paragraph above it, as
//! Markdown reads it: the notes have one line per item, which the Updates page wraps to its width.

use semver::Version;

use crate::Result;
use crate::source::parse_release_version;

/// The longest notes a release manifest may carry (`manifest::MAX_NOTES_BYTES`).
pub const MAX_NOTES_BYTES: usize = 16 * 1024;
/// The longest `imageRequired` message (`manifest::MAX_IMAGE_REASON_BYTES`).
pub const MAX_REASON_BYTES: usize = 1024;

/// How one build of a release reaches installs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    InApp,
    /// Only with a new image; the message says why.
    Image(String),
}

impl Delivery {
    /// What the manifest's `imageRequired` holds for this build: `None` when it installs in the app.
    pub fn image_required(&self) -> Option<&str> {
        match self {
            Self::InApp => None,
            Self::Image(why) => Some(why),
        }
    }
}

/// An entry's `Update:` marker, for each build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub base: Delivery,
    pub rag: Delivery,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// `None` for `[Unreleased]`.
    pub version: Option<Version>,
    pub date: Option<String>,
    /// `None` when the entry has no marker (only `[Unreleased]` may lack one).
    pub update: Option<Update>,
    /// The entry's lines without the marker and link definitions, as written.
    body: Vec<String>,
}

impl Entry {
    /// The entry as plain text for DMs: see the module documentation.
    pub fn notes(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        // Whether the last line is text the next one may continue (not a heading or a blank).
        let mut open = false;
        for line in &self.body {
            let line = line.trim_end();
            let (line, heading) = match line.trim_start_matches('#') {
                rest if rest.len() < line.len() && (rest.is_empty() || rest.starts_with(' ')) => {
                    (rest.trim(), true)
                }
                _ => (line, false),
            };
            if line.is_empty() {
                open = false;
                if !lines.last().is_none_or(String::is_empty) {
                    lines.push(String::new());
                }
                continue;
            }
            match lines.last_mut() {
                Some(last) if open && !heading && !starts_item(line) => {
                    last.push(' ');
                    last.push_str(line.trim_start());
                }
                _ => lines.push(line.to_owned()),
            }
            open = !heading;
        }
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
            .iter()
            .map(|line| plain_links(&line.replace("**", "").replace('`', "")))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changelog {
    pub entries: Vec<Entry>,
}

impl Changelog {
    /// The entry of release `version`.
    pub fn release(&self, version: &Version) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.version.as_ref() == Some(version))
    }
}

/// Reads a changelog and checks it: headings, order, markers, and notes a manifest can carry.
pub fn parse(text: &str) -> Result<Changelog> {
    let text = text.replace("\r\n", "\n");
    if let Some((number, _)) = text
        .lines()
        .enumerate()
        .find(|(_, line)| line.chars().any(|c| c.is_control() && c != '\t'))
    {
        return Err(format!(
            "CHANGELOG.md line {}: control characters (only tabs are allowed)",
            number + 1
        ));
    }
    let mut entries: Vec<Entry> = Vec::new();
    let mut markers: Vec<(usize, String)> = Vec::new();
    let mut current: Option<Entry> = None;
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        if let Some(heading) = line.strip_prefix("## ") {
            if let Some(done) = finish(current.take(), &mut markers)? {
                entries.push(done);
            }
            current = Some(heading_entry(heading.trim(), number)?);
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        if let Some(rest) = line.strip_prefix("Update:") {
            markers.push((number, rest.trim().to_owned()));
        } else if !is_link_definition(line) {
            entry.body.push(line.to_owned());
        }
    }
    if let Some(done) = finish(current.take(), &mut markers)? {
        entries.push(done);
    }
    check_order(&entries)?;
    for entry in &entries {
        let name = entry
            .version
            .as_ref()
            .map_or_else(|| "[Unreleased]".to_owned(), |version| format!("[{version}]"));
        if entry.version.is_some() && entry.update.is_none() {
            return Err(format!(
                "CHANGELOG.md {name} has no `Update: in-app` or `Update: image: <why>` line"
            ));
        }
        let notes = entry.notes();
        if notes.len() > MAX_NOTES_BYTES {
            return Err(format!(
                "CHANGELOG.md {name} makes {} bytes of notes; a release carries at most {MAX_NOTES_BYTES}",
                notes.len()
            ));
        }
    }
    Ok(Changelog { entries })
}

/// The entry being read, once its marker lines are known.
fn finish(entry: Option<Entry>, markers: &mut Vec<(usize, String)>) -> Result<Option<Entry>> {
    let Some(mut entry) = entry else {
        return Ok(None);
    };
    entry.update = update(markers)?;
    markers.clear();
    Ok(Some(entry))
}

/// `[Unreleased]`, `[1.2.3]` or `[1.2.3] - 2026-12-01`.
fn heading_entry(heading: &str, number: usize) -> Result<Entry> {
    let bad = || {
        format!(
            "CHANGELOG.md line {number}: `## {heading}` is not `## [Unreleased]` or `## [1.2.3] - YYYY-MM-DD`"
        )
    };
    let rest = heading.strip_prefix('[').ok_or_else(bad)?;
    let (name, rest) = rest.split_once(']').ok_or_else(bad)?;
    let rest = rest.trim();
    if name == "Unreleased" {
        if !rest.is_empty() {
            return Err(bad());
        }
        return Ok(Entry {
            version: None,
            date: None,
            update: None,
            body: Vec::new(),
        });
    }
    let version = parse_release_version(name).ok_or_else(bad)?;
    let date = match rest {
        "" => None,
        rest => {
            let date = rest.strip_prefix("- ").ok_or_else(bad)?.trim();
            if !is_date(date) {
                return Err(bad());
            }
            Some(date.to_owned())
        }
    };
    Ok(Entry {
        version: Some(version),
        date,
        update: None,
        body: Vec::new(),
    })
}

/// `YYYY-MM-DD`.
fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

/// `[label]: target`, a Markdown link definition.
fn is_link_definition(line: &str) -> bool {
    line.starts_with('[')
        && line
            .split_once("]:")
            .is_some_and(|(label, target)| !label.contains(']') && !target.trim().is_empty())
}

/// `[Unreleased]` first, then releases from the newest down, each once.
fn check_order(entries: &[Entry]) -> Result {
    let mut previous: Option<&Version> = None;
    for (index, entry) in entries.iter().enumerate() {
        match &entry.version {
            None if index == 0 => {}
            None => {
                return Err(
                    "CHANGELOG.md: `## [Unreleased]` must be the first entry, and only once".to_owned(),
                );
            }
            Some(version) => {
                if let Some(previous) = previous
                    && version >= previous
                {
                    return Err(format!(
                        "CHANGELOG.md: [{version}] comes after [{previous}]; entries go from the newest release down, each once"
                    ));
                }
                previous = Some(version);
            }
        }
    }
    Ok(())
}

/// The marker lines of one entry (line number, text after `Update:`) as one [`Update`].
fn update(markers: &[(usize, String)]) -> Result<Option<Update>> {
    if markers.is_empty() {
        return Ok(None);
    }
    let mut in_app = false;
    let mut both: Option<String> = None;
    let mut base: Option<String> = None;
    let mut rag: Option<String> = None;
    for (number, text) in markers {
        let twice = || format!("CHANGELOG.md line {number}: a second `Update:` line for the same build");
        match marker(text).map_err(|why| format!("CHANGELOG.md line {number}: {why}"))? {
            Marker::InApp => {
                if in_app {
                    return Err(twice());
                }
                in_app = true;
            }
            Marker::Image(None, why) => {
                if both.replace(why).is_some() {
                    return Err(twice());
                }
            }
            Marker::Image(Some(Build::Base), why) => {
                if base.replace(why).is_some() {
                    return Err(twice());
                }
            }
            Marker::Image(Some(Build::Rag), why) => {
                if rag.replace(why).is_some() {
                    return Err(twice());
                }
            }
        }
    }
    let line = markers[0].0;
    let any_image = both.is_some() || base.is_some() || rag.is_some();
    if in_app && any_image {
        return Err(format!(
            "CHANGELOG.md line {line}: an entry is either `Update: in-app` or needs an image, not both (name the build: `Update: image (rag): <why>`)"
        ));
    }
    if both.is_some() && (base.is_some() || rag.is_some()) {
        return Err(format!(
            "CHANGELOG.md line {line}: `Update: image: <why>` already covers both builds"
        ));
    }
    let delivery = |why: Option<String>| {
        why.or_else(|| both.clone())
            .map_or(Delivery::InApp, Delivery::Image)
    };
    Ok(Some(Update {
        base: delivery(base),
        rag: delivery(rag),
    }))
}

enum Build {
    Base,
    Rag,
}

enum Marker {
    InApp,
    Image(Option<Build>, String),
}

/// What follows `Update:`: `in-app`, `image: <why>`, `image (base): <why>` or `image (rag): <why>`.
fn marker(text: &str) -> Result<Marker> {
    const SYNTAX: &str =
        "`Update:` is followed by `in-app`, `image: <why>`, `image (base): <why>` or `image (rag): <why>`";
    if text == "in-app" {
        return Ok(Marker::InApp);
    }
    let rest = text.strip_prefix("image").ok_or(SYNTAX)?.trim_start();
    let (build, rest) = if let Some(rest) = rest.strip_prefix("(base)") {
        (Some(Build::Base), rest)
    } else if let Some(rest) = rest.strip_prefix("(rag)") {
        (Some(Build::Rag), rest)
    } else {
        (None, rest)
    };
    let why = rest
        .trim_start()
        .strip_prefix(':')
        .ok_or("say why the release needs the image, for DMs: `Update: image: <why>`")?
        .trim();
    if why.is_empty() {
        return Err("say why the release needs the image, for DMs: `Update: image: <why>`".to_owned());
    }
    if why.len() > MAX_REASON_BYTES {
        return Err(format!("the reason is longer than {MAX_REASON_BYTES} bytes"));
    }
    if why.chars().any(char::is_control) {
        return Err("the reason is one line of text, without tabs".to_owned());
    }
    Ok(Marker::Image(build, why.to_owned()))
}

/// Whether a line starts a list item: `- `, `* `, `+ ` or `1. ` after any indent.
fn starts_item(line: &str) -> bool {
    let line = line.trim_start();
    if ["- ", "* ", "+ "].iter().any(|bullet| line.starts_with(bullet)) {
        return true;
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && line[digits..].starts_with(". ")
}

/// `[text](address)` → `text`, or `text (address)` for an absolute address: a relative one leads
/// nowhere outside the repository.
fn plain_links(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some((text, tail)) = after.split_once("](") else {
            break;
        };
        let Some((target, tail)) = tail.split_once(')') else {
            break;
        };
        if text.contains('[') {
            out.push_str(&rest[..=open]);
            rest = after;
            continue;
        }
        out.push_str(&rest[..open]);
        out.push_str(text);
        if target.starts_with("https://") || target.starts_with("http://") {
            out.push_str(" (");
            out.push_str(target);
            out.push(')');
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const LOG: &str = "# Changelog\n\nAll notable changes.\n\n## [Unreleased]\n\n### Added\n- Something new.\n\n\
                       ## [0.3.0] - 2026-12-24\n\nUpdate: image (rag): The Sourcebooks service changed. Rebuild it.\n\n\
                       ### Changed\n- **Faster** search, see [ADR-150](docs/DECISIONS.md) and [the issue](https://example.org/1).\n- `UPDATE_CHECK` docs.\n\n\n\
                       ## [0.2.0] - 2026-12-01\r\n\r\nUpdate: in-app\r\n\r\n### Added\r\n- In-app updates.\r\n\r\n\
                       [Unreleased]: https://example.org/compare/v0.3.0...HEAD\n[0.3.0]: https://example.org/compare/v0.2.0...v0.3.0\n";

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn entries_markers_and_notes_are_read() {
        let log = parse(LOG).unwrap();
        assert_eq!(log.entries.len(), 3);
        let unreleased = &log.entries[0];
        assert_eq!(unreleased.version, None);
        assert_eq!(unreleased.update, None);

        let three = log.release(&v("0.3.0")).unwrap();
        assert_eq!(three.date.as_deref(), Some("2026-12-24"));
        assert_eq!(
            three.update,
            Some(Update {
                base: Delivery::InApp,
                rag: Delivery::Image("The Sourcebooks service changed. Rebuild it.".to_owned()),
            })
        );
        assert_eq!(
            three.notes(),
            "Changed\n- Faster search, see ADR-150 and the issue (https://example.org/1).\n- UPDATE_CHECK docs."
        );

        let two = log.release(&v("0.2.0")).unwrap();
        assert_eq!(
            two.update,
            Some(Update {
                base: Delivery::InApp,
                rag: Delivery::InApp
            })
        );
        assert_eq!(two.notes(), "Added\n- In-app updates.");
        assert!(log.release(&v("0.1.0")).is_none());
    }

    fn with(entry: &str) -> Result<Changelog> {
        parse(&format!("# Changelog\n\n## [1.0.0]\n\n{entry}\n- Notes.\n"))
    }

    fn update_of(entry: &str) -> Update {
        with(entry).unwrap().entries[0].update.clone().unwrap()
    }

    #[test]
    fn markers_name_each_build() {
        let image = |why: &str| Delivery::Image(why.to_owned());
        assert_eq!(
            update_of("Update: image: The runtime changed."),
            Update {
                base: image("The runtime changed."),
                rag: image("The runtime changed.")
            }
        );
        assert_eq!(
            update_of("Update: image (base): Base.\nUpdate: image (rag): Rag."),
            Update {
                base: image("Base."),
                rag: image("Rag.")
            }
        );
        assert_eq!(
            update_of("Update: image (base): Base."),
            Update {
                base: image("Base."),
                rag: Delivery::InApp
            }
        );
    }

    #[test]
    fn markers_that_say_too_little_or_too_much_are_refused() {
        for (entry, says) in [
            ("", "has no `Update: in-app`"),
            ("Update: image", "say why"),
            ("Update: image:   ", "say why"),
            ("Update: in app", "is followed by"),
            ("Update: whenever", "is followed by"),
            ("Update: in-app\nUpdate: in-app", "a second"),
            ("Update: image (rag): A.\nUpdate: image (rag): B.", "a second"),
            ("Update: in-app\nUpdate: image (rag): A.", "either"),
            ("Update: image: A.\nUpdate: image (base): B.", "already covers"),
        ] {
            let err = with(entry).unwrap_err();
            assert!(err.contains(says), "{entry:?}: {err}");
        }
        assert!(with("Update: image: A\tB.").unwrap_err().contains("without tabs"));
        let long = format!("Update: image: {}", "x".repeat(MAX_REASON_BYTES + 1));
        assert!(with(&long).unwrap_err().contains("longer than"));
        // Only a line that starts with it is a marker.
        assert!(with("- Update: in-app").unwrap_err().contains("has no"));
    }

    #[test]
    fn headings_and_order_are_checked() {
        for (log, says) in [
            ("## [Unreleased]\n## [Unreleased]\n", "first entry"),
            ("## [1.0.0]\nUpdate: in-app\n## [Unreleased]\n", "first entry"),
            (
                "## [1.0.0]\nUpdate: in-app\n## [1.1.0]\nUpdate: in-app\n",
                "comes after",
            ),
            (
                "## [1.0.0]\nUpdate: in-app\n## [1.0.0]\nUpdate: in-app\n",
                "comes after",
            ),
            ("## 1.0.0\n", "is not"),
            ("## [v1.0.0]\n", "is not"),
            ("## [1.0.0-rc.1]\n", "is not"),
            ("## [1.0.0] 2026-12-01\n", "is not"),
            ("## [1.0.0] - 01.12.2026\n", "is not"),
            ("## [Unreleased] - 2026-12-01\n", "is not"),
            (
                "## [1.0.0]\nUpdate: in-app\n- A bell \u{7}.\n",
                "control characters",
            ),
        ] {
            let err = parse(log).unwrap_err();
            assert!(err.contains(says), "{log:?}: {err}");
        }
        // An empty changelog parses, and so does an [Unreleased] without a marker.
        assert!(parse("# Changelog\n").unwrap().entries.is_empty());
        parse("## [Unreleased]\n- Work.\n").unwrap();
    }

    #[test]
    fn wrapped_lines_continue_their_item_or_paragraph() {
        let log = parse(
            "## [1.0.0]\n\nUpdate: in-app\n\nA paragraph that\nwraps.\n\n### Added\nText under a heading,\n  wrapped.\n- An item that\n  wraps, with [a\n  link](https://example.org/a).\n  - A nested item\n    that wraps.\n1. A numbered one\n   that wraps.\n#### Fixed\n- One line.\n",
        )
        .unwrap();
        assert_eq!(
            log.entries[0].notes(),
            "A paragraph that wraps.\n\nAdded\nText under a heading, wrapped.\n- An item that wraps, with a link (https://example.org/a).\n  - A nested item that wraps.\n1. A numbered one that wraps.\nFixed\n- One line."
        );
    }

    #[test]
    fn notes_are_capped() {
        let long = format!("Update: in-app\n{}", "- A line of notes.\n".repeat(1000));
        assert!(with(&long).unwrap_err().contains("at most"));
    }

    #[test]
    fn links_become_text() {
        assert_eq!(
            plain_links("see [a](b) and [c](https://d/e)."),
            "see a and c (https://d/e)."
        );
        assert_eq!(plain_links("[x] not a link, [y](z"), "[x] not a link, [y](z");
        assert_eq!(plain_links("[[nested](a)"), "[nested");
        assert!(is_link_definition("[0.2.0]: https://example.org"));
        assert!(!is_link_definition("[0.2.0] text"));
        assert!(!is_link_definition("- [0.2.0]: x"));
    }
}

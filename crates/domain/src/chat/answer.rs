//! The links in an assistant answer (ADR-160).
//!
//! The model is told to name a page as `[[Title|page:<id>]]` and a map as `[Title](map:<id>)`, the
//! forms the tools show it. Models also invent web addresses such as
//! `[Title](https://example.com/page/<id>)`. Every such reference becomes a link to the page or map
//! only while the viewer can see it now; otherwise it is its plain label, with no id (INV-5). Other
//! web links stay plain text with their address, never a link: wiki text the model read could ask
//! it to write one (ADR-149 point 7).

use serde::Serialize;
use uuid::Uuid;

use super::{StepLink, StepTarget};

/// One piece of an assistant answer, as the viewer gets it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AnswerPart {
    /// Plain words.
    Text { text: String },
    /// A page or map the viewer can open now, named as the model wrote it.
    Link { text: String, link: StepLink },
}

/// What the scanner found at one place in the text.
#[derive(Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    /// A reference to a page or map, with the label the model gave it.
    Ref {
        label: String,
        target: (StepTarget, Uuid),
    },
}

/// The longest `[[...]]` or `[label]` looked at, in bytes: a stray bracket ends no further away.
const MAX_LABEL_BYTES: usize = 512;
/// The longest `(target)` of a Markdown link looked at, in bytes.
const MAX_TARGET_BYTES: usize = 2048;

/// The pages and maps an answer names, for one batched visibility check.
pub fn answer_refs(text: &str) -> Vec<(StepTarget, Uuid)> {
    pieces(text)
        .into_iter()
        .filter_map(|piece| match piece {
            Piece::Ref { target, .. } => Some(target),
            Piece::Text(_) => None,
        })
        .collect()
}

/// The answer in pieces: a reference the viewer can open is a link, any other is its label.
pub fn answer_parts(text: &str, can_open: impl Fn(StepTarget, Uuid) -> bool) -> Vec<AnswerPart> {
    let mut parts: Vec<AnswerPart> = Vec::new();
    for piece in pieces(text) {
        let (words, link) = match piece {
            Piece::Ref {
                label,
                target: (kind, id),
            } if can_open(kind, id) => (label, Some(StepLink { kind, id })),
            Piece::Ref { label, .. } | Piece::Text(label) => (label, None),
        };
        match link {
            Some(link) => parts.push(AnswerPart::Link { text: words, link }),
            None if words.is_empty() => {}
            None => match parts.last_mut() {
                Some(AnswerPart::Text { text }) => text.push_str(&words),
                _ => parts.push(AnswerPart::Text { text: words }),
            },
        }
    }
    parts
}

/// The words of the parts, every link as its label.
pub fn answer_plain(parts: &[AnswerPart]) -> String {
    parts
        .iter()
        .map(|part| match part {
            AnswerPart::Text { text } | AnswerPart::Link { text, .. } => text.as_str(),
        })
        .collect()
}

fn pieces(text: &str) -> Vec<Piece> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut plain_from = 0;
    let mut at = 0;
    // Only ASCII bytes are compared, and text is cut only at them, so every cut is a char boundary.
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'[' => {
                let found = if bytes.get(at + 1) == Some(&b'[') {
                    mention_at(text, at)
                } else {
                    markdown_link_at(text, at)
                };
                if let Some((end, piece)) = found {
                    if plain_from < at {
                        out.push(Piece::Text(text[plain_from..at].to_owned()));
                    }
                    out.push(piece);
                    at = end;
                    plain_from = end;
                } else {
                    at += 1;
                }
            }
            _ => at += 1,
        }
    }
    if plain_from < bytes.len() {
        out.push(Piece::Text(text[plain_from..].to_owned()));
    }
    out
}

/// The end of a bracketed run that starts at `from` and closes with `close`, honouring backslash
/// escapes, on one line and within `max` bytes. Returns the index of the closing text.
fn closing(text: &str, from: usize, close: &[u8], max: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = from;
    while at < bytes.len() && at - from <= max {
        match bytes[at] {
            b'\\' => at += 2,
            b'\n' | b'\r' => return None,
            _ if bytes[at..].starts_with(close) => return Some(at),
            _ => at += 1,
        }
    }
    None
}

/// `[[Label|page:<id>]]` or `[[Label|map:<id>]]` at `at` (the form the tools write).
fn mention_at(text: &str, at: usize) -> Option<(usize, Piece)> {
    let close = closing(text, at + 2, b"]]", MAX_LABEL_BYTES)?;
    let inner = &text[at + 2..close];
    let bar = inner.rfind('|')?;
    let mut label = &inner[..bar];
    // In a table cell the separator is an escaped pipe.
    if label.ends_with('\\') && !label.ends_with("\\\\") {
        label = &label[..label.len() - 1];
    }
    let label = unescape(label.trim());
    let piece = match wiki_target(inner[bar + 1..].trim())? {
        Some(target) => Piece::Ref { label, target },
        None => Piece::Text(label),
    };
    Some((close + 2, piece))
}

/// `[label](target)` at `at`. A target that names a wiki page or map is a reference; a web or mail
/// address stays plain text, with the address; anything else is left as written.
fn markdown_link_at(text: &str, at: usize) -> Option<(usize, Piece)> {
    let bytes = text.as_bytes();
    let label_end = closing(text, at + 1, b"]", MAX_LABEL_BYTES)?;
    if bytes.get(label_end + 1) != Some(&b'(') {
        return None;
    }
    let target_end = closing(text, label_end + 2, b")", MAX_TARGET_BYTES)?;
    let raw = text[label_end + 2..target_end].trim();
    // `(<url> "title")`: the address is the first word, angle brackets off.
    let address = raw.split_whitespace().next().unwrap_or("");
    let address = address
        .strip_prefix('<')
        .and_then(|inner| inner.strip_suffix('>'))
        .unwrap_or(address);
    let label = unescape(text[at + 1..label_end].trim());
    let end = target_end + 1;
    if let Some(found) = wiki_target(address) {
        return Some(match found {
            Some(target) => (end, Piece::Ref { label, target }),
            None => (end, Piece::Text(label)),
        });
    }
    if let Some(target) = wiki_path(address) {
        return Some((end, Piece::Ref { label, target }));
    }
    let lower = address.to_ascii_lowercase();
    if ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        let words = if label.is_empty() || label == address {
            address.to_owned()
        } else {
            format!("{label} ({address})")
        };
        return Some((end, Piece::Text(words)));
    }
    None
}

/// `page:<id>` or `map:<id>`. `Some(None)` when it has that form with an id that is not one.
fn wiki_target(target: &str) -> Option<Option<(StepTarget, Uuid)>> {
    let (kind, id) = match strip_prefix_ignore_case(target, "page:") {
        Some(id) => (StepTarget::Page, id),
        None => (StepTarget::Map, strip_prefix_ignore_case(target, "map:")?),
    };
    Some(Uuid::parse_str(id.trim()).ok().map(|id| (kind, id)))
}

/// An address whose path has `/p/<id>`, `/page/<id>`, `/pages/<id>`, `/map/<id>` or `/maps/<id>`:
/// the model guessed a web address for a wiki page or map, often on a host it made up.
fn wiki_path(address: &str) -> Option<(StepTarget, Uuid)> {
    let path = address.split(['?', '#']).next().unwrap_or("");
    let segments: Vec<&str> = path.split('/').collect();
    segments.windows(2).find_map(|pair| {
        let kind = match pair[0].to_ascii_lowercase().as_str() {
            "p" | "page" | "pages" => StepTarget::Page,
            "map" | "maps" => StepTarget::Map,
            _ => return None,
        };
        Uuid::parse_str(pair[1]).ok().map(|id| (kind, id))
    })
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &text[prefix.len()..])
}

/// Drops the backslash of a Markdown escape (`\[` is `[`).
fn unescape(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut chars = label.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some(next) if next.is_ascii_punctuation() => out.push(next),
                Some(next) => {
                    out.push('\\');
                    out.push(next);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "01a252a7-1411-76ba-8532-d0477c66f2a7";
    const MAP: &str = "01a252a7-1411-76ba-8532-d0477c66f2a8";

    fn page() -> Uuid {
        Uuid::parse_str(PAGE).expect("an id")
    }

    fn map() -> Uuid {
        Uuid::parse_str(MAP).expect("an id")
    }

    fn text(words: &str) -> AnswerPart {
        AnswerPart::Text {
            text: words.to_owned(),
        }
    }

    fn link(words: &str, kind: StepTarget, id: Uuid) -> AnswerPart {
        AnswerPart::Link {
            text: words.to_owned(),
            link: StepLink { kind, id },
        }
    }

    #[test]
    fn a_mention_of_a_visible_page_is_a_link() {
        let answer = format!("Ask [[The Pale King|page:{PAGE}]] about it.");
        assert_eq!(
            answer_parts(&answer, |_, _| true),
            vec![
                text("Ask "),
                link("The Pale King", StepTarget::Page, page()),
                text(" about it."),
            ]
        );
        assert_eq!(answer_refs(&answer), vec![(StepTarget::Page, page())]);
    }

    #[test]
    fn a_hidden_page_is_its_label_with_no_id() {
        let answer = format!("Ask [[The Pale King|page:{PAGE}]] about it.");
        let parts = answer_parts(&answer, |_, _| false);
        assert_eq!(parts, vec![text("Ask The Pale King about it.")]);
        assert_eq!(answer_plain(&parts), "Ask The Pale King about it.");
    }

    #[test]
    fn a_made_up_web_address_for_a_page_is_a_page_link() {
        // What the model wrote in the owner's screenshot.
        let answer =
            format!("For more details, see the page: [The Pale King](https://example.com/page/{PAGE})");
        assert_eq!(
            answer_parts(&answer, |_, _| true),
            vec![
                text("For more details, see the page: "),
                link("The Pale King", StepTarget::Page, page()),
            ]
        );
        assert_eq!(
            answer_parts(&answer, |_, _| false),
            vec![text("For more details, see the page: The Pale King")]
        );
        for address in [
            format!("/p/{PAGE}"),
            format!("/p/{PAGE}/the-pale-king"),
            format!("http://localhost:5173/pages/{PAGE}?tab=1"),
            format!("loreforge://page/{PAGE}"),
            format!("page:{PAGE}"),
            format!("<https://wiki.example.org/page/{PAGE}> \"The king\""),
        ] {
            assert_eq!(
                answer_refs(&format!("[King]({address})")),
                vec![(StepTarget::Page, page())],
                "{address}"
            );
        }
    }

    #[test]
    fn maps_link_too() {
        for answer in [
            format!("[The Vale](map:{MAP})"),
            format!("[[The Vale|map:{MAP}]]"),
            format!("[The Vale](https://example.com/maps/{MAP})"),
        ] {
            assert_eq!(
                answer_parts(&answer, |kind, id| kind == StepTarget::Map && id == map()),
                vec![link("The Vale", StepTarget::Map, map())],
                "{answer}"
            );
        }
    }

    #[test]
    fn other_web_links_stay_plain_text_with_their_address() {
        assert_eq!(
            answer_parts("See [the rules](https://rules.example.org/grapple).", |_, _| true),
            vec![text("See the rules (https://rules.example.org/grapple).")]
        );
        assert_eq!(
            answer_parts("[https://a.example.org](https://a.example.org)", |_, _| true),
            vec![text("https://a.example.org")]
        );
        assert_eq!(
            answer_parts("[Mail me](mailto:dm@example.org)", |_, _| true),
            vec![text("Mail me (mailto:dm@example.org)")]
        );
        // `javascript:` and other targets are not links at all: the text stays as written.
        assert_eq!(
            answer_parts("[x](javascript:alert(1))", |_, _| true),
            vec![text("[x](javascript:alert(1))")]
        );
    }

    #[test]
    fn a_mention_with_a_broken_id_is_its_label() {
        assert_eq!(
            answer_parts("Ask [[Mira Voss|page:0190a3b4-00]] now.", |_, _| true),
            vec![text("Ask Mira Voss now.")]
        );
        assert!(answer_refs("Ask [[Mira Voss|page:0190a3b4-00]] now.").is_empty());
    }

    #[test]
    fn escaped_labels_and_table_separators_are_read() {
        let answer = format!("[[The \\[Old\\] Tower\\|page:{PAGE}]]");
        assert_eq!(
            answer_parts(&answer, |_, _| true),
            vec![link("The [Old] Tower", StepTarget::Page, page())]
        );
        let answer = format!("[[A\\|B|page:{PAGE}]]");
        assert_eq!(
            answer_parts(&answer, |_, _| true),
            vec![link("A|B", StepTarget::Page, page())]
        );
    }

    #[test]
    fn ordinary_brackets_and_text_stay_as_written() {
        for answer in [
            "Roll [1d20] and add [your bonus].",
            "[[broken",
            "[label](not closed",
            "a ] b [ c",
            "Plain text with ünïcödé, emoji 🎲 and \\[escapes\\].",
            "",
        ] {
            let parts = answer_parts(answer, |_, _| true);
            assert_eq!(answer_plain(&parts), answer, "{answer}");
            assert!(parts.iter().all(|part| matches!(part, AnswerPart::Text { .. })));
        }
    }

    #[test]
    fn a_link_never_spans_lines() {
        let answer = format!("[The\nKing](https://example.com/page/{PAGE})");
        assert!(answer_refs(&answer).is_empty());
    }

    #[test]
    fn several_references_in_one_answer() {
        let answer = format!("[[A|page:{PAGE}]] and [B](map:{MAP}), then [[C|page:{PAGE}]].");
        let parts = answer_parts(&answer, |kind, _| kind == StepTarget::Page);
        assert_eq!(
            parts,
            vec![
                link("A", StepTarget::Page, page()),
                text(" and B, then "),
                link("C", StepTarget::Page, page()),
                text("."),
            ]
        );
        assert_eq!(answer_plain(&parts), "A and B, then C.");
    }

    #[test]
    fn the_view_names_its_parts() {
        let value =
            serde_json::to_value(answer_parts(&format!("Go [[A|page:{PAGE}]]"), |_, _| true)).expect("json");
        assert_eq!(
            value,
            serde_json::json!([
                {"type": "text", "text": "Go "},
                {"type": "link", "text": "A", "link": {"kind": "page", "id": PAGE}},
            ])
        );
    }

    proptest::proptest! {
        #[test]
        fn any_text_is_read_without_panic_and_hidden_ids_never_show(answer in "\\PC{0,200}") {
            let parts = answer_parts(&answer, |_, _| false);
            let plain = answer_plain(&parts);
            let only_text = parts.iter().all(|part| matches!(part, AnswerPart::Text { .. }));
            proptest::prop_assert!(only_text);
            for (_, id) in answer_refs(&answer) {
                proptest::prop_assert!(!plain.contains(&id.to_string()));
            }
        }

        #[test]
        fn a_wiki_reference_inside_any_text_is_found(before in "[a-z ]{0,20}", after in "[a-z .]{0,20}") {
            let answer = format!("{before}[[King|page:{PAGE}]]{after}");
            proptest::prop_assert_eq!(answer_refs(&answer), vec![(StepTarget::Page, page())]);
            let plain = answer_plain(&answer_parts(&answer, |_, _| false));
            proptest::prop_assert_eq!(plain, format!("{before}King{after}"));
        }
    }
}

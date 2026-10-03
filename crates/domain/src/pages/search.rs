//! Search (SPEC §7) over the pages a viewer can see: titles first, then full text with snippets.
//! The mention picker uses the title search alone. Matching happens only on visible candidates
//! (titles) or in the viewer's own full-text table (text), never on raw content (INV-8).

use serde::Serialize;
use uuid::Uuid;

use super::content::{SNIPPET_END, SNIPPET_START};
use super::tree::PageNode;
use super::{PageKind, page_visible};
use crate::audience::Audience;
use crate::viewer::Viewer;
use crate::visibility::Projected;

/// A page the search may consider.
#[derive(Debug, Clone)]
pub struct SearchCandidate {
    pub node: PageNode,
    pub universe_id: Uuid,
    pub universe_audience: Audience,
    pub summary: Option<String>,
}

/// A page whose text matched in the viewer's own full-text table, with the snippet found there.
#[derive(Debug, Clone)]
pub struct TextHitCandidate {
    pub candidate: SearchCandidate,
    /// Text around the match, matched words between [`SNIPPET_START`] and [`SNIPPET_END`].
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SearchHitView {
    pub id: Uuid,
    pub title: String,
    pub slug: String,
    pub kind: PageKind,
    pub universe_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Full-text hits only: the text around the match, on one line. Each matched word is wrapped
    /// in the private-use characters U+E000 (start) and U+E001 (end), which never occur in indexed
    /// text; show them as highlighting, and the rest as plain text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

/// Case- and accent-insensitive form used for matching ("Ä" matches "a").
fn fold(text: &str) -> String {
    deunicode::deunicode(text).to_lowercase()
}

/// Titles starting with the query come first, then titles with a word starting with it, then
/// titles containing it; ties go by title.
fn rank(title: &str, query: &str) -> Option<u8> {
    let title = fold(title);
    if title.starts_with(query) {
        Some(0)
    } else if title
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.starts_with(query))
    {
        Some(1)
    } else if title.contains(query) {
        Some(2)
    } else {
        None
    }
}

fn hit(candidate: &SearchCandidate, snippet: Option<String>) -> SearchHitView {
    SearchHitView {
        id: candidate.node.id,
        title: candidate.node.title.clone(),
        slug: candidate.node.slug.clone(),
        kind: candidate.node.kind,
        universe_id: candidate.universe_id,
        summary: candidate.summary.clone(),
        snippet,
    }
}

fn visible(viewer: &Viewer, candidate: &SearchCandidate) -> bool {
    page_visible(
        viewer,
        &candidate.universe_audience,
        &candidate.node.audience,
        candidate.node.deleted,
    )
}

fn title_hits<'a>(
    viewer: &Viewer,
    query: &str,
    candidates: &'a [SearchCandidate],
    limit: usize,
) -> Vec<&'a SearchCandidate> {
    let query = fold(query.trim());
    if query.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(u8, &SearchCandidate)> = candidates
        .iter()
        .filter(|candidate| visible(viewer, candidate))
        .filter_map(|candidate| rank(&candidate.node.title, &query).map(|rank| (rank, candidate)))
        .collect();
    hits.sort_by(|(rank_a, a), (rank_b, b)| {
        rank_a
            .cmp(rank_b)
            .then_with(|| a.node.title.to_lowercase().cmp(&b.node.title.to_lowercase()))
            .then_with(|| a.node.id.cmp(&b.node.id))
    });
    hits.into_iter()
        .take(limit)
        .map(|(_, candidate)| candidate)
        .collect()
}

/// Up to `limit` visible pages whose titles match `query` (the mention picker, `mode=titles`).
pub fn project_search(
    viewer: &Viewer,
    query: &str,
    candidates: &[SearchCandidate],
    limit: usize,
) -> Projected<Vec<SearchHitView>> {
    Projected::new(
        title_hits(viewer, query, candidates, limit)
            .into_iter()
            .map(|candidate| hit(candidate, None))
            .collect(),
    )
}

/// One line of at most a few hundred characters: the snippet as found, with whitespace collapsed.
fn clean_snippet(snippet: &str) -> Option<String> {
    let line = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
    let line: String = line.chars().take(400).collect();
    // A cut may leave a word open: close it so every start has its end.
    let opened = line.matches(SNIPPET_START).count();
    let closed = line.matches(SNIPPET_END).count();
    let mut line = line;
    for _ in closed..opened {
        line.push(SNIPPET_END);
    }
    (!line.trim().is_empty()).then_some(line)
}

/// Titles first, then full-text hits (in the order the viewer's own index ranked them) that
/// aren't already listed, up to `limit` in all (`mode=full`).
pub fn project_full_search(
    viewer: &Viewer,
    query: &str,
    candidates: &[SearchCandidate],
    text_hits: &[TextHitCandidate],
    limit: usize,
) -> Projected<Vec<SearchHitView>> {
    let mut out: Vec<SearchHitView> = title_hits(viewer, query, candidates, limit)
        .into_iter()
        .map(|candidate| hit(candidate, None))
        .collect();
    for text in text_hits {
        if out.len() >= limit {
            break;
        }
        let candidate = &text.candidate;
        if !visible(viewer, candidate) || out.iter().any(|known| known.id == candidate.node.id) {
            continue;
        }
        out.push(hit(candidate, clean_snippet(&text.snippet)));
    }
    Projected::new(out)
}

/// The most tokens a full-text query uses, and the longest token.
const MAX_TOKENS: usize = 8;
const MAX_TOKEN_CHARS: usize = 64;

/// The ways a word may be spelled in indexed text. German writes "ß" as "ss" where it isn't at hand
/// (Swiss German, many keyboards), and title search folds it that way too, so a word with either
/// spelling finds both: "strasse" finds "Straße" and the other way round. The full-text index
/// keeps "ß" (its tokenizer folds only case and diacritics), so the variants go into the query and
/// snippets keep the text as written.
fn spellings(token: &str) -> Vec<String> {
    let lower = token.to_lowercase();
    if !lower.contains('ß') && !lower.contains("ss") {
        return vec![token.to_owned()];
    }
    let with_ss = lower.replace('ß', "ss");
    let with_eszett = with_ss.replace("ss", "ß");
    let mut out: Vec<String> = Vec::new();
    for spelling in [lower, with_ss, with_eszett] {
        if !out.contains(&spelling) {
            out.push(spelling);
        }
    }
    out
}

/// The FTS5 `MATCH` expression for what a person typed: every word quoted (so nothing they type is
/// ever read as query syntax), all of them required, the last one as a prefix while it has at
/// least two characters, and a word with "ß" or "ss" in any of its [`spellings`]. `None` when
/// there is no word to look for.
pub fn match_expression(query: &str) -> Option<String> {
    let tokens: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .take(MAX_TOKENS)
        .map(|token| token.chars().take(MAX_TOKEN_CHARS).collect())
        .collect();
    let last = tokens.len().checked_sub(1)?;
    let parts: Vec<String> = tokens
        .iter()
        .enumerate()
        .map(|(index, token)| {
            let prefix = index == last && token.chars().count() >= 2;
            let phrases: Vec<String> = spellings(token)
                .iter()
                .map(|spelling| {
                    let quoted = format!("\"{}\"", spelling.replace('"', "\"\""));
                    if prefix { format!("{quoted}*") } else { quoted }
                })
                .collect();
            match phrases.as_slice() {
                [one] => one.clone(),
                _ => format!("({})", phrases.join(" OR ")),
            }
        })
        .collect();
    Some(parts.join(" AND "))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn match_expressions_quote_every_word_and_prefix_the_last() {
        assert_eq!(
            match_expression("red dragon"),
            Some(r#""red" AND "dragon"*"#.into())
        );
        assert_eq!(match_expression("  "), None);
        assert_eq!(
            match_expression("\"*^:()-+ NEAR OR AND"),
            Some(r#""NEAR" AND "OR" AND "AND"*"#.into())
        );
        assert_eq!(match_expression("a"), Some(r#""a""#.into()));
        assert_eq!(
            match_expression("Ärger über"),
            Some(r#""Ärger" AND "über"*"#.into())
        );
        let many = "w ".repeat(20) + "last";
        assert_eq!(
            match_expression(&many).unwrap().matches('"').count(),
            2 * MAX_TOKENS
        );
        let long = "x".repeat(500);
        assert!(match_expression(&long).unwrap().len() < 80);
    }

    #[test]
    fn eszett_and_ss_find_each_other() {
        assert_eq!(
            match_expression("Straße"),
            Some(r#"("straße"* OR "strasse"*)"#.into())
        );
        assert_eq!(
            match_expression("strasse alt"),
            Some(r#"("strasse" OR "straße") AND "alt"*"#.into())
        );
        // Capital ẞ, and a word mixing both spellings.
        assert_eq!(match_expression("GROẞ"), Some(r#"("groß"* OR "gross"*)"#.into()));
        assert_eq!(
            match_expression("großstrasse"),
            Some(r#"("großstrasse"* OR "grossstrasse"* OR "großstraße"*)"#.into())
        );
        // Words without either keep their spelling.
        assert_eq!(match_expression("Weg"), Some(r#""Weg"*"#.into()));
    }

    #[test]
    fn snippets_are_one_line_with_balanced_markers() {
        assert_eq!(
            clean_snippet("the \u{E000}dragon\u{E001}\n sleeps"),
            Some("the \u{E000}dragon\u{E001} sleeps".into())
        );
        let long = format!("{}\u{E000}{}", "a ".repeat(199), "b".repeat(50));
        let cleaned = clean_snippet(&long).unwrap();
        assert_eq!(
            cleaned.matches(SNIPPET_START).count(),
            cleaned.matches(SNIPPET_END).count()
        );
        assert_eq!(clean_snippet(" \n "), None);
    }
}

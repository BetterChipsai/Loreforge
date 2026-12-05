//! The golden corpus (`web/src/editor/golden.json`) holds documents built with the real editor
//! configuration, exactly as TipTap serializes them. Every one must pass the server's allowlist
//! (INV-7), or saving from the editor would fail. Regenerate the corpus with
//! `UPDATE_GOLDEN=1 npm test -- golden` inside `web/`.

use std::path::Path;

use loreforge_domain::richtext::{Profile, validate};
use serde_json::Value;

#[test]
fn everything_the_editor_emits_validates() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/src/editor/golden.json");
    let text = std::fs::read_to_string(&path).expect("the golden corpus exists");
    let corpus: serde_json::Map<String, Value> = serde_json::from_str(&text).expect("valid JSON");
    assert!(corpus.len() >= 5, "the corpus looks truncated");
    for (name, doc) in corpus {
        let canonical = validate(&doc, Profile::Full).unwrap_or_else(|err| panic!("{name}: {err}"));
        // The canonical form is what the editor loads next time; it must validate too.
        let again = validate(&canonical.to_json(), Profile::Full)
            .unwrap_or_else(|err| panic!("{name} (canonical): {err}"));
        assert_eq!(again, canonical, "{name}");
    }
}

#[test]
fn everything_the_editor_emits_renders_as_markdown() {
    use loreforge_domain::richtext::to_markdown;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/src/editor/golden.json");
    let text = std::fs::read_to_string(&path).expect("the golden corpus exists");
    let corpus: serde_json::Map<String, Value> = serde_json::from_str(&text).expect("valid JSON");
    for (name, doc) in corpus {
        let canonical = validate(&doc, Profile::Full).unwrap_or_else(|err| panic!("{name}: {err}"));
        let markdown = to_markdown(&canonical, &|_| None);
        assert!(!markdown.contains("secretBlock"), "{name}: {markdown}");
        assert_eq!(markdown, to_markdown(&canonical, &|_| None), "{name}");
    }
}

/// What the editor emits survives the Markdown form: write it, read it back, write it again and
/// get the same text; and handing the text back to a merge gives the document unchanged.
#[test]
fn everything_the_editor_emits_round_trips_through_markdown() {
    use loreforge_domain::pages::{doc_widening, merge_preserving};
    use loreforge_domain::richtext::{
        MarkdownOptions, NameLookup, ParseOptions, parse_markdown, to_markdown, to_markdown_with,
    };

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/src/editor/golden.json");
    let text = std::fs::read_to_string(&path).expect("the golden corpus exists");
    let corpus: serde_json::Map<String, Value> = serde_json::from_str(&text).expect("valid JSON");
    let names = |_: uuid::Uuid| None;
    let lookup = |name: &str| match uuid::Uuid::parse_str(name) {
        Ok(id) => NameLookup::One(id),
        Err(_) => NameLookup::Unknown,
    };
    let options = ParseOptions {
        profile: Profile::Full,
        audience_names: &lookup,
    };
    for (name, doc) in corpus {
        let canonical = validate(&doc, Profile::Full).unwrap_or_else(|err| panic!("{name}: {err}"));
        let markdown = to_markdown(&canonical, &names);
        let parsed =
            parse_markdown(&markdown, &options).unwrap_or_else(|err| panic!("{name}: {err}\n{markdown}"));
        assert_eq!(to_markdown(&parsed.doc, &names), markdown, "{name}");

        let with_ids = to_markdown_with(&canonical, &names, &MarkdownOptions { secret_ids: true });
        let parsed =
            parse_markdown(&with_ids, &options).unwrap_or_else(|err| panic!("{name}: {err}\n{with_ids}"));
        let merged = merge_preserving(&canonical, parsed.doc, &parsed.secret_ids);
        assert_eq!(merged, canonical, "{name}");
        assert!(doc_widening(Some(&canonical), &merged, &[]).is_ok(), "{name}");
    }
}

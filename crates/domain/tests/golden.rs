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

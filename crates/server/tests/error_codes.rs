//! Error codes are a contract with the web client, which localizes by code. `ERROR_CODES` must list
//! exactly the codes the server can send, so a new code can't ship without a translation (the web
//! test `errors.test.ts` checks the published enum against the locale files).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use loreforge_domain::accounts::AccountInputError;
use loreforge_domain::fields::FieldError;
use loreforge_domain::maps::MapInputError;
use loreforge_domain::pages::ContentInputError;
use loreforge_domain::relations::RelationError;
use loreforge_domain::richtext::RichTextError;
use loreforge_domain::suggestions::SuggestionInputError;
use loreforge_server::http::error::ERROR_CODES;
use loreforge_server::{maps, openapi};

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("readable source directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The first string literal passed to each `ApiError`/`Self` constructor that takes a code.
fn codes_in_source() -> BTreeSet<String> {
    let mut files = Vec::new();
    rust_sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
    let mut codes = BTreeSet::new();
    for file in files {
        let text = fs::read_to_string(&file).expect("readable source file");
        for owner in ["ApiError::", "Self::"] {
            for constructor in ["new(", "conflict(", "bad_request(", "invalid_field("] {
                let needle = format!("{owner}{constructor}");
                for (start, _) in text.match_indices(&needle) {
                    let rest = &text[start + needle.len()..];
                    let call = &rest[..rest.find(')').unwrap_or(rest.len())];
                    if let Some(open) = call.find('"') {
                        let literal = &call[open + 1..];
                        let code = &literal[..literal.find('"').expect("closed string literal")];
                        codes.insert(code.to_owned());
                    }
                }
            }
        }
    }
    codes
}

#[test]
fn the_published_codes_are_exactly_the_ones_in_use() {
    let mut used = codes_in_source();
    for input in [
        AccountInputError::InvalidUsername,
        AccountInputError::InvalidDisplayName,
        AccountInputError::InvalidPassword,
    ] {
        used.insert(input.code().to_owned());
    }
    for input in ContentInputError::ALL {
        used.insert(input.code().to_owned());
    }
    used.extend(RichTextError::CODES.iter().map(|code| (*code).to_owned()));
    used.extend(FieldError::ALL.iter().map(|error| error.code().to_owned()));
    used.extend(RelationError::ALL.iter().map(|error| error.code().to_owned()));
    used.extend(MapInputError::ALL.iter().map(|error| error.code().to_owned()));
    used.extend(
        SuggestionInputError::ALL
            .iter()
            .map(|error| error.code().to_owned()),
    );
    // A failed map image carries its code too, and the web localizes it the same way.
    used.extend(maps::FAILURE_CODES.iter().map(|code| (*code).to_owned()));
    let listed: BTreeSet<String> = ERROR_CODES.iter().map(|code| (*code).to_owned()).collect();
    assert_eq!(
        listed, used,
        "ERROR_CODES (src/http/error.rs) must list exactly the error codes the server sends"
    );
    assert_eq!(listed.len(), ERROR_CODES.len(), "ERROR_CODES has duplicates");
}

#[test]
fn the_openapi_document_publishes_the_codes() {
    let document = serde_json::to_value(openapi::document()).expect("serializable document");
    let published = &document["components"]["schemas"]["ErrorBody"]["properties"]["code"]["enum"];
    let published: Vec<&str> = published
        .as_array()
        .expect("ErrorBody.code is an enum")
        .iter()
        .map(|code| code.as_str().expect("string code"))
        .collect();
    assert_eq!(published, ERROR_CODES);
}

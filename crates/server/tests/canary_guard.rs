//! Fail-closed guard until the leak canary (SPEC §11) covers content endpoints.
//!
//! Every GET operation in the OpenAPI document must be listed here as non-content (its reply type is
//! in `NON_CONTENT_TYPES`) or be covered by the leak-canary suite. Adding a GET endpoint therefore
//! fails CI until someone decides which it is.

#![allow(clippy::unwrap_used)]

use loreforge_domain::visibility::NON_CONTENT_TYPES;
use loreforge_server::openapi;

/// GET operations whose successful reply is a non-content type.
const NON_CONTENT_OPERATIONS: &[&str] = &["getHealth"];

/// GET operations covered by the leak-canary suite (arrives with the first content endpoints).
const CANARY_COVERED_OPERATIONS: &[&str] = &[];

#[test]
fn every_get_operation_is_classified() {
    let document = serde_json::to_value(openapi::document()).unwrap();
    let paths = document["paths"].as_object().unwrap();
    let mut unclassified = Vec::new();
    for (path, item) in paths {
        if let Some(get) = item.get("get") {
            let id = get["operationId"].as_str().unwrap_or(path);
            if !NON_CONTENT_OPERATIONS.contains(&id) && !CANARY_COVERED_OPERATIONS.contains(&id) {
                unclassified.push(format!("{id} ({path})"));
            }
        }
    }
    assert!(
        unclassified.is_empty(),
        "GET operations not covered by the leak canary or listed as non-content: {unclassified:?}"
    );
}

#[test]
fn non_content_types_are_pinned() {
    assert_eq!(NON_CONTENT_TYPES, &["HealthView", "ErrorEnvelope"]);
}

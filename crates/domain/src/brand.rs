//! The product name lives in `brand.json` at the repository root so renaming is a one-line change
//! (SPEC header). The frontend imports the same file.
//!
//! Only human-facing naming belongs here. Storage identifiers (database file name, cookie names)
//! are fixed constants elsewhere: renaming the product must never orphan existing data.

use std::sync::LazyLock;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Brand {
    /// Human-facing product name, e.g. "Loreforge".
    pub product_name: String,
}

static BRAND: LazyLock<Brand> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../../brand.json")).expect("brand.json is valid"));

pub fn brand() -> &'static Brand {
    &BRAND
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brand_json_parses() {
        assert!(!brand().product_name.trim().is_empty());
    }
}

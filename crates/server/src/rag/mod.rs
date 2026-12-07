//! Sourcebooks (feature `rag`): a DM-only gateway to the RAG service at `RAG_URL`
//! (`modules/dnd-rag/contract/README.md`). Browsers never reach the service: the DM's requests come
//! here, are authorized and validated, and only views converted field by field go back.

pub mod client;
pub mod config;
pub mod ids;
pub mod input;
pub mod installer;
pub mod module;
pub mod reply;
pub mod routes;
pub mod upstream;

pub use client::Gateway;

/// The version of the service contract this gateway speaks: "Service contract v1" in
/// `modules/dnd-rag/contract/README.md`.
///
/// An in-app update replaces only Loreforge's binary, never the Sourcebooks service, so a release
/// whose contract differs from an install's needs the service rebuilt and is installed as an image
/// (`imageRequired.rag`, ADR-142). Bump it, with the README's heading, for any change the running
/// service and gateway must both have: an endpoint, parameter or field the gateway sends or reads
/// that is added, changed or removed, or a changed meaning. Fields the gateway ignores (unknown
/// keys) don't count.
pub const CONTRACT_VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    #[test]
    fn the_contract_version_is_the_contract_readme_s() {
        let readme = include_str!("../../../../modules/dnd-rag/contract/README.md");
        let heading = readme.lines().next().unwrap_or_default();
        assert!(
            heading.starts_with(&format!("# Service contract v{} ", super::CONTRACT_VERSION)),
            "{heading}"
        );
    }
}

//! Sourcebooks (feature `rag`): a DM-only gateway to the RAG service at `RAG_URL`
//! (`modules/dnd-rag/contract/README.md`). Browsers never reach the service: the DM's requests come
//! here, are authorized and validated, and only views converted field by field go back.

pub mod client;
pub mod config;
pub mod ids;
pub mod input;
pub mod module;
pub mod reply;
pub mod routes;
pub mod upstream;

pub use client::Gateway;

/// The version of the service contract this gateway speaks: "Service contract v2" in
/// `modules/dnd-rag/contract/README.md`.
///
/// Loreforge and the service are updated one after the other, so for a while each may speak
/// another version. The service names its version with every answer ([`CONTRACT_HEADER`]); while it
/// isn't this one, the gateway uses nothing of the answer and Sourcebooks pauses. Bump it, with the
/// README's heading and the service's `src/api/contract.py`, for any change the running service and
/// gateway must both have: an endpoint, parameter or field the gateway sends or reads that is
/// added, changed or removed, or a changed meaning. Fields the gateway ignores (unknown keys) don't
/// count.
pub const CONTRACT_VERSION: u32 = 2;

/// The header that carries the service's contract version.
pub const CONTRACT_HEADER: &str = "x-sourcebooks-contract";
/// The version an answer without the header has: the header came with version 2.
pub const CONTRACT_WITHOUT_HEADER: u32 = 2;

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

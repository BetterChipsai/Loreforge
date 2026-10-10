//! Sourcebooks (feature `rag`): a DM-only gateway to the RAG service at `RAG_URL`
//! (`modules/dnd-rag/contract/README.md`). Browsers never reach the service: the DM's requests come
//! here, are authorized and validated, and only views converted field by field go back.

pub mod client;
pub mod config;
pub mod ids;
pub mod reply;
pub mod routes;
pub mod upstream;

pub use client::Gateway;

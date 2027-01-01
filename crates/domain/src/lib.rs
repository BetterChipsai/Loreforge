//! Pure domain logic for Loreforge.
//!
//! Everything that decides what a viewer may see lives here (SPEC §4). The crate has no I/O:
//! no HTTP, no database, no async runtime. The server feeds it rows and sends out only what the
//! projection layer returns.

pub mod accounts;
pub mod admin;
pub mod agents;
pub mod assets;
pub mod assistant;
pub mod audience;
pub mod audience_change;
pub mod brand;
pub mod chat;
pub mod dates;
pub mod fields;
pub mod gated;
pub mod graph;
pub mod home;
pub mod kinds;
pub mod labels;
pub mod local_models;
pub mod maps;
pub mod module_install;
pub mod oauth;
pub mod pages;
pub mod plot_holes;
pub mod policy;
#[cfg(feature = "rag")]
pub mod rag;
#[cfg(feature = "rag")]
pub mod rag_text;
pub mod recorder;
pub mod relations;
pub mod richtext;
pub mod sheets;
pub mod suggestions;
pub mod transcripts;
pub mod universes;
pub mod viewer;
pub mod views;
pub mod visibility;

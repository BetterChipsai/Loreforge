//! SQLx repositories. Reads take any executor; writes take `&mut SqliteConnection` so they run on
//! the single writer inside a caller-controlled transaction (ADR-012).

pub mod admin;
pub mod api_tokens;
pub mod assets;
pub mod assistant_local;
pub mod audience;
pub mod chat;
pub mod derived;
pub mod home;
pub mod invites;
pub mod maps;
pub mod modules;
pub mod oauth;
pub mod pages;
pub mod plot_holes;
pub mod recovery_keys;
pub mod relations;
pub mod resets;
pub mod revisions;
pub mod sessions;
pub mod tags;
pub mod transcripts;
pub mod universes;
pub mod users;

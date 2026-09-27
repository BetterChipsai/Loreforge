//! Pure domain logic for Loreforge.
//!
//! Everything that decides what a viewer may see lives here (SPEC §4). The crate has no I/O:
//! no HTTP, no database, no async runtime. The server feeds it rows and sends out only what the
//! projection layer returns.

pub mod accounts;
pub mod audience;
pub mod brand;
pub mod pages;
pub mod policy;
pub mod richtext;
pub mod universes;
pub mod viewer;
pub mod views;
pub mod visibility;

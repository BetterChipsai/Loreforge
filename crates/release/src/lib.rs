//! Loreforge's signed releases (ADR-140), read the same way by everything that has to trust one:
//! the server before it installs an update, the module manager, and the release tooling (`xtask`).
//!
//! - [`keys`]: the release keys compiled in, and the trust roots a check starts from.
//! - [`signature`]: minisign signatures in the one form installs accept, and the trust set that key
//!   endorsements add to.
//! - [`manifest`]: the signed release manifest, `loreforge-release.json`.
//! - [`modules`]: the modules a release brings, as the manifest lists them (ADR-163).
//!
//! What only the server decides (whether a verified release can replace the binary that runs) stays
//! in `loreforge_server::update::manifest`.

pub mod keys;
pub mod manifest;
pub mod modules;
pub mod signature;

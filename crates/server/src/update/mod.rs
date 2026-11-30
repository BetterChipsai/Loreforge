//! In-app updates: a DM checks GitHub for a newer release and confirms its install; the binary is
//! downloaded into the data volume, tested on a copy of the database, and started with an automatic
//! rollback (ADR-139 to ADR-142).
//!
//! - [`keys`]: the release keys compiled into this binary (ADR-140).
//! - [`manifest`]: the signed release manifest, its trust chain, and whether a release can be
//!   installed here (ADR-140).
//! - [`layout`]: `DATA_DIR/updates`, its names, and how an installed release is checked (ADR-141).
//! - [`launch_state`]: `updates/launch.json`, the launcher's frozen state (ADR-141).
//! - [`launcher`]: which binary runs a command, and the file operations that get there (ADR-141).
//! - [`start`]: the launcher at work, first thing in `main`: it decides, then execs (ADR-141).
//! - [`trial`]: a new version's first start (watchdog, self-check, confirm), and the tidying of
//!   `updates/` at every server start (ADR-141).
//! - [`preflight`]: a release's check of a copy of the database before it is started (ADR-141).
//! - [`command_lock`]: `DATA_DIR/.cli.lock`, which keeps commands that have the database open and a
//!   rollback apart (ADR-141).
//! - [`status`]: `updates/status.json`, what the server remembers for DMs.

pub mod command_lock;
pub mod keys;
pub mod launch_state;
pub mod launcher;
pub mod layout;
pub mod manifest;
pub mod preflight;
pub mod start;
pub mod status;
pub mod trial;

#[cfg(test)]
pub(crate) mod test_support;

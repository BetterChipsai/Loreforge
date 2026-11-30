//! In-app updates: a DM checks GitHub for a newer release and confirms its install; the binary is
//! downloaded into the data volume, tested on a copy of the database, and started with an automatic
//! rollback (ADR-139 to ADR-142).
//!
//! - [`keys`]: the release keys compiled into this binary (ADR-140).
//! - [`manifest`]: the signed release manifest, its trust chain, and whether a release can be
//!   installed here (ADR-140).

pub mod keys;
pub mod manifest;

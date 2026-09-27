//! SQLx repositories. Reads take any executor; writes take `&mut SqliteConnection` so they run on
//! the single writer inside a caller-controlled transaction (ADR-012).

pub mod invites;
pub mod resets;
pub mod sessions;
pub mod users;

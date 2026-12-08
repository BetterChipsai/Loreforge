//! Authentication (SPEC §3, §11): passwords, sessions, one-time tokens, DM recovery keys and rate
//! limits.

pub mod extract;
pub mod limits;
pub mod password;
pub mod recovery;
pub mod session;
pub mod tokens;

pub use extract::{AuthSession, RequireDm};

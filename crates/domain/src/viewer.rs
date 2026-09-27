//! The viewer a response is projected for (SPEC §4). Resolved once per request by the server from
//! the session (and, from M3, the DM's `X-View-As` header).

use uuid::Uuid;

use crate::accounts::{NotPermitted, Role};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewer {
    pub user_id: Uuid,
    pub role: Role,
}

impl Viewer {
    pub const fn new(user_id: Uuid, role: Role) -> Self {
        Self { user_id, role }
    }

    pub const fn is_dm(&self) -> bool {
        matches!(self.role, Role::Dm)
    }

    pub const fn require_dm(&self) -> Result<(), NotPermitted> {
        if self.is_dm() { Ok(()) } else { Err(NotPermitted) }
    }
}

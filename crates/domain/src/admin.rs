//! Instance administration (SPEC §10 admin → settings, backup/export; §12 M8): DM only.
//!
//! Backups and the full export are files that hold the whole campaign, so a handler can only send
//! one with an [`AdminGrant`], which only a DM's own session gets (never a player, never a DM
//! viewing as one). The instance information is a projected view like any other.

use serde::{Deserialize, Serialize};

use crate::accounts::NotPermitted;
use crate::viewer::Viewer;
use crate::visibility::Projected;

/// Proof that the viewer may see and download everything the instance holds.
#[derive(Debug)]
pub struct AdminGrant {
    _private: (),
}

/// Issues an [`AdminGrant`] to a DM. The server resolves a DM viewing as a player to that player,
/// so view-as never gets one.
pub fn authorize_admin(viewer: &Viewer) -> Result<AdminGrant, NotPermitted> {
    viewer.require_dm().map(|()| AdminGrant { _private: () })
}

/// Read-only facts about the running instance, for the DM's settings screen. Settings come from
/// the environment, so the screen shows them and says where to change them (ADR-130).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct InstanceView {
    /// The server version.
    pub version: String,
    /// `PUBLIC_URL`: where people open the wiki.
    pub public_url: String,
    /// Whether `PUBLIC_URL` uses https (secure cookies and HSTS depend on it).
    pub tls: bool,
    /// `DATA_DIR`, as the server sees it.
    pub data_dir: String,
    /// `MAX_UPLOAD_MB`.
    pub max_upload_mb: u64,
    /// `MAX_MAP_UPLOAD_MB`.
    pub max_map_upload_mb: u64,
    /// `SESSION_TTL_DAYS`.
    pub session_ttl_days: u64,
    /// How many proxies `TRUSTED_PROXIES` names.
    pub trusted_proxies: usize,
    pub storage: StorageView,
    pub counts: InstanceCounts,
}

/// Disk space the instance uses, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct StorageView {
    /// The database with its write-ahead log.
    pub database_bytes: u64,
    /// Uploaded images and their derivatives.
    pub assets_bytes: u64,
    /// Map images, tiles and uploads waiting to be processed.
    pub maps_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct InstanceCounts {
    pub dms: u64,
    pub players: u64,
    /// Deactivated accounts.
    pub deactivated: u64,
    pub universes: u64,
    /// Pages outside the trash.
    pub pages: u64,
    pub maps: u64,
    pub assets: u64,
}

/// The settings screen's view. Taking the grant keeps it DM-only.
pub fn project_instance(_grant: &AdminGrant, info: InstanceView) -> Projected<InstanceView> {
    Projected::new(info)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::accounts::Role;

    #[test]
    fn only_dms_get_a_grant() {
        assert!(authorize_admin(&Viewer::new(Uuid::nil(), Role::Dm)).is_ok());
        assert_eq!(
            authorize_admin(&Viewer::new(Uuid::nil(), Role::Player)).err(),
            Some(NotPermitted)
        );
    }
}

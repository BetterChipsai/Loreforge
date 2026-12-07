//! Instance administration (SPEC §10 admin → settings, backup/export; §12 M8): DM only.
//!
//! Backups and the full export are files that hold the whole campaign, so a handler can only send
//! one with an [`AdminGrant`], which only a DM's own session gets (never a player, never a DM
//! viewing as one). The instance information and the update status are projected views like any
//! other.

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
    /// `UPDATE_CHECK`: whether and when the server asks GitHub for a newer release (ADR-139).
    pub update_check: UpdateCheckMode,
    /// Which model answers the Assistant now: this server's, the Claude API (ADR-155), or none.
    pub assistant_provider: crate::assistant::AssistantProvider,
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

/// `UPDATE_CHECK`: whether and when the server asks GitHub for a newer release (ADR-139).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum UpdateCheckMode {
    /// Never: the server makes no connection for updates at all.
    Off,
    /// Only when a DM chooses "Check for updates" (the default).
    #[default]
    Manual,
    /// Also once a day by itself, so DMs see a new release without asking.
    Daily,
}

impl UpdateCheckMode {
    /// The value as `UPDATE_CHECK` takes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Manual => "manual",
            Self::Daily => "daily",
        }
    }

    /// `UPDATE_CHECK` as written: `off`, `manual` or `daily`, nothing else.
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Off, Self::Manual, Self::Daily]
            .into_iter()
            .find(|mode| mode.as_str() == value)
    }
}

/// The build of Loreforge that runs: without or with the Sourcebooks module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum UpdateVariant {
    Base,
    Rag,
}

/// Updates for the DM (ADR-139): the version that runs, whether an update could be installed here,
/// the last check of GitHub and what it found, and how the last update ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatusView {
    /// The version that runs.
    pub current_version: String,
    pub variant: UpdateVariant,
    /// `UPDATE_CHECK`.
    pub checks: UpdateCheckMode,
    pub install: UpdateInstallView,
    /// The last check of GitHub, by a DM or the daily check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check: Option<UpdateLastCheckView>,
    /// A newer release that the last successful check found and verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available: Option<UpdateAvailableView>,
    /// The install running now, until the server restarts into the new version or the install
    /// stops.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<UpdateJobView>,
    /// How the last update ended, until the next one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<UpdateResultView>,
}

/// An install in progress (ADR-141).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdateJobView {
    /// The version being installed.
    pub version: String,
    pub step: UpdateJobStep,
    /// While downloading: the bytes received so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_bytes: Option<u64>,
    /// While downloading: the size of the download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    /// Unix ms.
    pub started_at: i64,
}

/// What an install is doing, in the order it does it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum UpdateJobStep {
    /// Asking GitHub again whether the release is still the latest, and checking its signature
    /// and the free space.
    Check,
    /// Downloading the release's binary.
    Download,
    /// Unpacking the binary and checking it against the signed release.
    Verify,
    /// The new version opens a copy of the database and reads every page and map.
    Test,
    /// Making a backup of the whole instance.
    Backup,
    /// Waiting for map images that are being processed.
    Settle,
    /// Waiting for requests to finish, keeping a copy of the database for a rollback, and
    /// restarting into the new version.
    Restart,
}

/// Whether this server can install an update at all, and if not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdateInstallView {
    pub supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<UpdateInstallReason>,
}

/// Why this server can't install updates in the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum UpdateInstallReason {
    /// No release is built for this platform (only Linux on x86-64 and ARM64, as in the image).
    Platform,
    /// `UPDATE_CHECK=off`: an install asks GitHub too, so none is made.
    ChecksOff,
    /// This build trusts no release key, so no release can be verified.
    NoKey,
    /// `DATA_DIR` is mounted so that it can't hold programs (`noexec`).
    Noexec,
}

/// When GitHub was last asked, and what came of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdateLastCheckView {
    /// Unix ms.
    pub at: i64,
    pub outcome: UpdateCheckOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum UpdateCheckOutcome {
    /// No newer release (or none published yet).
    UpToDate,
    /// A newer release was found and its signature verified.
    Available,
    /// GitHub couldn't be reached, or answered with an error.
    Unavailable,
    /// GitHub refused: too many requests from this address.
    RateLimited,
    /// A newer release was found, but its signed manifest is missing or doesn't verify, so it is
    /// not offered.
    Unverified,
}

/// A newer release, as its signed manifest describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdateAvailableView {
    pub version: String,
    /// Unix ms. Absent when the release's manifest is of a format only a newer image reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<i64>,
    /// Plain text from the signed manifest (line breaks and tabs only), never from GitHub's
    /// release page.
    pub notes: String,
    /// The release's page on GitHub.
    pub release_url: String,
    /// The free space in `DATA_DIR` an install needs, in bytes: the download, the binary, copies
    /// of the database for the test and the rollback, and the backup made first.
    pub required_free_bytes: u64,
    /// The free space in `DATA_DIR` now, when it can be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    /// Why this release can't be installed in the app, if it can't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<UpdateBlocker>,
    /// With `blockedBy: image`, the release's own explanation of what changed, when it gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_reason: Option<String>,
}

/// Why a newer release can't be installed in the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum UpdateBlocker {
    /// It needs a new image: pull it instead.
    Image,
    /// It is built for another runtime image.
    Runtime,
    /// It needs a newer launcher, which comes with a newer image.
    Launcher,
    /// It speaks another version of the Sourcebooks service's contract.
    Sourcebooks,
    /// It has no binary for this platform and build.
    Platform,
}

/// How the last update ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdateResultView {
    pub kind: UpdateResultKind,
    /// The version the update started from; absent when that isn't known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The version it installed, or tried to.
    pub to: String,
    /// Unix ms.
    pub at: i64,
    /// Why it was rolled back or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum UpdateResultKind {
    /// The new version started, checked itself and runs.
    Updated,
    /// The new version didn't start, and the version before it came back by itself.
    RolledBack,
    /// The install stopped before the new version was started; nothing changed.
    Failed,
}

/// The update status for the DM's Updates page. Taking the grant keeps it DM-only.
pub fn project_updates(_grant: &AdminGrant, view: UpdateStatusView) -> Projected<UpdateStatusView> {
    Projected::new(view)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::accounts::Role;

    #[test]
    fn update_check_modes_parse_only_as_written() {
        for mode in [
            UpdateCheckMode::Off,
            UpdateCheckMode::Manual,
            UpdateCheckMode::Daily,
        ] {
            assert_eq!(UpdateCheckMode::parse(mode.as_str()), Some(mode));
            assert_eq!(
                serde_json::to_value(mode).ok(),
                Some(serde_json::Value::from(mode.as_str()))
            );
        }
        for bad in ["", "Off", "DAILY", " manual", "weekly", "on", "true"] {
            assert_eq!(UpdateCheckMode::parse(bad), None, "{bad:?}");
        }
        assert_eq!(UpdateCheckMode::default(), UpdateCheckMode::Manual);
    }

    #[test]
    fn only_dms_get_a_grant() {
        assert!(authorize_admin(&Viewer::new(Uuid::nil(), Role::Dm)).is_ok());
        assert_eq!(
            authorize_admin(&Viewer::new(Uuid::nil(), Role::Player)).err(),
            Some(NotPermitted)
        );
    }
}

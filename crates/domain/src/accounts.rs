//! Accounts: roles, credentials rules and the account views (SPEC §3).
//!
//! Account data is not world content, but it still leaves the server only through projectors here:
//! a user sees their own account, and only DMs see the account list, invites and reset links.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::viewer::Viewer;
use crate::visibility::Projected;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum Role {
    Dm,
    Player,
}

impl Role {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dm => "dm",
            Self::Player => "player",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "dm" => Some(Self::Dm),
            "player" => Some(Self::Player),
            _ => None,
        }
    }
}

/// Why an account input was rejected. Each variant maps to a stable error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AccountInputError {
    #[error("usernames are 3–32 characters: letters a–z, digits, '.', '_' or '-'")]
    InvalidUsername,
    #[error("display names are 1–64 characters")]
    InvalidDisplayName,
    #[error("passwords are 10–256 characters")]
    InvalidPassword,
}

impl AccountInputError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidUsername => "invalid_username",
            Self::InvalidDisplayName => "invalid_display_name",
            Self::InvalidPassword => "invalid_password",
        }
    }

    pub const fn field(self) -> &'static str {
        match self {
            Self::InvalidUsername => "username",
            Self::InvalidDisplayName => "displayName",
            Self::InvalidPassword => "password",
        }
    }
}

/// A validated, normalized (lowercase ASCII) username (ADR-035).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Username(String);

impl Username {
    pub fn parse(raw: &str) -> Result<Self, AccountInputError> {
        let value = raw.trim().to_ascii_lowercase();
        let valid_chars = value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'));
        if (3..=32).contains(&value.len()) && valid_chars {
            Ok(Self(value))
        } else {
            Err(AccountInputError::InvalidUsername)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

/// A validated display name: trimmed, 1–64 characters, no control characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayName(String);

impl DisplayName {
    pub fn parse(raw: &str) -> Result<Self, AccountInputError> {
        let value: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let length = value.chars().count();
        if (1..=64).contains(&length) && !value.chars().any(char::is_control) {
            Ok(Self(value))
        } else {
            Err(AccountInputError::InvalidDisplayName)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

/// Password policy: 10–256 characters (NIST 800-63B style: length, not composition rules).
pub fn validate_password(password: &str) -> Result<(), AccountInputError> {
    if (10..=256).contains(&password.chars().count()) {
        Ok(())
    } else {
        Err(AccountInputError::InvalidPassword)
    }
}

/// A user row as loaded by the server.
#[derive(Debug, Clone)]
pub struct UserRecord {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub active: bool,
    pub created_at: OffsetDateTime,
    pub last_seen_at: Option<OffsetDateTime>,
}

/// The signed-in user's own account.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MeView {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: Role,
}

/// A user as shown in DM account management.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UserAdminView {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub active: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_seen_at: Option<OffsetDateTime>,
}

/// An open invite as shown to DMs. The token itself is only ever returned once, at creation.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct InviteView {
    pub id: Uuid,
    pub preset_display_name: Option<String>,
    pub created_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

/// A freshly created invite with its one-time link.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreatedInviteView {
    pub invite: InviteView,
    pub url: String,
}

/// What the holder of an invite link may learn before registering.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct InviteInfoView {
    pub preset_display_name: Option<String>,
}

/// A one-time password-reset link created by a DM.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ResetLinkView {
    pub url: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

/// What the holder of a reset link may learn before choosing a new password.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ResetInfoView {
    pub username: String,
}

/// A new recovery key, shown once to the DM it belongs to (ADR-157).
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecoveryKeyView {
    /// Six groups of five characters, e.g. `7QX2M-0B4KD-…`. It is never shown again.
    pub recovery_key: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Whether the signed-in DM has a recovery key, and since when (ADR-157).
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecoveryKeyStatusView {
    /// When the current key was made; absent when the account has none.
    #[serde(with = "time::serde::rfc3339::option")]
    pub created_at: Option<OffsetDateTime>,
}

/// Signed in, with a new recovery key to save: after first-run setup, and after a DM used their
/// key, which replaces it (ADR-157).
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SignedInWithKeyView {
    pub account: MeView,
    /// The account's new recovery key. It is never shown again.
    pub recovery_key: String,
}

/// Returned when a viewer may not see an account-management view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotPermitted;

/// The viewer's own account. Only ever built from the session's own user.
pub fn project_me(viewer: &Viewer, user: &UserRecord) -> Result<Projected<MeView>, NotPermitted> {
    if viewer.user_id != user.id {
        return Err(NotPermitted);
    }
    Ok(Projected::new(MeView {
        id: user.id,
        username: user.username.clone(),
        display_name: user.display_name.clone(),
        role: user.role,
    }))
}

fn admin_view(user: &UserRecord) -> UserAdminView {
    UserAdminView {
        id: user.id,
        username: user.username.clone(),
        display_name: user.display_name.clone(),
        role: user.role,
        active: user.active,
        created_at: user.created_at,
        last_seen_at: user.last_seen_at,
    }
}

pub fn project_users_for_dm(
    viewer: &Viewer,
    users: &[UserRecord],
) -> Result<Projected<Vec<UserAdminView>>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(users.iter().map(admin_view).collect()))
}

pub fn project_user_for_dm(
    viewer: &Viewer,
    user: &UserRecord,
) -> Result<Projected<UserAdminView>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(admin_view(user)))
}

pub fn project_invites_for_dm(
    viewer: &Viewer,
    invites: Vec<InviteView>,
) -> Result<Projected<Vec<InviteView>>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(invites))
}

pub fn project_created_invite(
    viewer: &Viewer,
    created: CreatedInviteView,
) -> Result<Projected<CreatedInviteView>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(created))
}

pub fn project_reset_link(
    viewer: &Viewer,
    link: ResetLinkView,
) -> Result<Projected<ResetLinkView>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(link))
}

/// A DM's own new recovery key. Only for the DM it belongs to.
pub fn project_recovery_key(
    viewer: &Viewer,
    owner: Uuid,
    key: RecoveryKeyView,
) -> Result<Projected<RecoveryKeyView>, NotPermitted> {
    viewer.require_dm()?;
    if viewer.user_id != owner {
        return Err(NotPermitted);
    }
    Ok(Projected::new(key))
}

/// Whether a DM has a recovery key. Only for the DM it belongs to.
pub fn project_recovery_key_status(
    viewer: &Viewer,
    owner: Uuid,
    created_at: Option<OffsetDateTime>,
) -> Result<Projected<RecoveryKeyStatusView>, NotPermitted> {
    viewer.require_dm()?;
    if viewer.user_id != owner {
        return Err(NotPermitted);
    }
    Ok(Projected::new(RecoveryKeyStatusView { created_at }))
}

/// The viewer's own account with their new recovery key, right after signing in as a DM.
pub fn project_signed_in_with_key(
    viewer: &Viewer,
    user: &UserRecord,
    recovery_key: String,
) -> Result<Projected<SignedInWithKeyView>, NotPermitted> {
    viewer.require_dm()?;
    let account = project_me(viewer, user)?.into_inner();
    Ok(Projected::new(SignedInWithKeyView {
        account,
        recovery_key,
    }))
}

/// For the holder of a valid invite token (proven by the server before calling this).
pub fn project_invite_info(preset_display_name: Option<String>) -> Projected<InviteInfoView> {
    Projected::new(InviteInfoView { preset_display_name })
}

/// For the holder of a valid reset token (proven by the server before calling this).
pub fn project_reset_info(username: String) -> Projected<ResetInfoView> {
    Projected::new(ResetInfoView { username })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames_are_normalized_ascii() {
        assert_eq!(Username::parse("  Mira_7 ").expect("valid").as_str(), "mira_7");
        assert_eq!(Username::parse("a.b-c").expect("valid").as_str(), "a.b-c");
        for bad in [
            "ab",
            "has space",
            "ümlaut",
            "x".repeat(33).as_str(),
            "semi;colon",
            "",
        ] {
            assert_eq!(
                Username::parse(bad),
                Err(AccountInputError::InvalidUsername),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn display_names_collapse_whitespace() {
        assert_eq!(
            DisplayName::parse("  Mira   the  Bold ").expect("valid").as_str(),
            "Mira the Bold"
        );
        assert_eq!(DisplayName::parse("Jörg").expect("valid").as_str(), "Jörg");
        assert!(DisplayName::parse("   ").is_err());
        assert!(DisplayName::parse(&"x".repeat(65)).is_err());
    }

    #[test]
    fn password_length_is_checked_in_characters() {
        assert!(validate_password("short").is_err());
        assert!(validate_password("ten chars!").is_ok());
        assert!(validate_password("äöüäöüäöüä").is_ok());
        assert!(validate_password(&"x".repeat(257)).is_err());
    }

    fn user(role: Role) -> UserRecord {
        UserRecord {
            id: Uuid::now_v7(),
            username: "someone".into(),
            display_name: "Someone".into(),
            role,
            active: true,
            created_at: OffsetDateTime::UNIX_EPOCH,
            last_seen_at: None,
        }
    }

    #[test]
    fn only_dms_get_admin_views() {
        let dm = user(Role::Dm);
        let player = user(Role::Player);
        let dm_viewer = Viewer::new(dm.id, Role::Dm);
        let player_viewer = Viewer::new(player.id, Role::Player);
        assert!(project_users_for_dm(&dm_viewer, std::slice::from_ref(&player)).is_ok());
        assert!(project_users_for_dm(&player_viewer, std::slice::from_ref(&dm)).is_err());
        assert!(project_me(&player_viewer, &player).is_ok());
        assert!(project_me(&player_viewer, &dm).is_err());
    }

    #[test]
    fn recovery_keys_reach_only_their_own_dm() {
        let dm = user(Role::Dm);
        let other_dm = user(Role::Dm);
        let player = user(Role::Player);
        let dm_viewer = Viewer::new(dm.id, Role::Dm);
        let other_viewer = Viewer::new(other_dm.id, Role::Dm);
        let player_viewer = Viewer::new(player.id, Role::Player);
        let key = || RecoveryKeyView {
            recovery_key: "KEY".into(),
            created_at: OffsetDateTime::UNIX_EPOCH,
        };

        assert!(project_recovery_key(&dm_viewer, dm.id, key()).is_ok());
        assert!(project_recovery_key(&other_viewer, dm.id, key()).is_err());
        assert!(project_recovery_key(&player_viewer, player.id, key()).is_err());

        assert!(project_recovery_key_status(&dm_viewer, dm.id, None).is_ok());
        assert!(project_recovery_key_status(&other_viewer, dm.id, None).is_err());
        assert!(project_recovery_key_status(&player_viewer, player.id, None).is_err());

        let signed_in = project_signed_in_with_key(&dm_viewer, &dm, "KEY".into()).expect("own DM account");
        assert_eq!(signed_in.get().account.id, dm.id);
        assert!(project_signed_in_with_key(&other_viewer, &dm, "KEY".into()).is_err());
        assert!(project_signed_in_with_key(&player_viewer, &player, "KEY".into()).is_err());
    }
}

//! What a DM sees of the Discord recorder (ADR-165): the bot's set-up, what it is doing, and the
//! recordings it made. DM only: a recording is everything that was said at the table, so a handler
//! needs an [`AdminGrant`], which only a DM's own session gets (never a player, never a DM viewing
//! as one).
//!
//! Ids from Discord are strings: a browser can't hold them as numbers.

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::admin::AdminGrant;
use crate::visibility::Projected;

mod sealed {
    pub trait Sealed {}
}

/// The recorder's views: the only ones [`project_recorder`] accepts. Sealed.
pub trait RecorderView: sealed::Sealed {}

impl sealed::Sealed for RecorderModuleView {}
impl RecorderView for RecorderModuleView {}
impl sealed::Sealed for RecordingsView {}
impl RecorderView for RecordingsView {}

/// A view of the recorder, for the DM holding the grant.
pub fn project_recorder<T: RecorderView>(_grant: &AdminGrant, view: T) -> Projected<T> {
    Projected::new(view)
}

/// The recorder's set-up, for its card on the modules page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecorderModuleView {
    /// The switch.
    pub enabled: bool,
    pub state: RecorderState,
    /// The last four characters of the saved token. Absent when none is saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_hint: Option<String>,
    /// The bot, once Discord said who it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot: Option<RecorderBotView>,
    /// The servers it is a member of, by name.
    pub servers: Vec<RecorderServerView>,
    /// Until when the bot stays on a server it is added to, in Unix milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inviting_until: Option<i64>,
    /// The last server it was added to without an invitation from here, and left again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turned_away: Option<RecorderTurnedAwayView>,
    /// Why the last recording didn't start, when that is something to look into.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<RecorderFailure>,
    /// Whether a recording is running.
    pub recording: bool,
    /// Whether there are recordings, which stay when the recorder is switched off.
    pub has_recordings: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum RecorderState {
    /// Switched off, or there is no token.
    Off,
    /// The saved token can't be read.
    TokenUnreadable,
    /// Signing in to Discord.
    Connecting,
    /// Discord can't be reached. It keeps trying.
    Unreachable,
    Online,
    /// Discord doesn't accept the token any more.
    TokenRefused,
    /// Discord refuses the bot for another reason.
    Refused,
}

/// The bot on Discord.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecorderBotView {
    pub id: String,
    pub name: String,
    /// Where somebody adds the bot to their server on Discord.
    pub invite_url: String,
    /// "Requires OAuth2 Code Grant" is on in the bot's settings, with which Discord refuses every
    /// invitation.
    pub needs_code_grant: bool,
}

/// A server on Discord.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecorderServerView {
    pub id: String,
    pub name: String,
    /// Whether `/record` and `/stop` work there. Absent while that isn't known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commands: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecorderTurnedAwayView {
    pub name: String,
    /// Unix milliseconds.
    pub at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum RecorderFailure {
    /// Discord didn't let the bot into the channel.
    NoAnswer,
    /// No UDP packets come through: a firewall, mostly.
    NoUdp,
    /// The disk is almost full.
    Disk,
    Other,
}

/// The recordings, the newest first, and the one that runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecordingsView {
    /// Whether the recorder is on, so that new ones can be made.
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<LiveRecordingView>,
    pub recordings: Vec<RecordingView>,
    /// Free bytes on the disk they are on, if that is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
}

/// The recording that runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LiveRecordingView {
    pub id: Uuid,
    pub state: LiveRecordingState,
    /// The server's name on Discord.
    pub server: String,
    /// The voice channel's name.
    pub channel: String,
    /// Unix milliseconds.
    pub started_at: i64,
    /// How many people are in the channel.
    pub people: u32,
    /// Who has spoken so far.
    pub speakers: Vec<LiveSpeakerView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum LiveRecordingState {
    /// The bot is on its way into the channel, or back into it.
    Joining,
    Recording,
    /// The files are being finished.
    Ending,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LiveSpeakerView {
    /// Their id on Discord.
    pub id: String,
    pub name: String,
    pub spoken_ms: u64,
}

/// A finished recording: one file per person, all of the same length.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecordingView {
    pub id: Uuid,
    /// The server's name on Discord.
    pub server: String,
    /// The voice channel's name.
    pub channel: String,
    /// Unix milliseconds.
    pub started_at: i64,
    /// Who started it.
    pub started_by: String,
    pub duration_ms: u64,
    /// Why it ended.
    pub ended: RecordingEnd,
    pub size_bytes: u64,
    pub tracks: Vec<RecordingTrackView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum RecordingEnd {
    Stopped,
    /// Everybody had left the channel.
    Empty,
    /// It reached the longest time there is.
    TooLong,
    /// The disk was almost full.
    Disk,
    /// The bot was taken out of the channel or off the server.
    Removed,
    /// The connection to Discord was lost for good.
    Lost,
    /// The server was stopped while it ran.
    Interrupted,
}

/// What one person said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecordingTrackView {
    /// Their id on Discord.
    pub id: String,
    /// The name they had on the server.
    pub name: String,
    pub size_bytes: u64,
    pub spoken_ms: u64,
}

/// Changes to the recorder. What is left out stays as it is.
#[derive(Clone, Default, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetRecorderRequest {
    /// Switches the bot on or off. Needs a token to switch on.
    pub enabled: Option<bool>,
    /// The bot's token from Discord's developer page. Saving one also switches the bot on, unless
    /// `enabled` is `false`. Write only: no response carries it.
    pub token: Option<String>,
}

impl fmt::Debug for SetRecorderRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SetRecorderRequest")
            .field("enabled", &self.enabled)
            .field("token", &self.token.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_never_prints_its_token() {
        let request = SetRecorderRequest {
            enabled: None,
            token: Some("sentinel".to_owned()),
        };
        let printed = format!("{request:?}");
        assert!(!printed.contains("sentinel"), "{printed}");
        assert!(printed.contains("[redacted]"), "{printed}");
    }
}

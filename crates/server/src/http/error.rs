//! The single error shape (SPEC §2): `{ "error": { "code": "...", "message": "...", "field"?: "..." } }`.
//! Messages are fixed English strings; details and sources are logged, never sent.

use std::error::Error as StdError;

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use loreforge_domain::accounts::AccountInputError;
use loreforge_domain::maps::MapInputError;
use loreforge_domain::pages::ContentInputError;
use loreforge_domain::suggestions::SuggestionInputError;
use loreforge_domain::views::{ErrorBody, ErrorEnvelope};
use loreforge_domain::visibility::Projected;

type BoxError = Box<dyn StdError + Send + Sync>;

/// Every `code` an error body can carry. Published as an enum in the OpenAPI document, so the web
/// client can prove it has a localized message for each (`web/src/lib/errors.test.ts`), and pinned
/// against the codes used in the source by `tests/error_codes.rs`.
pub const ERROR_CODES: &[&str] = &[
    // Generic (this module and `ApiJson`).
    "not_found",
    "method_not_allowed",
    "unauthenticated",
    "forbidden",
    "csrf_rejected",
    "invalid_credentials",
    "rate_limited",
    "busy",
    "internal",
    "unavailable",
    "unsupported_media_type",
    "invalid_json",
    "invalid_body",
    "payload_too_large",
    // Accounts (domain input validation and routes).
    "invalid_username",
    "invalid_display_name",
    "invalid_password",
    "invalid_setup_token",
    "already_set_up",
    "username_taken",
    "wrong_password",
    "last_dm",
    "user_inactive",
    "reset_invalid",
    "recovery_invalid",
    "invite_invalid",
    // AI agent access (ADR-144).
    "invalid_token_name",
    "invalid_token_expiry",
    "invalid_token_scope",
    "needs_publish_scope",
    "unknown_audience_name",
    "ambiguous_audience_name",
    "agent_access_disabled",
    "agent_token_limit",
    // OAuth for /mcp (ADR-151).
    "oauth_request_invalid",
    "oauth_unavailable",
    "oauth_grant_limit",
    // Content (M3).
    "invalid_title",
    "invalid_summary",
    "invalid_tag",
    "invalid_universe_name",
    "rich_text_invalid",
    "rich_text_unsafe_link",
    "rich_text_too_large",
    "version_conflict",
    "invalid_parent",
    "invalid_universe",
    "invalid_home_page",
    "unknown_player",
    "universe_not_empty",
    "restore_widens",
    "tag_exists",
    "invalid_query",
    // Sheets and relations (M4).
    "invalid_sheet",
    "invalid_text",
    "invalid_number",
    "unknown_option",
    "invalid_list",
    "invalid_date",
    "invalid_relation_page",
    "relation_to_self",
    "relation_source_kind",
    "relation_target_kind",
    "relation_target_rule",
    "relation_cardinality",
    "relation_exists",
    "invalid_relation_label",
    "invalid_descriptor",
    "invalid_attitude",
    "invalid_note",
    // Assets (M5).
    "invalid_image",
    "unknown_asset",
    "invalid_upload",
    "upload_too_large",
    "unsupported_image",
    "image_too_large",
    "image_needs_too_much_memory",
    // Maps (M6).
    "invalid_map_name",
    "invalid_pin_label",
    "invalid_base_label",
    "invalid_position",
    "invalid_opacity",
    "invalid_scale",
    "invalid_view",
    "invalid_shape",
    "invalid_depicts",
    "invalid_floor",
    "invalid_group",
    "invalid_link",
    "invalid_order",
    "invalid_pin_selection",
    "invalid_area_selection",
    "map_has_no_image",
    "unknown_map",
    "map_image_too_large",
    "map_image_interrupted",
    // Admin (M8).
    "download_in_progress",
    // Modules that come with the releases (ADR-163).
    "module_list_unavailable",
    "module_list_invalid",
    "module_not_available",
    // Updates (ADR-139, ADR-141).
    "update_checks_off",
    "update_unverified",
    "update_not_supported",
    "update_in_progress",
    "update_stale",
    "update_restart_needed",
    "update_needs_image",
    "update_no_space",
    // View as player.
    "view_as_not_allowed",
    "view_as_invalid",
    "view_as_read_only",
    // Chat (ADR-149).
    "chat_unavailable",
    "chat_turn_in_progress",
    "chat_message_too_long",
    "chat_timeout",
    "chat_model_failed",
    "chat_action_not_pending",
    "chat_action_expired",
    // The Assistant module (ADR-155).
    "assistant_not_set_up",
    "assistant_cloud_off",
    "assistant_cloud_unconfirmed",
    "assistant_key_missing",
    "assistant_key_invalid",
    "assistant_model_invalid",
    "assistant_insecure_transport",
    // The Assistant's local model (ADR-161).
    "assistant_local_model_invalid",
    "assistant_server_invalid",
    "chat_cloud_daily_limit",
    // DM suggestions (ADR-156).
    "suggestions_unavailable",
    "suggestion_timeout",
    "suggestion_failed",
    "suggestion_page_hidden",
    "invalid_selection",
    "invalid_approach",
    "invalid_roll",
    "invalid_knowledge",
    // The Plothole finder (ADR-162).
    "plot_holes_unavailable",
    "plot_holes_running",
    "plot_holes_nothing_to_check",
    // The Discord recorder (ADR-165).
    "recorder_off",
    "recorder_token_missing",
    "recorder_token_invalid",
    "recorder_token_refused",
    "recorder_insecure_transport",
    "recorder_discord_unreachable",
    "recording_in_progress",
    // Speech to text (ADR-164).
    "speech_unavailable",
    "recording_not_audio",
    "recording_broke_off",
    "recording_no_space",
    "transcription_running",
    "too_many_recordings",
    "invalid_recording",
    "invalid_range",
    "invalid_session_log",
    "invalid_speaker",
    "invalid_line",
];

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
    field: Option<&'static str>,
    retry_after_secs: Option<u64>,
    source: Option<BoxError>,
}

impl ApiError {
    pub const fn new(status: StatusCode, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message,
            field: None,
            retry_after_secs: None,
            source: None,
        }
    }

    /// No language model is set up (`OLLAMA_URL`), or the server is shutting down.
    pub const fn chat_unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "chat_unavailable",
            "The assistant is not available right now.",
        )
    }

    /// DM suggestions need a language model (the Assistant's), and none is set up.
    pub const fn suggestions_unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "suggestions_unavailable",
            "Suggestions need a language model, and none is set up.",
        )
    }

    /// The model took longer than a suggestion may.
    pub const fn suggestion_timeout() -> Self {
        Self::new(
            StatusCode::GATEWAY_TIMEOUT,
            "suggestion_timeout",
            "The suggestion took too long and was stopped.",
        )
    }

    /// The model failed, or answered with nothing usable.
    pub const fn suggestion_failed() -> Self {
        Self::new(
            StatusCode::BAD_GATEWAY,
            "suggestion_failed",
            "The model couldn't make a suggestion. Try again.",
        )
    }

    /// The player can't see the page, so nothing can be revealed to them there.
    pub const fn suggestion_page_hidden() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "suggestion_page_hidden",
            "That player can't see this page yet. Share the page with them first.",
        )
    }

    /// The Plothole finder needs the Assistant: switched on, with a model.
    pub const fn plot_holes_unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "plot_holes_unavailable",
            "The Plothole finder needs the Assistant, and it is not available right now.",
        )
    }

    /// A plot hole check is running already: one at a time.
    pub const fn plot_holes_running() -> Self {
        Self::conflict(
            "plot_holes_running",
            "A plot hole check is running. Wait for it to finish, or stop it.",
        )
    }

    /// No page to read: none changed since the last check, or the universe has none.
    pub fn plot_holes_nothing_to_check() -> Self {
        Self::invalid_field(
            "plot_holes_nothing_to_check",
            "No page changed since the last check.",
            "scope",
        )
    }

    /// The speech-to-text module isn't installed, or its service doesn't answer.
    pub const fn speech_unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "speech_unavailable",
            "Speech to text is not available right now.",
        )
    }

    pub fn recording_not_audio() -> Self {
        Self::invalid_field(
            "recording_not_audio",
            "That is not a recording. Use an MP3, WAV, FLAC, AAC, Ogg, M4A or WebM file.",
            "file",
        )
    }

    /// The browser stopped sending, or sent another length than it said.
    pub const fn recording_broke_off() -> Self {
        Self::bad_request(
            "recording_broke_off",
            "The upload broke off. Add the recording again.",
        )
    }

    pub const fn recording_no_space() -> Self {
        Self::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "recording_no_space",
            "The server has too little free disk space for this recording.",
        )
    }

    /// It is being transcribed already.
    pub const fn transcription_running() -> Self {
        Self::conflict(
            "transcription_running",
            "This recording is being transcribed. Wait for it to finish.",
        )
    }

    pub const fn too_many_recordings() -> Self {
        Self::conflict("too_many_recordings", "A transcript has at most 16 recordings.")
    }

    /// An upload without its `Content-Length`, or with an unreadable query.
    pub const fn invalid_recording() -> Self {
        Self::bad_request(
            "invalid_recording",
            "Send the recording as the request body, with its length and who speaks.",
        )
    }

    pub const fn invalid_range() -> Self {
        Self::new(
            StatusCode::RANGE_NOT_SATISFIABLE,
            "invalid_range",
            "The recording has no such part.",
        )
    }

    pub fn invalid_session_log() -> Self {
        Self::invalid_field("invalid_session_log", "Choose a session log.", "pageId")
    }

    pub fn invalid_speaker() -> Self {
        Self::invalid_field(
            "invalid_speaker",
            "Say who speaks, in at most 80 characters.",
            "speaker",
        )
    }

    pub fn invalid_line() -> Self {
        Self::invalid_field("invalid_line", "A line has 1 to 2,000 characters.", "text")
    }

    /// The person already has an answer being written.
    pub const fn chat_turn_in_progress() -> Self {
        Self::conflict("chat_turn_in_progress", "Wait for the current answer to finish.")
    }

    /// A confirmation card that was answered already (ADR-150).
    pub const fn chat_action_not_pending() -> Self {
        Self::conflict("chat_action_not_pending", "This change was already answered.")
    }

    /// A confirmation card that ran out of time, or that a newer message ended (ADR-150).
    pub const fn chat_action_expired() -> Self {
        Self::conflict(
            "chat_action_expired",
            "This change can no longer be confirmed: a newer message replaced it, or time ran out. Ask for it again.",
        )
    }

    /// The Assistant is switched on with no model to answer: no hand-set server, no installed
    /// one and no cloud key (ADR-155).
    pub const fn assistant_not_set_up() -> Self {
        Self::conflict(
            "assistant_not_set_up",
            "The Assistant has no model yet. Set one up first.",
        )
    }

    /// The host switched the cloud model off (`ASSISTANT_CLOUD=off`): it cannot be turned on.
    pub const fn assistant_cloud_off() -> Self {
        Self::conflict(
            "assistant_cloud_off",
            "The host has turned the cloud model off, so it can't be switched on here.",
        )
    }

    /// The cloud model needs a saved key to be switched on (ADR-155).
    pub const fn assistant_key_missing() -> Self {
        Self::conflict("assistant_key_missing", "Save an API key first.")
    }

    /// A change that sends more to the cloud was made without the DM's consent in the same
    /// request (ADR-155).
    pub fn assistant_cloud_unconfirmed() -> Self {
        Self::invalid_field(
            "assistant_cloud_unconfirmed",
            "Confirm that you understand what is sent to Anthropic.",
            "acknowledge",
        )
    }

    pub fn assistant_key_invalid() -> Self {
        Self::invalid_field(
            "assistant_key_invalid",
            "That is not an API key. It has no spaces and is 20 to 256 characters long.",
            "key",
        )
    }

    pub fn assistant_model_invalid() -> Self {
        Self::invalid_field(
            "assistant_model_invalid",
            "That is not a model id. Use an exact id such as claude-opus-5-5, without a date.",
            "model",
        )
    }

    /// A key would travel over plain http to a non-loopback host.
    pub fn assistant_insecure_transport() -> Self {
        Self::invalid_field(
            "assistant_insecure_transport",
            "Sign in over HTTPS to save a key.",
            "key",
        )
    }

    /// A model key that isn't in the list, or one that is retired (ADR-161).
    pub fn assistant_local_model_invalid() -> Self {
        Self::invalid_field(
            "assistant_local_model_invalid",
            "Pick a model from the list.",
            "model",
        )
    }

    /// An address for a model server on another computer that isn't one (ADR-161).
    pub fn assistant_server_invalid() -> Self {
        Self::invalid_field(
            "assistant_server_invalid",
            "That is not an address. Enter an IP address or host name, such as 192.168.1.50 or 192.168.1.50:11434.",
            "remoteUrl",
        )
    }

    pub fn chat_message_too_long() -> Self {
        Self::invalid_field("chat_message_too_long", "That message is too long.", "message")
    }

    /// The turn's time budget ran out. Only sent as a stream event.
    pub const fn chat_timeout() -> Self {
        Self::new(
            StatusCode::GATEWAY_TIMEOUT,
            "chat_timeout",
            "The answer took too long and was stopped.",
        )
    }

    /// The language model failed. Only sent as a stream event; the details are logged.
    pub const fn chat_model_failed() -> Self {
        Self::new(
            StatusCode::BAD_GATEWAY,
            "chat_model_failed",
            "The assistant could not answer. Try again.",
        )
    }

    /// Used for missing *and* hidden objects alike (INV-4).
    pub const fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "Not found.")
    }

    pub const fn method_not_allowed() -> Self {
        Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "This method is not allowed here.",
        )
    }

    pub const fn unauthenticated() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "Please sign in to continue.",
        )
    }

    /// The signed-in user's role does not allow this action. Role checks run before any lookup,
    /// so this never depends on whether a target object exists.
    pub const fn forbidden() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Your account is not allowed to do this.",
        )
    }

    pub const fn csrf_rejected() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "csrf_rejected",
            "This request did not come from this site.",
        )
    }

    pub const fn invalid_credentials() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "That username and password don't match.",
        )
    }

    /// The account has used its cloud turns for the day; they come back at midnight UTC (ADR-155).
    pub fn chat_cloud_daily_limit(retry_after_secs: u64) -> Self {
        Self {
            retry_after_secs: Some(retry_after_secs.max(1)),
            ..Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                "chat_cloud_daily_limit",
                "You've reached today's limit for the cloud model. You can ask again after midnight UTC.",
            )
        }
    }

    pub fn rate_limited(retry_after_secs: u64) -> Self {
        Self {
            retry_after_secs: Some(retry_after_secs.max(1)),
            ..Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "Too many attempts. Please wait a moment and try again.",
            )
        }
    }

    /// The password hasher is saturated; the client should retry shortly.
    pub fn busy() -> Self {
        Self {
            retry_after_secs: Some(2),
            ..Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                "busy",
                "The server is busy. Please try again in a moment.",
            )
        }
    }

    pub const fn conflict(code: &'static str, message: &'static str) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    pub const fn bad_request(code: &'static str, message: &'static str) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    /// A request field failed validation.
    pub fn invalid_field(code: &'static str, message: &'static str, field: &'static str) -> Self {
        Self {
            field: Some(field),
            ..Self::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
        }
    }

    /// The same error naming `field` instead, if it names a field at all: for checks shared by
    /// requests whose fields differ.
    #[must_use]
    pub fn at_field(mut self, field: &'static str) -> Self {
        if self.field.is_some() {
            self.field = Some(field);
        }
        self
    }

    pub fn internal(source: impl Into<BoxError>) -> Self {
        Self {
            source: Some(source.into()),
            ..Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Something went wrong on the server. Please try again.",
            )
        }
    }

    pub fn unavailable(source: impl Into<BoxError>) -> Self {
        Self {
            source: Some(source.into()),
            ..Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "The server is not ready. Please try again shortly.",
            )
        }
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn code(&self) -> &'static str {
        self.code
    }

    pub fn message(&self) -> &'static str {
        self.message
    }

    /// The request field a validation error names, if it names one.
    pub fn field(&self) -> Option<&'static str> {
        self.field
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        Self::internal(err)
    }
}

impl From<AccountInputError> for ApiError {
    fn from(err: AccountInputError) -> Self {
        let message = match err {
            AccountInputError::InvalidUsername => {
                "Usernames are 3–32 characters: letters a–z, digits, dots, underscores or hyphens."
            }
            AccountInputError::InvalidDisplayName => "Display names are 1–64 characters.",
            AccountInputError::InvalidPassword => "Passwords are 10–256 characters.",
        };
        Self::invalid_field(err.code(), message, err.field())
    }
}

impl From<SuggestionInputError> for ApiError {
    fn from(err: SuggestionInputError) -> Self {
        Self::invalid_field(err.code(), err.message(), err.field())
    }
}

impl From<ContentInputError> for ApiError {
    fn from(err: ContentInputError) -> Self {
        let message = match err {
            ContentInputError::InvalidTitle => "Titles are 1–200 characters.",
            ContentInputError::InvalidSummary => "Summaries are at most 300 characters.",
            ContentInputError::InvalidTag => "Tags are 1–40 characters.",
            ContentInputError::InvalidUniverseName => "Universe names are 1–100 characters.",
            ContentInputError::InvalidImage => "Image descriptions are at most 500 characters on one line.",
        };
        Self::invalid_field(err.code(), message, err.field())
    }
}

impl From<MapInputError> for ApiError {
    fn from(err: MapInputError) -> Self {
        Self::invalid_field(err.code(), err.message(), err.field())
    }
}

impl ApiError {
    /// Logs the private source of the error (never sent to the client).
    pub fn log_source(&self) {
        if let Some(source) = &self.source {
            if self.status.is_server_error() {
                tracing::error!(code = self.code, error = %source, "request failed");
            } else {
                tracing::debug!(code = self.code, error = %source, "request rejected");
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        self.log_source();
        let envelope = Projected::non_content(ErrorEnvelope {
            error: ErrorBody {
                code: self.code,
                message: self.message,
                field: self.field,
            },
        });
        let body = serde_json::to_vec(envelope.get()).unwrap_or_else(|_| {
            br#"{"error":{"code":"internal","message":"Something went wrong on the server."}}"#.to_vec()
        });
        let mut response = (
            self.status,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            ],
            body,
        )
            .into_response();
        if let Some(seconds) = self.retry_after_secs {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        response
    }
}

/// Fallback for unknown paths under `/api`.
pub async fn api_not_found() -> ApiError {
    ApiError::not_found()
}

/// Fallback for known paths called with an unsupported method.
pub async fn method_not_allowed() -> ApiError {
    ApiError::method_not_allowed()
}

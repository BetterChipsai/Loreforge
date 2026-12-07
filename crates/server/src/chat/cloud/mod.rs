//! The cloud model (ADR-155): the Claude API as a [`ChatProvider`], and the file that holds its key.
//!
//! This is the stub of the interface the chat core builds on (the final signatures, minimal
//! bodies, no network code). The cloud work package fills in the file store, the request builder,
//! the stream reader and the error mapping behind exactly these items.

use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::provider::{ChatProvider, ModelError, ModelRequest, ModelStream};
pub use super::spend::{CloudError, CloudSpend};

/// The API's address. Never configurable: a configurable URL would receive the key.
pub const ENDPOINT: &str = "https://api.anthropic.com/";
pub const API_VERSION: &str = "2026-10-21";
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
pub const EFFORT: &str = "medium";
/// The most one cloud answer may write, thinking included.
pub const CLOUD_MAX_OUTPUT: u32 = 16_384;
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";
pub const MODEL_CHOICES: [&str; 3] = ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"];
/// The instance-wide daily token ceiling when none is set.
pub const DEFAULT_DAILY_TOKEN_CEILING: u32 = 2_000_000;
/// The range a DM may set the ceiling in.
pub const DAILY_TOKEN_CEILING_RANGE: std::ops::RangeInclusive<u32> = 50_000..=50_000_000;

/// An API key. Never printed, never serialized.
#[derive(Clone, PartialEq, Eq)]
pub struct CloudKey(String);

impl CloudKey {
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for CloudKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// What the key file holds (`DATA_DIR/assistant-cloud.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudFile {
    pub key: CloudKey,
    /// The key's last four characters, for the DM's view.
    pub hint: String,
    pub model: String,
    pub include_sourcebooks: bool,
    pub daily_token_ceiling: u32,
    /// Unix milliseconds of the DM's last consent.
    pub acknowledged_at: i64,
}

/// Why the file could not be used. The texts name no path and nothing of the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    #[error("the cloud key file is damaged")]
    Damaged,
    #[error("the cloud key file could not be read or written")]
    Io,
}

/// The file's content, or `None` when there is none.
pub fn read(_data_dir: &Path) -> Result<Option<CloudFile>, FileError> {
    Ok(None)
}

/// Stores the file (not built yet: always fails).
pub fn write(_data_dir: &Path, _file: &CloudFile) -> Result<(), FileError> {
    Err(FileError::Io)
}

/// Removes the file; no file is fine.
pub fn remove(_data_dir: &Path) -> Result<(), FileError> {
    Ok(())
}

/// What a check of the stored key found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckResult {
    pub ok: bool,
    pub state: loreforge_domain::assistant::AssistantCloudState,
    pub max_input_tokens: Option<u32>,
}

/// The Claude API as a chat provider (not built yet: every call fails as unreachable).
pub struct ClaudeProvider {
    model: String,
    live: Arc<AtomicBool>,
    revoked: CancellationToken,
    spend: std::sync::Mutex<Option<Arc<CloudSpend>>>,
}

impl ClaudeProvider {
    pub fn new(file: &CloudFile) -> Self {
        Self {
            model: file.model.clone(),
            live: Arc::new(AtomicBool::new(true)),
            revoked: CancellationToken::new(),
            spend: std::sync::Mutex::new(None),
        }
    }

    /// A provider that talks to `base` instead of the API (tests and dev builds only).
    pub fn serving(file: &CloudFile, _base: Url) -> Self {
        Self::new(file)
    }

    /// Hands the provider the chat's shared spend counters.
    #[must_use]
    pub fn with_spend(self, spend: Arc<CloudSpend>) -> Self {
        *self
            .spend
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(spend);
        self
    }

    /// Ends every call at once: the key was removed or replaced, or the cloud was switched off.
    pub fn revoke(&self) {
        self.live.store(false, Ordering::SeqCst);
        self.revoked.cancel();
    }

    pub fn is_live(&self) -> bool {
        self.live.load(Ordering::SeqCst)
    }

    /// The model id this provider asks for.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Why the last call failed, if the reason is one a DM can act on.
    pub fn last_error(&self) -> Option<CloudError> {
        self.spend
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|spend| spend.last_error())
    }

    /// Asks the API whether the key and model are good, spending no tokens.
    pub async fn check(&self) -> CheckResult {
        CheckResult {
            ok: false,
            state: loreforge_domain::assistant::AssistantCloudState::Off,
            max_input_tokens: None,
        }
    }
}

impl fmt::Debug for ClaudeProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaudeProvider").finish_non_exhaustive()
    }
}

impl ChatProvider for ClaudeProvider {
    fn stream(&self, _request: ModelRequest) -> BoxFuture<'_, Result<ModelStream, ModelError>> {
        Box::pin(async { Err(ModelError::Unreachable) })
    }

    fn kind(&self) -> &'static str {
        "claude"
    }
}

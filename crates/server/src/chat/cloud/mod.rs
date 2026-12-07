//! The cloud model (ADR-155): the Claude API as a [`ChatProvider`], and the file that holds its key.
//!
//! - [`file`]: the key and its settings, in a file of mode 0600 that no backup carries.
//! - [`sse`]: the server-sent event reader.
//! - [`claude`]: the provider, the request it builds and the answer it reads.

mod claude;
mod file;
pub mod sse;

use std::fmt;

pub use claude::{CheckResult, ClaudeProvider, Timeouts};
pub use file::{read, remove, remove_stale_partial, write};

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

/// The key's last four characters, for the DM's view.
pub fn key_hint(key: &str) -> String {
    let count = key.chars().count();
    key.chars().skip(count.saturating_sub(4)).collect()
}

/// Whether `key` can be an API key: visible ASCII, no spaces, 20 to 256 characters.
pub fn valid_key(key: &str) -> bool {
    (20..=256).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_graphic())
}

/// Whether `id` is a model id as the API names them: `claude-` and lower-case words joined by
/// dashes, 6 to 64 characters, and no date suffix (`-20250101`): only exact ids are sent.
pub fn valid_model(id: &str) -> bool {
    if !(6..=64).contains(&id.len()) || !id.starts_with("claude-") {
        return false;
    }
    let words: Vec<&str> = id.split('-').collect();
    let well_formed = words
        .iter()
        .all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
    let dated = words
        .last()
        .is_some_and(|word| word.len() == 8 && word.bytes().all(|b| b.is_ascii_digit()));
    well_formed && words.len() > 1 && !dated
}

/// Whether a model takes the Opus 5 request options (`output_config`, the fallback beta).
pub(crate) fn takes_opus_options(model: &str) -> bool {
    model.starts_with("claude-opus-5")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn model_ids_are_exact_and_undated() {
        for good in [
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "claude-x1",
        ] {
            assert!(valid_model(good), "{good}");
        }
        for bad in [
            "",
            "claude-",
            "gpt-4",
            "Claude-Opus-5-5",
            "claude-opus-5-5 ",
            "claude--opus",
            "claude-opus-5-5-20260101",
            "claude-opus_5",
            "claude-opus-5-5/../x",
            &format!("claude-{}", "a".repeat(60)),
        ] {
            assert!(!valid_model(bad), "{bad:?}");
        }
    }

    #[test]
    fn keys_are_visible_ascii_of_a_sane_length() {
        assert!(valid_key("sk-ant-0123456789abcdefghij"));
        assert!(!valid_key("short"));
        assert!(!valid_key("sk-ant-0123456789 abcdefghij"));
        assert!(!valid_key("sk-ant-0123456789abcdefghij\n"));
        assert!(!valid_key("sk-ant-0123456789abcdefghijé"));
        assert!(!valid_key(&"a".repeat(257)));
    }

    #[test]
    fn the_hint_is_the_last_four_characters() {
        assert_eq!(key_hint("sk-ant-0123456789abcdefghij"), "ghij");
        assert_eq!(key_hint("ab"), "ab");
    }

    #[test]
    fn the_key_prints_as_redacted() {
        let key = CloudKey::new("sk-ant-SENTINEL-0123456789");
        assert_eq!(format!("{key:?}"), "[redacted]");
    }
}

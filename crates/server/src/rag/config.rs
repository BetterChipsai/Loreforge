//! The Sourcebooks module's settings (feature `rag`). The module is off unless both `RAG_URL` and
//! `RAG_TOKEN` are set; then the rest of the server runs exactly as without it. Setting only one is
//! a mistake and fails startup, naming the missing variable.

use std::fmt;
use std::time::Duration;

use url::Url;

use crate::config::ConfigError;

/// The environment variables the module reads.
pub const ENV_VARS: &[&str] = &[
    "RAG_URL",
    "RAG_TOKEN",
    "RAG_MAX_UPLOAD_MB",
    "RAG_CHAT_TIMEOUT_SECS",
];

const MB: u64 = 1024 * 1024;

/// The service's shortest accepted token (`modules/dnd-rag/contract/README.md`).
const MIN_TOKEN_LEN: usize = 32;
const MAX_TOKEN_LEN: usize = 512;

#[derive(Debug, Clone)]
pub struct RagSettings {
    /// The service's base URL on the internal network, e.g. `http://rag:8000`.
    pub url: Url,
    pub token: RagToken,
    /// The largest book upload passed on.
    pub max_upload_bytes: u64,
    /// How long one chat turn may take, the language model included.
    pub chat_timeout: Duration,
}

/// The bearer token the service expects. Never printed: `Debug` shows `[redacted]`.
#[derive(Clone, PartialEq, Eq)]
pub struct RagToken(String);

impl RagToken {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RagToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

fn error(var: &'static str, problem: impl Into<String>) -> ConfigError {
    ConfigError {
        var,
        problem: problem.into(),
    }
}

/// Reads the module's settings: `None` when it isn't configured (neither `RAG_URL` nor
/// `RAG_TOKEN` set). `var` yields trimmed, non-empty values.
pub fn from_lookup(var: &impl Fn(&str) -> Option<String>) -> Result<Option<RagSettings>, ConfigError> {
    let (url, token) = match (var("RAG_URL"), var("RAG_TOKEN")) {
        (None, None) => return Ok(None),
        (Some(_), None) => return Err(error("RAG_TOKEN", "must be set when RAG_URL is set")),
        (None, Some(_)) => return Err(error("RAG_URL", "must be set when RAG_TOKEN is set")),
        (Some(url), Some(token)) => (url, token),
    };
    let url = parse_url(&url)?;
    let token = parse_token(token)?;
    let max_upload_mb = parse_int("RAG_MAX_UPLOAD_MB", var("RAG_MAX_UPLOAD_MB"), 1536, 1..=8192)?;
    let chat_timeout_secs = parse_int(
        "RAG_CHAT_TIMEOUT_SECS",
        var("RAG_CHAT_TIMEOUT_SECS"),
        330,
        5..=1800,
    )?;
    Ok(Some(RagSettings {
        url,
        token,
        max_upload_bytes: max_upload_mb * MB,
        chat_timeout: Duration::from_secs(chat_timeout_secs),
    }))
}

/// Plain `http` on the internal network: no credentials, query or fragment. A path is allowed
/// (a service behind a prefix); calls go below it.
fn parse_url(raw: &str) -> Result<Url, ConfigError> {
    let invalid = |problem: &str| error("RAG_URL", format!("{problem} (got {raw:?})"));
    let mut url = Url::parse(raw).map_err(|_| invalid("expected a URL like http://rag:8000"))?;
    if url.scheme() != "http" {
        return Err(invalid(
            "must start with http:// (the service is reached on the internal network)",
        ));
    }
    if url.host().is_none() {
        return Err(invalid("must include a host name"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid(
            "must not contain credentials (the token goes in RAG_TOKEN)",
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("must not have a query or fragment"));
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

fn parse_token(token: String) -> Result<RagToken, ConfigError> {
    if !token.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(error(
            "RAG_TOKEN",
            "must be visible ASCII characters only (no spaces)",
        ));
    }
    if !(MIN_TOKEN_LEN..=MAX_TOKEN_LEN).contains(&token.len()) {
        return Err(error(
            "RAG_TOKEN",
            format!(
                "must be {MIN_TOKEN_LEN}–{MAX_TOKEN_LEN} characters long, got {}",
                token.len()
            ),
        ));
    }
    Ok(RagToken(token))
}

fn parse_int(
    var: &'static str,
    raw: Option<String>,
    default: u64,
    range: std::ops::RangeInclusive<u64>,
) -> Result<u64, ConfigError> {
    let Some(raw) = raw else {
        return Ok(default);
    };
    let value: u64 = raw
        .parse()
        .map_err(|_| error(var, format!("expected a whole number, got {raw:?}")))?;
    if !range.contains(&value) {
        return Err(error(
            var,
            format!(
                "must be between {} and {}, got {value}",
                range.start(),
                range.end()
            ),
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    fn settings(vars: &[(&str, &str)]) -> Result<Option<RagSettings>, ConfigError> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        from_lookup(&|key: &str| map.get(key).cloned())
    }

    #[test]
    fn off_unless_both_are_set() {
        assert!(settings(&[]).expect("valid").is_none());
        assert_eq!(
            settings(&[("RAG_URL", "http://rag:8000")])
                .expect_err("no token")
                .var,
            "RAG_TOKEN"
        );
        assert_eq!(
            settings(&[("RAG_TOKEN", TOKEN)]).expect_err("no url").var,
            "RAG_URL"
        );
    }

    #[test]
    fn defaults() {
        let rag = settings(&[("RAG_URL", "http://rag:8000"), ("RAG_TOKEN", TOKEN)])
            .expect("valid")
            .expect("configured");
        assert_eq!(rag.url.as_str(), "http://rag:8000/");
        assert_eq!(rag.max_upload_bytes, 1536 * MB);
        assert_eq!(rag.chat_timeout, Duration::from_secs(330));
        assert_eq!(format!("{:?}", rag.token), "[redacted]");
        assert!(!format!("{rag:?}").contains(TOKEN));
    }

    #[test]
    fn urls_are_plain_http_origins_or_paths() {
        for bad in [
            "rag:8000",
            "https://rag:8000",
            "ftp://rag",
            "http://user:pw@rag:8000",
            "http://rag:8000/?x=1",
            "http://rag:8000/#top",
        ] {
            let err = settings(&[("RAG_URL", bad), ("RAG_TOKEN", TOKEN)]).expect_err(bad);
            assert_eq!(err.var, "RAG_URL", "{bad}");
        }
        let prefixed = settings(&[("RAG_URL", "http://10.0.0.5:9000/rag"), ("RAG_TOKEN", TOKEN)])
            .expect("valid")
            .expect("configured");
        assert_eq!(prefixed.url.as_str(), "http://10.0.0.5:9000/rag/");
    }

    #[test]
    fn tokens_are_long_visible_ascii() {
        for bad in [
            "short",
            "0123456789abcdef 0123456789abcdef",
            "0123456789abcdef0123456789abcdeü",
        ] {
            let err = settings(&[("RAG_URL", "http://rag:8000"), ("RAG_TOKEN", bad)]).expect_err(bad);
            assert_eq!(err.var, "RAG_TOKEN", "{bad}");
        }
    }

    #[test]
    fn numbers_are_validated() {
        let base = [("RAG_URL", "http://rag:8000"), ("RAG_TOKEN", TOKEN)];
        for (var, bad) in [
            ("RAG_MAX_UPLOAD_MB", "0"),
            ("RAG_MAX_UPLOAD_MB", "8193"),
            ("RAG_CHAT_TIMEOUT_SECS", "4"),
            ("RAG_CHAT_TIMEOUT_SECS", "soon"),
        ] {
            let mut vars = base.to_vec();
            vars.push((var, bad));
            assert_eq!(settings(&vars).expect_err(bad).var, var);
        }
        let mut vars = base.to_vec();
        vars.push(("RAG_MAX_UPLOAD_MB", "8"));
        vars.push(("RAG_CHAT_TIMEOUT_SECS", "5"));
        let rag = settings(&vars).expect("valid").expect("configured");
        assert_eq!(rag.max_upload_bytes, 8 * MB);
        assert_eq!(rag.chat_timeout, Duration::from_secs(5));
    }
}

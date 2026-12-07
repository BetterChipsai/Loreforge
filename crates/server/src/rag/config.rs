//! The Sourcebooks module's settings (feature `rag`). The module is set up in one of two ways:
//!
//! - By hand: `RAG_URL` and `RAG_TOKEN` name a service someone started (ADR-133). Setting only one
//!   is a mistake and fails startup, naming the missing variable.
//! - By the module manager (ADR-152, ADR-153): `MODMAN_URL` names the manager, which installs the
//!   service as `http://rag:8000`; Loreforge makes the service's token itself and keeps it in
//!   `DATA_DIR` ([`TOKEN_FILE`]).
//!
//! With neither, the rest of the server runs exactly as without the module.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use url::Url;

use crate::config::ConfigError;

/// The environment variables the module reads.
pub const ENV_VARS: &[&str] = &[
    "RAG_URL",
    "RAG_TOKEN",
    "RAG_MAX_UPLOAD_MB",
    "RAG_CHAT_TIMEOUT_SECS",
    "MODMAN_URL",
    "MODMAN_TOKEN_FILE",
];

/// Where the module manager installs the service: its compose service on `rag-gateway`.
pub const MANAGED_URL: &str = "http://rag:8000";
/// The service's token when the manager installs it, made on first start, inside `DATA_DIR`.
pub const TOKEN_FILE: &str = "sourcebooks.token";
/// The manager's own token, on the volume it shares with Loreforge (`modman-auth`).
const MANAGER_TOKEN_FILE: &str = "/run/modman/token";

const MB: u64 = 1024 * 1024;

/// The service's shortest accepted token (`modules/dnd-rag/contract/README.md`).
const MIN_TOKEN_LEN: usize = 32;
const MAX_TOKEN_LEN: usize = 512;

#[derive(Debug, Clone)]
pub struct RagSettings {
    /// The service's base URL on the internal network, e.g. `http://rag:8000`.
    pub url: Url,
    /// `RAG_TOKEN`; `None` when the module manager installs the service, whose token Loreforge
    /// makes itself ([`token_in`]).
    pub token: Option<RagToken>,
    /// The largest book upload passed on.
    pub max_upload_bytes: u64,
    /// How long one chat turn may take, the language model included.
    pub chat_timeout: Duration,
    /// The module manager, when `MODMAN_URL` is set.
    pub installer: Option<InstallerSettings>,
}

/// Where the module manager is, and its token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallerSettings {
    /// `MODMAN_URL`, e.g. `http://module-manager:8090`.
    pub url: Url,
    /// `MODMAN_TOKEN_FILE`: the file the manager keeps its token in. Read for every call, since
    /// the manager makes it on its own first start.
    pub token_file: PathBuf,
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

/// Reads the module's settings: `None` when it isn't set up (neither `RAG_URL` and `RAG_TOKEN`
/// nor `MODMAN_URL`). `var` yields trimmed, non-empty values.
pub fn from_lookup(var: &impl Fn(&str) -> Option<String>) -> Result<Option<RagSettings>, ConfigError> {
    let installer = installer_from_lookup(var)?;
    let (url, token) = match (var("RAG_URL"), var("RAG_TOKEN")) {
        (None, None) if installer.is_none() => return Ok(None),
        (None, None) => (MANAGED_URL.to_owned(), None),
        (Some(_), None) => return Err(error("RAG_TOKEN", "must be set when RAG_URL is set")),
        (None, Some(_)) => return Err(error("RAG_URL", "must be set when RAG_TOKEN is set")),
        (Some(url), Some(token)) => (url, Some(parse_token(token)?)),
    };
    let url = parse_url(&url)?;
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
        installer,
    }))
}

fn installer_from_lookup(
    var: &impl Fn(&str) -> Option<String>,
) -> Result<Option<InstallerSettings>, ConfigError> {
    let Some(raw) = var("MODMAN_URL") else {
        if var("MODMAN_TOKEN_FILE").is_some() {
            return Err(error("MODMAN_URL", "must be set when MODMAN_TOKEN_FILE is set"));
        }
        return Ok(None);
    };
    let url = crate::config::parse_service_url(
        "MODMAN_URL",
        &raw,
        "http://module-manager:8090",
        "its token is read from MODMAN_TOKEN_FILE",
    )?;
    let token_file = PathBuf::from(var("MODMAN_TOKEN_FILE").unwrap_or_else(|| MANAGER_TOKEN_FILE.to_owned()));
    Ok(Some(InstallerSettings { url, token_file }))
}

/// 64 hexadecimal characters, as Loreforge makes them.
fn made_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The service's token when the module manager installs it: read from [`TOKEN_FILE`] in
/// `data_dir`, or made there (mode 0600) on first start. A damaged file is an error, never
/// replaced: the installed service still expects the token it holds.
pub fn token_in(data_dir: &Path) -> io::Result<RagToken> {
    let path = data_dir.join(TOKEN_FILE);
    match fs::read_to_string(&path) {
        Ok(text) if made_token(text.trim()) => return Ok(RagToken(text.trim().to_owned())),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} doesn't hold a token", path.display()),
            ));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| io::Error::other(err.to_string()))?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let partial = data_dir.join(format!("{TOKEN_FILE}.partial"));
    let _ = fs::remove_file(&partial);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&partial)?;
    file.write_all(token.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    drop(file);
    fs::rename(&partial, &path)?;
    tracing::info!(path = %path.display(), "made the Sourcebooks service's token");
    Ok(RagToken(token))
}

fn parse_url(raw: &str) -> Result<Url, ConfigError> {
    crate::config::parse_service_url("RAG_URL", raw, "http://rag:8000", "the token goes in RAG_TOKEN")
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
        assert_eq!(format!("{:?}", rag.token), "Some([redacted])");
        assert!(!format!("{rag:?}").contains(TOKEN));
        assert_eq!(rag.installer, None);
    }

    #[test]
    fn the_module_manager_sets_up_the_service_at_its_own_address() {
        let rag = settings(&[("MODMAN_URL", "http://module-manager:8090")])
            .expect("valid")
            .expect("set up");
        assert_eq!(rag.url.as_str(), "http://rag:8000/");
        assert_eq!(rag.token, None);
        let installer = rag.installer.expect("installer");
        assert_eq!(installer.url.as_str(), "http://module-manager:8090/");
        assert_eq!(installer.token_file, PathBuf::from("/run/modman/token"));

        // By hand and with the manager: the hand-set service, with the manager beside it.
        let both = settings(&[
            ("RAG_URL", "http://10.0.0.5:9000"),
            ("RAG_TOKEN", TOKEN),
            ("MODMAN_URL", "http://module-manager:8090"),
            ("MODMAN_TOKEN_FILE", "/elsewhere/token"),
        ])
        .expect("valid")
        .expect("set up");
        assert_eq!(both.url.as_str(), "http://10.0.0.5:9000/");
        assert!(both.token.is_some());
        assert_eq!(
            both.installer.expect("installer").token_file,
            PathBuf::from("/elsewhere/token")
        );

        assert_eq!(
            settings(&[("MODMAN_TOKEN_FILE", "/run/modman/token")])
                .expect_err("no url")
                .var,
            "MODMAN_URL"
        );
        assert_eq!(
            settings(&[("MODMAN_URL", "https://module-manager:8090")])
                .expect_err("https")
                .var,
            "MODMAN_URL"
        );
    }

    #[test]
    fn the_made_token_is_kept_and_a_damaged_one_is_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let made = token_in(dir.path()).expect("made");
        assert!(made_token(made.expose()));
        assert_eq!(token_in(dir.path()).expect("read"), made);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(TOKEN_FILE))
                .expect("there")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        fs::write(dir.path().join(TOKEN_FILE), "short").expect("written");
        assert!(token_in(dir.path()).is_err());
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

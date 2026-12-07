//! Where the module manager is (`MODMAN_URL`, `MODMAN_TOKEN_FILE`), the same in every build
//! (ADR-158).

use std::path::PathBuf;

use url::Url;

use crate::config::ConfigError;

/// The environment variables the module manager's client reads.
pub const ENV_VARS: &[&str] = &["MODMAN_URL", "MODMAN_TOKEN_FILE"];

/// The manager's own token, on the volume it shares with Loreforge (`modman-auth`).
const MANAGER_TOKEN_FILE: &str = "/run/modman/token";

/// Where the module manager is, and its token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallerSettings {
    /// `MODMAN_URL`, e.g. `http://module-manager:8090`.
    pub url: Url,
    /// `MODMAN_TOKEN_FILE`: the file the manager keeps its token in. Read for every call, since
    /// the manager makes it on its own first start.
    pub token_file: PathBuf,
}

/// Reads the manager's settings: `None` when `MODMAN_URL` isn't set. `MODMAN_TOKEN_FILE` without
/// it is a mistake. `var` yields trimmed, non-empty values.
pub fn from_lookup(var: &impl Fn(&str) -> Option<String>) -> Result<Option<InstallerSettings>, ConfigError> {
    let Some(raw) = var("MODMAN_URL") else {
        if var("MODMAN_TOKEN_FILE").is_some() {
            return Err(ConfigError::new(
                "MODMAN_URL",
                "must be set when MODMAN_TOKEN_FILE is set",
            ));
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

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn settings(vars: &[(&str, &str)]) -> Result<Option<InstallerSettings>, ConfigError> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        from_lookup(&|key: &str| map.get(key).cloned())
    }

    #[test]
    fn the_manager_is_off_unless_its_url_is_set() {
        assert_eq!(settings(&[]).expect("valid"), None);
        let installer = settings(&[("MODMAN_URL", "http://module-manager:8090")])
            .expect("valid")
            .expect("set");
        assert_eq!(installer.url.as_str(), "http://module-manager:8090/");
        assert_eq!(installer.token_file, PathBuf::from("/run/modman/token"));
        let elsewhere = settings(&[
            ("MODMAN_URL", "http://module-manager:8090"),
            ("MODMAN_TOKEN_FILE", "/elsewhere/token"),
        ])
        .expect("valid")
        .expect("set");
        assert_eq!(elsewhere.token_file, PathBuf::from("/elsewhere/token"));
    }

    #[test]
    fn a_token_file_without_a_url_and_a_url_that_is_not_plain_http_fail() {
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
}

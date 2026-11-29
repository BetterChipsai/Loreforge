//! The version this binary reports: in `/api/v1/health`, Admin → Settings, backups, exports and
//! the Sourcebooks gateway's `User-Agent`.

/// This build's version, `CARGO_PKG_VERSION`.
///
/// Builds with the `dev-tools` feature (development and end-to-end tests, never the release image)
/// report `LOREFORGE_DEV_VERSION` instead when it is set to a version like `1.2.3`, so a test can
/// stand this binary in for a newer release. It is read once, and any other value is ignored
/// ([`log_override`] says which).
pub fn current() -> &'static str {
    #[cfg(feature = "dev-tools")]
    if let Some(version) = dev::version() {
        return version;
    }
    env!("CARGO_PKG_VERSION")
}

/// Warns when a `dev-tools` build reports `LOREFORGE_DEV_VERSION`, or ignores it. Called once
/// logging is set up: [`current`] is read before that, for `--version`.
pub fn log_override() {
    #[cfg(feature = "dev-tools")]
    dev::log();
}

#[cfg(feature = "dev-tools")]
mod dev {
    use std::ffi::OsString;
    use std::sync::OnceLock;

    /// What `LOREFORGE_DEV_VERSION` held when it was first read.
    enum Override {
        Unset,
        Valid(String),
        Invalid(OsString),
    }

    fn read() -> &'static Override {
        static OVERRIDE: OnceLock<Override> = OnceLock::new();
        OVERRIDE.get_or_init(|| match std::env::var_os("LOREFORGE_DEV_VERSION") {
            None => Override::Unset,
            Some(raw) => match raw.to_str().filter(|value| is_version(value)) {
                Some(version) => Override::Valid(version.to_owned()),
                None => Override::Invalid(raw),
            },
        })
    }

    pub(super) fn version() -> Option<&'static str> {
        match read() {
            Override::Valid(version) => Some(version),
            Override::Unset | Override::Invalid(_) => None,
        }
    }

    pub(super) fn log() {
        match read() {
            Override::Unset => {}
            Override::Valid(version) => {
                tracing::warn!(version, "reporting a development version (LOREFORGE_DEV_VERSION)");
            }
            Override::Invalid(raw) => {
                tracing::warn!(value = ?raw, "LOREFORGE_DEV_VERSION is not a version like 1.2.3; ignoring it");
            }
        }
    }

    /// `x.y.z`: three whole numbers without leading zeros, as in a release tag.
    pub(super) fn is_version(value: &str) -> bool {
        let parts: Vec<&str> = value.split('.').collect();
        parts.len() == 3
            && parts.iter().all(|part| {
                !part.is_empty()
                    && part.bytes().all(|byte| byte.is_ascii_digit())
                    && (*part == "0" || !part.starts_with('0'))
                    && part.parse::<u64>().is_ok()
            })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_build_version_is_a_plain_version() {
        let parts: Vec<&str> = env!("CARGO_PKG_VERSION").split('.').collect();
        assert_eq!(parts.len(), 3, "{}", env!("CARGO_PKG_VERSION"));
        assert!(parts.iter().all(|part| part.parse::<u64>().is_ok()));
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn only_plain_versions_override_the_build_version() {
        use super::dev::is_version;
        for good in ["0.1.0", "9.9.9", "10.20.30", "0.0.0"] {
            assert!(is_version(good), "{good}");
        }
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "v1.2.3",
            "1.2.3-rc.1",
            "1.2.3+build",
            "01.2.3",
            "1.02.3",
            "1..3",
            " 1.2.3",
            "1.2.3 ",
            "a.b.c",
            "99999999999999999999.0.0",
            "١.٢.٣",
        ] {
            assert!(!is_version(bad), "{bad:?}");
        }
    }
}

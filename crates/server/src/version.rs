//! The version this binary reports: in `/api/v1/health`, Admin → Settings, backups, exports and
//! the Sourcebooks gateway's `User-Agent`. Also what an update must match to replace this binary
//! (`update::manifest::Host`): its target, variant, runtime and launcher format.

/// The release target this binary was built for, as release manifests name it, or `None` where no
/// release is built (Windows, macOS, musl, other architectures). Releases are Linux glibc binaries
/// built in the image's Debian ([`RUNTIME`]).
pub const TARGET: Option<&str> = if cfg!(all(
    target_arch = "x86_64",
    target_os = "linux",
    target_env = "gnu"
)) {
    Some("x86_64-linux-gnu")
} else if cfg!(all(
    target_arch = "aarch64",
    target_os = "linux",
    target_env = "gnu"
)) {
    Some("aarch64-linux-gnu")
} else {
    None
};

/// The release variant of this build: `rag` with the Sourcebooks module (feature `rag`), else `base`.
pub const VARIANT: &str = if cfg!(feature = "rag") { "rag" } else { "base" };

/// The runtime image a release binary runs in: the Debian release of the Dockerfile's `runtime`
/// stage, then a generation counted up whenever that stage changes (a package, a path, the user,
/// the environment). A binary installed in the app runs in whatever image it finds, so a release
/// built for another runtime needs an image update, not an in-app update; and since every release
/// names the runtime it needs, a release after an image change still needs that image even when it
/// changes nothing itself (a release's `imageRequired` only explains what it changes). A test pins
/// the stage by its digest ([`RUNTIME_STAGE_SHA256`]).
pub const RUNTIME: &str = "debian-trixie.1";

/// The SHA-256 of the Dockerfile's `runtime` stage that [`RUNTIME`] stands for: its lines trimmed,
/// without blank lines or comments, each ended by a line break.
pub const RUNTIME_STAGE_SHA256: &str = "d70b06cd8ce3e928e3c357b99eb15c8434be2530d9ee817f5abb5876836b56e8";

/// The format of the update launcher in this binary: the state file in `DATA_DIR/updates`, its
/// folders and the environment it hands to the version it starts. A release whose
/// `requiresLauncher` is higher needs an image with a newer launcher.
pub const LAUNCHER_FORMAT: u32 = 1;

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
    use sha2::{Digest, Sha256};

    /// The Dockerfile's `runtime` stage, from its `FROM` to the next stage or the end, as
    /// [`super::RUNTIME_STAGE_SHA256`] digests it.
    fn runtime_stage(dockerfile: &str) -> Option<(String, String)> {
        let mut lines = dockerfile.lines().map(str::trim);
        let from = lines.find(|line| line.starts_with("FROM ") && line.ends_with(" AS runtime"))?;
        let mut stage = format!("{from}\n");
        for line in lines.take_while(|line| !line.starts_with("FROM ")) {
            if !line.is_empty() && !line.starts_with('#') {
                stage.push_str(line);
                stage.push('\n');
            }
        }
        Some((from.to_owned(), stage))
    }

    #[test]
    fn the_runtime_is_the_dockerfile_s_runtime_stage() {
        let (from, stage) = runtime_stage(include_str!("../../../Dockerfile")).expect("a runtime stage");
        let (codename, generation) = super::RUNTIME
            .strip_prefix("debian-")
            .and_then(|rest| rest.split_once('.'))
            .expect("RUNTIME is debian-<codename>.<generation>");
        assert!(
            from.starts_with(&format!("FROM debian:{codename}"))
                && generation.parse::<u32>().is_ok_and(|n| n > 0),
            "RUNTIME {} doesn't match the Dockerfile's runtime stage ({from})",
            super::RUNTIME
        );
        let digest: String = Sha256::digest(stage.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(
            digest,
            super::RUNTIME_STAGE_SHA256,
            "The Dockerfile's runtime stage changed. A binary installed in the app runs in the image \
             it finds, so count up RUNTIME's generation (releases from then on need the new image), \
             and set RUNTIME_STAGE_SHA256 to {digest}."
        );
    }

    #[test]
    fn only_lines_that_count_change_the_runtime_stage() {
        let dockerfile = "FROM rust AS build\nRUN x\nFROM debian:trixie-slim AS runtime\n# a note\n\n  USER 1  \nFROM scratch AS later\nRUN y\n";
        let (from, stage) = runtime_stage(dockerfile).expect("a runtime stage");
        assert_eq!(from, "FROM debian:trixie-slim AS runtime");
        assert_eq!(stage, "FROM debian:trixie-slim AS runtime\nUSER 1\n");
        assert_eq!(runtime_stage("FROM debian AS build\n"), None);
    }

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

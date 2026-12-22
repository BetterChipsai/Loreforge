//! The release keys this server trusts (ADR-140): the ones compiled in, which `loreforge_release`
//! holds for the server, the module manager and the release tooling alike (ADR-163), and, in
//! development builds only, one more.
//!
//! Builds with the `dev-tools` feature (development and end-to-end tests, never the release image)
//! also trust the key in `LOREFORGE_DEV_UPDATE_KEY`, so tests can sign releases with a throwaway
//! key. A release build never reads that variable, and the shared crate can't: it has neither the
//! feature nor any code that reads the environment.

pub use loreforge_release::keys::{KeyError, KeyId, REVOKED_KEY_IDS, ReleaseKey, TRUSTED_KEYS, TrustRoots};

/// What this server verifies releases with: the keys compiled in ([`TrustRoots::embedded`]), plus
/// the development key in `dev-tools` builds.
pub fn trust_roots() -> TrustRoots {
    #[cfg(feature = "dev-tools")]
    let more = dev::key().cloned();
    #[cfg(not(feature = "dev-tools"))]
    let more = None;
    TrustRoots::embedded_and(more)
}

/// Warns when a `dev-tools` build trusts the key in `LOREFORGE_DEV_UPDATE_KEY`, or ignores it.
/// Called once logging is set up: the key may be read before that.
pub fn log_dev_key() {
    #[cfg(feature = "dev-tools")]
    dev::log();
}

/// `LOREFORGE_DEV_UPDATE_KEY`: one more trusted key, in `dev-tools` builds only.
#[cfg(feature = "dev-tools")]
mod dev {
    use std::ffi::OsString;
    use std::sync::OnceLock;

    use super::ReleaseKey;

    /// What `LOREFORGE_DEV_UPDATE_KEY` held when it was first read.
    pub(super) enum DevKey {
        Unset,
        Valid(ReleaseKey),
        Invalid(OsString),
    }

    pub(super) fn parse(raw: Option<OsString>) -> DevKey {
        match raw {
            None => DevKey::Unset,
            Some(raw) => match raw.to_str().map(ReleaseKey::parse) {
                Some(Ok(key)) => DevKey::Valid(key),
                _ => DevKey::Invalid(raw),
            },
        }
    }

    fn read() -> &'static DevKey {
        static DEV_KEY: OnceLock<DevKey> = OnceLock::new();
        DEV_KEY.get_or_init(|| parse(std::env::var_os("LOREFORGE_DEV_UPDATE_KEY")))
    }

    pub(super) fn key() -> Option<&'static ReleaseKey> {
        match read() {
            DevKey::Valid(key) => Some(key),
            DevKey::Unset | DevKey::Invalid(_) => None,
        }
    }

    pub(super) fn log() {
        match read() {
            DevKey::Unset => {}
            DevKey::Valid(key) => {
                tracing::warn!(key_id = %key.id(), "trusting a development release key (LOREFORGE_DEV_UPDATE_KEY)");
            }
            DevKey::Invalid(raw) => {
                tracing::warn!(value = ?raw, "LOREFORGE_DEV_UPDATE_KEY is not a minisign public key; ignoring it");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A release build trusts exactly the keys compiled in; a `dev-tools` build also the
    /// development key, if one is set.
    #[test]
    fn the_server_trusts_the_embedded_keys() {
        let ids = |roots: &TrustRoots| -> Vec<KeyId> { roots.keys().iter().map(ReleaseKey::id).collect() };
        #[cfg(feature = "dev-tools")]
        let more = dev::key().cloned();
        #[cfg(not(feature = "dev-tools"))]
        let more: Option<ReleaseKey> = None;
        let mut expected = ids(&TrustRoots::embedded());
        expected.extend(more.map(|key| key.id()));
        assert_eq!(ids(&trust_roots()), expected);
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_development_key_is_a_minisign_public_key_or_ignored() {
        use std::ffi::OsString;

        use super::dev::{DevKey, parse};

        /// The example key of minisign's documentation, and the ID minisign prints for it.
        const EXAMPLE_KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        const EXAMPLE_ID: &str = "E7620F1842B4E81F";

        assert!(matches!(parse(None), DevKey::Unset));
        let key = parse(Some(OsString::from(EXAMPLE_KEY)));
        assert!(matches!(&key, DevKey::Valid(key) if key.id().to_string() == EXAMPLE_ID));
        let spaced = format!("{EXAMPLE_KEY} ");
        for bad in ["", "RWQ", EXAMPLE_ID, spaced.as_str()] {
            assert!(
                matches!(parse(Some(OsString::from(bad))), DevKey::Invalid(_)),
                "{bad:?}"
            );
        }
    }
}

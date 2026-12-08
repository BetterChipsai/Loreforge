//! The keys that sign Loreforge releases (ADR-140).
//!
//! - [`TRUSTED_KEYS`] are the minisign public keys compiled into this binary. Each release manifest
//!   must be signed by one of them, or by a key they endorse in the manifest itself
//!   ([`super::manifest`]). A launcher's keys are frozen in its image, so a new key reaches existing
//!   installs only through such an endorsement.
//! - [`REVOKED_KEY_IDS`] are keys that may neither sign nor endorse, whatever endorses them.
//! - `docs/release-key.pub` mirrors both lists for people who verify a release by hand, and a test
//!   checks that the two agree.
//! - **Both lists start empty, which fails closed.** No release verifies, so nothing can be
//!   installed ("no release key configured"). The owner creates the release key and adds its public
//!   half here and to `docs/release-key.pub` (`cargo xtask release-keygen`, from the release
//!   tooling); its secret half never enters the repository.
//! - Builds with the `dev-tools` feature (development and end-to-end tests, never the release image)
//!   also trust the key in `LOREFORGE_DEV_UPDATE_KEY`, so tests can sign releases with a throwaway
//!   key. A release build never reads that variable.

use std::collections::BTreeSet;
use std::fmt;

use base64::prelude::*;

/// The minisign public keys (base64, as `minisign -P` takes them) that sign releases. Mirrored in
/// `docs/release-key.pub`.
///
/// While this is empty nothing verifies, and an install is refused with "no release key
/// configured". It holds the owner's release key, `37C864C95631481F`.
pub const TRUSTED_KEYS: &[&str] = &["RWQfSDFWyWTIN2Lzhr5Cfhonhj+witeH+fM3jihg+jjWSg0kIBNDWlbO"];

/// The IDs of keys that may neither sign a release nor endorse another key, as minisign prints them
/// (16 upper-case hex digits). Mirrored in `docs/release-key.pub`.
pub const REVOKED_KEY_IDS: &[&str] = &[];

/// Minisign's Ed25519 algorithm tag at the start of a public key.
const PUBLIC_KEY_ALGORITHM: &[u8; 2] = b"Ed";
/// A minisign public key: the tag, the 8-byte key ID and the 32-byte Ed25519 key.
const PUBLIC_KEY_BYTES: usize = 42;

/// A minisign key ID: 8 bytes that a signature names its key by.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyId([u8; 8]);

impl KeyId {
    /// A key ID as minisign prints it: 16 upper-case hex digits.
    pub fn parse(text: &str) -> Result<Self, KeyError> {
        let valid = text.len() == 16 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'A'..=b'F'));
        if !valid {
            return Err(KeyError::KeyId);
        }
        let number = u64::from_str_radix(text, 16).map_err(|_| KeyError::KeyId)?;
        Ok(Self(number.to_le_bytes()))
    }

    /// The ID in a minisign key or signature: the 8 bytes as stored.
    pub(crate) fn from_bytes(bytes: [u8; 8]) -> Self {
        Self(bytes)
    }
}

/// Minisign prints the bytes as a little-endian number in upper-case hex.
impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016X}", u64::from_le_bytes(self.0))
    }
}

impl fmt::Debug for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyId({self})")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("not a minisign public key")]
    PublicKey,
    #[error("not a minisign key ID (16 upper-case hex digits)")]
    KeyId,
}

/// A minisign public key that may sign releases.
#[derive(Clone)]
pub struct ReleaseKey {
    id: KeyId,
    key: minisign_verify::PublicKey,
    base64: String,
}

impl ReleaseKey {
    /// A minisign public key in base64, as `minisign -P` takes it. Only the canonical encoding of an
    /// Ed25519 key is accepted.
    pub fn parse(base64: &str) -> Result<Self, KeyError> {
        let bytes = BASE64_STANDARD.decode(base64).map_err(|_| KeyError::PublicKey)?;
        if bytes.len() != PUBLIC_KEY_BYTES || bytes[..2] != PUBLIC_KEY_ALGORITHM[..] {
            return Err(KeyError::PublicKey);
        }
        let id: [u8; 8] = bytes[2..10].try_into().map_err(|_| KeyError::PublicKey)?;
        let key = minisign_verify::PublicKey::from_base64(base64).map_err(|_| KeyError::PublicKey)?;
        Ok(Self {
            id: KeyId(id),
            key,
            base64: base64.to_owned(),
        })
    }

    pub fn id(&self) -> KeyId {
        self.id
    }

    /// The key as it was given (canonical base64).
    pub fn as_base64(&self) -> &str {
        &self.base64
    }

    pub(crate) fn public_key(&self) -> &minisign_verify::PublicKey {
        &self.key
    }
}

impl fmt::Debug for ReleaseKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReleaseKey")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// The keys a release manifest's trust chain starts from, and the revoked key IDs.
#[derive(Debug, Clone)]
pub struct TrustRoots {
    keys: Vec<ReleaseKey>,
    revoked: BTreeSet<KeyId>,
}

impl TrustRoots {
    /// The given keys, without any whose ID is revoked.
    pub fn new(keys: impl IntoIterator<Item = ReleaseKey>, revoked: impl IntoIterator<Item = KeyId>) -> Self {
        let revoked: BTreeSet<KeyId> = revoked.into_iter().collect();
        let keys = keys
            .into_iter()
            .filter(|key| !revoked.contains(&key.id))
            .collect();
        Self { keys, revoked }
    }

    /// The keys compiled into this binary ([`TRUSTED_KEYS`], [`REVOKED_KEY_IDS`]), plus the
    /// development key in `dev-tools` builds.
    ///
    /// Fails closed: a trusted key that doesn't parse is left out, and a revoked ID that doesn't
    /// parse leaves no key at all, since it can't be told which key it meant. The tests check that
    /// every entry parses.
    pub fn embedded() -> Self {
        let Ok(revoked) = REVOKED_KEY_IDS
            .iter()
            .map(|id| KeyId::parse(id))
            .collect::<Result<Vec<_>, _>>()
        else {
            return Self::new([], []);
        };
        let keys = TRUSTED_KEYS.iter().filter_map(|key| ReleaseKey::parse(key).ok());
        #[cfg(feature = "dev-tools")]
        let keys = keys.chain(dev::key().cloned());
        Self::new(keys, revoked)
    }

    /// True when no key may sign: every release is then refused with "no release key configured".
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn keys(&self) -> &[ReleaseKey] {
        &self.keys
    }

    pub fn is_revoked(&self, id: KeyId) -> bool {
        self.revoked.contains(&id)
    }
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

    /// The example key of minisign's documentation, and the ID minisign prints for it.
    const EXAMPLE_KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    const EXAMPLE_ID: &str = "E7620F1842B4E81F";

    #[test]
    fn key_ids_are_read_and_printed_as_minisign_prints_them() {
        let key = ReleaseKey::parse(EXAMPLE_KEY).unwrap();
        assert_eq!(key.id().to_string(), EXAMPLE_ID);
        assert_eq!(KeyId::parse(EXAMPLE_ID).unwrap(), key.id());
        assert_eq!(key.as_base64(), EXAMPLE_KEY);

        let generated = minisign::KeyPair::generate_unencrypted_keypair().unwrap().pk;
        let key = ReleaseKey::parse(&generated.to_base64()).unwrap();
        let printed = format!(
            "{:016X}",
            u64::from_le_bytes(generated.keynum().try_into().unwrap())
        );
        assert_eq!(key.id().to_string(), printed);
    }

    #[test]
    fn only_canonical_ed25519_public_keys_are_keys() {
        let bytes = BASE64_STANDARD.decode(EXAMPLE_KEY).unwrap();
        let encode = |bytes: &[u8]| BASE64_STANDARD.encode(bytes);
        let mut prehashed_tag = bytes.clone();
        prehashed_tag[1] = b'D';
        let mut other_tag = bytes.clone();
        other_tag[0] = b'X';
        for bad in [
            String::new(),
            "RWQ".to_owned(),
            format!("{EXAMPLE_KEY}\n"),
            format!(" {EXAMPLE_KEY}"),
            EXAMPLE_KEY.trim_end_matches('3').to_owned(),
            encode(&bytes[..41]),
            encode(&[bytes.as_slice(), &[0]].concat()),
            encode(&prehashed_tag),
            encode(&other_tag),
        ] {
            assert_eq!(
                ReleaseKey::parse(&bad).err(),
                Some(KeyError::PublicKey),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn key_ids_are_sixteen_upper_case_hex_digits() {
        for bad in [
            "",
            "E7620F1842B4E81",
            "E7620F1842B4E81F0",
            "e7620f1842b4e81f",
            "G7620F1842B4E81F",
            "+7620F1842B4E81F",
            " E7620F1842B4E81F",
        ] {
            assert_eq!(KeyId::parse(bad), Err(KeyError::KeyId), "{bad:?}");
        }
        assert_eq!(
            KeyId::parse("0000000000000001").unwrap().to_string(),
            "0000000000000001"
        );
    }

    #[test]
    fn revoked_keys_are_no_roots() {
        let key = ReleaseKey::parse(EXAMPLE_KEY).unwrap();
        let roots = TrustRoots::new([key.clone()], []);
        assert!(!roots.is_empty());
        let roots = TrustRoots::new([key.clone()], [key.id()]);
        assert!(roots.is_empty() && roots.is_revoked(key.id()));
    }

    #[test]
    fn every_embedded_key_and_revoked_id_parses() {
        for key in TRUSTED_KEYS {
            ReleaseKey::parse(key).unwrap_or_else(|err| panic!("TRUSTED_KEYS: {key:?}: {err}"));
        }
        for id in REVOKED_KEY_IDS {
            KeyId::parse(id).unwrap_or_else(|err| panic!("REVOKED_KEY_IDS: {id:?}: {err}"));
        }
        let ids: BTreeSet<KeyId> = TRUSTED_KEYS
            .iter()
            .map(|key| ReleaseKey::parse(key).unwrap().id())
            .collect();
        assert_eq!(ids.len(), TRUSTED_KEYS.len(), "two trusted keys share an ID");
    }

    /// A release build trusts exactly the keys in `TRUSTED_KEYS` that aren't revoked; a `dev-tools`
    /// build also the development key, if one is set.
    #[test]
    fn the_embedded_roots_are_the_trusted_keys_without_the_revoked_ones() {
        let roots = TrustRoots::embedded();
        let trusted = TRUSTED_KEYS.iter().map(|key| ReleaseKey::parse(key).unwrap());
        #[cfg(feature = "dev-tools")]
        let trusted = trusted.chain(dev::key().cloned());
        let expected: Vec<KeyId> = trusted
            .map(|key| key.id())
            .filter(|id| !REVOKED_KEY_IDS.contains(&id.to_string().as_str()))
            .collect();
        let ids: Vec<KeyId> = roots.keys().iter().map(ReleaseKey::id).collect();
        assert_eq!(ids, expected);
        assert_eq!(roots.is_empty(), expected.is_empty());
    }

    /// `docs/release-key.pub` lists the same keys and revoked IDs as this file, in the same order.
    /// Besides comments (`#`) and blank lines it holds `key <ID> <base64>` and `revoked <ID>` lines.
    #[test]
    fn the_published_key_file_mirrors_the_embedded_lists() {
        let file = include_str!("../../../../docs/release-key.pub");
        let mut keys = Vec::new();
        let mut revoked = Vec::new();
        for line in file.lines() {
            let line = line.trim_end();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let words: Vec<&str> = line.split(' ').collect();
            match words.as_slice() {
                ["key", id, key] => {
                    let parsed = ReleaseKey::parse(key).unwrap_or_else(|err| panic!("{line:?}: {err}"));
                    assert_eq!(parsed.id().to_string(), *id, "{line:?}: the ID isn't the key's");
                    keys.push(*key);
                }
                ["revoked", id] => {
                    KeyId::parse(id).unwrap_or_else(|err| panic!("{line:?}: {err}"));
                    revoked.push(*id);
                }
                _ => panic!("docs/release-key.pub: unexpected line {line:?}"),
            }
        }
        assert_eq!(keys, TRUSTED_KEYS, "docs/release-key.pub and TRUSTED_KEYS differ");
        assert_eq!(
            revoked, REVOKED_KEY_IDS,
            "docs/release-key.pub and REVOKED_KEY_IDS differ"
        );
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_development_key_is_a_minisign_public_key_or_ignored() {
        use std::ffi::OsString;

        use super::dev::{DevKey, parse};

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

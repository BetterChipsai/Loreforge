//! Minisign signatures by a release key, in the one form installs accept (ADR-140).
//!
//! [`Signature::parse`] reads a detached signature file strictly, [`trust_set`] says which keys may
//! sign, and [`signer`] checks a signature with them. [`crate::manifest::verify`] is all three for a
//! release manifest; the release tooling also checks `SHA256SUMS` with them.

use base64::prelude::*;
use serde::{Deserialize, Serialize};

use crate::keys::{KeyId, ReleaseKey, TrustRoots};

/// The largest signature read.
pub const MAX_SIGNATURE_BYTES: usize = 4 * 1024;
/// What a key endorsement signs, followed by the endorsed public key (base64) as the manifest
/// lists it. The prefix keeps an endorsement from ever passing as a release signature, and back.
pub const ENDORSEMENT_CONTEXT: &str = "loreforge-key-endorsement-v1\n";

/// How the comment lines of a minisign signature start: the first line (untrusted, free text) and
/// the third (trusted: signed with the signature).
pub(crate) const UNTRUSTED_COMMENT: &str = "untrusted comment: ";
const TRUSTED_COMMENT: &str = "trusted comment: ";
/// Signature algorithm tags: Ed25519 over the BLAKE2b-512 hash of the file, and the legacy one over
/// the file itself.
const PREHASHED: &[u8] = b"ED";
const LEGACY: &[u8] = b"Ed";
/// Algorithm tag, key ID and signature; the global signature.
const SIGNATURE_BYTES: usize = 74;
const GLOBAL_SIGNATURE_BYTES: usize = 64;

/// Why a signature is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SignatureError {
    #[error("larger than {MAX_SIGNATURE_BYTES} bytes")]
    TooLarge,
    #[error("not a minisign signature")]
    Malformed,
    #[error("a legacy minisign signature, which installs refuse")]
    Legacy,
    #[error("signed by key {0}, which is not trusted")]
    UntrustedKey(KeyId),
    #[error("signature verification failed")]
    Mismatch,
}

/// A prehashed minisign signature in its canonical layout: four lines (the last line break is
/// optional), no carriage returns, and canonical base64. Only the untrusted comment's text is free,
/// and nothing reads it.
pub struct Signature {
    signature: minisign_verify::Signature,
    key_id: KeyId,
}

impl Signature {
    /// Reads a detached signature file. Nothing is verified yet: that takes [`signer`].
    pub fn parse(bytes: &[u8]) -> Result<Self, SignatureError> {
        if bytes.len() > MAX_SIGNATURE_BYTES {
            return Err(SignatureError::TooLarge);
        }
        let text = std::str::from_utf8(bytes).map_err(|_| SignatureError::Malformed)?;
        if text.contains('\r') {
            return Err(SignatureError::Malformed);
        }
        let text = text.strip_suffix('\n').unwrap_or(text);
        let lines: Vec<&str> = text.split('\n').collect();
        let [untrusted, signature, trusted, global] = lines.as_slice() else {
            return Err(SignatureError::Malformed);
        };
        if !untrusted.starts_with(UNTRUSTED_COMMENT) || !trusted.starts_with(TRUSTED_COMMENT) {
            return Err(SignatureError::Malformed);
        }
        let signature = BASE64_STANDARD
            .decode(signature)
            .map_err(|_| SignatureError::Malformed)?;
        let global = BASE64_STANDARD
            .decode(global)
            .map_err(|_| SignatureError::Malformed)?;
        if signature.len() != SIGNATURE_BYTES || global.len() != GLOBAL_SIGNATURE_BYTES {
            return Err(SignatureError::Malformed);
        }
        match &signature[..2] {
            PREHASHED => {}
            LEGACY => return Err(SignatureError::Legacy),
            _ => return Err(SignatureError::Malformed),
        }
        let key_id: [u8; 8] = signature[2..10]
            .try_into()
            .map_err(|_| SignatureError::Malformed)?;
        let signature = minisign_verify::Signature::decode(text).map_err(|_| SignatureError::Malformed)?;
        Ok(Self {
            signature,
            key_id: KeyId::from_bytes(key_id),
        })
    }

    /// The key the signature names. Only a hint which key to try, until [`signer`] has checked it.
    pub fn key_id(&self) -> KeyId {
        self.key_id
    }

    /// The trusted comment: signed with the file, so it counts only once [`signer`] has checked the
    /// signature.
    pub fn trusted_comment(&self) -> &str {
        self.signature.trusted_comment()
    }
}

/// One key endorsing the next: `signature` is a minisign signature of [`ENDORSEMENT_CONTEXT`]
/// followed by `public_key`. Its trusted comment carries no meaning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Endorsement {
    /// The endorsed key, as `minisign -P` takes it.
    pub public_key: String,
    /// The whole minisign signature (four lines), by a key already trusted.
    pub signature: String,
}

/// The key among `keys` that signed `data`. Legacy signatures never verify.
pub fn signer(keys: &[ReleaseKey], data: &[u8], signature: &Signature) -> Result<KeyId, SignatureError> {
    let mut named = false;
    for key in keys.iter().filter(|key| key.id() == signature.key_id) {
        named = true;
        if key.public_key().verify(data, &signature.signature, false).is_ok() {
            return Ok(key.id());
        }
    }
    Err(if named {
        SignatureError::Mismatch
    } else {
        SignatureError::UntrustedKey(signature.key_id)
    })
}

/// The roots plus every key endorsed, in order, by a key already trusted. A revoked key is never
/// added, a key ID already trusted is not added again, and an endorsement by an unknown key, or one
/// whose key or signature this version can't read, is skipped: an endorsement can only add a key,
/// so skipping one never trusts more, and a manifest signed by a key already trusted still
/// verifies when a later release endorses a key in a form only newer versions read.
pub fn trust_set(roots: &TrustRoots, endorsements: &[Endorsement]) -> Vec<ReleaseKey> {
    let mut keys = roots.keys().to_vec();
    for endorsement in endorsements {
        let Ok(key) = ReleaseKey::parse(&endorsement.public_key) else {
            continue;
        };
        let Ok(signature) = Signature::parse(endorsement.signature.as_bytes()) else {
            continue;
        };
        if roots.is_revoked(key.id()) || keys.iter().any(|known| known.id() == key.id()) {
            continue;
        }
        let message = [ENDORSEMENT_CONTEXT.as_bytes(), endorsement.public_key.as_bytes()].concat();
        if signer(&keys, &message, &signature).is_ok() {
            keys.push(key);
        }
    }
    keys
}

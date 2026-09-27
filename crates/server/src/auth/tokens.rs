//! 256-bit random tokens for sessions, setup, invites and password resets. Only their SHA-256 is
//! ever stored (ADR-031); the raw token lives in the client (cookie or URL fragment).

use base64::prelude::*;
use sha2::{Digest, Sha256};

/// Base64url (no padding) encoding of 32 bytes is always 43 characters.
const TOKEN_LEN: usize = 43;

pub struct Token {
    raw: String,
    hash: [u8; 32],
}

impl Token {
    pub fn generate() -> Self {
        let mut bytes = [0_u8; 32];
        getrandom::fill(&mut bytes).expect("the operating system provides randomness");
        let raw = BASE64_URL_SAFE_NO_PAD.encode(bytes);
        let hash = hash_token(&raw);
        Self { raw, hash }
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn hash(&self) -> [u8; 32] {
        self.hash
    }
}

pub fn hash_token(raw: &str) -> [u8; 32] {
    Sha256::digest(raw.as_bytes()).into()
}

/// Hashes a client-supplied token if it has the right shape. Malformed tokens can never match, so
/// callers treat `None` exactly like an unknown token.
pub fn parse_token(raw: &str) -> Option<[u8; 32]> {
    let raw = raw.trim();
    let well_formed = raw.len() == TOKEN_LEN
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    well_formed.then(|| hash_token(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_tokens_parse_back_to_their_hash() {
        let token = Token::generate();
        assert_eq!(token.raw().len(), TOKEN_LEN);
        assert_eq!(parse_token(token.raw()), Some(token.hash()));
        assert_ne!(Token::generate().raw(), token.raw());
    }

    #[test]
    fn malformed_tokens_are_rejected() {
        assert_eq!(parse_token(""), None);
        assert_eq!(parse_token("short"), None);
        assert_eq!(parse_token(&"a".repeat(42)), None);
        assert_eq!(parse_token(&format!("{}=", "a".repeat(42))), None);
    }
}

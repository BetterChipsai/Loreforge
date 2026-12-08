//! DM recovery keys (ADR-157): 150 random bits written as 30 Crockford base32 characters in six
//! groups of five (`7QX2M-0B4KD-…`), so a person can copy them by hand. Only the SHA-256 of the
//! 30 characters is stored. Reading back forgives case, spaces, hyphens and the letters that
//! Crockford base32 reads as digits (`O` as `0`, `I` and `L` as `1`).

use sha2::{Digest, Sha256};

/// Crockford base32: no `I`, `L`, `O` or `U`.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const GROUP_LEN: usize = 5;
/// Six groups of five: 30 characters of 5 bits each, 150 bits.
pub const KEY_LEN: usize = 6 * GROUP_LEN;

pub struct RecoveryKey {
    display: String,
    hash: [u8; 32],
}

impl RecoveryKey {
    pub fn generate() -> Self {
        let mut bytes = [0_u8; KEY_LEN];
        getrandom::fill(&mut bytes).expect("the operating system provides randomness");
        // 256 is a multiple of 32, so the low five bits of a random byte are uniform.
        let canonical: String = bytes
            .iter()
            .map(|byte| char::from(ALPHABET[usize::from(byte & 0x1f)]))
            .collect();
        let hash = hash_canonical(&canonical);
        let display = canonical
            .as_bytes()
            .chunks(GROUP_LEN)
            .map(|group| String::from_utf8_lossy(group).into_owned())
            .collect::<Vec<_>>()
            .join("-");
        Self { display, hash }
    }

    /// The key as the DM sees and saves it.
    pub fn display(&self) -> &str {
        &self.display
    }

    pub fn hash(&self) -> [u8; 32] {
        self.hash
    }
}

fn hash_canonical(canonical: &str) -> [u8; 32] {
    Sha256::digest(canonical.as_bytes()).into()
}

/// Hashes what a person typed if it can be a recovery key. A malformed key can never match, so
/// callers treat `None` exactly like a wrong key.
pub fn parse_recovery_key(raw: &str) -> Option<[u8; 32]> {
    let mut canonical = String::with_capacity(KEY_LEN);
    for c in raw.chars() {
        if c == '-' || c.is_whitespace() {
            continue;
        }
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        };
        if !c.is_ascii() || !ALPHABET.contains(&(c as u8)) || canonical.len() == KEY_LEN {
            return None;
        }
        canonical.push(c);
    }
    (canonical.len() == KEY_LEN).then(|| hash_canonical(&canonical))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_keys_are_six_groups_that_parse_back_to_their_hash() {
        let key = RecoveryKey::generate();
        let groups: Vec<&str> = key.display().split('-').collect();
        assert_eq!(groups.len(), 6, "{}", key.display());
        assert!(groups.iter().all(|group| group.len() == GROUP_LEN));
        assert!(key.display().bytes().all(|b| b == b'-' || ALPHABET.contains(&b)));
        assert_eq!(parse_recovery_key(key.display()), Some(key.hash()));
        assert_ne!(RecoveryKey::generate().display(), key.display());
    }

    #[test]
    fn typing_slips_are_forgiven() {
        let key = RecoveryKey::generate();
        let lower = key.display().to_ascii_lowercase();
        assert_eq!(parse_recovery_key(&lower), Some(key.hash()));
        let spaced = format!("  {}\n", key.display().replace('-', " "));
        assert_eq!(parse_recovery_key(&spaced), Some(key.hash()));
        let joined = key.display().replace('-', "");
        assert_eq!(parse_recovery_key(&joined), Some(key.hash()));
        // O for 0, I and L for 1.
        let digits = "01234-56789-ABCDE-FGHJK-MNPQR-STVWX";
        let letters = "oI234-56789-ABCDE-FGHJK-MNPQR-STVWX";
        assert_eq!(parse_recovery_key(letters), parse_recovery_key(digits));
        assert!(parse_recovery_key(digits).is_some());
        assert_eq!(
            parse_recovery_key("L1234-56789-ABCDE-FGHJK-MNPQR-STVWX"),
            parse_recovery_key("11234-56789-ABCDE-FGHJK-MNPQR-STVWX"),
        );
    }

    #[test]
    fn other_input_is_rejected() {
        let valid = "01234-56789-ABCDE-FGHJK-MNPQR-STVWX";
        assert!(parse_recovery_key(valid).is_some());
        for bad in [
            "",
            "01234-56789-ABCDE-FGHJK-MNPQR-STVW",
            "01234-56789-ABCDE-FGHJK-MNPQR-STVWXY",
            "U1234-56789-ABCDE-FGHJK-MNPQR-STVWX",
            "Ä1234-56789-ABCDE-FGHJK-MNPQR-STVWX",
            "01234_56789_ABCDE_FGHJK_MNPQR_STVWX",
        ] {
            assert_eq!(parse_recovery_key(bad), None, "{bad:?}");
        }
    }
}

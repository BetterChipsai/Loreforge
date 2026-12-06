//! The service's identifiers (`modules/dnd-rag/contract/README.md`, "Identifiers"), checked before
//! anything is sent: a malformed id never reaches the service and answers like an unknown one.

use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Entity and book ids: `^[a-z0-9][a-z0-9-]{0,199}$`.
pub fn is_entity_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=200).contains(&bytes.len())
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|&byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Book ids follow the entity id pattern.
pub fn is_book_id(id: &str) -> bool {
    is_entity_id(id)
}

/// Job ids: `^[0-9a-f]{12,32}$`.
pub fn is_job_id(id: &str) -> bool {
    is_lower_hex(id, 12..=32)
}

/// Session ids: `^[0-9a-f]{12,64}$`. The gateway only ever makes them ([`session_id`]); the tests
/// check what it makes against the contract's pattern.
#[cfg(test)]
pub fn is_session_id(id: &str) -> bool {
    is_lower_hex(id, 12..=64)
}

fn is_lower_hex(id: &str, lengths: std::ops::RangeInclusive<usize>) -> bool {
    lengths.contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

const RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// The longest file name in UTF-8 bytes (Linux's limit; 180 characters of a non-Latin script can
/// be more).
const MAX_NAME_BYTES: usize = 255;

/// A book's file name, as the service accepts it:
/// - 1–180 characters ending in `.pdf` (any case), and at most 255 bytes in UTF-8;
/// - no `/`, `\`, NUL, control characters or any of `<>:"|?*`;
/// - no leading `.` or space, no trailing space or dot before the extension, no `..`;
/// - not a Windows reserved device name, with any extension (`CON.pdf`, `com1.notes.pdf`).
pub fn is_upload_name(name: &str) -> bool {
    let length = name.chars().count();
    if !(1..=180).contains(&length) || name.len() > MAX_NAME_BYTES {
        return false;
    }
    let Some(split) = name.len().checked_sub(4) else {
        return false;
    };
    let (Some(stem), Some(extension)) = (name.get(..split), name.get(split..)) else {
        return false;
    };
    if !extension.eq_ignore_ascii_case(".pdf") {
        return false;
    }
    if name
        .chars()
        .any(|c| c.is_control() || matches!(c, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return false;
    }
    if name.starts_with(['.', ' ']) || stem.ends_with(['.', ' ']) || name.contains("..") {
        return false;
    }
    let device = stem.split('.').next().unwrap_or(stem).trim_end_matches(' ');
    !RESERVED_NAMES
        .iter()
        .any(|reserved| device.eq_ignore_ascii_case(reserved))
}

/// The service's session id for one DM's conversation: the first 32 hex digits of
/// `sha256("loreforge-rag/v1\0" ‖ user id ‖ conversation id)`. The conversation id is chosen by
/// the browser; mixing in the signed-in DM's own id means another DM sending the same id gets
/// another session, so no DM can address another's history.
pub fn session_id(user: Uuid, conversation: Uuid) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"loreforge-rag/v1\0");
    hasher.update(user.as_bytes());
    hasher.update(conversation.as_bytes());
    let digest = hasher.finalize();
    digest[..16].iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_ids_follow_the_contract() {
        for good in [
            "a",
            "0",
            "example-bestiary-1a2b3c4d-creature-ash-wyrmling-p12",
            &"a".repeat(200),
            // Uuids happen to match too.
            "0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
        ] {
            assert!(is_entity_id(good), "{good}");
        }
        for bad in ["", "-a", "A", "a_b", "a b", "a/b", "ä", &"a".repeat(201), "a.b"] {
            assert!(!is_entity_id(bad), "{bad}");
        }
    }

    #[test]
    fn job_and_session_ids_are_lower_hex() {
        assert!(is_job_id("3f2a9c1b7d4e"));
        assert!(is_job_id(&"a".repeat(32)));
        for bad in ["3f2a9c1b7d4", "3F2A9C1B7D4E", "3f2a9c1b7d4g", &"a".repeat(33)] {
            assert!(!is_job_id(bad), "{bad}");
        }
        assert!(is_session_id(&"0".repeat(64)));
        assert!(!is_session_id(&"0".repeat(65)));
    }

    #[test]
    fn upload_names_follow_the_contract() {
        for good in [
            "New Grimoire.pdf",
            "x.PDF",
            "Tables (2nd ed.).pdf",
            "Über Monster.pdf",
            "CONSOLE.pdf",
            "com10.pdf",
            &format!("{}.pdf", "a".repeat(176)),
        ] {
            assert!(is_upload_name(good), "{good}");
        }
        for bad in [
            "",
            ".pdf",
            "x.txt",
            "x.pdf.txt",
            "pdf",
            "../x.pdf",
            "a/b.pdf",
            "a\\b.pdf",
            "a\0b.pdf",
            "a\nb.pdf",
            "a:b.pdf",
            "a*b.pdf",
            "a?b.pdf",
            "a\"b.pdf",
            "a<b>.pdf",
            "a|b.pdf",
            ".hidden.pdf",
            " lead.pdf",
            "trail .pdf",
            "trail..pdf",
            "a..b.pdf",
            "CON.pdf",
            "con.pdf",
            "Con.notes.pdf",
            "NUL .pdf",
            "lpt9.pdf",
            "COM1.pdf",
            &format!("{}.pdf", "a".repeat(177)),
        ] {
            assert!(!is_upload_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn upload_names_fit_in_255_bytes() {
        // 180 characters, but two bytes each: 356 bytes.
        let wide = format!("{}.pdf", "ä".repeat(176));
        assert_eq!(wide.chars().count(), 180);
        assert!(!is_upload_name(&wide));
        // 125 two-byte characters and `.pdf`: exactly 254 bytes; one more character is 256.
        assert!(is_upload_name(&format!("{}.pdf", "ä".repeat(125))));
        assert!(!is_upload_name(&format!("{}.pdf", "ä".repeat(126))));
        // Three-byte characters: 83 of them and `.pdf` are 253 bytes, 84 are 256.
        assert!(is_upload_name(&format!("{}.pdf", "書".repeat(83))));
        assert!(!is_upload_name(&format!("{}.pdf", "書".repeat(84))));
        assert!(is_upload_name(&format!("{}x.pdf", "ä".repeat(125))), "255 bytes");
    }

    #[test]
    fn sessions_are_per_dm_and_conversation() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let conversation = Uuid::from_u128(42);
        let ours = session_id(a, conversation);
        assert_eq!(ours.len(), 32);
        assert!(is_session_id(&ours));
        assert_eq!(ours, session_id(a, conversation), "stable");
        assert_ne!(ours, session_id(b, conversation), "another DM, another session");
        assert_ne!(ours, session_id(a, Uuid::from_u128(43)));
    }
}

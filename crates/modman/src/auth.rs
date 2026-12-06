//! The bearer token Loreforge sends (ADR-152). The manager makes it on its first start and keeps it
//! in a file on a volume that only it and Loreforge mount, readable by Loreforge's group.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

pub struct Token(String);

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

/// 64 hexadecimal characters.
fn valid(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Token {
    /// Reads the token at `path`.
    pub fn read(path: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(path)?;
        let token = text.trim();
        if valid(token) {
            Ok(Self(token.to_owned()))
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} doesn't hold a token", path.display()),
            ))
        }
    }

    /// Reads the token at `path`, or makes one there: mode 0640, owned by `group` when given so
    /// that Loreforge can read it.
    pub fn load_or_create(path: &Path, group: Option<u32>) -> io::Result<Self> {
        match Self::read(path) {
            Ok(token) => return Ok(token),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|err| io::Error::other(err.to_string()))?;
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let dir = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let partial = dir.join(".token.partial");
        let _ = fs::remove_file(&partial);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o640);
        }
        let mut file = options.open(&partial)?;
        #[cfg(unix)]
        if let Some(group) = group {
            rustix::fs::fchown(&file, None, Some(rustix::fs::Gid::from_raw(group)))?;
        }
        #[cfg(not(unix))]
        let _ = group;
        file.write_all(token.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        fs::rename(&partial, path)?;
        tracing::info!(path = %path.display(), "made the module manager's token");
        Ok(Self(token))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Compares in constant time for a given length.
    pub fn matches(&self, presented: &str) -> bool {
        let expected = self.0.as_bytes();
        let presented = presented.as_bytes();
        if expected.len() != presented.len() {
            return false;
        }
        expected
            .iter()
            .zip(presented)
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_once_then_read() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("auth/token");
        let made = Token::load_or_create(&path, None).expect("made");
        assert!(valid(made.expose()));
        let again = Token::load_or_create(&path, None).expect("read");
        assert_eq!(made.expose(), again.expose());
        assert_eq!(Token::read(&path).expect("read").expose(), made.expose());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("there").permissions().mode();
            assert_eq!(mode & 0o777, 0o640);
        }
        assert!(made.matches(again.expose()));
        assert!(!made.matches(&"0".repeat(64)));
        assert!(!made.matches(""));
        assert_eq!(format!("{made:?}"), "Token(..)");
    }

    #[test]
    fn a_damaged_file_is_an_error_not_a_new_token() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("token");
        fs::write(&path, "short").expect("written");
        assert!(Token::load_or_create(&path, None).is_err());
    }
}

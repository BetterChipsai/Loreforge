//! The token of a module's service: what Loreforge sends it with every request. Loreforge makes it
//! and keeps it in `DATA_DIR/<key>.token`, and the module manager gives it to the service with
//! every install and update.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

/// 64 hexadecimal characters, as Loreforge makes them.
fn made(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The token of the module `key`: read from `<key>.token` in `data_dir`, or made there (mode 0600)
/// the first time. A damaged file is an error, never replaced: the installed service still expects
/// the token it holds.
pub fn service_token(data_dir: &Path, key: &str) -> io::Result<String> {
    let name = format!("{key}.token");
    let path = data_dir.join(&name);
    match fs::read_to_string(&path) {
        Ok(text) if made(text.trim()) => return Ok(text.trim().to_owned()),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} doesn't hold a token", path.display()),
            ));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| io::Error::other(err.to_string()))?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let partial = data_dir.join(format!("{name}.partial"));
    let _ = fs::remove_file(&partial);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&partial)?;
    file.write_all(token.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    drop(file);
    fs::rename(&partial, &path)?;
    tracing::info!(module = key, path = %path.display(), "made the module's token");
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::service_token;

    #[test]
    fn each_module_keeps_a_token_of_its_own() {
        let dir = tempfile::tempdir().expect("a folder");
        let speech = service_token(dir.path(), "speech").expect("made");
        assert_eq!(speech.len(), 64);
        assert_eq!(service_token(dir.path(), "speech").expect("read"), speech);
        assert_ne!(service_token(dir.path(), "maps").expect("made"), speech);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = std::fs::metadata(dir.path().join("speech.token")).expect("the file");
            assert_eq!(file.permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn a_damaged_token_is_kept_and_reported() {
        let dir = tempfile::tempdir().expect("a folder");
        std::fs::write(dir.path().join("speech.token"), "short\n").expect("written");
        assert!(service_token(dir.path(), "speech").is_err());
        let kept = std::fs::read_to_string(dir.path().join("speech.token")).expect("still there");
        assert_eq!(kept, "short\n");
    }
}

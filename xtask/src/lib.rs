//! The release tooling behind `cargo xtask` (ADR-142), as a library: the commands in `main.rs` call
//! it, and the server's tests check that a release it makes verifies with the server's own code
//! (`crates/server/tests/release_tooling.rs`).
//!
//! - [`source`]: facts read from the repository's own files (versions, constants, the runtime
//!   stage), in the working tree or at a revision.
//! - [`changelog`]: `CHANGELOG.md`, its entries and their `Update:` markers.
//! - [`release`]: `release-keygen`, `release-manifest`, `release-sign` and `release-verify`.
//! - [`release_check`]: `release-check`, whether a commit may be released as a tag.
//! - [`authors`]: `check-authors`, the noreply rule for commit emails.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub mod authors;
pub mod changelog;
pub mod release;
pub mod release_check;
pub mod source;

pub type Result<T = ()> = std::result::Result<T, String>;

/// The workspace root.
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the workspace")
        .to_path_buf()
}

/// `git` in `repo`, with nothing from a calling git (a hook, say) steering it elsewhere.
fn git_command(repo: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .stdin(Stdio::null());
    command
}

/// Runs `git` in `repo` and returns its standard output; an exit other than 0 is an error with
/// git's own message.
pub fn git<S: AsRef<OsStr>>(repo: &Path, args: &[S]) -> Result<String> {
    let out = git_command(repo)
        .args(args)
        .output()
        .map_err(|err| format!("could not run git: {err}"))?;
    if !out.status.success() {
        let shown: Vec<String> = args
            .iter()
            .map(|arg| arg.as_ref().to_string_lossy().into_owned())
            .collect();
        return Err(format!(
            "`git {}` failed: {}",
            shown.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    String::from_utf8(out.stdout).map_err(|_| "git printed something that isn't UTF-8".to_owned())
}

/// Runs `git` in `repo` for its answer alone: `Ok(true)` for exit 0, `Ok(false)` for exit 1, and an
/// error for anything else (git's own failures exit 128).
pub fn git_answers<S: AsRef<OsStr>>(repo: &Path, args: &[S]) -> Result<bool> {
    let out = git_command(repo)
        .args(args)
        .output()
        .map_err(|err| format!("could not run git: {err}"))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(format!(
            "git failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )),
    }
}

/// Test helpers: throwaway git repositories with commits by the identities a test names.
#[cfg(test)]
pub(crate) mod testing {
    #![allow(clippy::unwrap_used)]

    use std::fs;
    use std::path::Path;
    use std::process::Command;

    /// `git` in `repo` as a test runs it: no global or system configuration, no signing, and the
    /// author and committer a test names.
    pub(crate) fn git_as(repo: &Path, author: &str, committer: &str, args: &[&str]) -> String {
        let (author_name, author_email) = identity(author);
        let (committer_name, committer_email) = identity(committer);
        let out = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "tag.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_AUTHOR_NAME", author_name)
            .env("GIT_AUTHOR_EMAIL", author_email)
            .env("GIT_COMMITTER_NAME", committer_name)
            .env("GIT_COMMITTER_EMAIL", committer_email)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// `Name <email>` → (`Name`, `email`).
    fn identity(text: &str) -> (&str, &str) {
        let (name, email) = text.split_once(" <").unwrap();
        (name, email.trim_end_matches('>'))
    }

    /// The noreply identity tests commit as unless they name another.
    pub(crate) const ME: &str = "Owner <1234+owner@users.noreply.github.com>";

    pub(crate) fn git(repo: &Path, args: &[&str]) -> String {
        git_as(repo, ME, ME, args)
    }

    /// An empty repository on branch `main`, whose own identity is [`ME`]: what the tooling's
    /// plain `git` calls read there (`git var GIT_COMMITTER_IDENT`) never comes from the machine's.
    pub(crate) fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "--quiet"]);
        let (name, email) = identity(ME);
        git(dir.path(), &["config", "user.name", name]);
        git(dir.path(), &["config", "user.email", email]);
        dir
    }

    /// Writes `files` (path, content) into `repo` and commits them with `message`, as `author` and
    /// `committer`. Returns the commit's SHA.
    pub(crate) fn commit_as(
        repo: &Path,
        author: &str,
        committer: &str,
        message: &str,
        files: &[(&str, &str)],
    ) -> String {
        for (path, content) in files {
            let path = repo.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        git(repo, &["add", "--all"]);
        git_as(
            repo,
            author,
            committer,
            &["commit", "--quiet", "--allow-empty", "-m", message],
        );
        git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
    }

    pub(crate) fn commit(repo: &Path, message: &str, files: &[(&str, &str)]) -> String {
        commit_as(repo, ME, ME, message, files)
    }
}

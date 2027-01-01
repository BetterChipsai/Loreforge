//! Facts the release tooling reads from the repository's own files: the versions, the constants an
//! update is judged by (`version::RUNTIME`, `version::LAUNCHER_FORMAT`, `rag::CONTRACT_VERSION`),
//! the release keys and the Dockerfile's runtime stage. Read as text, the way the end-to-end fake
//! of GitHub reads them (`web/e2e-updates/fake-github.mjs`), so the tooling never builds the server;
//! `crates/server/tests/release_tooling.rs` checks that what is read here is what the server
//! compiles.

use std::fs;
use std::io;
use std::path::Path;

use semver::Version;

use crate::{Result, git, git_answers};

pub const CARGO_TOML: &str = "Cargo.toml";
pub const CARGO_LOCK: &str = "Cargo.lock";
pub const PACKAGE_JSON: &str = "web/package.json";
pub const PACKAGE_LOCK: &str = "web/package-lock.json";
pub const CHANGELOG: &str = "CHANGELOG.md";
pub const DOCKERFILE: &str = "Dockerfile";
pub const BRAND: &str = "brand.json";
pub const KEYS_RS: &str = "crates/release/src/keys.rs";
/// Where the release keys were up to 0.2.0, before `crates/release` (ADR-163). Older tags are still
/// read: what their installs trust.
pub const OLD_KEYS_RS: &str = "crates/server/src/update/keys.rs";
pub const VERSION_RS: &str = "crates/server/src/version.rs";
pub const RAG_RS: &str = "crates/server/src/rag/mod.rs";
/// Key endorsements every release carries (ADR-140), when the owner has rotated the key: a JSON
/// array of `{"publicKey", "signature"}`. Missing until then.
pub const ENDORSEMENTS: &str = "docs/release-key-endorsements.json";
/// The modules every release lists (ADR-163), as [`crate::release::parse_modules`] reads them.
/// Releases up to 0.2.0 have none.
pub const MODULES: &str = "modules/release.json";

/// The repository's files in the working tree, or as a revision has them.
pub struct Tree<'a> {
    repo: &'a Path,
    rev: Option<String>,
}

impl<'a> Tree<'a> {
    pub fn working(repo: &'a Path) -> Self {
        Self { repo, rev: None }
    }

    /// The files of commit `rev` (a full SHA, a tag, …).
    pub fn at(repo: &'a Path, rev: &str) -> Self {
        Self {
            repo,
            rev: Some(rev.to_owned()),
        }
    }

    pub fn repo(&self) -> &Path {
        self.repo
    }

    /// Where the files come from, for messages.
    pub fn describe(&self) -> String {
        match &self.rev {
            None => "the working tree".to_owned(),
            Some(rev) => format!("commit {rev}"),
        }
    }

    /// The file at `path` (relative to the repository, with `/`), with Windows line ends made
    /// `\n`, or `None` when there is none.
    pub fn read(&self, path: &str) -> Result<Option<String>> {
        let text = match &self.rev {
            None => match fs::read_to_string(self.repo.join(path)) {
                Ok(text) => text,
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(format!("reading {path}: {err}")),
            },
            Some(rev) => {
                let object = format!("{rev}:{path}");
                if !git_answers(self.repo, &["cat-file", "-e", &object]).unwrap_or(false) {
                    return Ok(None);
                }
                git(self.repo, &["show", &object])?
            }
        };
        Ok(Some(text.replace("\r\n", "\n")))
    }

    /// [`Tree::read`], where the file must be there.
    pub fn require(&self, path: &str) -> Result<String> {
        self.read(path)?
            .ok_or_else(|| format!("{path} is missing in {}", self.describe()))
    }
}

/// The value of `pub const <name>: <type> = <value>;` in Rust source, without the quotes of a
/// string: `None` when there is no such constant.
pub fn rust_const(source: &str, name: &str) -> Option<String> {
    let rest = const_value(source, name)?;
    let end = rest.find(';')?;
    let value = rest[..end].trim();
    Some(
        value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .unwrap_or(value)
            .to_owned(),
    )
}

/// The strings of `pub const <name>: &[&str] = &[...];` in Rust source: `None` when there is no
/// such constant. Line comments inside the list are skipped; a `//` inside a string (base64 has
/// `/`) is part of it.
pub fn rust_str_list(source: &str, name: &str) -> Option<Vec<String>> {
    let rest = const_value(source, name)?.trim_start();
    let rest = rest.strip_prefix("&[")?;
    let mut items = Vec::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let mut item = String::new();
                loop {
                    match chars.next()? {
                        '"' => break,
                        // Keys and key IDs have no escapes; keep what follows the backslash.
                        '\\' => item.push(chars.next()?),
                        c => item.push(c),
                    }
                }
                items.push(item);
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            ']' => return Some(items),
            _ => {}
        }
    }
    None
}

/// What follows the `=` of `pub const <name>:` at the start of a line.
fn const_value<'s>(source: &'s str, name: &str) -> Option<&'s str> {
    let needle = format!("pub const {name}:");
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        if line.trim_start().starts_with(&needle) {
            let rest = &source[offset..];
            let rest = &rest[rest.find(&needle)? + needle.len()..];
            return Some(&rest[rest.find('=')? + 1..]);
        }
        offset += line.len();
    }
    None
}

/// The Dockerfile's `runtime` stage, from its `FROM` to the next stage or the end: its lines
/// trimmed, without blank lines or comments, each ended by a line break. The same text
/// `version::RUNTIME_STAGE_SHA256` digests (crates/server/src/version.rs).
pub fn runtime_stage(dockerfile: &str) -> Option<String> {
    let mut lines = dockerfile.lines().map(str::trim);
    let from = lines.find(|line| line.starts_with("FROM ") && line.ends_with(" AS runtime"))?;
    let mut stage = format!("{from}\n");
    for line in lines.take_while(|line| !line.starts_with("FROM ")) {
        if !line.is_empty() && !line.starts_with('#') {
            stage.push_str(line);
            stage.push('\n');
        }
    }
    Some(stage)
}

/// `version` of `[workspace.package]` in the workspace's Cargo.toml.
pub fn workspace_version(cargo_toml: &str) -> Option<String> {
    let mut in_section = false;
    for line in cargo_toml.lines().map(str::trim) {
        if line.starts_with('[') {
            in_section = line == "[workspace.package]";
            continue;
        }
        if in_section && let Some(value) = toml_string(line, "version") {
            return Some(value);
        }
    }
    None
}

/// The name and version of each package of the workspace itself in Cargo.lock: those without a
/// `source`.
pub fn lock_members(cargo_lock: &str) -> Vec<(String, String)> {
    let mut members = Vec::new();
    for block in cargo_lock.split("[[package]]").skip(1) {
        let mut name = None;
        let mut version = None;
        let mut sourced = false;
        for line in block.lines().map(str::trim) {
            if line.starts_with('[') {
                break;
            }
            if let Some(value) = toml_string(line, "name") {
                name = Some(value);
            } else if let Some(value) = toml_string(line, "version") {
                version = Some(value);
            } else if line.starts_with("source =") {
                sourced = true;
            }
        }
        if let (Some(name), Some(version), false) = (name, version, sourced) {
            members.push((name, version));
        }
    }
    members
}

/// `key = "value"` → `value`.
fn toml_string(line: &str, key: &str) -> Option<String> {
    let rest = line.strip_prefix(key)?.trim_start().strip_prefix('=')?.trim();
    Some(rest.strip_prefix('"')?.strip_suffix('"')?.to_owned())
}

/// Every place the release version is written, with what it says there (`None`: nothing).
pub fn versions(tree: &Tree) -> Result<Vec<(String, Option<String>)>> {
    let mut found = Vec::new();
    found.push((
        "Cargo.toml [workspace.package]".to_owned(),
        workspace_version(&tree.require(CARGO_TOML)?),
    ));
    let members = lock_members(&tree.require(CARGO_LOCK)?);
    if members.is_empty() {
        found.push(("Cargo.lock (the workspace's packages)".to_owned(), None));
    }
    for (name, version) in members {
        found.push((format!("Cargo.lock ({name})"), Some(version)));
    }
    let package = json(&tree.require(PACKAGE_JSON)?, PACKAGE_JSON)?;
    found.push((
        PACKAGE_JSON.to_owned(),
        package["version"].as_str().map(ToOwned::to_owned),
    ));
    let lock = json(&tree.require(PACKAGE_LOCK)?, PACKAGE_LOCK)?;
    found.push((
        PACKAGE_LOCK.to_owned(),
        lock["version"].as_str().map(ToOwned::to_owned),
    ));
    found.push((
        format!("{PACKAGE_LOCK} (packages[\"\"])"),
        lock["packages"][""]["version"].as_str().map(ToOwned::to_owned),
    ));
    Ok(found)
}

/// The one version every place in [`versions`] agrees on, a release version `x.y.z`.
pub fn agreed_version(tree: &Tree) -> Result<Version> {
    let found = versions(tree)?;
    let first = found.first().and_then(|(_, version)| version.clone());
    let agree = first.is_some() && found.iter().all(|(_, version)| *version == first);
    let Some(version) = first.filter(|_| agree) else {
        let listed: Vec<String> = found
            .iter()
            .map(|(place, version)| format!("  {place}: {}", version.as_deref().unwrap_or("(none)")))
            .collect();
        return Err(format!(
            "the versions in {} don't agree:\n{}\nSet one version in Cargo.toml and web/package.json, then run `cargo update --workspace` and `npm install --prefix web` to update the lock files.",
            tree.describe(),
            listed.join("\n")
        ));
    };
    parse_release_version(&version).ok_or_else(|| {
        format!(
            "the version {version} is not a release version like 1.2.3 (no pre-release, no build metadata)"
        )
    })
}

fn json(text: &str, path: &str) -> Result<serde_json::Value> {
    serde_json::from_str(text).map_err(|err| format!("{path} is not JSON: {err}"))
}

pub use loreforge_release::manifest::parse_release_version;

/// The constants a release is judged by, as `tree` has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateConstants {
    /// `version::RUNTIME`.
    pub runtime: Option<String>,
    /// `version::LAUNCHER_FORMAT`.
    pub launcher_format: Option<u32>,
    /// `rag::CONTRACT_VERSION`.
    pub sourcebooks_contract: Option<u32>,
    /// Whether [`MODULES`] lists Sourcebooks, so that its installs get a new service from the
    /// module manager (ADR-163).
    pub sourcebooks_listed: bool,
    /// The Dockerfile's runtime stage ([`runtime_stage`]).
    pub runtime_stage: Option<String>,
}

impl UpdateConstants {
    pub fn read(tree: &Tree) -> Result<Self> {
        let version_rs = tree.read(VERSION_RS)?.unwrap_or_default();
        let rag_rs = tree.read(RAG_RS)?.unwrap_or_default();
        let dockerfile = tree.read(DOCKERFILE)?.unwrap_or_default();
        Ok(Self {
            runtime: rust_const(&version_rs, "RUNTIME"),
            launcher_format: rust_const(&version_rs, "LAUNCHER_FORMAT").and_then(|n| n.parse().ok()),
            sourcebooks_contract: rust_const(&rag_rs, "CONTRACT_VERSION").and_then(|n| n.parse().ok()),
            sourcebooks_listed: tree
                .read(MODULES)?
                .and_then(|text| serde_json::from_str::<Vec<serde_json::Value>>(&text).ok())
                .is_some_and(|modules| modules.iter().any(|module| module["key"] == "sourcebooks")),
            runtime_stage: runtime_stage(&dockerfile),
        })
    }
}

/// The release keys compiled into what `tree` builds (`TRUSTED_KEYS`, `REVOKED_KEY_IDS`): in
/// [`KEYS_RS`], or in [`OLD_KEYS_RS`] in a tree that doesn't have that file yet.
pub fn release_keys(tree: &Tree) -> Result<(Vec<String>, Vec<String>)> {
    let (path, keys_rs) = match tree.read(KEYS_RS)? {
        Some(keys_rs) => (KEYS_RS, keys_rs),
        None => match tree.read(OLD_KEYS_RS)? {
            Some(keys_rs) => (OLD_KEYS_RS, keys_rs),
            None => return Err(format!("{KEYS_RS} is missing in {}", tree.describe())),
        },
    };
    let trusted = rust_str_list(&keys_rs, "TRUSTED_KEYS")
        .ok_or_else(|| format!("{path} has no `pub const TRUSTED_KEYS: &[&str] = &[...];`"))?;
    let revoked = rust_str_list(&keys_rs, "REVOKED_KEY_IDS")
        .ok_or_else(|| format!("{path} has no `pub const REVOKED_KEY_IDS: &[&str] = &[...];`"))?;
    Ok((trusted, revoked))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn constants_are_read_from_rust_source() {
        let source = "/// The `pub const RUNTIME: &str` below.\npub const RUNTIME: &str = \"debian-trixie.1\";\n\
                      pub const LAUNCHER_FORMAT: u32 = 1;\n    pub const NESTED: u32 = 7;\n";
        assert_eq!(rust_const(source, "RUNTIME").as_deref(), Some("debian-trixie.1"));
        assert_eq!(rust_const(source, "LAUNCHER_FORMAT").as_deref(), Some("1"));
        assert_eq!(rust_const(source, "NESTED").as_deref(), Some("7"));
        assert_eq!(rust_const(source, "MISSING"), None);
        assert_eq!(rust_const(source, "RUNTIM"), None);
    }

    #[test]
    fn string_lists_are_read_from_rust_source() {
        let empty = "pub const TRUSTED_KEYS: &[&str] = &[];\n";
        assert_eq!(rust_str_list(empty, "TRUSTED_KEYS"), Some(vec![]));
        let two = "pub const TRUSTED_KEYS: &[&str] = &[\n    // the first key\n    \"RWQa\",\n    \"RWQb\", // \"not this\"\n];\n";
        assert_eq!(
            rust_str_list(two, "TRUSTED_KEYS"),
            Some(vec!["RWQa".to_owned(), "RWQb".to_owned()])
        );
        let inline = "pub const REVOKED_KEY_IDS: &[&str] = &[\"0123456789ABCDEF\"];";
        assert_eq!(
            rust_str_list(inline, "REVOKED_KEY_IDS"),
            Some(vec!["0123456789ABCDEF".to_owned()])
        );
        assert_eq!(rust_str_list(inline, "TRUSTED_KEYS"), None);
        // Base64 can hold `//`: it is part of the key, not a comment.
        let slashes = "pub const TRUSTED_KEYS: &[&str] = &[\n    \"RWQab//cd+/ef==\", // the key\n    // \"RWQnot\"\n];\n";
        assert_eq!(
            rust_str_list(slashes, "TRUSTED_KEYS"),
            Some(vec!["RWQab//cd+/ef==".to_owned()])
        );
        // An unfinished list or string is no list.
        assert_eq!(
            rust_str_list("pub const TRUSTED_KEYS: &[&str] = &[\"RWQa\",\n", "TRUSTED_KEYS"),
            None
        );
        assert_eq!(
            rust_str_list("pub const TRUSTED_KEYS: &[&str] = &[\"RWQa];\n", "TRUSTED_KEYS"),
            None
        );
    }

    #[test]
    fn the_server_s_constants_are_found_where_the_tooling_reads_them() {
        let tree_root = crate::root();
        let tree = Tree::working(&tree_root);
        let constants = UpdateConstants::read(&tree).unwrap();
        assert!(constants.runtime.unwrap().starts_with("debian-"));
        assert!(constants.launcher_format.unwrap() >= 1);
        assert!(constants.sourcebooks_contract.unwrap() >= 1);
        assert!(constants.sourcebooks_listed);
        assert!(constants.runtime_stage.unwrap().starts_with("FROM debian:"));
        release_keys(&tree).unwrap();
    }

    /// Releases up to 0.2.0 have the keys in the server's own file, which now only passes the shared
    /// crate's on: a tree is read where it has them.
    #[test]
    fn older_trees_keep_their_keys_where_they_had_them() {
        let keys = |key: &str| {
            format!(
                "pub const TRUSTED_KEYS: &[&str] = &[\"{key}\"];\npub const REVOKED_KEY_IDS: &[&str] = &[];\n"
            )
        };
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let tree = Tree::working(dir.path());
        let missing = release_keys(&tree).unwrap_err();
        assert!(missing.contains(KEYS_RS), "{missing}");
        write(OLD_KEYS_RS, &keys("old"));
        assert_eq!(release_keys(&tree).unwrap().0, ["old"]);
        write(KEYS_RS, &keys("new"));
        assert_eq!(release_keys(&tree).unwrap().0, ["new"]);
        // A new file without the lists is a mistake, not a reason to read the old one.
        write(KEYS_RS, "");
        let empty = release_keys(&tree).unwrap_err();
        assert!(
            empty.contains(KEYS_RS) && empty.contains("TRUSTED_KEYS"),
            "{empty}"
        );
    }

    #[test]
    fn the_runtime_stage_is_its_lines_that_count() {
        let dockerfile = "FROM rust AS build\nRUN x\nFROM scratch AS artifact\nCOPY a /a\n# --- runtime\nFROM debian:trixie-slim AS runtime\n# a note\n\n  USER 1  \nFROM scratch AS later\nRUN y\n";
        assert_eq!(
            runtime_stage(dockerfile).unwrap(),
            "FROM debian:trixie-slim AS runtime\nUSER 1\n"
        );
        assert_eq!(runtime_stage("FROM debian AS build\n"), None);
    }

    #[test]
    fn versions_are_read_from_the_manifests() {
        let toml = "[workspace]\nmembers = []\n\n[workspace.package]\nedition = \"2024\"\nversion = \"0.2.0\"\n\n[workspace.dependencies]\nversion = \"9\"\n";
        assert_eq!(workspace_version(toml).as_deref(), Some("0.2.0"));
        let lock = "version = 4\n\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\nsource = \"registry+https://example.org\"\n\n[[package]]\nname = \"loreforge-server\"\nversion = \"0.2.0\"\ndependencies = [\n \"a\",\n]\n";
        assert_eq!(
            lock_members(lock),
            vec![("loreforge-server".to_owned(), "0.2.0".to_owned())]
        );
    }

    #[test]
    fn release_versions_are_plain_and_canonical() {
        assert!(parse_release_version("0.2.0").is_some());
        for bad in ["v0.2.0", "0.2", "0.2.0-rc.1", "0.2.0+b", "00.2.0", " 0.2.0"] {
            assert!(parse_release_version(bad).is_none(), "{bad}");
        }
    }
}

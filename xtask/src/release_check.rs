//! `release-check`: whether a commit may be released as tag `vX.Y.Z` (ADR-142).
//!
//! `release-check <tag>` checks the tag's commit (`HEAD` while the tag doesn't exist yet):
//! - the versions agree (Cargo.toml, Cargo.lock, web/package.json, web/package-lock.json) and
//!   are the tag's;
//! - the tag is newer than every other `v*` tag, and its commit is on `origin/main`;
//! - `TRUSTED_KEYS` is not empty, so installs can verify the release, and every key it adds since
//!   the previous release is endorsed for the installs that run that one;
//! - `CHANGELOG.md` has the version's entry with its `Update:` marker, and `in-app` is refused for
//!   a build when, since the previous release, something changed that only an image brings: the
//!   Dockerfile's runtime stage or `LAUNCHER_FORMAT` (both builds), or `rag::CONTRACT_VERSION` after
//!   a release that doesn't list Sourcebooks as a module (the Sourcebooks build);
//! - a changed runtime stage came with a new `version::RUNTIME`, which keeps every later release
//!   off the older images;
//! - every commit email is a noreply address ([`crate::authors`]), and so is the tagger of an
//!   annotated tag (or, before the tag exists, the address `git tag -a` would record).
//!
//! The previous release is `--since <tag>` when given (the release workflow passes GitHub's latest
//! published release), else the newest `vX.Y.Z` tag below this one: pre-release tags never count.
//!
//! `release-check --consistency` checks what holds at any commit: the versions agree,
//! `CHANGELOG.md` parses, and so does the list of modules (`modules/release.json`), when there is
//! one. `cargo xtask ci --quick` runs it.

use std::cmp::Ordering;
use std::path::Path;

use loreforge_release::keys::{KeyId, ReleaseKey};
use loreforge_release::signature::trust_set;
use semver::Version;

use crate::changelog::{self, Delivery};
use crate::release;
use crate::source::{self, Tree, UpdateConstants, parse_release_version};
use crate::{Result, authors, git, git_answers};

/// The branch every release comes from.
pub const MAIN: &str = "refs/remotes/origin/main";

/// The checks of `--consistency`, on `tree`: the version they agree on.
pub fn consistency(tree: &Tree) -> Result<Version> {
    let version = source::agreed_version(tree)?;
    changelog::parse(&tree.require(source::CHANGELOG)?)?;
    release::read_modules(tree)?;
    Ok(version)
}

/// What changed since the previous release that an in-app update can't bring.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageChanges {
    /// The Dockerfile's runtime stage, or `LAUNCHER_FORMAT`: every build needs the new image.
    pub both: Vec<String>,
    /// `rag::CONTRACT_VERSION`, after a release that doesn't list Sourcebooks as a module: such an
    /// install refuses the update, and its service comes only with new images.
    pub rag: Vec<String>,
}

/// Compares the constants an update is judged by at the previous release and now. A value
/// missing on either side counts as changed.
pub fn image_changes(previous: &UpdateConstants, now: &UpdateConstants) -> ImageChanges {
    let mut changes = ImageChanges::default();
    if previous.runtime_stage.is_none() || previous.runtime_stage != now.runtime_stage {
        changes.both.push("the Dockerfile's runtime stage".to_owned());
    }
    if previous.launcher_format.is_none() || previous.launcher_format != now.launcher_format {
        changes
            .both
            .push("the launcher format (version::LAUNCHER_FORMAT)".to_owned());
    }
    // A listed Sourcebooks waits for its own update instead (ADR-163).
    if !previous.sourcebooks_listed
        && (previous.sourcebooks_contract.is_none()
            || previous.sourcebooks_contract != now.sourcebooks_contract)
    {
        changes
            .rag
            .push("the Sourcebooks service contract (rag::CONTRACT_VERSION)".to_owned());
    }
    changes
}

/// Whether `now` is a newer runtime than `before`: another Debian release, or the same one with a
/// higher generation (`debian-trixie.2` after `debian-trixie.1`).
pub fn runtime_counted_up(before: &str, now: &str) -> bool {
    let split = |runtime: &str| {
        runtime
            .rsplit_once('.')
            .and_then(|(name, generation)| Some((name.to_owned(), generation.parse::<u32>().ok()?)))
    };
    match (split(before), split(now)) {
        (Some((old_name, old_generation)), Some((new_name, new_generation))) if old_name == new_name => {
            new_generation > old_generation
        }
        _ => before != now,
    }
}

/// The problem when the runtime stage changed since `since` but `version::RUNTIME` didn't count
/// up. `imageRequired` only reaches installs for the one release that changed the image; the
/// runtime every later release names is what keeps them off older images (ADR-140).
pub fn runtime_problem(before: &UpdateConstants, now: &UpdateConstants, since: &str) -> Option<String> {
    let (Some(old_stage), Some(new_stage)) = (&before.runtime_stage, &now.runtime_stage) else {
        return None;
    };
    if old_stage == new_stage {
        return None;
    }
    let old = before.runtime.as_deref().unwrap_or("(none)");
    let new = now.runtime.as_deref().unwrap_or("(none)");
    if runtime_counted_up(old, new) {
        return None;
    }
    Some(format!(
        "the Dockerfile's runtime stage changed since {since}, but version::RUNTIME is {new} (was {old}): count up its generation and set RUNTIME_STAGE_SHA256, so later releases stay off the older images"
    ))
}

/// The problems with a release's marker, given what changed since the previous one.
pub fn marker_problems(
    version: &Version,
    base: &Delivery,
    rag: &Delivery,
    changes: &ImageChanges,
    since: &str,
) -> Vec<String> {
    let mut problems = Vec::new();
    let mut refuse = |build: &str, why: &[String]| {
        problems.push(format!(
            "CHANGELOG.md [{version}] installs the {build} in the app, but since {since} {} changed, which only a new image brings: mark it `Update: image: <why>`{}",
            why.join(" and "),
            if build == "Sourcebooks build" { " (or `Update: image (rag): <why>`)" } else { "" }
        ));
    };
    if *base == Delivery::InApp && !changes.both.is_empty() {
        refuse("base build", &changes.both);
    }
    let rag_changes: Vec<String> = changes.both.iter().chain(&changes.rag).cloned().collect();
    if *rag == Delivery::InApp && !rag_changes.is_empty() {
        refuse("Sourcebooks build", &rag_changes);
    }
    problems
}

/// What `release-check <tag>` found.
#[derive(Debug)]
pub struct TagReport {
    /// The commit checked: the tag's, or `HEAD` while the tag doesn't exist.
    pub commit: String,
    pub exists: bool,
    /// The newest older `v*` tag.
    pub previous: Option<String>,
    /// Empty when the commit may be released.
    pub problems: Vec<String>,
}

/// `release-check <tag> [--since <tag>]`, in the repository at `repo`: prints every problem, and
/// fails with any.
pub fn check_tag(repo: &Path, tag: &str, since: Option<&str>) -> Result {
    let report = inspect_tag(repo, tag, since)?;
    if report.exists {
        println!("Checked {tag} ({}).", report.commit);
    } else {
        println!(
            "{tag} doesn't exist yet: checked HEAD ({}), which it would name.",
            report.commit
        );
    }
    if report.problems.is_empty() {
        println!(
            "{tag} may be released{}.",
            report
                .previous
                .map_or_else(String::new, |previous| format!(" (after {previous})"))
        );
        return Ok(());
    }
    for problem in &report.problems {
        eprintln!("- {problem}");
    }
    Err(format!(
        "{tag} can't be released: {} problem(s) above",
        report.problems.len()
    ))
}

/// The release `version` is compared with in the repository at `repo`: `since` when given, which
/// must be an existing `vX.Y.Z` tag below `version`, else the newest such tag below it (pre-release
/// tags never count), or none.
pub fn previous_release(repo: &Path, version: &Version, since: Option<&str>) -> Result<Option<String>> {
    if let Some(since) = since {
        let older = since
            .strip_prefix('v')
            .and_then(parse_release_version)
            .is_some_and(|other| other < *version);
        if !older {
            return Err(format!(
                "--since {since} is not a release tag like v1.2.3 below v{version}"
            ));
        }
        if !git_answers(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/tags/{since}^{{commit}}"),
            ],
        )? {
            return Err(format!("--since {since}: no such tag here (`git fetch --tags`)"));
        }
        return Ok(Some(since.to_owned()));
    }
    let tag = format!("v{version}");
    Ok(other_tags(repo, &tag)?
        .into_iter()
        .filter(|(other, name)| other < version && parse_release_version(&name[1..]).is_some())
        .max_by(|a, b| a.0.cmp_precedence(&b.0))
        .map(|(_, name)| name))
}

/// The address in an identity line as git prints it (`Name <email> 1764547200 +0000`).
fn identity_email(ident: &str) -> Option<&str> {
    let start = ident.find('<')? + 1;
    let end = start + ident[start..].find('>')?;
    Some(&ident[start..end])
}

/// The problem with the address a new tag would record: `git tag -a` writes the committer
/// identity (`user.email`, or `GIT_COMMITTER_EMAIL`) into the tag, which is public once pushed.
pub fn identity_problem(tag: &str, ident: &str) -> Option<String> {
    let email = identity_email(ident)?;
    (!authors::allowed(email)).then(|| {
        format!(
            "your git identity's address, {}, isn't a noreply address: `git tag -a {tag}` would publish it in the tag. Set `git config user.email` to your noreply address (GitHub → Settings → Emails) and make a lightweight tag (`git tag {tag}`)",
            authors::mask(email)
        )
    })
}

/// The problems with the keys a release is checked against: `TRUSTED_KEYS` must hold at least one
/// key, each one a key installs can read (and every `REVOKED_KEY_IDS` entry an ID); and every key it
/// trusts that the previous release didn't must reach installs on that release through an
/// endorsement by one of their keys (ADR-140), or they would refuse what it signs.
fn key_problems(repo: &Path, tree: &Tree, previous: Option<&str>) -> Vec<String> {
    let mut problems = Vec::new();
    let (trusted, revoked) = match source::release_keys(tree) {
        Ok(keys) => keys,
        Err(err) => return vec![err],
    };
    if trusted.is_empty() {
        problems.push(format!(
            "no release key configured: TRUSTED_KEYS in {} is empty, so no install would accept the release. The owner creates the key with `cargo xtask release-keygen` (ADR-140).",
            source::KEYS_RS
        ));
        return problems;
    }
    let mut readable = true;
    for key in &trusted {
        if ReleaseKey::parse(key).is_err() {
            problems.push(format!("TRUSTED_KEYS: `{key}` is not a minisign public key"));
            readable = false;
        }
    }
    for id in &revoked {
        if KeyId::parse(id).is_err() {
            problems.push(format!(
                "REVOKED_KEY_IDS: `{id}` is not a key ID (16 upper-case hex digits)"
            ));
            readable = false;
        }
    }
    let Some(previous) = previous.filter(|_| readable) else {
        return problems;
    };
    // A release without the file trusts no key: its installs can't update in the app at all.
    let (before, before_revoked) = source::release_keys(&Tree::at(repo, previous)).unwrap_or_default();
    if before.is_empty() {
        return problems;
    }
    let endorsements = match tree.read(source::ENDORSEMENTS) {
        Ok(None) => Vec::new(),
        Ok(Some(text)) => match release::parse_endorsements(&text) {
            Ok(endorsements) => endorsements,
            Err(err) => {
                problems.push(err);
                return problems;
            }
        },
        Err(err) => {
            problems.push(err);
            return problems;
        }
    };
    let reached = match release::trust_roots(&before, &before_revoked) {
        Ok(roots) => trust_set(&roots, &endorsements),
        // The previous release's own keys are its business; installs on it skip what they can't read.
        Err(_) => return problems,
    };
    for id in trusted
        .iter()
        .filter_map(|key| ReleaseKey::parse(key).ok())
        .map(|key| key.id())
    {
        if revoked.contains(&id.to_string()) || reached.iter().any(|known| known.id() == id) {
            continue;
        }
        problems.push(format!(
            "TRUSTED_KEYS adds key {id}, which installs on {previous} don't trust: add its endorsement by one of their keys to {} (ADR-140), or they refuse every release it signs",
            source::ENDORSEMENTS
        ));
    }
    problems
}

/// The checks of `release-check <tag> [--since <tag>]`: every problem found.
pub fn inspect_tag(repo: &Path, tag: &str, since: Option<&str>) -> Result<TagReport> {
    let version = tag
        .strip_prefix('v')
        .and_then(parse_release_version)
        .ok_or_else(|| format!("`{tag}` is not a release tag like v1.2.3"))?;
    let exists = git_answers(
        repo,
        &["rev-parse", "--verify", "--quiet", &format!("refs/tags/{tag}")],
    )?;
    let commit = git(
        repo,
        &[
            "rev-parse",
            "--verify",
            &format!("{}^{{commit}}", if exists { tag } else { "HEAD" }),
        ],
    )?
    .trim()
    .to_owned();
    let tree = Tree::at(repo, &commit);
    let mut problems: Vec<String> = Vec::new();

    match source::agreed_version(&tree) {
        Ok(agreed) if agreed == version => {}
        Ok(agreed) => problems.push(format!("the version is {agreed}, not the tag's {version}")),
        Err(err) => problems.push(err),
    }

    let others = other_tags(repo, tag)?;
    let newer: Vec<String> = others
        .iter()
        .filter(|(other, _)| other.cmp_precedence(&version) != Ordering::Less)
        .map(|(_, name)| name.clone())
        .collect();
    if !newer.is_empty() {
        problems.push(format!(
            "{tag} is not newer than {}: releases only go up",
            newer.join(", ")
        ));
    }
    let previous = previous_release(repo, &version, since)?;

    if !git_answers(repo, &["rev-parse", "--verify", "--quiet", MAIN])? {
        problems.push("there is no origin/main: fetch it (`git fetch origin main`)".to_owned());
    } else if !git_answers(repo, &["merge-base", "--is-ancestor", &commit, MAIN])? {
        problems.push(format!(
            "{commit} is not on origin/main: release only what was merged there"
        ));
    }

    problems.extend(key_problems(repo, &tree, previous.as_deref()));

    let constants = match &previous {
        Some(previous) => Some((
            UpdateConstants::read(&Tree::at(repo, previous))?,
            UpdateConstants::read(&tree)?,
        )),
        None => None,
    };
    if let (Some((before, now)), Some(previous)) = (&constants, &previous) {
        problems.extend(runtime_problem(before, now, previous));
    }

    match tree
        .require(source::CHANGELOG)
        .and_then(|text| changelog::parse(&text))
    {
        Err(err) => problems.push(err),
        Ok(log) => match log.release(&version) {
            None => problems.push(format!(
                "CHANGELOG.md has no `## [{version}]` entry: move the [Unreleased] notes there"
            )),
            Some(entry) => {
                if entry.notes().trim().is_empty() {
                    problems.push(format!("CHANGELOG.md [{version}] has no notes"));
                }
                if let (Some(update), Some((before, now)), Some(previous)) =
                    (&entry.update, &constants, &previous)
                {
                    let changes = image_changes(before, now);
                    problems.extend(marker_problems(
                        &version,
                        &update.base,
                        &update.rag,
                        &changes,
                        previous,
                    ));
                }
            }
        },
    }

    let exempt = authors::exemptions(&tree)?;
    let tag_ref = format!("refs/tags/{tag}");
    let scanned = authors::scan(repo, std::slice::from_ref(&commit), &exempt).and_then(|mut scan| {
        scan.findings
            .extend(authors::scan_tags(repo, &[tag_ref.as_str()], &exempt)?);
        Ok(scan)
    });
    match scanned {
        Ok(scan) => {
            if let Err(message) = authors::describe(&scan) {
                problems.push(format!("commit emails: {message}"));
            }
        }
        Err(err) => problems.push(err),
    }
    if !exists && let Ok(ident) = git(repo, &["var", "GIT_COMMITTER_IDENT"]) {
        problems.extend(identity_problem(tag, &ident));
    }
    Ok(TagReport {
        commit,
        exists,
        previous,
        problems,
    })
}

/// Every `v*` tag but `tag`, read as SemVer (a tag that isn't one is an error: nothing else may
/// look like a release).
fn other_tags(repo: &Path, tag: &str) -> Result<Vec<(Version, String)>> {
    let mut tags = Vec::new();
    for name in git(repo, &["tag", "--list", "v*"])?.lines().map(str::trim) {
        if name.is_empty() || name == tag {
            continue;
        }
        let version = name
            .strip_prefix('v')
            .and_then(|rest| Version::parse(rest).ok())
            .ok_or_else(|| format!("the tag {name} looks like a release but isn't a version"))?;
        tags.push((version, name.to_owned()));
    }
    Ok(tags)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use base64::prelude::*;

    use super::*;
    use crate::testing::{ME, commit, commit_as, git, git_as, repo};

    const KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    const DOCKERFILE: &str = "FROM rust AS build\nRUN make\nFROM debian:trixie-slim AS runtime\nUSER 10001\n";
    const PERSONAL: &str = "Someone <someone.private@example.com>";

    fn cargo_toml(version: &str) -> String {
        format!("[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"{version}\"\n")
    }

    fn cargo_lock(version: &str) -> String {
        format!(
            "version = 4\n\n[[package]]\nname = \"loreforge-server\"\nversion = \"{version}\"\n\n[[package]]\nname = \"xtask\"\nversion = \"{version}\"\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry+https://example.org\"\n"
        )
    }

    fn package_json(version: &str) -> String {
        format!("{{\"name\": \"web\", \"version\": \"{version}\"}}\n")
    }

    fn package_lock(version: &str) -> String {
        format!(
            "{{\"name\": \"web\", \"version\": \"{version}\", \"packages\": {{\"\": {{\"version\": \"{version}\"}}}}}}\n"
        )
    }

    fn keys_rs(keys: &[&str]) -> String {
        let listed: Vec<String> = keys.iter().map(|key| format!("\"{key}\"")).collect();
        format!(
            "pub const TRUSTED_KEYS: &[&str] = &[{}];\npub const REVOKED_KEY_IDS: &[&str] = &[];\n",
            listed.join(", ")
        )
    }

    fn version_rs(launcher: u32) -> String {
        runtime_rs("debian-trixie.1", launcher)
    }

    fn runtime_rs(runtime: &str, launcher: u32) -> String {
        format!("pub const RUNTIME: &str = \"{runtime}\";\npub const LAUNCHER_FORMAT: u32 = {launcher};\n")
    }

    fn rag_rs(contract: u32) -> String {
        format!("pub const CONTRACT_VERSION: u32 = {contract};\n")
    }

    fn changelog(entries: &[(&str, &str)]) -> String {
        let mut text = "# Changelog\n\n## [Unreleased]\n\n".to_owned();
        for (version, marker) in entries {
            text.push_str(&format!(
                "## [{version}] - 2026-12-01\n\n{marker}\n\n### Added\n- Things.\n\n"
            ));
        }
        text
    }

    /// The files of release 0.2.0, whose keys are where they were before `crates/release`.
    fn released_files() -> Vec<(&'static str, String)> {
        vec![
            ("Cargo.toml", cargo_toml("0.2.0")),
            ("Cargo.lock", cargo_lock("0.2.0")),
            ("web/package.json", package_json("0.2.0")),
            ("web/package-lock.json", package_lock("0.2.0")),
            (source::OLD_KEYS_RS, keys_rs(&[KEY])),
            ("crates/server/src/version.rs", version_rs(1)),
            ("crates/server/src/rag/mod.rs", rag_rs(1)),
            ("Dockerfile", DOCKERFILE.to_owned()),
            ("CHANGELOG.md", changelog(&[("0.2.0", "Update: in-app")])),
        ]
    }

    /// A repository released as v0.2.0, with `origin/main` at its head.
    fn released() -> tempfile::TempDir {
        let dir = repo();
        let files = released_files();
        let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (*path, text.as_str())).collect();
        commit(dir.path(), "chore(release): 0.2.0", &files);
        git(dir.path(), &["tag", "v0.2.0"]);
        publish(dir.path());
        dir
    }

    /// Moves `origin/main` to HEAD, as a merge on GitHub would.
    fn publish(repo: &Path) {
        git(repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    }

    /// Commits the files of release `version` with `marker`, and more `files`.
    fn bump(repo: &Path, version: &str, marker: &str, files: &[(&str, &str)]) {
        let changelog = changelog(&[(version, marker), ("0.2.0", "Update: in-app")]);
        let mut all: Vec<(&str, String)> = vec![
            ("Cargo.toml", cargo_toml(version)),
            ("Cargo.lock", cargo_lock(version)),
            ("web/package.json", package_json(version)),
            ("web/package-lock.json", package_lock(version)),
            ("CHANGELOG.md", changelog),
        ];
        all.extend(files.iter().map(|(path, text)| (*path, (*text).to_owned())));
        let all: Vec<(&str, &str)> = all.iter().map(|(path, text)| (*path, text.as_str())).collect();
        commit(repo, &format!("chore(release): {version}"), &all);
    }

    /// The problems `release-check <tag>` finds.
    fn problems(repo: &Path, tag: &str) -> Vec<String> {
        inspect_tag(repo, tag, None).unwrap().problems
    }

    /// `release-check <tag>` finds exactly one problem, which says `says`.
    fn refused(repo: &Path, tag: &str, says: &str) {
        let problems = problems(repo, tag);
        assert!(
            problems.len() == 1 && problems[0].contains(says),
            "expected one problem saying {says:?}: {problems:#?}"
        );
    }

    #[test]
    fn a_proper_release_passes() {
        let dir = released();
        bump(dir.path(), "0.2.1", "Update: in-app", &[]);
        publish(dir.path());
        let report = inspect_tag(dir.path(), "v0.2.1", None).unwrap();
        assert!(!report.exists);
        assert_eq!(report.previous.as_deref(), Some("v0.2.0"));
        assert!(report.problems.is_empty(), "{report:?}");
        check_tag(dir.path(), "v0.2.1", None).unwrap();
        git(dir.path(), &["tag", "v0.2.1"]);
        assert!(inspect_tag(dir.path(), "v0.2.1", None).unwrap().exists);
        check_tag(dir.path(), "v0.2.1", None).unwrap();
        assert_eq!(
            consistency(&Tree::working(dir.path())).unwrap(),
            Version::parse("0.2.1").unwrap()
        );
        // The first release has nothing to compare with.
        let first = released();
        git(first.path(), &["tag", "--delete", "v0.2.0"]);
        assert_eq!(inspect_tag(first.path(), "v0.2.0", None).unwrap().previous, None);
        check_tag(first.path(), "v0.2.0", None).unwrap();
    }

    #[test]
    fn versions_that_disagree_are_refused() {
        let dir = released();
        bump(
            dir.path(),
            "0.2.1",
            "Update: in-app",
            &[("web/package.json", &package_json("0.2.0"))],
        );
        publish(dir.path());
        let err = consistency(&Tree::working(dir.path())).unwrap_err();
        assert!(
            err.contains("don't agree") && err.contains("web/package.json: 0.2.0"),
            "{err}"
        );
        refused(dir.path(), "v0.2.1", "web/package.json: 0.2.0");
        // The tag must be the version.
        bump(dir.path(), "0.2.1", "Update: in-app", &[]);
        publish(dir.path());
        let found = problems(dir.path(), "v0.2.2");
        assert!(
            found[0].contains("the version is 0.2.1, not the tag's 0.2.2"),
            "{found:#?}"
        );
        assert!(found[1].contains("no `## [0.2.2]` entry"), "{found:#?}");
        assert!(
            check_tag(dir.path(), "0.2.1", None)
                .unwrap_err()
                .contains("not a release tag")
        );
        assert!(
            check_tag(dir.path(), "v0.2.1-rc.1", None)
                .unwrap_err()
                .contains("not a release tag")
        );
    }

    #[test]
    fn a_tag_that_is_not_newer_is_refused() {
        let dir = released();
        git(dir.path(), &["tag", "v0.3.0", "HEAD"]);
        bump(dir.path(), "0.2.1", "Update: in-app", &[]);
        publish(dir.path());
        refused(dir.path(), "v0.2.1", "not newer than v0.3.0");
        git(dir.path(), &["tag", "--delete", "v0.3.0"]);
        assert_eq!(problems(dir.path(), "v0.2.1"), Vec::<String>::new());

        // A tag already there for the same version, or a higher pre-release.
        let dir = released();
        git(dir.path(), &["tag", "v0.2.0-rc.1", "HEAD"]);
        assert_eq!(problems(dir.path(), "v0.2.0"), Vec::<String>::new());
        git(dir.path(), &["tag", "v1.0.0-rc.1", "HEAD"]);
        refused(dir.path(), "v0.2.0", "not newer than v1.0.0-rc.1");
        // A tag that only looks like a release.
        git(dir.path(), &["tag", "vnext", "HEAD"]);
        assert!(
            inspect_tag(dir.path(), "v0.2.0", None)
                .unwrap_err()
                .contains("vnext")
        );
    }

    #[test]
    fn a_commit_off_main_is_refused() {
        let dir = released();
        bump(dir.path(), "0.2.1", "Update: in-app", &[]);
        refused(dir.path(), "v0.2.1", "not on origin/main");
        publish(dir.path());
        assert_eq!(problems(dir.path(), "v0.2.1"), Vec::<String>::new());
        git(dir.path(), &["update-ref", "-d", "refs/remotes/origin/main"]);
        refused(dir.path(), "v0.2.1", "there is no origin/main");
    }

    #[test]
    fn in_app_after_a_change_only_an_image_brings_is_refused() {
        // The runtime stage, with its new RUNTIME generation.
        let dir = released();
        let changed = format!("{DOCKERFILE}ENV TZ=UTC\n");
        let next = runtime_rs("debian-trixie.2", 1);
        let stage = [
            ("Dockerfile", changed.as_str()),
            ("crates/server/src/version.rs", next.as_str()),
        ];
        bump(dir.path(), "0.2.1", "Update: in-app", &stage);
        publish(dir.path());
        let found = problems(dir.path(), "v0.2.1");
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(
            found[0].contains("base build") && found[0].contains("runtime stage"),
            "{found:#?}"
        );
        assert!(
            found[1].contains("Sourcebooks build") && found[1].contains("since v0.2.0"),
            "{found:#?}"
        );
        bump(dir.path(), "0.2.1", "Update: image: The image changed.", &stage);
        publish(dir.path());
        assert_eq!(problems(dir.path(), "v0.2.1"), Vec::<String>::new());

        // A comment in the runtime stage, or another stage, changes nothing.
        let dir = released();
        let other = format!("FROM scratch AS artifact\nCOPY a /a\n{DOCKERFILE}# a note\n");
        bump(dir.path(), "0.2.1", "Update: in-app", &[("Dockerfile", &other)]);
        publish(dir.path());
        assert_eq!(problems(dir.path(), "v0.2.1"), Vec::<String>::new());

        // The launcher format: both builds.
        let dir = released();
        bump(
            dir.path(),
            "0.2.1",
            "Update: image (rag): Rag.",
            &[("crates/server/src/version.rs", &version_rs(2))],
        );
        publish(dir.path());
        refused(
            dir.path(),
            "v0.2.1",
            "installs the base build in the app, but since v0.2.0 the launcher format",
        );

        // The Sourcebooks contract, after a release that lists no modules: the rag build only.
        let dir = released();
        bump(
            dir.path(),
            "0.2.1",
            "Update: in-app",
            &[("crates/server/src/rag/mod.rs", &rag_rs(2))],
        );
        publish(dir.path());
        refused(
            dir.path(),
            "v0.2.1",
            "Sourcebooks build in the app, but since v0.2.0 the Sourcebooks service contract",
        );
        bump(
            dir.path(),
            "0.2.1",
            "Update: image (rag): The Sourcebooks service changed.",
            &[("crates/server/src/rag/mod.rs", &rag_rs(2))],
        );
        publish(dir.path());
        assert_eq!(problems(dir.path(), "v0.2.1"), Vec::<String>::new());
    }

    #[test]
    fn a_runtime_stage_change_needs_a_new_runtime_generation() {
        let dir = released();
        let changed = format!("{DOCKERFILE}ENV TZ=UTC\n");
        bump(
            dir.path(),
            "0.3.0",
            "Update: image: The image changed.",
            &[("Dockerfile", &changed)],
        );
        publish(dir.path());
        refused(
            dir.path(),
            "v0.3.0",
            "runtime stage changed since v0.2.0, but version::RUNTIME is debian-trixie.1 (was debian-trixie.1)",
        );
        // Counted down is no better.
        let back = runtime_rs("debian-trixie.0", 1);
        bump(
            dir.path(),
            "0.3.0",
            "Update: image: The image changed.",
            &[("Dockerfile", &changed), ("crates/server/src/version.rs", &back)],
        );
        publish(dir.path());
        refused(dir.path(), "v0.3.0", "count up its generation");
        // A new generation, or a new Debian release, passes.
        for runtime in ["debian-trixie.2", "debian-forky.1"] {
            let next = runtime_rs(runtime, 1);
            bump(
                dir.path(),
                "0.3.0",
                "Update: image: The image changed.",
                &[("Dockerfile", &changed), ("crates/server/src/version.rs", &next)],
            );
            publish(dir.path());
            assert_eq!(problems(dir.path(), "v0.3.0"), Vec::<String>::new(), "{runtime}");
        }
        assert!(runtime_counted_up("debian-trixie.9", "debian-trixie.10"));
        assert!(!runtime_counted_up("debian-trixie.10", "debian-trixie.9"));
        assert!(runtime_counted_up("odd", "other"));
        assert!(!runtime_counted_up("odd", "odd"));
    }

    #[test]
    fn the_previous_release_is_a_published_version() {
        let dir = released();
        // A pre-release tag is never the baseline, nor a tag left unpublished when `--since`
        // names the release installs run.
        let changed = format!("{DOCKERFILE}ENV TZ=UTC\n");
        let next = runtime_rs("debian-trixie.2", 1);
        let stage = [
            ("Dockerfile", changed.as_str()),
            ("crates/server/src/version.rs", next.as_str()),
        ];
        bump(dir.path(), "0.3.0", "Update: image: The image changed.", &stage);
        git(dir.path(), &["tag", "v0.3.0"]);
        git(dir.path(), &["tag", "v0.3.1-rc.1"]);
        bump(dir.path(), "0.3.1", "Update: in-app", &stage);
        publish(dir.path());
        let report = inspect_tag(dir.path(), "v0.3.1", None).unwrap();
        assert_eq!(report.previous.as_deref(), Some("v0.3.0"));
        assert!(report.problems.is_empty(), "{report:?}");
        // v0.3.0 never went out: installs still run 0.2.0.
        let report = inspect_tag(dir.path(), "v0.3.1", Some("v0.2.0")).unwrap();
        assert_eq!(report.previous.as_deref(), Some("v0.2.0"));
        assert_eq!(report.problems.len(), 2, "{report:?}");
        assert!(report.problems[0].contains("since v0.2.0"), "{report:?}");
        for since in ["v0.3.1", "v0.4.0", "v0.3.1-rc.1", "0.2.0", "v0.1.0"] {
            assert!(inspect_tag(dir.path(), "v0.3.1", Some(since)).is_err(), "{since}");
        }
    }

    #[test]
    fn taggers_and_the_identity_a_tag_would_record_are_checked() {
        let dir = released();
        bump(dir.path(), "0.2.1", "Update: in-app", &[]);
        publish(dir.path());
        git_as(
            dir.path(),
            PERSONAL,
            PERSONAL,
            &["tag", "-a", "v0.2.1", "-m", "Loreforge 0.2.1"],
        );
        refused(dir.path(), "v0.2.1", "tagger of v0.2.1");
        git(dir.path(), &["tag", "--delete", "v0.2.1"]);
        git(dir.path(), &["tag", "-a", "v0.2.1", "-m", "Loreforge 0.2.1"]);
        assert_eq!(problems(dir.path(), "v0.2.1"), Vec::<String>::new());

        assert_eq!(
            identity_problem("v1.0.0", "Owner <1234+owner@users.noreply.github.com> 1 +0000"),
            None
        );
        let problem =
            identity_problem("v1.0.0", "Someone <someone.private@example.com> 1764547200 +0000").unwrap();
        assert!(
            problem.contains("s***@e***.com")
                && problem.contains("git tag v1.0.0")
                && !problem.contains("private"),
            "{problem}"
        );
        assert_eq!(identity_problem("v1.0.0", "no address"), None);
    }

    #[test]
    fn a_new_key_needs_an_endorsement_the_previous_release_trusts() {
        use crate::release::{ENDORSEMENT_CONTEXT, Endorsement, keygen};

        let keys = tempfile::tempdir().unwrap();
        let old = keygen(
            Path::new("/nonexistent-repository"),
            keys.path(),
            "a test password, not a secret".to_owned(),
        )
        .unwrap();
        let other = tempfile::tempdir().unwrap();
        let new = keygen(
            Path::new("/nonexistent-repository"),
            other.path(),
            "a test password, not a secret".to_owned(),
        )
        .unwrap();
        let dir = repo();
        let mut files = released_files();
        let trusted_old = keys_rs(&[&old.public_key]);
        files.retain(|(path, _)| *path != source::OLD_KEYS_RS);
        files.push((source::OLD_KEYS_RS, trusted_old));
        let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (*path, text.as_str())).collect();
        commit(dir.path(), "chore(release): 0.2.0", &files);
        git(dir.path(), &["tag", "v0.2.0"]);

        // Rotated without an endorsement: installs on 0.2.0 would refuse what the new key signs.
        let both = keys_rs(&[&old.public_key, &new.public_key]);
        bump(dir.path(), "0.2.1", "Update: in-app", &[(source::KEYS_RS, &both)]);
        publish(dir.path());
        refused(
            dir.path(),
            "v0.2.1",
            &format!(
                "TRUSTED_KEYS adds key {}, which installs on v0.2.0 don't trust",
                new.key_id
            ),
        );

        // Endorsed by the old key, as installs read it.
        let secret = minisign::SecretKey::from_box(
            std::fs::read_to_string(&old.secret_key_file).unwrap().into(),
            Some("a test password, not a secret".to_owned()),
        )
        .unwrap();
        let message = format!("{ENDORSEMENT_CONTEXT}{}", new.public_key);
        let signature = minisign::sign(
            None,
            &secret,
            std::io::Cursor::new(message),
            Some("endorsement"),
            None,
        )
        .unwrap()
        .into_string();
        let endorsed = |signature: &str| {
            serde_json::to_string(&vec![Endorsement {
                public_key: new.public_key.clone(),
                signature: signature.to_owned(),
            }])
            .unwrap()
        };
        let good = endorsed(&signature);
        bump(
            dir.path(),
            "0.2.1",
            "Update: in-app",
            &[(source::KEYS_RS, &both), (source::ENDORSEMENTS, &good)],
        );
        publish(dir.path());
        assert_eq!(problems(dir.path(), "v0.2.1"), Vec::<String>::new());

        // Written with Windows line ends, installs skip it: refused here before it ships.
        let crlf = endorsed(&signature.replace('\n', "\r\n"));
        bump(
            dir.path(),
            "0.2.1",
            "Update: in-app",
            &[(source::KEYS_RS, &both), (source::ENDORSEMENTS, &crlf)],
        );
        publish(dir.path());
        refused(dir.path(), "v0.2.1", "carriage returns");
    }

    #[test]
    fn marker_problems_name_the_build_and_the_change() {
        let version = Version::parse("1.0.0").unwrap();
        let changes = ImageChanges {
            both: vec![],
            rag: vec!["the contract".to_owned()],
        };
        assert!(
            marker_problems(
                &version,
                &Delivery::InApp,
                &Delivery::Image("x".to_owned()),
                &changes,
                "v0.9.0"
            )
            .is_empty()
        );
        let problems = marker_problems(&version, &Delivery::InApp, &Delivery::InApp, &changes, "v0.9.0");
        assert_eq!(problems.len(), 1);
        assert!(
            problems[0].contains("Sourcebooks build") && problems[0].contains("the contract"),
            "{problems:?}"
        );
        let missing = UpdateConstants {
            runtime: None,
            launcher_format: None,
            sourcebooks_contract: None,
            sourcebooks_listed: false,
            runtime_stage: None,
        };
        let now = UpdateConstants {
            runtime: Some("debian-trixie.1".to_owned()),
            launcher_format: Some(1),
            sourcebooks_contract: Some(1),
            sourcebooks_listed: false,
            runtime_stage: Some("FROM debian AS runtime\n".to_owned()),
        };
        let changes = image_changes(&missing, &now);
        assert_eq!((changes.both.len(), changes.rag.len()), (2, 1));
        assert_eq!(image_changes(&now, &now), ImageChanges::default());
        // Once the previous release lists Sourcebooks, its service updates on its own.
        let next = UpdateConstants {
            sourcebooks_contract: Some(2),
            sourcebooks_listed: true,
            ..now.clone()
        };
        assert_eq!(image_changes(&now, &next).rag.len(), 1);
        let listed = UpdateConstants {
            sourcebooks_listed: true,
            ..now
        };
        assert_eq!(image_changes(&listed, &next), ImageChanges::default());
    }

    #[test]
    fn an_empty_key_list_is_refused() {
        let dir = released();
        bump(
            dir.path(),
            "0.2.1",
            "Update: in-app",
            &[(source::KEYS_RS, &keys_rs(&[]))],
        );
        publish(dir.path());
        refused(dir.path(), "v0.2.1", "no release key configured");
        bump(
            dir.path(),
            "0.2.1",
            "Update: in-app",
            &[(source::KEYS_RS, &keys_rs(&["not a key"]))],
        );
        publish(dir.path());
        refused(dir.path(), "v0.2.1", "`not a key` is not a minisign public key");
        // A key whose tag isn't Ed25519's, which minisign's own parser would take.
        let mut bytes = BASE64_STANDARD.decode(KEY).unwrap();
        bytes[1] = b'X';
        let odd = BASE64_STANDARD.encode(&bytes);
        bump(
            dir.path(),
            "0.2.1",
            "Update: in-app",
            &[(source::KEYS_RS, &keys_rs(&[&odd]))],
        );
        publish(dir.path());
        refused(dir.path(), "v0.2.1", "is not a minisign public key");
        let revoked = keys_rs(&[KEY]).replace("&[];", "&[\"0123456789abcdef\"];");
        bump(
            dir.path(),
            "0.2.1",
            "Update: in-app",
            &[(source::KEYS_RS, &revoked)],
        );
        publish(dir.path());
        refused(dir.path(), "v0.2.1", "`0123456789abcdef` is not a key ID");
    }

    #[test]
    fn a_missing_entry_or_a_personal_address_is_refused() {
        let dir = released();
        let files: Vec<(&str, String)> = vec![
            ("Cargo.toml", cargo_toml("0.2.1")),
            ("Cargo.lock", cargo_lock("0.2.1")),
            ("web/package.json", package_json("0.2.1")),
            ("web/package-lock.json", package_lock("0.2.1")),
        ];
        let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (*path, text.as_str())).collect();
        commit(dir.path(), "chore: 0.2.1 without notes", &files);
        publish(dir.path());
        refused(dir.path(), "v0.2.1", "no `## [0.2.1]` entry");

        let dir = released();
        let by_someone = commit_as(dir.path(), PERSONAL, ME, "fix: by someone", &[("a", "1")]);
        bump(dir.path(), "0.2.1", "Update: in-app", &[]);
        publish(dir.path());
        let found = problems(dir.path(), "v0.2.1");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].contains(&by_someone)
                && found[0].contains("s***@e***.com")
                && !found[0].contains("someone.private"),
            "{found:#?}"
        );
    }
}

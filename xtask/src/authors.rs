//! `check-authors`: every email address a commit or a tag carries must be a noreply address
//! (ADR-142).
//!
//! The repository is public, and so is every commit reachable from a branch, a tag or a pull
//! request, with its author, its committer and every address in its message, and every annotated
//! tag with its tagger. Once pushed, an address can't be taken back without rewriting history.
//! So every author, committer and tagger address, and every address on a trailer-shaped line of a
//! message (`Co-Authored-By:`, `Signed-off-by:`, …, indented or not), must match [`ALLOWED`]:
//! GitHub's noreply addresses (its bots' too), its own for merges made on github.com, and the one
//! coding agents sign with. Anywhere else in a message, an address may also be at a domain kept
//! for documentation ([`documentation`]: `example.com`, `.net`, `.org`), so prose can show one.
//!
//! A commit (or tag object) the owner accepted after review, whose address can't be rewritten any
//! more, is listed by SHA in [`EXEMPTIONS`]. Findings print the commit, the role and a masked
//! address ([`mask`]): CI logs are public too.

use std::collections::BTreeSet;
use std::path::Path;

use crate::source::Tree;
use crate::{Result, git};

/// The addresses allowed, as `check-authors` prints them.
pub const ALLOWED: &str = "*@users.noreply.github.com, noreply@github.com, noreply@anthropic.com";
/// Commits the owner accepted after review: one full SHA per line, `#` starts a comment.
pub const EXEMPTIONS: &str = ".github/author-exemptions.txt";

/// Whether `email` may name a commit's author or committer, a tagger, or stand in a trailer.
pub fn allowed(email: &str) -> bool {
    let email = email.trim().to_ascii_lowercase();
    if email == "noreply@github.com" || email == "noreply@anthropic.com" {
        return true;
    }
    email
        .strip_suffix("@users.noreply.github.com")
        .is_some_and(|local| {
            // GitHub's bots: `41898282+github-actions[bot]@users.noreply.github.com`.
            let name = local.strip_suffix("[bot]").unwrap_or(local);
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'_' | b'.'))
        })
}

/// The domains RFC 2606 keeps for documentation, which no person's mailbox is at.
const DOCUMENTATION_DOMAINS: [&str; 3] = ["example.com", "example.net", "example.org"];

/// Whether `email` is at a domain kept for documentation (or one of its subdomains): prose in a
/// message may show such an address.
pub fn documentation(email: &str) -> bool {
    let email = email.trim().to_ascii_lowercase();
    email.rsplit_once('@').is_some_and(|(_, domain)| {
        DOCUMENTATION_DOMAINS
            .iter()
            .any(|reserved| domain == *reserved || domain.ends_with(&format!(".{reserved}")))
    })
}

/// An address as findings show it: the first character of its name and of its domain, and the
/// top-level domain: `j***@e***.com`.
pub fn mask(email: &str) -> String {
    let email = email.trim();
    let first = |text: &str| text.chars().next().map_or_else(String::new, String::from);
    let Some((local, domain)) = email.rsplit_once('@') else {
        return if email.is_empty() {
            "(empty)".to_owned()
        } else {
            format!("{}***", first(email))
        };
    };
    let domain = match domain.rsplit_once('.') {
        Some((name, tld)) if !name.is_empty() && !tld.is_empty() => format!("{}***.{tld}", first(name)),
        _ => format!("{}***", first(domain)),
    };
    format!("{}***@{domain}", first(local))
}

/// One address that isn't allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub commit: String,
    /// `author`, `committer`, or the trailer's key (`Co-Authored-By`, …).
    pub role: String,
    /// [`mask`]ed.
    pub masked: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    pub commits: usize,
    pub exempt: usize,
    pub findings: Vec<Finding>,
}

/// The commits to scan: those reachable from `rev`, or, in a pull request's CI run
/// (`GITHUB_EVENT_NAME=pull_request`, where `rev` is GitHub's merge of the pull request into its
/// base), from that merge's parents: the head and the base. GitHub makes the merge for the run
/// alone; nobody pushes it.
pub fn revisions(repo: &Path, rev: &str, event: Option<&str>) -> Result<Vec<String>> {
    if event != Some("pull_request") {
        return Ok(vec![rev.to_owned()]);
    }
    let line = git(repo, &["rev-list", "--parents", "-n", "1", rev])?;
    let parents: Vec<&str> = line.split_whitespace().skip(1).collect();
    if parents.len() == 2 {
        Ok(parents.into_iter().map(ToOwned::to_owned).collect())
    } else {
        Ok(vec![rev.to_owned()])
    }
}

/// The SHAs listed in the exemption file's text.
pub fn parse_exemptions(text: &str) -> Result<BTreeSet<String>> {
    let mut shas = BTreeSet::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let full = matches!(line.len(), 40 | 64) && line.bytes().all(|byte| byte.is_ascii_hexdigit());
        if !full {
            return Err(format!("{EXEMPTIONS} line {}: not a full commit SHA", index + 1));
        }
        shas.insert(line.to_ascii_lowercase());
    }
    Ok(shas)
}

/// The exemptions as `tree` has them (none without the file).
pub fn exemptions(tree: &Tree) -> Result<BTreeSet<String>> {
    match tree.read(EXEMPTIONS)? {
        Some(text) => parse_exemptions(&text),
        None => Ok(BTreeSet::new()),
    }
}

/// Scans every commit reachable from `revs` in `repo`, skipping `exempt` ones. A shallow clone is
/// refused: the commits it lacks would go unchecked.
pub fn scan(repo: &Path, revs: &[String], exempt: &BTreeSet<String>) -> Result<Scan> {
    if git(repo, &["rev-parse", "--is-shallow-repository"])?.trim() == "true" {
        return Err(
            "this clone is shallow, so older commits can't be checked: fetch the whole history (`git fetch --unshallow`, or `fetch-depth: 0` for actions/checkout)"
                .to_owned(),
        );
    }
    let mut args: Vec<String> = [
        "-c",
        "log.showSignature=false",
        "log",
        "--no-use-mailmap",
        "-z",
        "--format=%H%x1f%ae%x1f%ce%x1f%B",
    ]
    .iter()
    .map(|arg| (*arg).to_owned())
    .collect();
    args.extend(revs.iter().cloned());
    args.push("--".to_owned());
    let log = git(repo, &args)?;
    let mut scan = Scan {
        commits: 0,
        exempt: 0,
        findings: Vec::new(),
    };
    for record in log.split('\0') {
        let record = record.trim_start_matches('\n');
        if record.is_empty() {
            continue;
        }
        let mut fields = record.splitn(4, '\u{1f}');
        let (Some(sha), Some(author), Some(committer), Some(message)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err("unexpected output of git log".to_owned());
        };
        scan.commits += 1;
        if exempt.contains(&sha.to_ascii_lowercase()) {
            scan.exempt += 1;
            continue;
        }
        let mut found = |role: &str, email: &str| {
            if !allowed(email) {
                scan.findings.push(Finding {
                    commit: sha.to_owned(),
                    role: role.to_owned(),
                    masked: mask(email),
                });
            }
        };
        found("author", author);
        found("committer", committer);
        for (key, email) in message_emails(message) {
            match key {
                Some(key) => found(&key, &email),
                None if !documentation(&email) => found("message", &email),
                None => {}
            }
        }
    }
    Ok(scan)
}

/// Every address in a message, with the key of the trailer-shaped line it stands on (`None` for
/// any other line). A trailer-shaped line is `Key: value` (the key letters, digits and `-`, after
/// any indent), wherever it stands, since a line git doesn't take for a trailer (outside the last
/// paragraph, say, or indented) may still be read as one by GitHub or a person.
pub fn message_emails(message: &str) -> Vec<(Option<String>, String)> {
    let mut found = Vec::new();
    for line in message.lines() {
        let key = line.trim_start().split_once(':').and_then(|(key, _)| {
            let key = key.trim_end();
            let is_key = key.bytes().next().is_some_and(|byte| byte.is_ascii_alphabetic())
                && key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
            is_key.then(|| key.to_owned())
        });
        for email in emails(line) {
            found.push((key.clone(), email));
        }
    }
    found
}

/// Everything in `text` shaped like an email address. `[` and `]` count as part of a name, as in
/// GitHub's bots' addresses, so an address in brackets is read with its bracket and so refused.
fn emails(text: &str) -> Vec<String> {
    let local = |c: char| c.is_alphanumeric() || "._%+-[]".contains(c);
    let domain = |c: char| c.is_alphanumeric() || ".-".contains(c);
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    for (at, c) in chars.iter().enumerate() {
        if *c != '@' {
            continue;
        }
        let start = chars[..at]
            .iter()
            .rposition(|c| !local(*c))
            .map_or(0, |index| index + 1);
        let end = chars[at + 1..]
            .iter()
            .position(|c| !domain(*c))
            .map_or(chars.len(), |index| at + 1 + index);
        let name: String = chars[start..at].iter().collect();
        let host: String = chars[at + 1..end].iter().collect();
        let host = host.trim_end_matches(['.', '-']);
        if !name.is_empty() && host.contains('.') {
            found.push(format!("{name}@{host}"));
        }
    }
    found
}

/// The taggers of the annotated tags among `refs` (`refs/tags/...` patterns, as `git for-each-ref`
/// takes them) whose address isn't allowed, skipping `exempt` tag objects. A tag records its
/// tagger's address (from `user.email`) when it is made with `git tag -a`; a lightweight tag
/// records nothing.
pub fn scan_tags(repo: &Path, refs: &[&str], exempt: &BTreeSet<String>) -> Result<Vec<Finding>> {
    let mut args = vec![
        "for-each-ref",
        "--format=%(objectname)%1f%(objecttype)%1f%(refname:strip=2)%1f%(taggeremail)",
    ];
    args.extend_from_slice(refs);
    let mut findings = Vec::new();
    for line in git(repo, &args)?.lines() {
        let mut fields = line.split('\u{1f}');
        let (Some(object), Some(kind), Some(name), Some(email)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err("unexpected output of git for-each-ref".to_owned());
        };
        if kind != "tag" || exempt.contains(&object.to_ascii_lowercase()) {
            continue;
        }
        let email = email.trim().trim_start_matches('<').trim_end_matches('>');
        if !allowed(email) {
            findings.push(Finding {
                commit: object.to_owned(),
                role: format!("tagger of {name}"),
                masked: mask(email),
            });
        }
    }
    Ok(findings)
}

/// `check-authors` itself: scans the commits and every tag, prints what it found and fails on any
/// finding.
pub fn check(repo: &Path, rev: &str, event: Option<&str>) -> Result {
    let revs = revisions(repo, rev, event)?;
    let exempt = exemptions(&Tree::working(repo))?;
    let mut scan = scan(repo, &revs, &exempt)?;
    scan.findings.extend(scan_tags(repo, &["refs/tags"], &exempt)?);
    report(&scan)
}

/// What a scan found, for a person: `Ok` with a summary when every address is allowed, else `Err`
/// with each finding (masked) and what to do.
pub fn describe(scan: &Scan) -> std::result::Result<String, String> {
    let exempt = if scan.exempt == 0 {
        String::new()
    } else {
        format!(" ({} exempt by {EXEMPTIONS})", scan.exempt)
    };
    if scan.findings.is_empty() {
        return Ok(format!(
            "Commit emails: {} commits checked{exempt}; every address is a noreply address.",
            scan.commits
        ));
    }
    let mut message = format!(
        "{} address(es) in {} commits checked{exempt} are not noreply addresses (shown masked):\n",
        scan.findings.len(),
        scan.commits
    );
    for finding in &scan.findings {
        message.push_str(&format!(
            "    {}  {:<16} {}\n",
            finding.commit, finding.role, finding.masked
        ));
    }
    message.push_str(&format!(
        "  Allowed: {ALLOWED} (in a message's prose also addresses at example.com, .net or .org). Rewrite those commits (or tags) with your noreply address \
         (GitHub → Settings → Emails) before they are pushed. A commit already public that the owner accepted after review is listed by SHA in {EXEMPTIONS}."
    ));
    Err(message)
}

/// Prints a scan's result: `Err` when it found an address that isn't allowed.
pub fn report(scan: &Scan) -> Result {
    match describe(scan) {
        Ok(summary) => {
            println!("{summary}");
            Ok(())
        }
        Err(message) => {
            eprintln!("Commit emails: {message}");
            Err(format!(
                "{} address(es) are not noreply addresses",
                scan.findings.len()
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::fs;

    use super::*;
    use crate::testing::{ME, commit, commit_as, git, git_as, repo};

    const AGENT: &str = "Agent <noreply@anthropic.com>";
    const GITHUB: &str = "GitHub <noreply@github.com>";
    const PERSONAL: &str = "Someone <someone.private@example.com>";

    fn scan_head(dir: &Path) -> Scan {
        scan(dir, &["HEAD".to_owned()], &BTreeSet::new()).unwrap()
    }

    #[test]
    fn noreply_addresses_are_allowed() {
        for email in [
            "1234+someone@users.noreply.github.com",
            "someone@users.noreply.github.com",
            "Someone@Users.NoReply.GitHub.com",
            "noreply@github.com",
            "noreply@anthropic.com",
            // GitHub's bots.
            "49699333+dependabot[bot]@users.noreply.github.com",
            "41898282+github-actions[bot]@users.noreply.github.com",
        ] {
            assert!(allowed(email), "{email}");
        }
        for email in [
            "",
            "someone@example.com",
            "@users.noreply.github.com",
            "someone@users.noreply.github.com.example.com",
            "some one@users.noreply.github.com",
            "noreply@anthropic.com.example.com",
            "reply@github.com",
            "someone@noreply.github.com",
            "[bot]@users.noreply.github.com",
            "some[bot]one@users.noreply.github.com",
            "someone[bot]@example.com",
        ] {
            assert!(!allowed(email), "{email}");
        }
        for email in ["me@example.com", "Me@Mail.Example.ORG", "x@example.net"] {
            assert!(documentation(email), "{email}");
        }
        for email in [
            "me@example.co",
            "me@myexample.com",
            "me@example.com.evil.net",
            "me@corp.invalid",
        ] {
            assert!(!documentation(email), "{email}");
        }
    }

    #[test]
    fn addresses_are_masked() {
        assert_eq!(mask("someone.private@example.com"), "s***@e***.com");
        assert_eq!(mask("a@b.co.uk"), "a***@b***.uk");
        assert_eq!(mask("x@localhost"), "x***@l***");
        assert_eq!(mask("nobody"), "n***");
        assert_eq!(mask(""), "(empty)");
        assert!(!mask("someone.private@example.com").contains("private"));
    }

    #[test]
    fn addresses_are_read_wherever_they_stand() {
        let message = "feat: a thing\n\nSee me@example.com in prose.\nCo-Authored-By: Agent <noreply@anthropic.com>\n\nSigned-off-by: Someone <someone.private@example.com>\nAgent-Session: https://example.org/session\nReviewed-by : x@example.org, y@example.net.\n    Acked-by: Indented <z@example.com>\nThanks, dependabot (49699333+dependabot[bot]@users.noreply.github.com).\n";
        let key = |key: &str| Some(key.to_owned());
        assert_eq!(
            message_emails(message),
            vec![
                (None, "me@example.com".to_owned()),
                (key("Co-Authored-By"), "noreply@anthropic.com".to_owned()),
                (key("Signed-off-by"), "someone.private@example.com".to_owned()),
                (key("Reviewed-by"), "x@example.org".to_owned()),
                (key("Reviewed-by"), "y@example.net".to_owned()),
                (key("Acked-by"), "z@example.com".to_owned()),
                (
                    None,
                    "49699333+dependabot[bot]@users.noreply.github.com".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn prose_may_show_documentation_addresses_only() {
        let dir = repo();
        commit(
            dir.path(),
            "docs: examples\n\nInvite player@example.com, or 41898282+github-actions[bot]@users.noreply.github.com.\n",
            &[("a", "1")],
        );
        assert!(scan_head(dir.path()).findings.is_empty());
        let prose = commit(
            dir.path(),
            "fix: a thing\n\nReported by jane.doe@corp.invalid, thanks.\n",
            &[("a", "2")],
        );
        let indented = commit(
            dir.path(),
            "fix: another\n\n    Signed-off-by: Jane <jane@example.com>\n",
            &[("a", "3")],
        );
        let found: Vec<(String, String, String)> = scan_head(dir.path())
            .findings
            .into_iter()
            .map(|finding| (finding.commit, finding.role, finding.masked))
            .collect();
        assert_eq!(
            found,
            vec![
                (indented, "Signed-off-by".to_owned(), "j***@e***.com".to_owned()),
                (prose, "message".to_owned(), "j***@c***.invalid".to_owned()),
            ]
        );
    }

    #[test]
    fn taggers_must_be_noreply_too() {
        let dir = repo();
        commit(dir.path(), "chore: start", &[("a", "1")]);
        // Lightweight tags record no one; annotated ones their tagger.
        git(dir.path(), &["tag", "v0.1.0"]);
        git(dir.path(), &["tag", "-a", "v0.2.0", "-m", "Loreforge 0.2.0"]);
        assert!(
            scan_tags(dir.path(), &["refs/tags"], &BTreeSet::new())
                .unwrap()
                .is_empty()
        );
        git_as(
            dir.path(),
            PERSONAL,
            PERSONAL,
            &["tag", "-a", "v0.3.0", "-m", "Loreforge 0.3.0"],
        );
        let found = scan_tags(dir.path(), &["refs/tags"], &BTreeSet::new()).unwrap();
        let object = git(dir.path(), &["rev-parse", "refs/tags/v0.3.0"])
            .trim()
            .to_owned();
        assert_eq!(
            found,
            vec![Finding {
                commit: object.clone(),
                role: "tagger of v0.3.0".to_owned(),
                masked: "s***@e***.com".to_owned(),
            }]
        );
        assert!(
            scan_tags(dir.path(), &["refs/tags/v0.2.0"], &BTreeSet::new())
                .unwrap()
                .is_empty()
        );
        assert!(check(dir.path(), "HEAD", None).is_err());
        // Exempt by the tag object's SHA, like a commit.
        let exempt = BTreeSet::from([object]);
        assert!(scan_tags(dir.path(), &["refs/tags"], &exempt).unwrap().is_empty());
    }

    #[test]
    fn allowed_commits_pass() {
        let dir = repo();
        commit(dir.path(), "chore: start", &[("a", "1")]);
        commit_as(
            dir.path(),
            ME,
            AGENT,
            "feat: more\n\nCo-Authored-By: Agent <noreply@anthropic.com>\n",
            &[("a", "2")],
        );
        let result = scan_head(dir.path());
        assert_eq!(result.commits, 2);
        assert!(result.findings.is_empty(), "{result:?}");
        assert!(describe(&result).unwrap().contains("2 commits checked"));
        report(&result).unwrap();
    }

    #[test]
    fn a_personal_author_committer_or_trailer_is_refused_and_masked() {
        let dir = repo();
        commit(dir.path(), "chore: start", &[("a", "1")]);
        let by_author = commit_as(dir.path(), PERSONAL, ME, "feat: one", &[("a", "2")]);
        let by_committer = commit_as(dir.path(), ME, PERSONAL, "feat: two", &[("a", "3")]);
        let by_trailer = commit(
            dir.path(),
            "feat: three\n\nCo-authored-by: Someone <someone.private@example.com>\n",
            &[("a", "4")],
        );
        let result = scan_head(dir.path());
        assert_eq!(result.commits, 4);
        let found: Vec<(String, String, String)> = result
            .findings
            .iter()
            .map(|finding| {
                (
                    finding.commit.clone(),
                    finding.role.clone(),
                    finding.masked.clone(),
                )
            })
            .collect();
        let masked = "s***@e***.com".to_owned();
        assert_eq!(
            found,
            vec![
                (by_trailer, "Co-authored-by".to_owned(), masked.clone()),
                (by_committer, "committer".to_owned(), masked.clone()),
                (by_author, "author".to_owned(), masked),
            ]
        );
        let message = describe(&result).unwrap_err();
        assert!(message.contains("3 address(es) in 4 commits"), "{message}");
        assert!(message.contains("s***@e***.com"), "{message}");
        assert!(report(&result).is_err());
        assert!(!format!("{result:?}{message}").contains("someone.private"));
    }

    #[test]
    fn exempt_commits_are_skipped() {
        let dir = repo();
        let old = commit_as(dir.path(), PERSONAL, PERSONAL, "chore: before", &[("a", "1")]);
        commit(dir.path(), "chore: after", &[("a", "2")]);
        assert_eq!(scan_head(dir.path()).findings.len(), 2);

        let text = format!(
            "# Accepted after review.\n\n{}  # the first commit\n",
            old.to_uppercase()
        );
        fs::create_dir_all(dir.path().join(".github")).unwrap();
        fs::write(dir.path().join(EXEMPTIONS), &text).unwrap();
        let exempt = exemptions(&Tree::working(dir.path())).unwrap();
        assert_eq!(exempt, BTreeSet::from([old.clone()]));
        let result = scan(dir.path(), &["HEAD".to_owned()], &exempt).unwrap();
        assert_eq!((result.commits, result.exempt), (2, 1));
        assert!(result.findings.is_empty());
        assert!(check(dir.path(), "HEAD", None).is_ok());

        assert!(parse_exemptions("abc123\n").unwrap_err().contains("line 1"));
        assert!(parse_exemptions(&format!("{}\n", &old[..39])).is_err());
    }

    #[test]
    fn a_merge_made_on_github_is_allowed() {
        let dir = repo();
        commit(dir.path(), "chore: start", &[("a", "1")]);
        git(dir.path(), &["checkout", "--quiet", "-b", "topic"]);
        commit(dir.path(), "feat: topic", &[("b", "1")]);
        git(dir.path(), &["checkout", "--quiet", "main"]);
        commit(dir.path(), "feat: main", &[("c", "1")]);
        git_as(
            dir.path(),
            ME,
            GITHUB,
            &[
                "merge",
                "--quiet",
                "--no-ff",
                "-m",
                "Merge pull request #1 from owner/topic",
                "topic",
            ],
        );
        let result = scan_head(dir.path());
        assert_eq!(result.commits, 4);
        assert!(result.findings.is_empty(), "{result:?}");
    }

    #[test]
    fn a_pull_request_run_scans_its_head_and_base_not_github_s_merge() {
        let dir = repo();
        commit(dir.path(), "chore: start", &[("a", "1")]);
        git(dir.path(), &["checkout", "--quiet", "-b", "topic"]);
        let head = commit(dir.path(), "feat: topic", &[("b", "1")]);
        git(dir.path(), &["checkout", "--quiet", "main"]);
        let base = commit(dir.path(), "feat: main", &[("c", "1")]);
        // GitHub's merge for the run, with an identity no pushed commit has.
        git_as(
            dir.path(),
            PERSONAL,
            PERSONAL,
            &["merge", "--quiet", "--no-ff", "-m", "Merge into base", "topic"],
        );
        assert_eq!(
            revisions(dir.path(), "HEAD", None).unwrap(),
            vec!["HEAD".to_owned()]
        );
        let revs = revisions(dir.path(), "HEAD", Some("pull_request")).unwrap();
        assert_eq!(revs, vec![base, head]);
        let result = scan(dir.path(), &revs, &BTreeSet::new()).unwrap();
        assert_eq!(result.commits, 3);
        assert!(result.findings.is_empty(), "{result:?}");
        // A push run checks the merge itself.
        assert_eq!(scan_head(dir.path()).findings.len(), 2);
        // Not a merge: the commit itself.
        assert_eq!(
            revisions(dir.path(), "HEAD~1", Some("pull_request")).unwrap(),
            vec!["HEAD~1".to_owned()]
        );
    }

    #[test]
    fn a_shallow_clone_is_refused() {
        let dir = repo();
        commit(dir.path(), "chore: one", &[("a", "1")]);
        commit(dir.path(), "chore: two", &[("a", "2")]);
        let clone = tempfile::tempdir().unwrap();
        let source = format!("file://{}", dir.path().display().to_string().replace('\\', "/"));
        git(clone.path(), &["clone", "--quiet", "--depth", "1", &source, "."]);
        let err = scan(clone.path(), &["HEAD".to_owned()], &BTreeSet::new()).unwrap_err();
        assert!(err.contains("shallow"), "{err}");
    }
}

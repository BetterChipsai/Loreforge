#![allow(clippy::unwrap_used)]

use std::fs;
use std::sync::mpsc;

use super::*;
use crate::update::launch_state::{RollbackReason, Trial as Pending};
use crate::update::manifest::{ManifestError, Variant};
use crate::update::test_support::{Signer, host, install, install_manifest, release, sha256_hex};

fn v(text: &str) -> ReleaseVersion {
    ReleaseVersion::parse(text).unwrap()
}

/// A data directory with an `updates/` directory.
fn data() -> (tempfile::TempDir, Layout) {
    let dir = tempfile::tempdir().unwrap();
    let layout = Layout::new(dir.path());
    fs::create_dir(layout.updates()).unwrap();
    (dir, layout)
}

/// The image binary 0.1.0, trusting `signer`.
fn image(signer: &Signer) -> Context {
    Context {
        launched: false,
        running: None,
        host: host("0.1.0"),
        roots: signer.roots(),
        now_ms: 1_000,
    }
}

/// An installed release `version` running from its directory.
fn launched(signer: &Signer, version: &str) -> Context {
    Context {
        launched: true,
        running: Some(v(version)),
        ..image(signer)
    }
}

fn pending_trial(version: &str, from: Option<&str>) -> LaunchState {
    LaunchState {
        active: from.map(v),
        trial: Some(Pending {
            version: v(version),
            from: from.map(v),
            attempts: 1,
            deadline_secs: 600,
            started_at: 5,
        }),
        rolled_back: None,
    }
}

fn active(version: Option<&str>) -> LaunchState {
    LaunchState {
        active: version.map(v),
        ..LaunchState::default()
    }
}

fn state(layout: &Layout) -> LaunchState {
    match launch_state::read(layout).unwrap() {
        Stored::V1(state) => state,
        other => panic!("{other:?}"),
    }
}

/// The names in `updates/`, and in each directory there, sorted.
fn names(layout: &Layout) -> Vec<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(layout.updates()).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().unwrap().is_dir() {
            for inner in fs::read_dir(entry.path()).unwrap() {
                names.push(format!("{name}/{}", inner.unwrap().file_name().to_string_lossy()));
            }
        } else {
            names.push(name);
        }
    }
    names.sort();
    names
}

fn snapshot(layout: &Layout, version: &str) {
    fs::write(layout.snapshot(&v(version)), b"snapshot").unwrap();
}

/// Every kind of leftover the updater makes, plus a file it doesn't know.
fn leftovers(layout: &Layout) {
    let updates = layout.updates();
    fs::create_dir_all(updates.join(".staging-2.0.0-abc123").join("inner")).unwrap();
    fs::create_dir(updates.join(".preflight-xyz789")).unwrap();
    fs::create_dir(updates.join(".failed-1.5.0")).unwrap();
    fs::write(updates.join(".failed-1.5.0").join("loreforge"), b"old").unwrap();
    fs::write(updates.join(".launch.json.Ab12.tmp"), b"{").unwrap();
    fs::write(updates.join("notes.txt"), b"the operator's").unwrap();
}

#[test]
fn a_deadline_is_clamped_to_five_minutes_through_two_hours() {
    assert_eq!(deadline(0), Duration::from_secs(300));
    assert_eq!(deadline(299), Duration::from_secs(300));
    assert_eq!(deadline(600), Duration::from_secs(600));
    assert_eq!(deadline(7200), Duration::from_secs(7200));
    assert_eq!(deadline(u64::MAX), Duration::from_secs(7200));
}

#[test]
fn only_the_trial_launch_json_has_pending_is_run() {
    let trial = Stored::V1(pending_trial("9.9.9", Some("1.0.0")));
    assert_eq!(pending(&trial, &v("9.9.9")).unwrap().deadline_secs, 600);
    for stored in [
        trial.clone(),
        Stored::V1(active(Some("9.9.9"))),
        Stored::Missing,
        Stored::NewerFormat(2),
    ] {
        assert!(
            matches!(pending(&stored, &v("9.9.8")), Err(TrialError::NotPending(version)) if version == v("9.9.8")),
            "{stored:?}"
        );
    }
    assert!(matches!(
        trial_version(std::ffi::OsStr::new("v9.9.9")),
        Err(TrialError::Version)
    ));
    assert_eq!(trial_version(std::ffi::OsStr::new("9.9.9")).unwrap(), v("9.9.9"));
}

#[test]
fn the_watchdog_ends_an_unconfirmed_trial_and_only_that() {
    let (fired, expired) = mpsc::channel();
    let watchdog = Watchdog::start(Duration::from_millis(50), move || fired.send(()).unwrap());
    expired.recv_timeout(Duration::from_secs(10)).unwrap();
    watchdog.confirm();

    let (fired, expired) = mpsc::channel();
    let watchdog = Watchdog::start(Duration::from_millis(300), move || {
        let _ = fired.send(());
    });
    watchdog.confirm();
    assert!(expired.recv_timeout(Duration::from_millis(600)).is_err());

    // Dropped without a confirmation, it still runs out.
    let (fired, expired) = mpsc::channel();
    drop(Watchdog::start(Duration::from_millis(50), move || {
        let _ = fired.send(());
    }));
    expired.recv_timeout(Duration::from_secs(10)).unwrap();
}

#[test]
fn confirming_commits_first_then_removes_everything_but_the_new_version() {
    let signer = Signer::new();
    let (dir, layout) = data();
    for version in ["0.5.0", "1.0.0", "9.9.9"] {
        install(&layout, &signer, version, version.as_bytes());
    }
    snapshot(&layout, "9.9.9");
    leftovers(&layout);
    launch_state::write(&layout, &pending_trial("9.9.9", Some("1.0.0"))).unwrap();
    let backups = dir.path().join(backup::BACKUPS_DIR);
    fs::create_dir(&backups).unwrap();
    let product = loreforge_domain::brand::brand().product_name.to_lowercase();
    // Two tries of updates from 1.0.0 (the first failed after its backup), and older ones.
    for (from, stamp) in [
        ("0.4.0", "20260101-000000"),
        ("0.5.0", "20260201-000000"),
        ("1.0.0", "20260301-000000"),
        ("1.0.0", "20260302-000000"),
    ] {
        fs::write(
            backups.join(format!("{product}-pre-update-{from}-{stamp}.tar")),
            b"",
        )
        .unwrap();
    }
    fs::write(backups.join("mine.tar"), b"").unwrap();

    commit(&layout, &v("9.9.9")).unwrap();
    assert_eq!(state(&layout), active(Some("9.9.9")));
    record_updated(&layout, &v("9.9.9"), Some(&v("1.0.0")), 42);
    tidy_after_confirm(&layout, &v("9.9.9"));

    assert_eq!(
        names(&layout),
        [
            "9.9.9/loreforge",
            "9.9.9/release.json",
            "9.9.9/release.json.minisig",
            "launch.json",
            "notes.txt",
            "status.json"
        ]
    );
    assert_eq!(
        status::read(&layout).last_result,
        Some(LastResult {
            kind: ResultKind::Updated,
            from: Some("1.0.0".to_owned()),
            to: "9.9.9".to_owned(),
            at: 42,
            reason: None,
        })
    );
    let mut kept: Vec<String> = fs::read_dir(&backups)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    kept.sort();
    assert_eq!(
        kept,
        [
            format!("{product}-pre-update-0.5.0-20260201-000000.tar"),
            format!("{product}-pre-update-1.0.0-20260302-000000.tar"),
            "mine.tar".to_owned(),
        ]
    );
}

#[test]
fn only_a_pending_trial_can_be_committed() {
    let (_dir, layout) = data();
    for state in [active(Some("9.9.9")), pending_trial("9.9.8", None)] {
        launch_state::write(&layout, &state).unwrap();
        assert!(commit(&layout, &v("9.9.9")).is_err(), "{state:?}");
        assert_eq!(self::state(&layout), state, "unchanged");
    }
    fs::remove_file(layout.launch_file()).unwrap();
    assert!(commit(&layout, &v("9.9.9")).is_err());
    assert!(!layout.launch_file().exists());
}

#[test]
fn without_an_updates_directory_reconciling_does_nothing() {
    let signer = Signer::new();
    let dir = tempfile::tempdir().unwrap();
    let layout = Layout::new(dir.path());
    assert_eq!(
        reconcile(&layout, &image(&signer)).unwrap(),
        Reconciled::default()
    );
    assert!(!layout.updates().exists());
}

#[test]
fn a_rollback_is_shown_once_and_the_leftovers_go() {
    let signer = Signer::new();
    let (_dir, layout) = data();
    leftovers(&layout);
    let record = RolledBack {
        version: v("9.9.9"),
        to: None,
        at: 77,
        reason: RollbackReason::DidNotStart,
    };
    launch_state::write(
        &layout,
        &LaunchState {
            rolled_back: Some(record.clone()),
            ..LaunchState::default()
        },
    )
    .unwrap();

    let done = reconcile(&layout, &image(&signer)).unwrap();
    assert_eq!(done.rolled_back, Some(record));
    assert_eq!(
        done.removed,
        [
            ".failed-1.5.0",
            ".launch.json.Ab12.tmp",
            ".preflight-xyz789",
            ".staging-2.0.0-abc123"
        ]
    );
    assert_eq!(state(&layout), LaunchState::default());
    assert_eq!(names(&layout), ["launch.json", "notes.txt", "status.json"]);
    let shown = LastResult {
        kind: ResultKind::RolledBack,
        from: Some("0.1.0".to_owned()),
        to: "9.9.9".to_owned(),
        at: 77,
        reason: Some("did_not_start".to_owned()),
    };
    assert_eq!(status::read(&layout).last_result, Some(shown.clone()));

    // Shown once: the next start finds nothing to show.
    assert_eq!(
        reconcile(&layout, &image(&signer)).unwrap(),
        Reconciled::default()
    );
    assert_eq!(status::read(&layout).last_result, Some(shown));
}

#[test]
fn a_status_that_cannot_be_written_stops_none_of_the_tidying() {
    let signer = Signer::new();
    let (_dir, layout) = data();
    leftovers(&layout);
    let record = RolledBack {
        version: v("9.9.9"),
        to: None,
        at: 77,
        reason: RollbackReason::DidNotStart,
    };
    launch_state::write(
        &layout,
        &LaunchState {
            active: Some(v("0.0.5")),
            rolled_back: Some(record.clone()),
            ..LaunchState::default()
        },
    )
    .unwrap();
    // No file can be renamed over a directory that isn't empty.
    fs::create_dir_all(layout.status_file().join("in-the-way")).unwrap();

    let done = reconcile(&layout, &image(&signer)).unwrap();
    assert_eq!(done.rolled_back, None);
    assert!(
        done.problems
            .iter()
            .any(|problem| problem.contains("rollback of 9.9.9")),
        "{:?}",
        done.problems
    );
    // The rest went on: the release this image replaces is dropped, the leftovers removed.
    assert_eq!(done.dropped.map(|dropped| dropped.version), Some(v("0.0.5")));
    assert_eq!(done.removed.len(), 4, "{:?}", done.removed);
    // The rollback stays for the next start to record.
    assert_eq!(
        state(&layout),
        LaunchState {
            rolled_back: Some(record.clone()),
            ..LaunchState::default()
        }
    );
    fs::remove_dir_all(layout.status_file()).unwrap();
    assert_eq!(
        reconcile(&layout, &image(&signer)).unwrap().rolled_back,
        Some(record)
    );
    assert_eq!(state(&layout), LaunchState::default());
}

#[test]
fn a_rollback_settles_the_install_that_led_to_it() {
    let signer = Signer::new();
    let (_dir, layout) = data();
    launch_state::write(
        &layout,
        &LaunchState {
            active: None,
            trial: None,
            rolled_back: Some(RolledBack {
                version: v("9.9.9"),
                to: None,
                at: 1,
                reason: RollbackReason::DidNotStart,
            }),
        },
    )
    .unwrap();
    let pending = status::Status {
        pending: Some(status::Pending {
            version: "9.9.9".to_owned(),
            from: None,
            step: loreforge_domain::admin::UpdateJobStep::Restart,
            started_at: 0,
        }),
        ..status::Status::default()
    };
    status::write(&layout, &pending).unwrap();
    let done = reconcile(&layout, &image(&signer)).unwrap();
    // Shown as the rollback it was, not as an install that was interrupted.
    assert_eq!(done.job, None);
    let shown = status::read(&layout);
    assert_eq!(shown.pending, None);
    assert_eq!(shown.last_result.unwrap().kind, ResultKind::RolledBack);
}

#[test]
fn a_rollback_to_an_installed_version_names_it() {
    let signer = Signer::new();
    let (_dir, layout) = data();
    install(&layout, &signer, "1.0.0", b"one");
    launch_state::write(
        &layout,
        &LaunchState {
            active: Some(v("1.0.0")),
            trial: None,
            rolled_back: Some(RolledBack {
                version: v("1.1.0"),
                to: Some(v("1.0.0")),
                at: 1,
                reason: RollbackReason::ExecFailed,
            }),
        },
    )
    .unwrap();
    reconcile(&layout, &launched(&signer, "1.0.0")).unwrap();
    let shown = status::read(&layout).last_result.unwrap();
    assert_eq!(
        (shown.from.as_deref(), shown.to.as_str(), shown.reason.as_deref()),
        (Some("1.0.0"), "1.1.0", Some("exec_failed"))
    );
    assert_eq!(state(&layout), active(Some("1.0.0")));
}

#[test]
fn the_image_drops_an_active_release_it_replaces_or_cannot_verify() {
    let signer = Signer::new();
    for (installed, tampered) in [("0.1.0", false), ("0.0.9", false), ("2.0.0", true)] {
        let (_dir, layout) = data();
        install(&layout, &signer, installed, b"binary");
        if tampered {
            fs::write(layout.binary(&v(installed)), b"BINARY").unwrap();
        }
        launch_state::write(&layout, &active(Some(installed))).unwrap();

        let done = reconcile(&layout, &image(&signer)).unwrap();
        let dropped = done.dropped.clone().unwrap();
        assert_eq!(dropped.version, v(installed), "{installed}");
        if tampered {
            assert_eq!(
                dropped.why,
                DropReason::Unverified(DirProblem::BinaryHash),
                "{installed}"
            );
        } else {
            assert_eq!(dropped.why, DropReason::Replaced, "{installed}");
        }
        assert_eq!(done.removed, [installed], "{installed}");
        assert_eq!(state(&layout), active(None), "{installed}");
        assert_eq!(names(&layout), ["launch.json"], "{installed}");
    }
}

/// A release only another image can start stays active and installed: switching back to that
/// image (the other variant's, a newer one) starts it again, as the launcher's note says.
#[test]
fn the_image_keeps_an_active_release_only_another_image_can_start() {
    let signer = Signer::new();
    let stranger = Signer::new();
    let rag = |ctx: Context| Context {
        host: Host {
            variant: Variant::Rag,
            ..ctx.host
        },
        ..ctx
    };
    let cases: Vec<(&str, Context, DirProblem)> = vec![
        (
            "the other variant's binary",
            rag(image(&signer)),
            DirProblem::OtherVariant {
                installed: Variant::Base,
                image: Variant::Rag,
            },
        ),
        (
            "no binary for this variant",
            rag(image(&signer)),
            DirProblem::NoAsset,
        ),
        (
            "another runtime",
            Context {
                host: Host {
                    runtime: "debian-forky".to_owned(),
                    ..host("0.1.0")
                },
                ..image(&signer)
            },
            DirProblem::Runtime,
        ),
        (
            "an older launcher",
            Context {
                host: Host {
                    launcher_format: 0,
                    ..host("0.1.0")
                },
                ..image(&signer)
            },
            DirProblem::LauncherTooOld {
                required: 1,
                launcher: 0,
            },
        ),
        (
            "keys that don't reach it",
            image(&stranger),
            DirProblem::Manifest(ManifestError::UntrustedKey),
        ),
    ];
    for (case, ctx, problem) in cases {
        let (_dir, layout) = data();
        let mut manifest = release("2.0.0", b"binary");
        if case == "the other variant's binary" {
            let rag_binary = b"the rag binary";
            manifest["assets"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "target": "x86_64-linux-gnu",
                    "variant": "rag",
                    "file": "loreforge-2.0.0-x86_64-linux-gnu-rag.gz",
                    "size": 1,
                    "sha256": "33".repeat(32),
                    "binarySize": rag_binary.len(),
                    "binarySha256": sha256_hex(rag_binary),
                }));
        }
        install_manifest(&layout, &signer, "2.0.0", &manifest, b"binary");
        launch_state::write(&layout, &active(Some("2.0.0"))).unwrap();

        let done = reconcile(&layout, &ctx).unwrap();
        assert_eq!(done.dropped, None, "{case}");
        assert_eq!(done.kept, Some((v("2.0.0"), problem)), "{case}");
        assert!(done.removed.is_empty(), "{case}: {:?}", done.removed);
        assert_eq!(state(&layout), active(Some("2.0.0")), "{case}");
        assert!(layout.binary(&v("2.0.0")).is_file(), "{case}");
    }
}

#[test]
fn the_image_keeps_a_newer_release_that_verifies_but_not_its_stale_snapshot() {
    // As after an exec of it failed: the launcher ran the image instead.
    let signer = Signer::new();
    let (_dir, layout) = data();
    install(&layout, &signer, "2.0.0", b"binary");
    install(&layout, &signer, "1.0.0", b"older");
    snapshot(&layout, "2.0.0");
    launch_state::write(&layout, &active(Some("2.0.0"))).unwrap();

    let done = reconcile(&layout, &image(&signer)).unwrap();
    assert_eq!(done.dropped, None);
    assert_eq!(done.removed, ["1.0.0", "2.0.0/rollback.db"]);
    assert_eq!(state(&layout), active(Some("2.0.0")));
}

#[test]
fn an_installed_release_never_drops_itself_or_what_is_active() {
    let signer = Signer::new();
    let (_dir, layout) = data();
    for version in ["0.0.5", "1.0.0", "1.1.0"] {
        install(&layout, &signer, version, b"binary");
    }
    // Even a tampered binary: the launcher verified it before it started it.
    fs::write(layout.binary(&v("1.1.0")), b"BINARY").unwrap();
    launch_state::write(&layout, &active(Some("1.1.0"))).unwrap();

    let done = reconcile(&layout, &launched(&signer, "1.1.0")).unwrap();
    assert_eq!(done.dropped, None);
    assert_eq!(done.removed, ["0.0.5", "1.0.0"]);
    assert_eq!(state(&layout), active(Some("1.1.0")));

    // The running version stays even when nothing else names it.
    launch_state::write(&layout, &active(None)).unwrap();
    let done = reconcile(&layout, &launched(&signer, "1.1.0")).unwrap();
    assert!(done.removed.is_empty(), "{done:?}");
    assert!(layout.version_dir(&v("1.1.0")).is_dir());
}

#[test]
fn a_pending_trial_keeps_its_snapshot_and_the_version_it_started_from() {
    let signer = Signer::new();
    let (_dir, layout) = data();
    for version in ["0.5.0", "1.0.0", "9.9.9"] {
        install(&layout, &signer, version, b"binary");
        snapshot(&layout, version);
    }
    let trial = pending_trial("9.9.9", Some("1.0.0"));
    launch_state::write(&layout, &trial).unwrap();

    // The trial itself reconciles before it confirms; any other server refuses to start first
    // (`ensure_no_trial`).
    reconcile(&layout, &launched(&signer, "9.9.9")).unwrap();
    assert_eq!(state(&layout), trial);
    assert!(layout.snapshot(&v("9.9.9")).is_file());
    assert!(!layout.snapshot(&v("1.0.0")).exists());
    assert!(layout.binary(&v("1.0.0")).is_file());
    assert!(!layout.version_dir(&v("0.5.0")).exists());
}

#[test]
fn an_unreadable_state_leaves_every_release_alone() {
    let signer = Signer::new();
    for contents in [None, Some(&b"{ not json"[..]), Some(br#"{"format": 2}"#)] {
        let (_dir, layout) = data();
        install(&layout, &signer, "2.0.0", b"binary");
        snapshot(&layout, "2.0.0");
        leftovers(&layout);
        if let Some(contents) = contents {
            fs::write(layout.launch_file(), contents).unwrap();
        }
        let done = reconcile(&layout, &image(&signer)).unwrap();
        assert!(layout.snapshot(&v("2.0.0")).is_file(), "{contents:?}");
        assert_eq!(done.dropped, None);
        let newer = contents == Some(br#"{"format": 2}"#);
        assert_eq!(
            layout.updates().join(".failed-1.5.0").exists(),
            newer,
            "only a newer format keeps the leftovers too: {contents:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_link_in_place_of_a_release_is_removed_without_following_it() {
    let signer = Signer::new();
    let (dir, layout) = data();
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), b"keep").unwrap();
    std::os::unix::fs::symlink(&outside, layout.updates().join("3.0.0")).unwrap();
    std::os::unix::fs::symlink(&outside, layout.updates().join(".failed-3.0.0")).unwrap();
    launch_state::write(&layout, &active(None)).unwrap();

    let done = reconcile(&layout, &image(&signer)).unwrap();
    assert_eq!(done.removed, [".failed-3.0.0", "3.0.0"]);
    assert!(outside.join("keep").is_file());
}

#[cfg(unix)]
#[test]
fn the_running_release_is_found_from_the_binary_s_path() {
    let (dir, layout) = data();
    fs::create_dir(layout.version_dir(&v("1.2.3"))).unwrap();
    assert_eq!(
        running_from(&layout, Some(&layout.binary(&v("1.2.3")))),
        Some(v("1.2.3"))
    );
    // Through another spelling of the same directory.
    let spelled = dir
        .path()
        .join(".")
        .join("updates")
        .join("1.2.3")
        .join("loreforge");
    assert_eq!(running_from(&layout, Some(&spelled)), Some(v("1.2.3")));
    for elsewhere in [
        dir.path().join("loreforge"),
        dir.path().join("1.2.3").join("loreforge"),
        layout.updates().join("loreforge"),
        layout.updates().join("not-a-version").join("loreforge"),
        std::path::PathBuf::from("/usr/local/bin/loreforge"),
    ] {
        assert_eq!(running_from(&layout, Some(&elsewhere)), None, "{elsewhere:?}");
    }
    assert_eq!(running_from(&layout, None), None);
}

/// A data directory where the trial of 9.9.9, from 1.0.0, is pending with `deadline_secs`, both
/// installed and 9.9.9 holding its snapshot.
fn pending_install(signer: &Signer, deadline_secs: u64) -> (tempfile::TempDir, Layout) {
    let (dir, layout) = data();
    for version in ["1.0.0", "9.9.9"] {
        install(&layout, signer, version, version.as_bytes());
    }
    snapshot(&layout, "9.9.9");
    let mut state = pending_trial("9.9.9", Some("1.0.0"));
    state.trial.as_mut().unwrap().deadline_secs = deadline_secs;
    launch_state::write(&layout, &state).unwrap();
    (dir, layout)
}

/// What a watchdog's `expire` was called with, sent on a channel.
fn expiring() -> (
    impl FnOnce(&ReleaseVersion, Duration) + Send + 'static,
    mpsc::Receiver<(ReleaseVersion, Duration)>,
) {
    let (sender, receiver) = mpsc::channel();
    (
        move |version: &ReleaseVersion, deadline: Duration| {
            let _ = sender.send((version.clone(), deadline));
        },
        receiver,
    )
}

#[test]
fn only_a_launched_server_with_a_pending_trial_begins_one() {
    let signer = Signer::new();
    let (dir, _layout) = pending_install(&signer, 600);
    let os = std::ffi::OsStr::new;
    let begin = |launched: bool, trial: Option<&str>| {
        let (expire, _) = expiring();
        Trial::begin_with(dir.path(), launched, trial.map(os), MIN_DEADLINE, expire)
    };
    // Not a trial at all, or not started by a launcher: a stray LOREFORGE_TRIAL changes nothing.
    assert!(begin(true, None).unwrap().is_none());
    assert!(begin(false, Some("9.9.9")).unwrap().is_none());
    assert!(begin(false, Some("v9")).unwrap().is_none());
    assert!(matches!(begin(true, Some("v9")), Err(TrialError::Version)));
    assert!(matches!(
        begin(true, Some("9.9.8")),
        Err(TrialError::NotPending(version)) if version == v("9.9.8")
    ));
    let trial = begin(true, Some("9.9.9")).unwrap().unwrap();
    assert_eq!(trial.version(), &v("9.9.9"));
}

#[test]
fn the_watchdog_of_a_trial_runs_out_with_its_deadline_unless_it_confirms() {
    let signer = Signer::new();
    let (dir, _layout) = pending_install(&signer, 1);
    let (expire, expired) = expiring();
    let trial = Trial::begin_with(
        dir.path(),
        true,
        Some(std::ffi::OsStr::new("9.9.9")),
        Duration::ZERO,
        expire,
    )
    .unwrap()
    .unwrap();
    // Armed with the deadline launch.json gives, here unclamped.
    assert_eq!(
        expired.recv_timeout(Duration::from_secs(30)).unwrap(),
        (v("9.9.9"), Duration::from_secs(1))
    );
    drop(trial);

    // The shortest deadline still counts.
    let (dir, _layout) = pending_install(&signer, 1);
    let (expire, expired) = expiring();
    let trial = Trial::begin_with(
        dir.path(),
        true,
        Some(std::ffi::OsStr::new("9.9.9")),
        Duration::from_secs(2),
        expire,
    )
    .unwrap()
    .unwrap();
    assert!(expired.recv_timeout(Duration::from_millis(1500)).is_err());
    assert_eq!(
        expired.recv_timeout(Duration::from_secs(30)).unwrap().1,
        Duration::from_secs(2)
    );
    drop(trial);

    // Confirmed in time, it never runs out.
    let (dir, layout) = pending_install(&signer, 1);
    let (expire, expired) = expiring();
    let trial = Trial::begin_with(
        dir.path(),
        true,
        Some(std::ffi::OsStr::new("9.9.9")),
        Duration::ZERO,
        expire,
    )
    .unwrap()
    .unwrap();
    trial.confirm(dir.path(), 42).unwrap();
    assert!(expired.recv_timeout(Duration::from_secs(3)).is_err());
    assert_eq!(state(&layout), active(Some("9.9.9")));
}

#[test]
fn confirming_commits_then_removes_the_snapshot_then_tidies() {
    let signer = Signer::new();
    let (dir, layout) = pending_install(&signer, 600);
    leftovers(&layout);
    let (expire, _expired) = expiring();
    let trial = Trial::begin_with(
        dir.path(),
        true,
        Some(std::ffi::OsStr::new("9.9.9")),
        MIN_DEADLINE,
        expire,
    )
    .unwrap()
    .unwrap();
    trial.confirm(dir.path(), 42).unwrap();
    assert_eq!(state(&layout), active(Some("9.9.9")));
    assert_eq!(
        names(&layout),
        [
            "9.9.9/loreforge",
            "9.9.9/release.json",
            "9.9.9/release.json.minisig",
            "launch.json",
            "notes.txt",
            "status.json"
        ]
    );
    assert_eq!(
        status::read(&layout).last_result.unwrap().kind,
        ResultKind::Updated
    );
}

#[test]
fn the_result_is_recorded_as_soon_as_the_update_is_committed() {
    let signer = Signer::new();
    let (dir, layout) = pending_install(&signer, 600);
    let (expire, _expired) = expiring();
    let trial = Trial::begin_with(
        dir.path(),
        true,
        Some(std::ffi::OsStr::new("9.9.9")),
        MIN_DEADLINE,
        expire,
    )
    .unwrap()
    .unwrap();
    // The snapshot can't be removed: the start ends, but the update is done, and DMs are told.
    let result = trial.confirm_with(dir.path(), 42, |_, _| Err(io::Error::other("injected")));
    assert!(matches!(result, Err(TrialError::Snapshot(_))), "{result:?}");
    assert_eq!(state(&layout), active(Some("9.9.9")));
    assert_eq!(
        status::read(&layout).last_result,
        Some(LastResult {
            kind: ResultKind::Updated,
            from: Some("1.0.0".to_owned()),
            to: "9.9.9".to_owned(),
            at: 42,
            reason: None,
        })
    );
    assert!(
        layout.snapshot(&v("9.9.9")).is_file(),
        "the launcher removes it next"
    );
}

#[test]
fn a_trial_whose_rollback_has_begun_is_no_longer_one() {
    let signer = Signer::new();
    let begin = |dir: &Path| {
        let (expire, _) = expiring();
        Trial::begin_with(
            dir,
            true,
            Some(std::ffi::OsStr::new("9.9.9")),
            MIN_DEADLINE,
            expire,
        )
    };
    let rolling_back = |to: Option<&str>| {
        let mut state = pending_trial("9.9.9", Some("1.0.0"));
        state.trial.as_mut().unwrap().attempts = 2;
        state.rolled_back = Some(RolledBack {
            version: v("9.9.9"),
            to: to.map(v),
            at: 1,
            reason: RollbackReason::DidNotStart,
        });
        state
    };

    // The launcher recorded the rollback (and may have removed the write-ahead log already).
    let (dir, layout) = pending_install(&signer, 600);
    launch_state::write(&layout, &rolling_back(Some("1.0.0"))).unwrap();
    assert!(matches!(
        begin(dir.path()),
        Err(TrialError::Pending(version)) if version == v("9.9.9")
    ));

    // Recorded while the trial was starting: it confirms nothing and touches nothing.
    let (dir, layout) = pending_install(&signer, 600);
    let trial = begin(dir.path()).unwrap().unwrap();
    launch_state::write(&layout, &rolling_back(Some("1.0.0"))).unwrap();
    let before = names(&layout);
    assert!(matches!(
        trial.confirm(dir.path(), 42),
        Err(TrialError::Confirm(_))
    ));
    assert_eq!(names(&layout), before);
    assert_eq!(state(&layout), rolling_back(Some("1.0.0")));

    // Another rollback's record is not this trial's.
    let (dir, layout) = pending_install(&signer, 600);
    launch_state::write(&layout, &rolling_back(None)).unwrap();
    assert!(begin(dir.path()).unwrap().is_some());
}

#[test]
fn an_install_gives_a_trial_three_times_its_migration_unless_that_is_too_long() {
    let secs = Duration::from_secs;
    assert_eq!(deadline_for_migration(Duration::ZERO), Some(300));
    assert_eq!(deadline_for_migration(Duration::from_millis(1)), Some(301));
    assert_eq!(deadline_for_migration(secs(100)), Some(600));
    assert_eq!(deadline_for_migration(secs(2300)), Some(7200));
    // Past that, the watchdog would end the trial before its migration is done.
    assert_eq!(deadline_for_migration(Duration::from_millis(2_300_001)), None);
    assert_eq!(deadline_for_migration(secs(7000)), None);
    assert_eq!(deadline_for_migration(Duration::MAX), None);
}

#[test]
fn a_trial_no_longer_pending_confirms_nothing_and_touches_nothing() {
    let signer = Signer::new();
    let (dir, layout) = pending_install(&signer, 600);
    let (expire, _expired) = expiring();
    let trial = Trial::begin_with(
        dir.path(),
        true,
        Some(std::ffi::OsStr::new("9.9.9")),
        MIN_DEADLINE,
        expire,
    )
    .unwrap()
    .unwrap();
    // No longer pending (here, written over as by hand).
    launch_state::write(&layout, &active(Some("1.0.0"))).unwrap();
    let before = names(&layout);
    assert!(matches!(
        trial.confirm(dir.path(), 42),
        Err(TrialError::Confirm(_))
    ));
    assert_eq!(names(&layout), before, "the snapshot and the version before stay");
    assert_eq!(state(&layout), active(Some("1.0.0")));
}

#[test]
fn only_the_trial_itself_may_use_a_data_directory_with_a_trial_pending() {
    let signer = Signer::new();
    let ensure = |layout: &Layout, this: Option<&str>, launched: bool| {
        ensure_no_trial(layout, this.map(v).as_ref(), launched)
    };

    // No updates directory, no trial, or the trial itself.
    let empty = tempfile::tempdir().unwrap();
    ensure(&Layout::new(empty.path()), None, false).unwrap();
    let (_dir, layout) = data();
    launch_state::write(&layout, &active(Some("1.0.0"))).unwrap();
    ensure(&layout, None, false).unwrap();
    let (_dir, layout) = pending_install(&signer, 600);
    ensure(&layout, Some("9.9.9"), true).unwrap();

    // Anyone else: a server started by hand with LOREFORGE_LAUNCHED, a build with no launcher, a
    // command, or another version.
    for (this, launched) in [(None, false), (None, true), (Some("9.9.8"), true)] {
        assert!(
            matches!(ensure(&layout, this, launched), Err(TrialError::Pending(version)) if version == v("9.9.9")),
            "{this:?}"
        );
    }
    // A rollback under way counts as pending too.
    let mut rolling_back = pending_trial("9.9.9", Some("1.0.0"));
    rolling_back.trial.as_mut().unwrap().attempts = 2;
    rolling_back.rolled_back = Some(RolledBack {
        version: v("9.9.9"),
        to: Some(v("1.0.0")),
        at: 1,
        reason: RollbackReason::DidNotStart,
    });
    launch_state::write(&layout, &rolling_back).unwrap();
    for (this, launched) in [(None, false), (Some("9.9.9"), true)] {
        assert!(
            matches!(ensure(&layout, this, launched), Err(TrialError::Pending(_))),
            "{this:?}: not even the trial itself"
        );
    }

    // A lost or unreadable state beside a snapshot: the launcher rebuilds it as a trial.
    for contents in [None, Some(&b"{ not json"[..])] {
        match contents {
            Some(bytes) => fs::write(layout.launch_file(), bytes).unwrap(),
            None => fs::remove_file(layout.launch_file()).unwrap(),
        }
        assert!(matches!(
            ensure(&layout, None, true),
            Err(TrialError::SnapshotWithoutState)
        ));
    }
    fs::remove_file(layout.snapshot(&v("9.9.9"))).unwrap();
    ensure(&layout, None, false).unwrap();

    // A newer launcher's state: only a process that launcher started may read it as it likes.
    fs::write(layout.launch_file(), br#"{"format": 2}"#).unwrap();
    ensure(&layout, None, true).unwrap();
    assert!(matches!(
        ensure(&layout, None, false),
        Err(TrialError::NewerState(2))
    ));
}

#[test]
fn only_a_release_known_not_to_verify_is_dropped() {
    for problem in [
        DirProblem::Missing,
        DirProblem::NotADirectory,
        DirProblem::FileMissing("loreforge"),
        DirProblem::NotAFile("loreforge"),
        DirProblem::BinaryHash,
        DirProblem::BinarySize,
        DirProblem::NoAsset,
        DirProblem::Runtime,
        DirProblem::OtherVersion,
    ] {
        assert!(problem.is_lasting(), "{problem}");
    }
    // What is wrong with the release's own files: no image starts it.
    for problem in [
        DirProblem::Missing,
        DirProblem::NotADirectory,
        DirProblem::FileMissing("loreforge"),
        DirProblem::NotAFile("loreforge"),
        DirProblem::BinaryHash,
        DirProblem::BinarySize,
        DirProblem::OtherVersion,
        DirProblem::Manifest(ManifestError::BadSignature),
    ] {
        assert!(!problem.depends_on_image(), "{problem}");
    }
    assert!(
        !DirProblem::Read {
            file: "loreforge",
            error: "Input/output error".to_owned()
        }
        .is_lasting()
    );
}

//! One server per data directory (`serve_lock`): a second `serve` on the same `DATA_DIR` refuses
//! to start before it opens the database, while CLI commands keep working beside a running server
//! (ADR-012). `restore` alone holds the lock too, since it fills an empty data directory.

#![allow(clippy::unwrap_used)]

mod common;

use std::io::Read;
use std::path::Path;
use std::process::{ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use common::process::{PATIENCE, Server, loreforge, serve_command};
use loreforge_server::cli::RestoreArgs;
use loreforge_server::commands::{self, CommandError};
use loreforge_server::config::{Config, DATABASE_FILE};
use loreforge_server::serve_lock::{self, Acquired, ServeLock, ServeLockError};

/// What a refused server logs, before the data directory's path.
const REFUSAL: &str = "is already using the data directory";

fn lock(data_dir: &Path) -> ServeLock {
    match serve_lock::acquire(data_dir).unwrap() {
        Acquired::Locked(lock) => lock,
        Acquired::Unsupported(err) => panic!("the test directory can't lock files: {err}"),
    }
}

fn is_held(data_dir: &Path) -> bool {
    matches!(serve_lock::acquire(data_dir), Err(ServeLockError::Held { .. }))
}

fn config(data_dir: &Path) -> Config {
    let data_dir = data_dir.to_string_lossy().into_owned();
    Config::from_lookup(|key| (key == "DATA_DIR").then(|| data_dir.clone())).unwrap()
}

/// Runs a server that must refuse to start. Returns how it exited and what it printed.
fn run_refused(data_dir: &Path) -> (ExitStatus, String) {
    let mut child = serve_command(data_dir).stderr(Stdio::piped()).spawn().unwrap();
    let deadline = Instant::now() + PATIENCE;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the second server was still running after {PATIENCE:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut output = String::new();
    child.stdout.take().unwrap().read_to_string(&mut output).unwrap();
    child.stderr.take().unwrap().read_to_string(&mut output).unwrap();
    (status, output)
}

fn assert_refusal(status: ExitStatus, output: &str, data_dir: &Path) {
    assert_eq!(status.code(), Some(1), "{output}");
    assert!(output.contains(REFUSAL), "{output}");
    assert!(
        output.contains(&data_dir.display().to_string()),
        "the refusal names the data directory: {output}"
    );
}

/// Runs a CLI command as its own process.
fn command(data_dir: &Path, args: &[&str]) -> Output {
    loreforge(data_dir).args(args).output().unwrap()
}

#[test]
fn the_serve_command_exits_with_a_message_when_the_data_directory_is_locked() {
    let dir = tempfile::tempdir().unwrap();
    let held = lock(dir.path());

    let (status, output) = run_refused(dir.path());
    assert_refusal(status, &output, dir.path());
    assert!(
        !dir.path().join(DATABASE_FILE).exists(),
        "refused before it opened the database: {output}"
    );
    drop(held);
}

#[test]
fn a_second_server_on_the_same_data_directory_refuses_to_start() {
    let dir = tempfile::tempdir().unwrap();
    let first = Server::start(dir.path());
    assert!(is_held(dir.path()));

    let (status, output) = run_refused(dir.path());
    assert_refusal(status, &output, dir.path());

    // The operating system drops the lock with the process: a crash leaves nothing behind that
    // keeps the next server out. (Windows may release a dead process's locks only a little later,
    // so this half runs on unix only.)
    first.kill();
    #[cfg(unix)]
    {
        assert!(!is_held(dir.path()));
        let again = Server::start(dir.path());
        assert!(is_held(dir.path()));
        drop(again);
    }
}

#[test]
fn cli_commands_run_beside_a_running_server() {
    let dir = tempfile::tempdir().unwrap();
    let _server = Server::start(dir.path());

    for args in [&["migrate"][..], &["reindex"], &["backup"]] {
        let output = command(dir.path(), args);
        assert!(output.status.success(), "{args:?}: {output:?}");
    }
    let saved = std::fs::read_dir(dir.path().join("backups")).unwrap().count();
    assert_eq!(saved, 1);
    // None of them took the lock from the server, or freed it.
    assert!(is_held(dir.path()));
}

#[tokio::test]
async fn restore_refuses_while_a_server_holds_the_data_directory_and_keeps_it_while_it_runs() {
    let dir = tempfile::tempdir().unwrap();
    let held = lock(dir.path());

    let err = commands::restore(
        config(dir.path()),
        RestoreArgs {
            archive: dir.path().join("missing.tar"),
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, CommandError::ServeLock(ServeLockError::Held { data_dir }) if data_dir == dir.path()),
        "{err:?}"
    );
    assert!(err.to_string().contains(REFUSAL), "{err}");
    drop(held);

    // Unlocked, it gets past the lock to the archive, and lets the lock go when it is done.
    let err = commands::restore(
        config(dir.path()),
        RestoreArgs {
            archive: dir.path().join("missing.tar"),
        },
    )
    .await
    .unwrap_err();
    assert!(err.to_string().starts_with("The restore failed"), "{err}");
    assert!(!is_held(dir.path()));
}

#[test]
fn the_restore_command_refuses_while_a_server_holds_the_data_directory() {
    let dir = tempfile::tempdir().unwrap();
    let held = lock(dir.path());

    let output = command(dir.path(), &["restore", "missing.tar"]);
    let printed = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_refusal(output.status, &printed, dir.path());
    drop(held);
}

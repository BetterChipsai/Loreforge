//! Installed updates with real processes (ADR-141): the image's binary launches, tests, confirms
//! and rolls back an update installed in `DATA_DIR/updates`, under a supervisor that restarts it
//! whenever it exits, as Docker's `restart: unless-stopped` does.
//!
//! The update is this very binary, signed as version 9.9.9 with a throwaway key that a `dev-tools`
//! build trusts through `LOREFORGE_DEV_UPDATE_KEY`; the launcher has it report 9.9.9
//! (`LOREFORGE_DEV_VERSION`). A release that fails is a signed shell script. Every wait is bounded,
//! every process is killed when its test ends, and every server listens on a port of its own.

#![cfg(all(unix, feature = "dev-tools"))]
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use common::process::{PATIENCE, get, loreforge};
use loreforge_server::config::DATABASE_FILE;
use loreforge_server::update::launch_state::{self, LaunchState, Stored, Trial};
use loreforge_server::update::launcher::UPDATE_IN_PROGRESS;
use loreforge_server::update::layout::{Layout, ReleaseVersion};
use loreforge_server::version::{TARGET, VARIANT};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The version the update is installed as.
const UPDATE: &str = "9.9.9";
/// The version of this build, which the image's binary reports.
const IMAGE: &str = env!("CARGO_PKG_VERSION");
const BINARY: &str = env!("CARGO_BIN_EXE_loreforge");
const PASSWORD: &str = "correct horse battery staple";
/// What a server refused because another uses its data directory says.
const REFUSAL: &str = "is already using the data directory";
/// How many times the supervisor starts a server before it gives up.
const MAX_STARTS: usize = 6;
/// Docker waits a little before it restarts a container, too.
const RESTART_DELAY: Duration = Duration::from_millis(100);

fn v(text: &str) -> ReleaseVersion {
    ReleaseVersion::parse(text).unwrap()
}

/// Releases are built for Linux glibc only: elsewhere nothing can be installed.
fn supported() -> bool {
    if TARGET.is_none() {
        eprintln!("skipped: no release target for this platform");
        return false;
    }
    true
}

/// A throwaway release key.
struct Key {
    pair: minisign::KeyPair,
}

impl Key {
    fn new() -> Self {
        Self {
            pair: minisign::KeyPair::generate_unencrypted_keypair().unwrap(),
        }
    }

    fn public(&self) -> String {
        self.pair.pk.to_base64()
    }

    fn sign(&self, data: &[u8], trusted_comment: &str) -> Vec<u8> {
        minisign::sign(
            Some(&self.pair.pk),
            &self.pair.sk,
            data,
            Some(trusted_comment),
            None,
        )
        .unwrap()
        .to_string()
        .into_bytes()
    }
}

fn sha256_hex(bytes: impl AsRef<[u8]>) -> String {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The size and SHA-256 of this test's server binary, read once.
fn binary_facts() -> &'static (u64, String) {
    static FACTS: OnceLock<(u64, String)> = OnceLock::new();
    FACTS.get_or_init(|| {
        let bytes = fs::read(BINARY).unwrap();
        (bytes.len() as u64, sha256_hex(&bytes))
    })
}

/// A release manifest of `version` whose binary for this platform and variant has `size` bytes
/// and the SHA-256 `sha256`.
fn manifest(version: &str, size: u64, sha256: &str) -> Vec<u8> {
    let target = TARGET.unwrap();
    serde_json::to_vec_pretty(&json!({
        "format": "loreforge-release",
        "formatVersion": 1,
        "product": "Loreforge",
        "version": version,
        "tag": format!("v{version}"),
        "publishedAt": 1_764_400_000_000_i64,
        "notes": "A release for the smoke test.",
        "runtime": loreforge_server::version::RUNTIME,
        "requiresLauncher": 1,
        "sourcebooksContract": 1,
        "imageRequired": { "base": null, "rag": null },
        "assets": [{
            "target": target,
            "variant": VARIANT,
            "file": format!("loreforge-{version}-{target}.gz"),
            "size": 1,
            "sha256": "00".repeat(32),
            "binarySize": size,
            "binarySha256": sha256,
        }],
        "keyEndorsements": [],
    }))
    .unwrap()
}

/// One data directory with an account, and what a test installs in it.
struct Instance {
    dir: tempfile::TempDir,
    key: Key,
}

impl Instance {
    /// A data directory whose database has the DM account `gamemaster`.
    fn new() -> Self {
        let instance = Self {
            dir: tempfile::tempdir().unwrap(),
            key: Key::new(),
        };
        instance.create_user("gamemaster");
        instance
    }

    fn data(&self) -> &Path {
        self.dir.path()
    }

    fn layout(&self) -> Layout {
        Layout::new(self.data())
    }

    /// The binary on this data directory, trusting the test's key.
    fn command(&self) -> Command {
        let mut command = loreforge(self.data());
        command.env("LOREFORGE_DEV_UPDATE_KEY", self.key.public());
        command
    }

    /// Runs a command to its end (within [`PATIENCE`]).
    fn run(&self, args: &[&str], stdin: Option<&str>) -> Output {
        let mut command = self.command();
        command.args(args);
        finish(command, stdin)
    }

    fn create_user(&self, username: &str) {
        let output = self.run(
            &[
                "create-user",
                "--username",
                username,
                "--role",
                "dm",
                "--password-stdin",
            ],
            Some(PASSWORD),
        );
        assert!(output.status.success(), "{output:?}");
    }

    /// Whether the account exists, asked through the CLI (which the launcher may hand to the
    /// installed version).
    fn has_account(&self, username: &str) -> bool {
        let output = self.run(&["reset-password", "--username", username], None);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if output.status.success() {
            return true;
        }
        assert!(stderr.contains("There is no account named"), "{output:?}");
        false
    }

    /// Installs `binary` as the release `version`, with its manifest signed by the test's key.
    fn install(&self, version: &str, binary: Binary) {
        let layout = self.layout();
        let release = v(version);
        fs::create_dir_all(layout.version_dir(&release)).unwrap();
        let target = layout.binary(&release);
        let (size, sha256) = match binary {
            Binary::This => {
                // A copy, not a hard link: linking the one file into every test's data directory
                // would change its change time under a launcher that just verified it.
                fs::copy(BINARY, &target).unwrap();
                binary_facts().clone()
            }
            Binary::NotExecutable => {
                fs::copy(BINARY, &target).unwrap();
                fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
                binary_facts().clone()
            }
            Binary::Tampered => {
                fs::copy(BINARY, &target).unwrap();
                let mut file = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&target)
                    .unwrap();
                let middle = binary_facts().0 / 2;
                let mut byte = [0_u8];
                file.seek(SeekFrom::Start(middle)).unwrap();
                file.read_exact(&mut byte).unwrap();
                file.seek(SeekFrom::Start(middle)).unwrap();
                file.write_all(&[!byte[0]]).unwrap();
                binary_facts().clone()
            }
            Binary::Script(script) => {
                fs::write(&target, &script).unwrap();
                fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
                (script.len() as u64, sha256_hex(&script))
            }
        };
        let manifest = manifest(version, size, &sha256);
        fs::write(layout.release(&release), &manifest).unwrap();
        fs::write(
            layout.signature(&release),
            self.key.sign(&manifest, &format!("loreforge-release {version}")),
        )
        .unwrap();
    }

    /// Takes a snapshot of the database as `version`'s `rollback.db`, as an install does at its
    /// commit point.
    fn snapshot_for(&self, version: &str) {
        vacuum_into(
            &self.data().join(DATABASE_FILE),
            &self.layout().snapshot(&v(version)),
        );
    }

    fn set_state(&self, state: &LaunchState) {
        launch_state::write(&self.layout(), state).unwrap();
    }

    fn state(&self) -> LaunchState {
        match launch_state::read(&self.layout()).unwrap() {
            Stored::V1(state) => state,
            other => panic!("{other:?}"),
        }
    }

    fn status(&self) -> Value {
        serde_json::from_slice(&fs::read(self.layout().status_file()).unwrap()).unwrap()
    }

    /// The names in `updates/`.
    fn updates(&self) -> BTreeSet<String> {
        fs::read_dir(self.layout().updates())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    /// `serve` under a supervisor that restarts it on every exit.
    fn supervise(&self) -> Supervisor {
        let data = self.data().to_owned();
        let key = self.key.public();
        Supervisor::start(move || {
            let mut command = loreforge(&data);
            command.env("LOREFORGE_DEV_UPDATE_KEY", &key).arg("serve");
            command
        })
    }
}

enum Binary {
    /// This test's server binary.
    This,
    /// This test's server binary with one byte changed.
    Tampered,
    /// A copy of this test's server binary without the permission to run it.
    NotExecutable,
    /// A shell script.
    Script(String),
}

/// A release that passes its preflight and can't serve.
const FAILING_RELEASE: &str = r#"#!/bin/sh
if [ "$1" = "preflight" ]; then
  echo '{"ok":true,"version":"9.9.9","migrations":0,"unreadable":0,"elapsedMs":1}'
  exit 0
fi
echo "this release can't serve" >&2
exit 1
"#;

fn pending(version: &str) -> LaunchState {
    pending_after(version, 0)
}

/// A trial of `version` started `attempts` times.
fn pending_after(version: &str, attempts: u32) -> LaunchState {
    LaunchState {
        active: None,
        trial: Some(Trial {
            version: v(version),
            from: None,
            attempts,
            deadline_secs: 600,
            started_at: 1_764_400_000_000,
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

/// `VACUUM INTO`: a consistent copy of the database, write-ahead log included.
fn vacuum_into(database: &Path, target: &Path) {
    use sqlx::ConnectOptions;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(database)
            .read_only(true)
            .connect()
            .await
            .unwrap();
        sqlx::query("VACUUM INTO ?")
            .bind(target.to_str().unwrap())
            .execute(&mut conn)
            .await
            .unwrap();
    });
}

/// Runs `command` to its end, with `stdin` on its standard input, killing it after [`PATIENCE`].
fn finish(mut command: Command, stdin: Option<&str>) -> Output {
    command
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    if let Some(text) = stdin {
        let mut input = child.stdin.take().unwrap();
        writeln!(input, "{text}").unwrap();
    }
    let stdout = drain(child.stdout.take().unwrap());
    let stderr = drain(child.stderr.take().unwrap());
    let deadline = Instant::now() + PATIENCE;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{command:?} was still running after {PATIENCE:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Output {
        status,
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    }
}

fn drain(mut pipe: impl Read + Send + 'static) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        bytes
    })
}

/// What one start of the server printed, and how it ended.
#[derive(Debug, Default)]
struct Run {
    lines: Vec<String>,
    exit: Option<Option<i32>>,
}

/// Starts a server, and starts it again whenever it exits, until dropped (at most [`MAX_STARTS`]
/// times). Dropping it kills the server.
struct Supervisor {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    runs: Arc<Mutex<Vec<Run>>>,
    thread: Option<JoinHandle<()>>,
}

impl Supervisor {
    fn start(command: impl Fn() -> Command + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let runs: Arc<Mutex<Vec<Run>>> = Arc::new(Mutex::new(Vec::new()));
        let thread = {
            let (stop, child, runs) = (stop.clone(), child.clone(), runs.clone());
            std::thread::spawn(move || {
                for _ in 0..MAX_STARTS {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let mut started = command()
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .spawn()
                        .unwrap();
                    let index = {
                        let mut runs = runs.lock().unwrap();
                        runs.push(Run::default());
                        runs.len() - 1
                    };
                    collect(started.stdout.take().unwrap(), &runs, index);
                    collect(started.stderr.take().unwrap(), &runs, index);
                    *child.lock().unwrap() = Some(started);
                    let exit = loop {
                        {
                            let mut guard = child.lock().unwrap();
                            let running = guard.as_mut().unwrap();
                            if let Some(status) = running.try_wait().unwrap() {
                                guard.take();
                                break status.code();
                            }
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    };
                    runs.lock().unwrap()[index].exit = Some(exit);
                    std::thread::sleep(RESTART_DELAY);
                }
            })
        };
        Self {
            stop,
            child,
            runs,
            thread: Some(thread),
        }
    }

    /// The process id of the server running now.
    fn pid(&self) -> Option<u32> {
        self.child.lock().unwrap().as_ref().map(Child::id)
    }

    /// Kills the server now, as a crash would; the supervisor starts it again.
    fn crash(&self) {
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }

    /// Waits for a start from the `from`th on to listen, and returns its index and address.
    fn listening(&self, from: usize) -> (usize, SocketAddr) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            {
                let runs = self.runs.lock().unwrap();
                for (index, run) in runs.iter().enumerate().skip(from) {
                    if let Some(addr) = run.lines.iter().find_map(|line| listening_addr(line)) {
                        return (index, addr);
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "no server listened within {PATIENCE:?}:\n{}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// How the starts that ended exited, in order.
    fn exits(&self) -> Vec<Option<i32>> {
        self.runs
            .lock()
            .unwrap()
            .iter()
            .filter_map(|run| run.exit)
            .collect()
    }

    fn starts(&self) -> usize {
        self.runs.lock().unwrap().len()
    }

    /// What the `index`th start printed.
    fn printed(&self, index: usize) -> String {
        self.runs.lock().unwrap()[index].lines.join("\n")
    }

    fn log(&self) -> String {
        let runs = self.runs.lock().unwrap();
        let mut log = String::new();
        for (index, run) in runs.iter().enumerate() {
            log.push_str(&format!("--- start {index} (exit {:?})\n", run.exit));
            for line in &run.lines {
                log.push_str(line);
                log.push('\n');
            }
        }
        log
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Until the thread has seen the flag, it may start one more server: kill until it's done.
        while self.thread.as_ref().is_some_and(|thread| !thread.is_finished()) {
            self.crash();
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn collect(pipe: impl Read + Send + 'static, runs: &Arc<Mutex<Vec<Run>>>, index: usize) {
    let runs = runs.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            runs.lock().unwrap()[index].lines.push(line);
        }
    });
}

/// The address in a server's `listening addr=…` line.
fn listening_addr(line: &str) -> Option<SocketAddr> {
    if !line.contains(" listening ") {
        return None;
    }
    let (_, rest) = line.split_once(" addr=")?;
    rest.split_whitespace().next()?.parse().ok()
}

/// The version `addr` reports.
fn reported_version(addr: SocketAddr) -> String {
    let (status, body) = get(addr, "/api/v1/health");
    assert!(status.contains(" 200 "), "{status}: {body}");
    let health: Value = serde_json::from_str(&body).unwrap();
    health["version"].as_str().unwrap().to_owned()
}

#[test]
fn an_update_on_trial_confirms_before_it_serves_and_keeps_the_data() {
    if !supported() {
        return;
    }
    let started = Instant::now();
    let instance = Instance::new();
    instance.install(UPDATE, Binary::This);
    instance.snapshot_for(UPDATE);
    instance.set_state(&pending(UPDATE));

    let server = instance.supervise();
    let (first, addr) = server.listening(0);
    assert_eq!(first, 0, "the trial started at once:\n{}", server.log());
    assert_eq!(reported_version(addr), UPDATE);
    let printed = server.printed(0);
    assert!(printed.contains("attempt 1 of 2"), "{printed}");
    // Confirmed before it listened, so before it served anything.
    let confirmed = printed.find("the update is confirmed");
    let listening = printed.find(" listening ");
    assert!(
        matches!((confirmed, listening), (Some(confirmed), Some(listening)) if confirmed < listening),
        "{printed}"
    );

    // Confirmed before it listened: the trial and the snapshot are gone.
    assert_eq!(instance.state(), active(Some(UPDATE)));
    assert!(!instance.layout().snapshot(&v(UPDATE)).exists());
    assert_eq!(
        instance.updates(),
        BTreeSet::from([
            UPDATE.to_owned(),
            "launch.json".to_owned(),
            "status.json".to_owned()
        ])
    );
    let result = &instance.status()["lastResult"];
    assert_eq!(
        (result["kind"].as_str(), result["to"].as_str()),
        (Some("updated"), Some(UPDATE))
    );
    // The data is the same, and a command beside the server runs the update too.
    assert!(instance.has_account("gamemaster"));

    // A second server on the same data directory is refused before its launcher touches anything,
    // even where that launcher would change files: a trial out of attempts (it would roll back
    // under the running server) and a corrupt state (it would rebuild it).
    let layout = instance.layout();
    vacuum_into(&instance.data().join(DATABASE_FILE), &layout.snapshot(&v(UPDATE)));
    for launch in [
        launch_state::encode(&pending_after(UPDATE, 2)),
        b"{ not json".to_vec(),
    ] {
        fs::write(layout.launch_file(), &launch).unwrap();
        let watched = [
            layout.launch_file(),
            layout.snapshot(&v(UPDATE)),
            layout.database_wal(),
            layout.database_shm(),
        ];
        let before: Vec<Option<Vec<u8>>> = watched.iter().map(|path| fs::read(path).ok()).collect();
        assert!(
            before[2].is_some(),
            "the running server has its write-ahead log open"
        );
        let second = instance.run(&["serve"], None);
        assert_eq!(second.status.code(), Some(1), "{second:?}");
        assert!(
            String::from_utf8_lossy(&second.stderr).contains(REFUSAL),
            "{second:?}"
        );
        let after: Vec<Option<Vec<u8>>> = watched.iter().map(|path| fs::read(path).ok()).collect();
        assert!(
            before[..2] == after[..2],
            "launch.json and the snapshot are as they were"
        );
        assert!(
            after[2].is_some() && after[3].is_some(),
            "the journal is still there"
        );
    }
    fs::remove_file(layout.snapshot(&v(UPDATE))).unwrap();
    instance.set_state(&active(Some(UPDATE)));

    // Once confirmed, a restart starts the update again, no longer on trial.
    server.crash();
    let (again, addr) = server.listening(1);
    assert_eq!(reported_version(addr), UPDATE);
    let printed = server.printed(again);
    assert!(!printed.contains("on trial"), "{printed}");
    assert_eq!(instance.state(), active(Some(UPDATE)));
    eprintln!("happy path: {:?}", started.elapsed());
}

#[test]
fn a_release_that_cannot_start_is_rolled_back_after_two_attempts() {
    if !supported() {
        return;
    }
    let started = Instant::now();
    let instance = Instance::new();
    let snapshot = instance.data().join("before-the-update.db");
    vacuum_into(&instance.data().join(DATABASE_FILE), &snapshot);
    // What the failed release did to the database, left only in the write-ahead log of a server
    // that was killed: the rollback undoes it, and doesn't play that log into the snapshot.
    let server = common::process::Server::start(instance.data());
    instance.create_user("made-by-the-trial");
    server.kill();
    let wal = fs::metadata(instance.layout().database_wal()).map(|meta| meta.len());
    assert!(wal.as_ref().is_ok_and(|len| *len > 0), "{wal:?}");
    instance.install(UPDATE, Binary::Script(FAILING_RELEASE.to_owned()));
    fs::rename(&snapshot, instance.layout().snapshot(&v(UPDATE))).unwrap();
    instance.set_state(&pending(UPDATE));

    let server = instance.supervise();
    let (index, addr) = server.listening(0);
    assert_eq!(index, 2, "two attempts, then the rollback:\n{}", server.log());
    assert_eq!(server.exits(), [Some(1), Some(1)], "{}", server.log());
    assert_eq!(reported_version(addr), IMAGE);
    assert!(server.printed(0).contains("attempt 1 of 2"), "{}", server.log());
    assert!(server.printed(1).contains("attempt 2 of 2"), "{}", server.log());
    assert!(
        server.printed(1).contains("this release can't serve"),
        "{}",
        server.log()
    );
    let printed = server.printed(2);
    assert!(
        printed.contains(&format!("rolling the update {UPDATE} back")),
        "{printed}"
    );

    // The database is the snapshot again: what the trial changed is gone, the rest is there.
    assert!(instance.has_account("gamemaster"));
    assert!(!instance.has_account("made-by-the-trial"));
    // DMs are told, once; the failed release and the state's record of the rollback are gone.
    let result = &instance.status()["lastResult"];
    assert_eq!(
        (
            result["kind"].as_str(),
            result["from"].as_str(),
            result["to"].as_str(),
            result["reason"].as_str()
        ),
        (
            Some("rolledBack"),
            Some(IMAGE),
            Some(UPDATE),
            Some("did_not_start")
        )
    );
    assert_eq!(instance.state(), LaunchState::default());
    assert_eq!(
        instance.updates(),
        BTreeSet::from(["launch.json".to_owned(), "status.json".to_owned()])
    );
    assert_eq!(server.starts(), 3);
    eprintln!("failing release: {:?}", started.elapsed());
}

#[test]
fn a_tampered_update_is_not_started_and_the_image_runs() {
    if !supported() {
        return;
    }
    let started = Instant::now();
    let instance = Instance::new();
    instance.install(UPDATE, Binary::Tampered);
    instance.set_state(&active(Some(UPDATE)));

    let server = instance.supervise();
    let (index, addr) = server.listening(0);
    assert_eq!(index, 0);
    assert_eq!(reported_version(addr), IMAGE);
    let printed = server.printed(0);
    assert!(printed.contains("SHA-256"), "{printed}");
    // The image drops what it can't start.
    assert_eq!(instance.state(), active(None));
    assert!(!instance.layout().version_dir(&v(UPDATE)).exists());
    assert!(instance.has_account("gamemaster"));
    eprintln!("tampered binary: {:?}", started.elapsed());
}

#[test]
fn an_update_that_cannot_be_executed_is_rolled_back_at_once() {
    if !supported() {
        return;
    }
    let started = Instant::now();
    let instance = Instance::new();
    let snapshot = instance.data().join("before-the-update.db");
    vacuum_into(&instance.data().join(DATABASE_FILE), &snapshot);
    // Written after the snapshot: the rollback restores the database without it.
    instance.create_user("made-after-the-snapshot");
    instance.install(UPDATE, Binary::NotExecutable);
    fs::rename(&snapshot, instance.layout().snapshot(&v(UPDATE))).unwrap();
    instance.set_state(&pending(UPDATE));

    let server = instance.supervise();
    let (index, addr) = server.listening(0);
    assert_eq!(
        index,
        0,
        "the same start rolls back and serves:\n{}",
        server.log()
    );
    assert_eq!(reported_version(addr), IMAGE);
    let printed = server.printed(0);
    assert!(
        printed.contains(&format!("COULD NOT START THE INSTALLED UPDATE {UPDATE}")),
        "{printed}"
    );
    assert!(printed.contains("its binary could not be started"), "{printed}");
    let result = &instance.status()["lastResult"];
    assert_eq!(
        (result["kind"].as_str(), result["reason"].as_str()),
        (Some("rolledBack"), Some("exec_failed"))
    );
    assert_eq!(instance.state(), LaunchState::default());
    // The failed exec reset SIGPIPE to its default; the server that went on catches it again, so
    // a client that goes away mid-response can't end it.
    let pid = server.pid().unwrap();
    assert!(
        handles_sigpipe(pid),
        "{}",
        fs::read_to_string(format!("/proc/{pid}/status")).unwrap()
    );
    assert!(instance.has_account("gamemaster"));
    assert!(!instance.has_account("made-after-the-snapshot"));
    eprintln!("binary that can't be executed: {:?}", started.elapsed());
}

/// Whether process `pid` ignores or catches SIGPIPE (bit 12 of `SigIgn` or `SigCgt`), rather than
/// dying of it.
fn handles_sigpipe(pid: u32) -> bool {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let mask = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|hex| u64::from_str_radix(hex.trim(), 16).ok())
            .unwrap_or(0)
    };
    (mask("SigIgn:") | mask("SigCgt:")) & (1 << 12) != 0
}

/// The `version` in a backup archive's `BACKUP.json`.
fn backup_version(archive: &Path) -> String {
    let mut archive = tar::Archive::new(fs::File::open(archive).unwrap());
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        if entry.path().unwrap() == Path::new("BACKUP.json") {
            let mut json = String::new();
            entry.read_to_string(&mut json).unwrap();
            let manifest: Value = serde_json::from_str(&json).unwrap();
            return manifest["version"].as_str().unwrap().to_owned();
        }
    }
    panic!("no BACKUP.json in the archive");
}

#[test]
fn commands_run_the_installed_update_and_wait_for_a_trial() {
    if !supported() {
        return;
    }
    let started = Instant::now();
    let instance = Instance::new();
    instance.install(UPDATE, Binary::This);
    instance.set_state(&active(Some(UPDATE)));

    let version = instance.run(&["--version"], None);
    assert!(version.status.success(), "{version:?}");
    assert!(
        String::from_utf8_lossy(&version.stdout)
            .trim_end()
            .ends_with(&format!(" {UPDATE}")),
        "{version:?}"
    );
    let archive: PathBuf = instance.data().join("by-the-update.tar");
    let output = instance.run(&["backup", "--output", archive.to_str().unwrap()], None);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(backup_version(&archive), UPDATE);

    // While a trial is pending, commands wait for it.
    instance.set_state(&pending(UPDATE));
    let refused_archive = instance.data().join("refused.tar");
    let refused = instance.run(&["backup", "--output", refused_archive.to_str().unwrap()], None);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains(UPDATE_IN_PROGRESS),
        "{refused:?}"
    );
    assert!(!refused_archive.exists());
    assert_eq!(instance.state(), pending(UPDATE), "a command changes nothing");
    eprintln!("commands: {:?}", started.elapsed());
}

#[test]
fn the_preflight_prints_one_json_line_and_is_never_redirected() {
    if !supported() {
        return;
    }
    let started = Instant::now();
    let instance = Instance::new();
    let copy = instance.data().join("copy.db");
    vacuum_into(&instance.data().join(DATABASE_FILE), &copy);
    // The launcher would refuse any other command now, and it would start 9.9.9 otherwise.
    instance.install(UPDATE, Binary::This);
    instance.set_state(&pending(UPDATE));

    let output = instance.run(&["preflight", "--database", copy.to_str().unwrap()], None);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "{stdout}");
    let report: Value = serde_json::from_str(lines[0]).unwrap();
    let keys: BTreeSet<&str> = report.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        BTreeSet::from(["ok", "version", "migrations", "unreadable", "elapsedMs"])
    );
    assert_eq!(report["ok"], true);
    assert_eq!(report["version"], IMAGE);
    assert_eq!(report["migrations"], 0);
    assert_eq!(report["unreadable"], 0);
    assert!(report["elapsedMs"].is_u64());

    let missing = instance.data().join("missing.db");
    let output = instance.run(&["preflight", "--database", missing.to_str().unwrap()], None);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    let report: Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert_eq!(report["ok"], false);
    assert!(
        report["error"].as_str().unwrap().contains("missing.db"),
        "{report}"
    );
    assert_eq!(instance.state(), pending(UPDATE));
    eprintln!("preflight: {:?}", started.elapsed());
}

#[test]
fn a_release_that_fails_its_self_check_is_never_confirmed_and_rolls_back() {
    if !supported() {
        return;
    }
    let started = Instant::now();
    let instance = Instance::new();
    let snapshot = instance.data().join("before-the-update.db");
    vacuum_into(&instance.data().join(DATABASE_FILE), &snapshot);
    instance.create_user("made-by-the-trial");
    // The real server, which says it is 9.9.8 although it is installed as 9.9.9: its self-check
    // fails, after it opened the database, bound its port and built its router.
    let wrapper = format!("#!/bin/sh\nLOREFORGE_DEV_VERSION=9.9.8 exec '{BINARY}' \"$@\"\n");
    instance.install(UPDATE, Binary::Script(wrapper));
    fs::rename(&snapshot, instance.layout().snapshot(&v(UPDATE))).unwrap();
    instance.set_state(&pending(UPDATE));

    let server = instance.supervise();
    let (index, addr) = server.listening(0);
    assert_eq!(index, 2, "two attempts, then the rollback:\n{}", server.log());
    assert_eq!(server.exits(), [Some(1), Some(1)], "{}", server.log());
    assert_eq!(reported_version(addr), IMAGE);
    for run in 0..2 {
        let printed = server.printed(run);
        assert!(
            printed.contains("reports version 9.9.8, not the version 9.9.9"),
            "{printed}"
        );
    }
    for run in 0..3 {
        assert!(
            !server.printed(run).contains("the update is confirmed"),
            "{}",
            server.log()
        );
    }
    let result = &instance.status()["lastResult"];
    assert_eq!(
        (result["kind"].as_str(), result["reason"].as_str()),
        (Some("rolledBack"), Some("did_not_start"))
    );
    assert!(instance.has_account("gamemaster"));
    assert!(!instance.has_account("made-by-the-trial"));
    eprintln!("failed self-check: {:?}", started.elapsed());
}

/// A release that writes down how it was started, then exits.
const CONTRACT_RELEASE: &str = r#"#!/bin/sh
{
  printf 'args:'
  for arg in "$@"; do printf ' [%s]' "$arg"; done
  echo
  env | grep '^LOREFORGE_' | grep -v '^LOREFORGE_DEV_UPDATE_KEY=' | sort
} > "$DATA_DIR/started.txt"
"#;

#[test]
fn a_started_version_gets_the_frozen_contract() {
    if !supported() {
        return;
    }
    let instance = Instance::new();
    instance.install(UPDATE, Binary::Script(CONTRACT_RELEASE.to_owned()));
    instance.snapshot_for(UPDATE);
    instance.set_state(&pending(UPDATE));
    let launcher = fs::canonicalize(BINARY).unwrap();
    let started = || fs::read_to_string(instance.data().join("started.txt")).unwrap();
    let expected = |args: &str, trial: bool| {
        let mut lines = vec![
            format!("args: {args}"),
            "LOREFORGE_DEV_LAUNCHER_VERSION=".to_owned(),
            format!("LOREFORGE_DEV_VERSION={UPDATE}"),
            "LOREFORGE_LAUNCHED=1".to_owned(),
            format!("LOREFORGE_LAUNCHER={}", launcher.display()),
            "LOREFORGE_LAUNCHER_FORMAT=1".to_owned(),
        ];
        if trial {
            lines.push(format!("LOREFORGE_TRIAL={UPDATE}"));
        }
        lines.join("\n") + "\n"
    };

    // A trial: `serve`, as given.
    let output = instance.run(&["serve"], None);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(started(), expected("[serve]", true));

    // A command run by the active release: its arguments as given, and no trial.
    fs::remove_file(instance.layout().snapshot(&v(UPDATE))).unwrap();
    instance.set_state(&active(Some(UPDATE)));
    let output = instance.run(&["backup", "--output", "two words.tar"], None);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(started(), expected("[backup] [--output] [two words.tar]", false));
}

/// How many threads process `pid` runs.
fn threads(pid: u32) -> usize {
    fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap_or_default()
        .lines()
        .find_map(|line| line.strip_prefix("Threads:"))
        .and_then(|count| count.trim().parse().ok())
        .unwrap_or(0)
}

#[test]
fn a_command_that_waited_at_its_prompt_through_an_install_is_refused() {
    if !supported() {
        return;
    }
    let instance = Instance::new();
    let mut command = instance.command();
    command
        .args([
            "create-user",
            "--username",
            "late",
            "--role",
            "dm",
            "--password-stdin",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    // Its runtime runs, so the launcher let it through (it runs before the runtime is built): it
    // waits for the password now.
    let deadline = Instant::now() + PATIENCE;
    while threads(child.id()) < 2 {
        assert!(Instant::now() < deadline, "the command never started its runtime");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Meanwhile an install commits its trial.
    instance.install(UPDATE, Binary::This);
    instance.snapshot_for(UPDATE);
    instance.set_state(&pending(UPDATE));
    writeln!(child.stdin.take().unwrap(), "{PASSWORD}").unwrap();
    let stderr = drain(child.stderr.take().unwrap());
    let _stdout = drain(child.stdout.take().unwrap());
    let status = child.wait().unwrap();
    let stderr = String::from_utf8(stderr.join().unwrap()).unwrap();
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert!(stderr.contains(UPDATE_IN_PROGRESS), "{stderr}");

    // Nothing was written: the account isn't there once the trial is settled.
    instance.set_state(&LaunchState::default());
    assert!(!instance.has_account("late"));
}

#[test]
fn a_rollback_waits_for_a_command_that_has_the_database_open() {
    if !supported() {
        return;
    }
    let instance = Instance::new();
    let snapshot = instance.data().join("before-the-update.db");
    vacuum_into(&instance.data().join(DATABASE_FILE), &snapshot);
    instance.create_user("made-by-the-trial");
    instance.install(UPDATE, Binary::Script(FAILING_RELEASE.to_owned()));
    fs::rename(&snapshot, instance.layout().snapshot(&v(UPDATE))).unwrap();
    instance.set_state(&pending_after(UPDATE, 2));
    let launch = fs::read(instance.layout().launch_file()).unwrap();

    // As a command holds it while it has the database open.
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(instance.data().join(".cli.lock"))
        .unwrap();
    lock.lock_shared().unwrap();
    let refused = instance.run(&["serve"], None);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("a command still has the database open"),
        "{refused:?}"
    );
    assert_eq!(fs::read(instance.layout().launch_file()).unwrap(), launch);
    assert!(instance.layout().snapshot(&v(UPDATE)).is_file());

    // Once it let go, the next start rolls back.
    lock.unlock().unwrap();
    let server = instance.supervise();
    let (_, addr) = server.listening(0);
    assert_eq!(reported_version(addr), IMAGE);
    assert!(!instance.has_account("made-by-the-trial"));
}

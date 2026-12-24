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

use common::process::{PATIENCE, PUBLIC_URL, get, loreforge};
use loreforge_server::config::DATABASE_FILE;
use loreforge_server::update::launch_state::{self, LaunchState, Stored, Trial};
use loreforge_server::update::launcher::UPDATE_IN_PROGRESS;
use loreforge_server::update::layout::{Layout, ReleaseVersion};
use loreforge_server::version::{TARGET, VARIANT};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The Sourcebooks contract this build speaks; the base build doesn't check it.
#[cfg(feature = "rag")]
const SOURCEBOOKS_CONTRACT: u32 = loreforge_server::rag::CONTRACT_VERSION;
#[cfg(not(feature = "rag"))]
const SOURCEBOOKS_CONTRACT: u32 = 1;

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
    manifest_of(version, (1, &"00".repeat(32)), size, sha256)
}

/// [`manifest`], with the size and SHA-256 of the gzip file the binary is published as.
fn manifest_of(version: &str, gz: (u64, &str), size: u64, sha256: &str) -> Vec<u8> {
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
        "sourcebooksContract": SOURCEBOOKS_CONTRACT,
        "imageRequired": { "base": null, "rag": null },
        "assets": [{
            "target": target,
            "variant": VARIANT,
            "file": format!("loreforge-{version}-{target}.gz"),
            "size": gz.0,
            "sha256": gz.1,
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
        self.supervise_with(&[])
    }

    /// [`Instance::supervise`], with `env` set too.
    fn supervise_with(&self, env: &[(&str, &str)]) -> Supervisor {
        let data = self.data().to_owned();
        let key = self.key.public();
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        Supervisor::start(move || {
            let mut command = loreforge(&data);
            command.env("LOREFORGE_DEV_UPDATE_KEY", &key).arg("serve");
            for (name, value) in &env {
                command.env(name, value);
            }
            command
        })
    }

    /// The files GitHub serves for the release `version` whose binary is `binary`: the signed
    /// manifest, its signature and the gzipped binary.
    fn release_files(&self, version: &str, binary: &[u8]) -> Vec<(String, Vec<u8>)> {
        let gz = {
            let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(binary).unwrap();
            encoder.finish().unwrap()
        };
        let manifest = manifest_of(
            version,
            (gz.len() as u64, &sha256_hex(&gz)),
            binary.len() as u64,
            &sha256_hex(binary),
        );
        let signature = self.key.sign(&manifest, &format!("loreforge-release {version}"));
        let download = |file: &str| format!("/BetterChipsai/Loreforge/releases/download/v{version}/{file}");
        let target = TARGET.unwrap();
        vec![
            (
                "/repos/BetterChipsai/Loreforge/releases/latest".to_owned(),
                serde_json::to_vec(&json!({"tag_name": format!("v{version}")})).unwrap(),
            ),
            (download("loreforge-release.json"), manifest),
            (download("loreforge-release.json.minisig"), signature),
            (download(&format!("loreforge-{version}-{target}.gz")), gz),
        ]
    }
}

/// The files a [`FakeGitHub`] serves, by path.
type Files = Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>;

/// GitHub as an install sees it, on this machine: the files it serves by path, a release's files
/// through a redirect to its file host as GitHub does (here `/release-assets` on the same server),
/// and the gzipped binary a second late, so a test can make an edit while the install runs. Stops
/// when dropped.
struct FakeGitHub {
    base: String,
    files: Files,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl FakeGitHub {
    #[allow(clippy::disallowed_methods)]
    fn serving(files: Vec<(String, Vec<u8>)>) -> Self {
        let files: Files = Arc::new(Mutex::new(files.into_iter().collect()));
        let served = files.clone();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let (address, bound) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                address.send(listener.local_addr().unwrap()).unwrap();
                let router = axum::Router::new().fallback(move |request: axum::extract::Request| {
                    let files = served.clone();
                    async move {
                        use axum::response::IntoResponse;
                        let path = request.uri().path().to_owned();
                        if path.contains("/releases/download/") && !path.starts_with("/release-assets/") {
                            let location = format!("/release-assets{path}");
                            return (
                                axum::http::StatusCode::FOUND,
                                [(axum::http::header::LOCATION, location)],
                            )
                                .into_response();
                        }
                        let path = path.strip_prefix("/release-assets").unwrap_or(&path).to_owned();
                        if path.ends_with(".gz") {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                        let found = files.lock().unwrap().get(&path).cloned();
                        match found {
                            Some(bytes) => bytes.into_response(),
                            None => axum::http::StatusCode::NOT_FOUND.into_response(),
                        }
                    }
                });
                axum::serve(listener, router)
                    .with_graceful_shutdown(async move {
                        let _ = stopped.await;
                    })
                    .await
                    .unwrap();
            });
        });
        let address: SocketAddr = bound.recv().unwrap();
        Self {
            base: format!("http://{address}"),
            files,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    /// Serves `files` from now on, in place of what it served.
    fn publish(&self, files: Vec<(String, Vec<u8>)>) {
        *self.files.lock().unwrap() = files.into_iter().collect();
    }
}

impl Drop for FakeGitHub {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One request on a fresh connection, as a browser on `PUBLIC_URL` sends it: the status code, the
/// `Set-Cookie` session, if any, and the body.
fn call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    body: Option<&Value>,
) -> (u16, Option<String>, String) {
    let body = body
        .map(|body| serde_json::to_vec(body).unwrap())
        .unwrap_or_default();
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: {PUBLIC_URL}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(cookie) = cookie {
        head.push_str(&format!("Cookie: {cookie}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap_or((&response, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let session = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(_, value)| value.trim().split(';').next())
        .find(|cookie| cookie.contains("lf_session="))
        .map(ToOwned::to_owned);
    (status, session, body.to_owned())
}

/// Signs `gamemaster` in at `addr`: the session cookie.
fn sign_in(addr: SocketAddr) -> String {
    let (status, session, body) = call(
        addr,
        "POST",
        "/api/v1/auth/login",
        None,
        Some(&json!({"username": "gamemaster", "password": PASSWORD})),
    );
    assert_eq!(status, 200, "{body}");
    session.unwrap()
}

/// The names of the universes a DM sees at `addr`.
fn universes(addr: SocketAddr, cookie: &str) -> Vec<String> {
    let (status, _, body) = call(addr, "GET", "/api/v1/universes", Some(cookie), None);
    assert_eq!(status, 200, "{body}");
    let listed: Value = serde_json::from_str(&body).unwrap();
    listed
        .as_array()
        .unwrap()
        .iter()
        .map(|universe| universe["name"].as_str().unwrap().to_owned())
        .collect()
}

/// Checks for updates and installs `UPDATE` at `addr`, then makes an edit while the install runs
/// (its download takes a second).
fn install_through_the_api(addr: SocketAddr, cookie: &str) {
    install_version(addr, cookie, UPDATE, "Made during the install");
}

/// Checks for updates and installs `version` at `addr`, then makes an edit, a universe named
/// `edit`, while the install runs.
fn install_version(addr: SocketAddr, cookie: &str, version: &str, edit: &str) {
    start_install(addr, cookie, version);
    let (status, _, body) = call(
        addr,
        "POST",
        "/api/v1/universes",
        Some(cookie),
        Some(&json!({ "name": edit })),
    );
    assert_eq!(status, 201, "{body}");
}

/// Checks for updates and starts installing `version` at `addr`.
fn start_install(addr: SocketAddr, cookie: &str, version: &str) {
    let (status, _, body) = call(addr, "POST", "/api/v1/admin/updates/check", Some(cookie), None);
    assert_eq!(status, 200, "{body}");
    let checked: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(checked["available"]["version"], version, "{checked}");
    assert_eq!(checked["install"]["supported"], true, "{checked}");
    let (status, _, body) = call(
        addr,
        "POST",
        "/api/v1/admin/updates/install",
        Some(cookie),
        Some(&json!({ "version": version })),
    );
    assert_eq!(status, 202, "{body}");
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

/// [`FAILING_RELEASE`] as `version`.
fn failing_release(version: &str) -> String {
    FAILING_RELEASE.replace("\"9.9.9\"", &format!("\"{version}\""))
}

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

    /// Waits for the `nth` "listening" line (from 0, over every start), and returns its address.
    fn nth_listening(&self, nth: usize) -> SocketAddr {
        let deadline = Instant::now() + PATIENCE;
        loop {
            {
                let runs = self.runs.lock().unwrap();
                let found = runs
                    .iter()
                    .flat_map(|run| run.lines.iter())
                    .filter_map(|line| listening_addr(line))
                    .nth(nth);
                if let Some(addr) = found {
                    return addr;
                }
            }
            assert!(
                Instant::now() < deadline,
                "no server listened a {}th time within {PATIENCE:?}:\n{}",
                nth + 1,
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

/// An update that ran and then can't be started (its binary damaged here; an image of the other
/// variant, or an older one, is the same): the image's older binary refuses the database the
/// update opened rather than run older code on it, also when the update added no migration, and
/// the update stays for an image that can start it.
#[test]
fn an_update_that_ran_and_can_no_longer_start_keeps_older_code_away() {
    if !supported() {
        return;
    }
    let started = Instant::now();
    let instance = Instance::new();
    instance.install(UPDATE, Binary::This);
    instance.set_state(&active(Some(UPDATE)));
    // The update runs a command, so it has opened the database.
    instance.create_user("made-by-the-update");
    instance.install(UPDATE, Binary::Tampered);

    for args in [&["serve"][..], &["reset-password", "--username", "gamemaster"]] {
        let output = instance.run(args, None);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(printed.contains("SHA-256"), "{args:?}: {printed}");
        assert!(
            printed.contains(&format!("the database was opened by version {UPDATE}")),
            "{args:?}: {printed}"
        );
    }
    assert_eq!(instance.state(), active(Some(UPDATE)));
    assert!(instance.layout().version_dir(&v(UPDATE)).exists());

    // An image that can start it again (here: the release repaired) finds everything as it was.
    instance.install(UPDATE, Binary::This);
    assert!(instance.has_account("made-by-the-update"));
    eprintln!("an update that can no longer start: {:?}", started.elapsed());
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

#[test]
fn an_update_installed_in_the_app_restarts_into_it_and_keeps_the_data() {
    if !supported() {
        return;
    }
    let started = Instant::now();
    let instance = Instance::new();
    let github = FakeGitHub::serving(instance.release_files(UPDATE, &fs::read(BINARY).unwrap()));
    let server = instance.supervise_with(&[("LOREFORGE_DEV_UPDATE_SOURCE", &github.base)]);
    let (_, addr) = server.listening(0);
    let cookie = sign_in(addr);
    assert_eq!(reported_version(addr), IMAGE);
    install_through_the_api(addr, &cookie);

    // The same process stops serving, commits, execs the image's binary, whose launcher starts the
    // trial, which confirms and serves.
    let addr = server.nth_listening(1);
    assert_eq!(reported_version(addr), UPDATE);
    assert_eq!(server.starts(), 1, "one process all along:\n{}", server.log());
    let printed = server.printed(0);
    for step in [
        "restarting to install the update",
        "the update is committed",
        "attempt 1 of 2",
        "the update is confirmed",
    ] {
        assert!(printed.contains(step), "{step}:\n{printed}");
    }
    assert_eq!(instance.state(), active(Some(UPDATE)));
    let result = &instance.status()["lastResult"];
    // From the image's binary, whose version the install knew though the trial doesn't.
    assert_eq!(
        (
            result["kind"].as_str(),
            result["from"].as_str(),
            result["to"].as_str()
        ),
        (Some("updated"), Some(IMAGE), Some(UPDATE)),
        "{result}"
    );
    assert!(instance.status().get("pending").is_none());
    assert_eq!(
        instance.updates(),
        BTreeSet::from([
            UPDATE.to_owned(),
            "launch.json".to_owned(),
            "status.json".to_owned()
        ])
    );
    // The data, and the edit made while the install ran, are there; the session too.
    assert_eq!(universes(addr, &cookie), ["Made during the install"]);
    assert!(instance.has_account("gamemaster"));
    let backups: Vec<String> = fs::read_dir(instance.data().join("backups"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert!(
        backups[0].starts_with(&format!("loreforge-pre-update-{IMAGE}-")),
        "{backups:?}"
    );
    eprintln!("in-app install: {:?}", started.elapsed());
}

#[test]
fn a_failing_update_installed_in_the_app_rolls_back_and_keeps_the_edit_made_meanwhile() {
    if !supported() {
        return;
    }
    let started = Instant::now();
    let instance = Instance::new();
    let github = FakeGitHub::serving(instance.release_files(UPDATE, FAILING_RELEASE.as_bytes()));
    let server = instance.supervise_with(&[("LOREFORGE_DEV_UPDATE_SOURCE", &github.base)]);
    let (_, addr) = server.listening(0);
    let cookie = sign_in(addr);
    install_through_the_api(addr, &cookie);

    // Two attempts of the release, then the launcher rolls back and the image serves.
    let addr = server.nth_listening(1);
    assert_eq!(reported_version(addr), IMAGE);
    assert_eq!(server.exits(), [Some(1), Some(1)], "{}", server.log());
    assert!(
        server.printed(0).contains("the update is committed"),
        "{}",
        server.log()
    );
    assert!(
        server
            .printed(2)
            .contains(&format!("rolling the update {UPDATE} back")),
        "{}",
        server.log()
    );
    let result = &instance.status()["lastResult"];
    assert_eq!(
        (result["kind"].as_str(), result["reason"].as_str()),
        (Some("rolledBack"), Some("did_not_start"))
    );
    assert!(instance.status().get("pending").is_none());
    assert_eq!(instance.state(), LaunchState::default());
    // The snapshot was taken after the edit: the rollback keeps it.
    assert_eq!(universes(addr, &cookie), ["Made during the install"]);
    assert!(instance.has_account("gamemaster"));
    eprintln!("failing in-app install: {:?}", started.elapsed());
}

/// The value of `name` in the environment the process `pid` was started (or exec'd) with.
fn environment_of(pid: u32, name: &str) -> Option<String> {
    let environ = fs::read(format!("/proc/{pid}/environ")).ok()?;
    environ
        .split(|byte| *byte == 0)
        .filter_map(|entry| std::str::from_utf8(entry).ok())
        .find_map(|entry| entry.strip_prefix(&format!("{name}=")).map(ToOwned::to_owned))
}

#[test]
fn an_installed_update_installs_the_next_and_a_failed_one_rolls_back_to_it() {
    if !supported() {
        return;
    }
    let started = Instant::now();
    let instance = Instance::new();
    let binary = fs::read(BINARY).unwrap();
    let github = FakeGitHub::serving(instance.release_files(UPDATE, &binary));
    let server = instance.supervise_with(&[("LOREFORGE_DEV_UPDATE_SOURCE", &github.base)]);
    let (_, addr) = server.listening(0);
    let cookie = sign_in(addr);
    install_through_the_api(addr, &cookie);
    let addr = server.nth_listening(1);
    assert_eq!(reported_version(addr), UPDATE);

    // From the installed 9.9.9, a release that can't serve: two attempts, then back to 9.9.9, not
    // to the image, with the edit made during the install.
    github.publish(instance.release_files("9.9.10", failing_release("9.9.10").as_bytes()));
    install_version(addr, &cookie, "9.9.10", "Made during the second install");
    let addr = server.nth_listening(2);
    assert_eq!(reported_version(addr), UPDATE);
    assert_eq!(server.exits(), [Some(1), Some(1)], "{}", server.log());
    assert!(
        server.printed(0).contains("the update is committed"),
        "{}",
        server.log()
    );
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
            Some(UPDATE),
            Some("9.9.10"),
            Some("did_not_start")
        ),
        "{result}"
    );
    assert_eq!(instance.state(), active(Some(UPDATE)));
    assert_eq!(
        universes(addr, &cookie),
        ["Made during the install", "Made during the second install"]
    );

    // From 9.9.9 again, a release that works: the same process stops, execs the image's binary
    // (`LOREFORGE_LAUNCHER`), whose launcher starts the trial from 9.9.9, which confirms.
    let starts = server.starts();
    github.publish(instance.release_files("9.9.11", &binary));
    install_version(addr, &cookie, "9.9.11", "Made during the third install");
    let addr = server.nth_listening(3);
    assert_eq!(reported_version(addr), "9.9.11");
    assert_eq!(server.starts(), starts, "one process:\n{}", server.log());
    let pid = server.pid().unwrap();
    let launcher = environment_of(pid, "LOREFORGE_LAUNCHER").unwrap();
    assert_eq!(
        fs::canonicalize(launcher).unwrap(),
        fs::canonicalize(BINARY).unwrap(),
        "the image's binary launched it"
    );
    assert_eq!(instance.state(), active(Some("9.9.11")));
    let result = &instance.status()["lastResult"];
    assert_eq!(
        (
            result["kind"].as_str(),
            result["from"].as_str(),
            result["to"].as_str()
        ),
        (Some("updated"), Some(UPDATE), Some("9.9.11")),
        "{result}"
    );
    assert_eq!(
        instance.updates(),
        BTreeSet::from([
            "9.9.11".to_owned(),
            "launch.json".to_owned(),
            "status.json".to_owned()
        ])
    );
    assert_eq!(
        universes(addr, &cookie),
        [
            "Made during the install",
            "Made during the second install",
            "Made during the third install"
        ]
    );
    eprintln!("three in-app installs: {:?}", started.elapsed());
}

#[test]
fn a_server_killed_during_an_install_records_it_as_interrupted() {
    if !supported() {
        return;
    }
    let instance = Instance::new();
    let github = FakeGitHub::serving(instance.release_files(UPDATE, &fs::read(BINARY).unwrap()));
    let server = instance.supervise_with(&[("LOREFORGE_DEV_UPDATE_SOURCE", &github.base)]);
    let (_, addr) = server.listening(0);
    let cookie = sign_in(addr);
    start_install(addr, &cookie, UPDATE);
    // Killed while the download takes its second.
    server.crash();

    let addr = server.nth_listening(1);
    assert_eq!(reported_version(addr), IMAGE);
    assert_eq!(server.exits(), [None], "{}", server.log());
    let status = instance.status();
    let result = &status["lastResult"];
    assert_eq!(
        (
            result["kind"].as_str(),
            result["from"].as_str(),
            result["to"].as_str(),
            result["reason"].as_str()
        ),
        (Some("failed"), Some(IMAGE), Some(UPDATE), Some("interrupted")),
        "{status}"
    );
    assert!(status.get("pending").is_none());
    assert_eq!(instance.state(), LaunchState::default());
    // Its download and scratch directories are gone.
    assert_eq!(
        instance.updates(),
        BTreeSet::from(["launch.json".to_owned(), "status.json".to_owned()])
    );
}

#[test]
fn a_snapshot_that_fails_restarts_into_the_version_that_ran() {
    if !supported() {
        return;
    }
    let instance = Instance::new();
    let github = FakeGitHub::serving(instance.release_files(UPDATE, &fs::read(BINARY).unwrap()));
    let server = instance.supervise_with(&[("LOREFORGE_DEV_UPDATE_SOURCE", &github.base)]);
    let (_, addr) = server.listening(0);
    let cookie = sign_in(addr);
    start_install(addr, &cookie, UPDATE);
    // While the download takes its second, something is put where the snapshot goes: VACUUM INTO
    // refuses a file that isn't empty.
    let updates = instance.data().join("updates");
    let deadline = Instant::now() + PATIENCE;
    let staging = loop {
        let found = fs::read_dir(&updates)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".staging-9.9.9-"))
            });
        if let Some(staging) = found {
            break staging;
        }
        assert!(Instant::now() < deadline, "no staging directory");
        std::thread::sleep(Duration::from_millis(5));
    };
    fs::write(staging.join("rollback.db"), b"in the way").unwrap();
    let (status, _, body) = call(
        addr,
        "POST",
        "/api/v1/universes",
        Some(&cookie),
        Some(&json!({"name": "Made during the install"})),
    );
    assert_eq!(status, 201, "{body}");

    // The same process stops serving, fails to snapshot, and execs the image's binary, which
    // serves the version that ran.
    let addr = server.nth_listening(1);
    assert_eq!(reported_version(addr), IMAGE);
    assert_eq!(server.starts(), 1, "one process:\n{}", server.log());
    assert!(
        server.printed(0).contains("restarting to install the update"),
        "{}",
        server.log()
    );
    let result = &instance.status()["lastResult"];
    assert_eq!(
        (result["kind"].as_str(), result["reason"].as_str()),
        (Some("failed"), Some("snapshot_failed")),
        "{result}"
    );
    assert_eq!(instance.state(), LaunchState::default());
    assert_eq!(
        instance.updates(),
        BTreeSet::from(["launch.json".to_owned(), "status.json".to_owned()])
    );
    assert_eq!(universes(addr, &cookie), ["Made during the install"]);
}

#[test]
fn a_stop_asked_for_during_the_restart_stops_the_server_without_the_update() {
    if !supported() {
        return;
    }
    let instance = Instance::new();
    let github = FakeGitHub::serving(instance.release_files(UPDATE, &fs::read(BINARY).unwrap()));
    let server = instance.supervise_with(&[("LOREFORGE_DEV_UPDATE_SOURCE", &github.base)]);
    let (_, addr) = server.listening(0);
    let cookie = sign_in(addr);
    start_install(addr, &cookie, UPDATE);
    // A request whose body hasn't arrived yet: the drain waits for it.
    let body = json!({"name": "Sent during the drain"}).to_string();
    let mut slow = std::net::TcpStream::connect(addr).unwrap();
    slow.set_read_timeout(Some(PATIENCE)).unwrap();
    let head = format!(
        "POST /api/v1/universes HTTP/1.1\r\nHost: {addr}\r\nOrigin: {PUBLIC_URL}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCookie: {cookie}\r\n\r\n",
        body.len()
    );
    slow.write_all(head.as_bytes()).unwrap();
    // The install is ready: the server stops serving for the restart, and is told to stop.
    let deadline = Instant::now() + PATIENCE;
    while !server.printed(0).contains("restarting to install the update") {
        assert!(Instant::now() < deadline, "no restart:\n{}", server.log());
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid = server.pid().unwrap();
    let killed = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    std::thread::sleep(Duration::from_millis(300));
    slow.write_all(body.as_bytes()).unwrap();
    let mut response = String::new();
    slow.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 201"), "{response}");

    // It stopped (exit 0) without committing; started again, the image runs without the update.
    let addr = server.nth_listening(1);
    assert_eq!(server.exits(), [Some(0)], "{}", server.log());
    assert_eq!(reported_version(addr), IMAGE);
    let result = &instance.status()["lastResult"];
    assert_eq!(
        (result["kind"].as_str(), result["reason"].as_str()),
        (Some("failed"), Some("interrupted")),
        "{result}"
    );
    assert_eq!(instance.state(), LaunchState::default());
    assert_eq!(
        instance.updates(),
        BTreeSet::from(["launch.json".to_owned(), "status.json".to_owned()])
    );
    assert_eq!(universes(addr, &cookie), ["Sent during the drain"]);
}

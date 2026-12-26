//! Project automation, runnable on Windows and Linux alike:
//!
//! ```text
//! cargo xtask openapi            regenerate web/src/api/openapi.json, schema.gen.ts and
//!                                web/src/kinds/meta.gen.ts (without features), and
//!                                web/src/modules/rag/api/openapi.json and schema.gen.ts (with the
//!                                optional modules: --all-features)
//! cargo xtask sqlx-prepare       regenerate .sqlx offline query data (needs sqlx-cli)
//! cargo xtask ci [--quick]       the full definition of done (--quick skips e2e, Docker: the
//!                                compose files, the image and the update smoke test, and
//!                                actionlint)
//! cargo xtask e2e                build the SPA and an e2e server binary, then run Playwright: the
//!                                main suite, then installing an update from a fake GitHub
//! cargo xtask e2e-rag            the same with the Sourcebooks module (web and server built with
//!                                `rag`), against a fake RAG service; web/dist is rebuilt without
//!                                the module afterwards
//! cargo xtask rag-ci [--full]    the Sourcebooks module's checks on top of ci: Python tests in
//!                                Docker, the default-feature test suite, e2e-rag, the rag image,
//!                                the compose files and the module manager's image (--full: the
//!                                service's runtime image too)
//! cargo xtask prune             remove stale build artifacts (ci runs it first)
//! cargo xtask wiki-html [--check] write docs/user-guide.html, the user guide in docs/wiki as one
//!                                file that opens offline (--check: fail if it is out of date)
//! cargo xtask perf [--reuse]     the performance check on a `seed-demo --perf` world (--reuse keeps
//!                                the last seeded data directory)
//! cargo xtask update-smoke --docker
//!                                an update installed in the app inside the image, run as in
//!                                production, against a fake release server: the happy path and
//!                                a rollback (Linux with Docker and Node; full ci runs it)
//! ```
//!
//! The release tooling (ADR-142; the code is in the library, `src/lib.rs`):
//!
//! ```text
//! cargo xtask check-authors [<rev>]
//!         every author, committer and trailer email of the commits reachable from <rev> (HEAD)
//!         must be a noreply address; in a pull request's CI run, its head and base are checked
//!         instead of GitHub's merge; .github/author-exemptions.txt lists accepted commits
//! cargo xtask release-check <tag> [--since <tag>] | --consistency
//!         whether the tag's commit (HEAD while the tag doesn't exist) may be released: versions,
//!         tag order, origin/main, the release keys, the CHANGELOG entry and its marker against
//!         the previous release (--since, else the newest vX.Y.Z tag below), commit and tag
//!         emails; --consistency only what holds at any commit (quick ci runs it)
//! cargo xtask release-keygen [--out <dir>] [--password-stdin]
//!         create the owner's release key pair in <dir> (default: the home directory), outside
//!         the repository; prints what to commit and what to store as the release secrets
//! cargo xtask release-manifest --version <x.y.z> --artifacts <dir> --images <dir> [--module-images <dir>] --notes-from <CHANGELOG.md> --out <dir>
//!         gzip the binaries loreforge-<target>-<variant> found in --artifacts and write the
//!         release's manifest (with each binary's image digest, from the files <target>-<variant>
//!         in --images, and the modules of modules/release.json with their images, from the files
//!         <key>-<target>.json in --module-images), notes.txt and SHA256SUMS into --out
//! cargo xtask release-sign --dir <dir> --key <file>
//!         sign the manifest and SHA256SUMS in <dir>; the key's password comes from
//!         RELEASE_KEY_PASSWORD, else from stdin
//! cargo xtask release-verify --dir <dir> [--since <tag>]
//!         check the release in <dir> as installs will: with the committed TRUSTED_KEYS, and with
//!         those of the previous release (--since, else the newest vX.Y.Z tag below), which the
//!         installs that run it have
//! ```

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use xtask::source::{self, Tree, parse_release_version};
use xtask::{authors, release, release_check, root};

mod update_smoke;
mod wiki;

type Result<T = ()> = std::result::Result<T, String>;

const USAGE: &str = "usage: cargo xtask <command>
  openapi | sqlx-prepare | ci [--quick] | e2e | e2e-rag | rag-ci [--full] | prune | perf [--reuse]
  wiki-html [--check]
  update-smoke --docker
  check-authors [<rev>]
  release-check <tag> [--since <tag>] | --consistency
  release-keygen [--out <dir>] [--password-stdin]
  release-manifest --version <x.y.z> --artifacts <dir> --images <dir> [--module-images <dir>] --notes-from <CHANGELOG.md> --out <dir>
  release-sign --dir <dir> --key <file>       (password: RELEASE_KEY_PASSWORD, else stdin)
  release-verify --dir <dir> [--since <tag>]";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|arg| arg == name);
    let rest = args.get(1..).unwrap_or_default();
    let result = match args.first().map(String::as_str) {
        Some("openapi") => openapi(Mode::Write),
        Some("sqlx-prepare") => sqlx_prepare(Mode::Write),
        Some("ci") => ci(flag("--quick")),
        Some("e2e") => web_build().and_then(|()| e2e()),
        Some("e2e-rag") => e2e_rag(),
        Some("rag-ci") => rag_ci(flag("--full")),
        Some("prune") => prune(),
        Some("wiki-html") => parse(rest, &[], &["--check"], 0).and_then(|args| {
            wiki_html(if args.flag("--check") {
                Mode::Check
            } else {
                Mode::Write
            })
        }),
        Some("perf") => web_build().and_then(|()| perf(flag("--reuse"))),
        Some("update-smoke") => parse(rest, &[], &["--docker"], 0).and_then(|args| {
            if args.flag("--docker") {
                update_smoke::docker_smoke()
            } else {
                Err("update-smoke needs --docker: it runs the image".to_owned())
            }
        }),
        Some("check-authors") => {
            parse(rest, &[], &[], 1).and_then(|args| check_authors(args.positional.first()))
        }
        Some("release-check") => {
            parse(rest, &["--since"], &["--consistency"], 1).and_then(|args| release_check_command(&args))
        }
        Some("release-keygen") => {
            parse(rest, &["--out"], &["--password-stdin"], 0).and_then(|args| release_keygen(&args))
        }
        Some("release-manifest") => parse(
            rest,
            &[
                "--version",
                "--artifacts",
                "--images",
                "--module-images",
                "--notes-from",
                "--out",
            ],
            &[],
            0,
        )
        .and_then(|args| release_manifest(&args)),
        Some("release-sign") => parse(rest, &["--dir", "--key"], &[], 0).and_then(|args| release_sign(&args)),
        Some("release-verify") => {
            parse(rest, &["--dir", "--since"], &[], 0).and_then(|args| release_verify(&args))
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("\nxtask failed: {message}");
            ExitCode::FAILURE
        }
    }
}

/// A command's arguments: options with a value, flags, and positional arguments.
struct Args {
    values: BTreeMap<String, String>,
    flags: Vec<String>,
    positional: Vec<String>,
}

impl Args {
    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|flag| flag == name)
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    fn required(&self, name: &str) -> Result<&str> {
        self.value(name)
            .ok_or_else(|| format!("{name} is required\n{USAGE}"))
    }
}

/// Reads `args` with the options in `with_value` (each followed by its value), the `flags`, and
/// at most `positional` other arguments. Anything else is an error.
fn parse(args: &[String], with_value: &[&str], flags: &[&str], positional: usize) -> Result<Args> {
    let mut parsed = Args {
        values: BTreeMap::new(),
        flags: Vec::new(),
        positional: Vec::new(),
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if with_value.contains(&arg.as_str()) {
            let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
            if parsed.values.insert(arg.clone(), value.clone()).is_some() {
                return Err(format!("{arg} is given twice"));
            }
        } else if flags.contains(&arg.as_str()) {
            parsed.flags.push(arg.clone());
        } else if !arg.starts_with('-') && parsed.positional.len() < positional {
            parsed.positional.push(arg.clone());
        } else {
            return Err(format!("unexpected argument `{arg}`\n{USAGE}"));
        }
    }
    Ok(parsed)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Write,
    Check,
}

fn web() -> PathBuf {
    root().join("web")
}

/// Where cargo puts builds: `CARGO_TARGET_DIR` when set (a shared build cache; relative to the
/// workspace, where the builds below run), otherwise `target/`.
fn target_dir() -> PathBuf {
    match env::var_os("CARGO_TARGET_DIR") {
        Some(dir) if !dir.is_empty() => root().join(dir),
        _ => root().join("target"),
    }
}

/// A server binary built with `--profile <profile>`.
fn profile_binary(profile: &str) -> PathBuf {
    target_dir().join(profile).join(if cfg!(windows) {
        "loreforge.exe"
    } else {
        "loreforge"
    })
}

fn exe(name: &str) -> String {
    // npm and npx are batch files on Windows.
    if cfg!(windows) && matches!(name, "npm" | "npx") {
        format!("{name}.cmd")
    } else {
        name.to_owned()
    }
}

fn cargo() -> Command {
    let mut cmd = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()));
    cmd.current_dir(root());
    cmd
}

fn cmd(program: &str, dir: &Path) -> Command {
    let mut cmd = Command::new(exe(program));
    cmd.current_dir(dir);
    cmd
}

fn run(cmd: &mut Command) -> Result {
    println!("$ {}", describe(cmd));
    let status = cmd
        .status()
        .map_err(|err| format!("could not start {}: {err}", describe(cmd)))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`{}` exited with {status}", describe(cmd)))
    }
}

fn output(cmd: &mut Command) -> Result<String> {
    println!("$ {}", describe(cmd));
    let out = cmd
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| format!("could not start {}: {err}", describe(cmd)))?;
    if !out.status.success() {
        return Err(format!("`{}` exited with {}", describe(cmd), out.status));
    }
    String::from_utf8(out.stdout).map_err(|err| format!("non-UTF-8 output: {err}"))
}

fn describe(cmd: &Command) -> String {
    let args: Vec<&OsStr> = cmd.get_args().collect();
    format!(
        "{} {}",
        cmd.get_program().to_string_lossy(),
        args.iter()
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
    )
}

/// Cargo invocations in CI must build from committed offline query data alone.
fn offline(mut cmd: Command) -> Command {
    cmd.env("SQLX_OFFLINE", "true").env_remove("DATABASE_URL");
    cmd
}

// ---------------------------------------------------------------------------------------------
// openapi

const OPENAPI_JSON: &str = "src/api/openapi.json";
const SCHEMA_TS: &str = "src/api/schema.gen.ts";
const KIND_META_TS: &str = "src/kinds/meta.gen.ts";
/// The API with the optional modules compiled in (the Sourcebooks module, feature `rag`). The base
/// client above stays generated without features, so it never sees a module's endpoints.
const RAG_OPENAPI_JSON: &str = "src/modules/rag/api/openapi.json";
const RAG_SCHEMA_TS: &str = "src/modules/rag/api/schema.gen.ts";

/// Runs a server subcommand, built with `features` (e.g. `--all-features`).
fn server_output(features: &[&str], subcommand: &str) -> Result<String> {
    output(
        offline(cargo())
            .args(["run", "--quiet", "-p", "loreforge-server"])
            .args(features)
            .args(["--bin", "loreforge", "--", subcommand]),
    )
    .map(|text| normalize_newlines(&text))
}

/// Generates the TypeScript client for the OpenAPI document at `json`.
fn openapi_typescript(json: &Path, ts: &Path) -> Result {
    run(cmd("npx", &web())
        .arg("openapi-typescript")
        .arg(json)
        .arg("-o")
        .arg(ts))
}

fn openapi(mode: Mode) -> Result {
    let spec = server_output(&[], "openapi")?;
    let rag_spec = server_output(&["--all-features"], "openapi")?;
    let kinds = server_output(&[], "kinds-meta")?;
    let kinds_ts = format!(
        "// This file is auto-generated by `cargo xtask openapi` from the Rust kind modules.\n\
         // Do not edit it by hand.\n\n\
         export const KIND_META = {} as const\n",
        kinds.trim_end()
    );

    let out_dir = match mode {
        Mode::Write => web(),
        Mode::Check => {
            let dir = root().join("target").join("xtask").join("openapi-check");
            fs::create_dir_all(dir.join("src/api")).map_err(|e| e.to_string())?;
            dir
        }
    };
    fs::create_dir_all(out_dir.join("src/kinds")).map_err(|e| e.to_string())?;
    fs::create_dir_all(out_dir.join("src/modules/rag/api")).map_err(|e| e.to_string())?;
    let json_path = out_dir.join(OPENAPI_JSON);
    let ts_path = out_dir.join(SCHEMA_TS);
    let kinds_path = out_dir.join(KIND_META_TS);
    let rag_json_path = out_dir.join(RAG_OPENAPI_JSON);
    let rag_ts_path = out_dir.join(RAG_SCHEMA_TS);
    fs::write(&json_path, &spec).map_err(|e| format!("writing {}: {e}", json_path.display()))?;
    fs::write(&kinds_path, &kinds_ts).map_err(|e| format!("writing {}: {e}", kinds_path.display()))?;
    fs::write(&rag_json_path, &rag_spec).map_err(|e| format!("writing {}: {e}", rag_json_path.display()))?;
    openapi_typescript(&json_path, &ts_path)?;
    openapi_typescript(&rag_json_path, &rag_ts_path)?;

    if mode == Mode::Check {
        for relative in [
            OPENAPI_JSON,
            SCHEMA_TS,
            KIND_META_TS,
            RAG_OPENAPI_JSON,
            RAG_SCHEMA_TS,
        ] {
            let generated = read_normalized(&out_dir.join(relative))?;
            let committed = read_normalized(&web().join(relative)).unwrap_or_default();
            if generated != committed {
                return Err(format!(
                    "web/{relative} is stale. Run `cargo xtask openapi` and commit the result."
                ));
            }
        }
        println!("OpenAPI document and TypeScript client are up to date.");
    }
    Ok(())
}

fn normalize_newlines(text: &str) -> String {
    let mut text = text.replace("\r\n", "\n");
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

fn read_normalized(path: &Path) -> Result<String> {
    fs::read_to_string(path)
        .map(|text| normalize_newlines(&text))
        .map_err(|err| format!("reading {}: {err}", path.display()))
}

// ---------------------------------------------------------------------------------------------
// sqlx offline data

fn sqlx_prepare(mode: Mode) -> Result {
    let dir = root().join("target").join("xtask");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let db = dir.join("sqlx-schema.db");
    for suffix in ["", "-wal", "-shm"] {
        let _ = fs::remove_file(PathBuf::from(format!("{}{suffix}", db.display())));
    }
    let url = format!("sqlite:{}", db.display().to_string().replace('\\', "/"));

    run(cmd("sqlx", &root())
        .args(["database", "create"])
        .env("DATABASE_URL", &url))?;
    run(cmd("sqlx", &root())
        .args(["migrate", "run", "--source", "crates/server/migrations"])
        .env("DATABASE_URL", &url))?;

    let mut prepare = cargo();
    prepare.args(["sqlx", "prepare", "--workspace"]);
    if mode == Mode::Check {
        prepare.arg("--check");
    }
    prepare
        .args(["--", "--all-targets", "--all-features"])
        .env("DATABASE_URL", &url)
        .env("SQLX_OFFLINE", "false");
    run(&mut prepare)
}

// ---------------------------------------------------------------------------------------------
// web

fn ensure_node_modules() -> Result {
    if web().join("node_modules").is_dir() {
        Ok(())
    } else {
        run(cmd("npm", &web()).arg("ci"))
    }
}

fn web_build() -> Result {
    ensure_node_modules()?;
    run(cmd("npm", &web()).args(["run", "build"]))
}

/// ADR-009: paid TipTap packages and their private registry must never appear.
fn tiptap_pro_guard() -> Result {
    for file in ["package.json", "package-lock.json", ".npmrc"] {
        let path = web().join(file);
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if text.contains("@tiptap-pro") || text.contains("registry.tiptap.dev") {
            return Err(format!(
                "web/{file} references a paid TipTap package or registry (ADR-009)"
            ));
        }
    }
    println!("No @tiptap-pro packages.");
    Ok(())
}

/// The browser tests: the main suite, then checking for and installing an update from a fake
/// GitHub that publishes the same binary as a signed release (web/e2e-updates, ADR-141), on a
/// server of its own; then the built-in assistant against a fake Ollama (web/e2e-assistant,
/// ADR-149), also on a server of its own.
fn e2e() -> Result {
    let binary = e2e_binary()?;
    run(cmd("npx", &web()).args(["playwright", "install", "chromium"]))?;
    run(cmd("npx", &web())
        .args(["playwright", "test"])
        .env("LOREFORGE_BIN", &binary))?;
    run(cmd("npx", &web())
        .args(["playwright", "test", "--config", "playwright.updates.config.ts"])
        .env("LOREFORGE_BIN", &binary))?;
    run(cmd("npx", &web())
        .args(["playwright", "test", "--config", "playwright.assistant.config.ts"])
        .env("LOREFORGE_BIN", &binary))
}

/// Builds the release-like server binary the browser tests run against, with the dev tools
/// (relaxed rate limits, and the update tests' development release source, key and version).
fn e2e_binary() -> Result<PathBuf> {
    run(offline(cargo()).args([
        "build",
        "--profile",
        "e2e",
        "-p",
        "loreforge-server",
        "--bin",
        "loreforge",
        // Relaxed rate limits for the shared test address (LOREFORGE_DEV_RELAXED_RATE_LIMITS).
        "--features",
        "dev-tools",
    ]))?;
    Ok(profile_binary("e2e"))
}

// ---------------------------------------------------------------------------------------------
// the Sourcebooks module (feature `rag`)

/// What only the Sourcebooks module's client sends: no base build may contain it.
const RAG_API: &[u8] = b"/api/v1/rag/";

/// The files under `dir` that contain `needle`, relative to `dir`.
fn files_containing(dir: &Path, needle: &[u8]) -> Result<Vec<String>> {
    fn walk(base: &Path, dir: &Path, needle: &[u8], found: &mut Vec<String>) -> Result {
        let entries = fs::read_dir(dir).map_err(|err| format!("reading {}: {err}", dir.display()))?;
        for entry in entries {
            let path = entry.map_err(|err| err.to_string())?.path();
            if path.is_dir() {
                walk(base, &path, needle, found)?;
            } else {
                let bytes = fs::read(&path).map_err(|err| format!("reading {}: {err}", path.display()))?;
                if bytes.windows(needle.len()).any(|window| window == needle) {
                    let relative = path.strip_prefix(base).unwrap_or(&path);
                    found.push(relative.display().to_string().replace('\\', "/"));
                }
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    walk(dir, dir, needle, &mut found)?;
    found.sort();
    Ok(found)
}

/// The base web build must not carry the Sourcebooks module (it is only in `rag` builds).
fn no_rag_in_bundle() -> Result {
    let dist = web().join("dist");
    if !dist.is_dir() {
        return Err("web/dist is missing: run the web build first".to_owned());
    }
    let found = files_containing(&dist, RAG_API)?;
    if found.is_empty() {
        println!("The web bundle has no Sourcebooks code.");
        Ok(())
    } else {
        Err(format!(
            "web/dist contains Sourcebooks code ({}): {}. Build without LOREFORGE_FEATURES=rag.",
            String::from_utf8_lossy(RAG_API),
            found.join(", ")
        ))
    }
}

/// The browser tests of the Sourcebooks module: the web and the server built with `rag`, against
/// the fake RAG service in web/e2e-rag. The base web build is restored afterwards, also when a step
/// failed, so web/dist never keeps the module.
fn e2e_rag() -> Result {
    let outcome = e2e_rag_steps();
    println!("\nRestoring the base web build (without the Sourcebooks module).");
    let restored = web_build();
    match (outcome, restored) {
        (Err(err), _) => Err(err),
        (Ok(()), Err(err)) => Err(format!("rebuilding the base web build: {err}")),
        (Ok(()), Ok(())) => Ok(()),
    }
}

fn e2e_rag_steps() -> Result {
    ensure_node_modules()?;
    run(cmd("npm", &web())
        .args(["run", "build"])
        .env("LOREFORGE_FEATURES", "rag"))?;
    if files_containing(&web().join("dist"), RAG_API)?.is_empty() {
        return Err(
            "the LOREFORGE_FEATURES=rag web build has no Sourcebooks code: check web/vite.config.ts"
                .to_owned(),
        );
    }
    // The server embeds web/dist; its build script reruns when that changes (crates/server/build.rs).
    run(offline(cargo()).args([
        "build",
        "--profile",
        "e2e-rag",
        "--features",
        "dev-tools,rag",
        "-p",
        "loreforge-server",
        "--bin",
        "loreforge",
    ]))?;
    let binary = profile_binary("e2e-rag");
    run(cmd("npx", &web()).args(["playwright", "install", "chromium"]))?;
    run(cmd("npx", &web())
        .args(["playwright", "test", "--config", "playwright.rag.config.ts"])
        .env("LOREFORGE_BIN", &binary))?;
    // Sourcebooks in the Assistant (ADR-154) needs both fakes and its own server: with the
    // Assistant set up the Sourcebooks page has no Ask tab, which the suite above uses.
    run(cmd("npx", &web())
        .args([
            "playwright",
            "test",
            "--config",
            "playwright.rag-assistant.config.ts",
        ])
        .env("LOREFORGE_BIN", &binary))
}

// ---------------------------------------------------------------------------------------------
// perf

/// The password every account of the performance world gets.
const PERF_PASSWORD: &str = "correct horse battery staple";

/// The performance check (SPEC §12 M8, ADR-131): fills a fresh data directory with
/// `seed-demo --perf` (5,000 pages, 10 players, 3 maps with 500 pins and 40 areas each), then
/// times page views and samples the map's frame rate in a browser (web/e2e-perf). The report and a
/// Playwright trace of the map land in target/perf.
fn perf(reuse: bool) -> Result {
    let binary = e2e_binary()?;
    let dir = root().join("target").join("perf");
    let data = dir.join("data");
    if !(reuse && data.join("loreforge.db").exists()) {
        if data.exists() {
            fs::remove_dir_all(&data).map_err(|err| format!("could not clear {}: {err}", data.display()))?;
        }
        fs::create_dir_all(&data).map_err(|err| format!("could not create {}: {err}", data.display()))?;
        let started = Instant::now();
        let mut seed = Command::new(&binary);
        seed.args(["seed-demo", "--perf", "--password-stdin"])
            .env("DATA_DIR", &data)
            .env("PUBLIC_URL", "http://127.0.0.1:18090")
            .env("RUST_LOG", "info")
            .stdin(Stdio::piped());
        println!("$ {}", describe(&seed));
        let mut child = seed
            .spawn()
            .map_err(|err| format!("could not start the seed: {err}"))?;
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().ok_or("the seed has no stdin")?;
            writeln!(stdin, "{PERF_PASSWORD}")
                .map_err(|err| format!("could not send the password: {err}"))?;
        }
        let status = child.wait().map_err(|err| format!("the seed failed: {err}"))?;
        if !status.success() {
            return Err(format!("seed-demo --perf exited with {status}"));
        }
        println!(
            "Seeded the performance world in {:.0} s.",
            started.elapsed().as_secs_f64()
        );
    }
    run(cmd("npx", &web()).args(["playwright", "install", "chromium"]))?;
    let report = dir.join("report.json");
    run(cmd("npx", &web())
        .args(["playwright", "test", "--config", "playwright.perf.config.ts"])
        .env("LOREFORGE_BIN", &binary)
        .env("PERF_DATA_DIR", &data)
        .env("PERF_PASSWORD", PERF_PASSWORD)
        .env("PERF_REPORT", &report))?;
    let text =
        fs::read_to_string(&report).map_err(|err| format!("no report at {}: {err}", report.display()))?;
    println!("\n{text}");
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// prune

/// The most the incremental caches of one profile may take before they are dropped.
const INCREMENTAL_BUDGET: u64 = 4 * 1024 * 1024 * 1024;

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => dir_size(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

/// `canary-0123456789abcdef.exe` → (`canary`, `0123456789abcdef`), for linked test and bin targets
/// (`.exe` and `.pdb` on Windows, no extension elsewhere). Libraries are left alone: an older one
/// may still serve another feature set.
fn binary_parts(name: &str) -> Option<(&str, &str)> {
    let stem = match name.rsplit_once('.') {
        Some((stem, "exe" | "pdb")) => stem,
        Some(_) => return None,
        None => name,
    };
    let (base, hash) = stem.rsplit_once('-')?;
    (hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some((base, hash))
}

/// Deletes every build of each binary but the newest one in `deps`.
fn prune_binaries(deps: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(deps) else {
        return 0;
    };
    let mut files: Vec<(String, String, PathBuf, u64, std::time::SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((base, hash)) = binary_parts(&name) else {
            continue;
        };
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        files.push((
            base.to_owned(),
            hash.to_owned(),
            entry.path(),
            meta.len(),
            modified,
        ));
    }
    let mut newest: std::collections::HashMap<String, (String, std::time::SystemTime)> =
        std::collections::HashMap::new();
    for (base, hash, _, _, modified) in &files {
        let current = newest.entry(base.clone()).or_insert((hash.clone(), *modified));
        if *modified > current.1 {
            *current = (hash.clone(), *modified);
        }
    }
    let mut freed = 0;
    for (base, hash, path, size, _) in files {
        if newest.get(&base).is_some_and(|(keep, _)| *keep != hash) && fs::remove_file(&path).is_ok() {
            freed += size;
        }
    }
    freed
}

/// Keeps the build cache bounded (ADR-114). Cargo never deletes old artifacts, and every change of
/// features or environment leaves another build of each test binary and another incremental
/// cache. Everything removed here is rebuilt on demand.
fn prune() -> Result {
    let target = root().join("target");
    let mut freed = 0;
    for profile in ["debug", "e2e", "e2e-rag"] {
        freed += prune_binaries(&target.join(profile).join("deps"));
        let incremental = target.join(profile).join("incremental");
        let size = dir_size(&incremental);
        if size > INCREMENTAL_BUDGET && fs::remove_dir_all(&incremental).is_ok() {
            freed += size;
        }
    }
    println!(
        "Freed {} MB; the build cache now takes {} MB.",
        freed / 1_048_576,
        dir_size(&target) / 1_048_576
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// release tooling (ADR-142; the library has the code)

fn check_authors(rev: Option<&String>) -> Result {
    let event = env::var("GITHUB_EVENT_NAME").ok();
    authors::check(&root(), rev.map_or("HEAD", String::as_str), event.as_deref())
}

fn release_consistency() -> Result {
    let root = root();
    let version = release_check::consistency(&Tree::working(&root))?;
    println!("Release consistency: every version is {version}, and CHANGELOG.md reads.");
    Ok(())
}

fn release_check_command(args: &Args) -> Result {
    match (args.flag("--consistency"), args.positional.first()) {
        (true, None) if args.value("--since").is_none() => release_consistency(),
        (false, Some(tag)) => release_check::check_tag(&root(), tag, args.value("--since")),
        _ => Err(format!("release-check takes a tag or --consistency\n{USAGE}")),
    }
}

/// One line from stdin, without its line end.
fn read_line_from_stdin() -> Result<String> {
    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|err| format!("reading the password from stdin: {err}"))?;
    let line = line.trim_end_matches(['\n', '\r']).to_owned();
    if line.is_empty() {
        return Err("no password on stdin".to_owned());
    }
    Ok(line)
}

fn prompt(text: &str) -> Result<String> {
    rpassword::prompt_password(text).map_err(|err| format!("reading the password: {err}"))
}

fn home_dir() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    env::var_os(name).filter(|dir| !dir.is_empty()).map(PathBuf::from)
}

fn release_keygen(args: &Args) -> Result {
    let dir = match args.value("--out") {
        Some(dir) => PathBuf::from(dir),
        None => home_dir().ok_or("no home directory: name one with --out <dir>")?,
    };
    let password = if args.flag("--password-stdin") {
        read_line_from_stdin()?
    } else {
        println!(
            "Choose a password for the release key (at least {} characters). It encrypts the secret key file.",
            release::MIN_PASSWORD_CHARS
        );
        let first = prompt("Password: ")?;
        if prompt("The same password again: ")? != first {
            return Err("the two passwords differ".to_owned());
        }
        first
    };
    let key = release::keygen(&root(), &dir, password)?;
    let secret = key.secret_key_file.display();
    println!(
        "
Created the release key {id}.
  secret key: {secret}  (encrypted with your password{mode})
  public key: {public}

1. Commit the public key, nothing else. In {keys_rs}:

       pub const TRUSTED_KEYS: &[&str] = &[\"{pk}\"];

   and in docs/release-key.pub, in place of its paragraph \"There is no release key yet. …\":

       key {id} {pk}

2. Store two secrets in the GitHub environment `release` (Settings → Environments → release →
   Environment secrets), which only the release workflow can read, after your approval:

       {key_secret}            the whole content of {secret} (both lines)
       {password_secret}   the password you just chose

3. Keep the secret key and its password offline as well (a password manager, and a copy on a
   medium kept apart). Without them no release can be signed with this key again, and a new key
   reaches installs only through a release signed with this one (ADR-140). Never put the secret
   key in the repository or a Docker build context: `*.key` is ignored by both for that reason.",
        id = key.key_id,
        mode = if cfg!(unix) { "; mode 0600" } else { "" },
        public = key.public_key_file.display(),
        pk = key.public_key,
        keys_rs = source::KEYS_RS,
        key_secret = release::SECRET_KEY_SECRET,
        password_secret = release::PASSWORD_SECRET,
    );
    Ok(())
}

fn release_manifest(args: &Args) -> Result {
    let version = parse_release_version(args.required("--version")?)
        .ok_or("--version is not a release version like 1.2.3")?;
    let artifacts = PathBuf::from(args.required("--artifacts")?);
    let images = PathBuf::from(args.required("--images")?);
    let module_images = args.value("--module-images").map(PathBuf::from);
    let notes_from = PathBuf::from(args.required("--notes-from")?);
    let out = PathBuf::from(args.required("--out")?);
    let root = root();
    let tree = Tree::working(&root);
    let agreed = source::agreed_version(&tree)?;
    if agreed != version {
        return Err(format!(
            "--version is {version}, but the repository's version is {agreed}"
        ));
    }
    let changelog =
        fs::read_to_string(&notes_from).map_err(|err| format!("reading {}: {err}", notes_from.display()))?;
    let facts = release::ReleaseFacts::read(&tree)?;
    let published_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())?
        .as_millis();
    let written = release::write_manifest(&release::ManifestRequest {
        version: &version,
        artifacts: &artifacts,
        images: &images,
        module_images: module_images.as_deref(),
        changelog: &changelog,
        out: &out,
        published_at: i64::try_from(published_at).map_err(|err| err.to_string())?,
        facts: &facts,
    })?;
    for path in &written {
        println!("wrote {}", path.display());
    }
    println!(
        "Release {version}: sign it with `cargo xtask release-sign --dir {} --key <file>`.",
        out.display()
    );
    Ok(())
}

fn release_sign(args: &Args) -> Result {
    let dir = PathBuf::from(args.required("--dir")?);
    let key = PathBuf::from(args.required("--key")?);
    // Without a line end, as `--password-stdin` and the prompt read it: a secret pasted with one
    // would otherwise be "the wrong password".
    let from_env =
        env::var(release::PASSWORD_SECRET).map(|password| password.trim_end_matches(['\n', '\r']).to_owned());
    let password = match from_env {
        Ok(password) if !password.is_empty() => password,
        _ if io::stdin().is_terminal() => prompt(&format!("Password for {}: ", key.display()))?,
        _ => read_line_from_stdin()?,
    };
    let signed = release::sign(&dir, &key, password)?;
    println!(
        "Signed release {} with key {}: {} and {}.",
        signed.version,
        signed.key_id,
        release::MANIFEST_FILE,
        release::SUMS_FILE
    );
    let root = root();
    if let Ok((trusted, _)) = source::release_keys(&Tree::working(&root))
        && !trusted.contains(&signed.public_key)
    {
        eprintln!(
            "Note: key {} is not in TRUSTED_KEYS, so `release-verify` and installs accept this release only through an endorsement in its manifest.",
            signed.key_id
        );
    }
    Ok(())
}

fn release_verify(args: &Args) -> Result {
    let dir = PathBuf::from(args.required("--dir")?);
    let root = root();
    let (trusted, revoked) = source::release_keys(&Tree::working(&root))?;
    let verified = release::verify(&dir, &trusted, &revoked)?;
    println!(
        "Release {} verifies: signed by key {}; the manifest, SHA256SUMS and its {} binaries match; modules: {}.",
        verified.version, verified.signer, verified.assets, verified.modules
    );
    // Installs verify with the keys of the version they run, not this one's: a new key reaches them
    // only through an endorsement (ADR-140).
    match release_check::previous_release(&root, &verified.version, args.value("--since"))? {
        None => println!("No earlier release to check it against."),
        Some(previous) => {
            let (trusted, revoked) = source::release_keys(&Tree::at(&root, &previous)).unwrap_or_default();
            if trusted.is_empty() {
                println!("{previous} trusts no release key: installs on it can't update in the app anyway.");
            } else {
                let verified = release::verify(&dir, &trusted, &revoked)
                    .map_err(|err| format!("installs on {previous} would refuse this release: {err}"))?;
                println!(
                    "Installs on {previous} accept it too (signed by key {}).",
                    verified.signer
                );
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// wiki-html

/// Writes the offline user guide, or checks that the committed one matches `docs/wiki`.
fn wiki_html(mode: Mode) -> Result {
    let brand: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root().join(source::BRAND))
            .map_err(|e| format!("reading {}: {e}", source::BRAND))?,
    )
    .map_err(|e| format!("{} is not JSON: {e}", source::BRAND))?;
    let product = brand["productName"]
        .as_str()
        .ok_or_else(|| format!("{} has no productName", source::BRAND))?;
    let html = wiki::render(&root(), product)?;
    let path = root().join(wiki::OUT);
    match mode {
        Mode::Write => {
            fs::write(&path, html).map_err(|e| format!("writing {}: {e}", path.display()))?;
            println!("wrote {}", wiki::OUT);
            Ok(())
        }
        Mode::Check => match fs::read_to_string(&path) {
            Ok(current) if current == html => Ok(()),
            _ => Err(format!(
                "{} doesn't match {}: run `cargo xtask wiki-html` and commit it",
                wiki::OUT,
                wiki::WIKI_DIR
            )),
        },
    }
}

// ---------------------------------------------------------------------------------------------
// ci

type Step = (&'static str, Box<dyn Fn() -> Result>);

fn ci(quick: bool) -> Result {
    let mut steps: Vec<Step> = vec![
        ("prune the build cache", Box::new(prune)),
        // Every commit email a push would publish (ADR-142).
        ("commit emails", Box::new(|| check_authors(None))),
        ("release consistency", Box::new(release_consistency)),
        (
            "rustfmt",
            Box::new(|| run(cargo().args(["fmt", "--all", "--check"]))),
        ),
        (
            "clippy",
            Box::new(|| {
                run(offline(cargo()).args([
                    "clippy",
                    "--workspace",
                    "--all-targets",
                    "--all-features",
                    "--",
                    "-D",
                    "warnings",
                ]))
            }),
        ),
        (
            // The build without optional modules (feature `rag`) is the default one: it must stay
            // clean on its own.
            "clippy (default features)",
            Box::new(|| {
                run(offline(cargo()).args(["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]))
            }),
        ),
        (
            "cargo test",
            Box::new(|| run(offline(cargo()).args(["test", "--workspace", "--all-features"]))),
        ),
        ("sqlx offline data", Box::new(|| sqlx_prepare(Mode::Check))),
        ("cargo deny", Box::new(|| run(cargo().args(["deny", "check"])))),
        (
            "domain purity (cargo deny)",
            Box::new(|| {
                run(cargo().args([
                    "deny",
                    "--manifest-path",
                    "crates/domain/Cargo.toml",
                    "--config",
                    "crates/domain/deny.toml",
                    "check",
                    "bans",
                ]))
            }),
        ),
        ("web dependencies", Box::new(ensure_node_modules)),
        ("OpenAPI client up to date", Box::new(|| openapi(Mode::Check))),
        (
            "offline user guide up to date",
            Box::new(|| wiki_html(Mode::Check)),
        ),
        ("no paid TipTap", Box::new(tiptap_pro_guard)),
        (
            "web lint",
            Box::new(|| run(cmd("npm", &web()).args(["run", "lint"]))),
        ),
        (
            "web typecheck",
            Box::new(|| run(cmd("npm", &web()).args(["run", "typecheck"]))),
        ),
        (
            "web unit tests",
            Box::new(|| run(cmd("npm", &web()).args(["run", "test"]))),
        ),
        ("web build", Box::new(web_build)),
        ("web bundle has no Sourcebooks code", Box::new(no_rag_in_bundle)),
        (
            "npm audit",
            Box::new(|| run(cmd("npm", &web()).args(["audit", "--audit-level=high"]))),
        ),
    ];
    if !quick {
        steps.push(("end-to-end tests", Box::new(e2e)));
        steps.push(("compose files", Box::new(compose_checks)));
        steps.push((
            "docker build",
            Box::new(|| run(cmd("docker", &root()).args(["build", "--tag", "loreforge:ci", "."]))),
        ));
        steps.push((
            "release artifact is the image's binary",
            Box::new(artifact_matches_image),
        ));
        // It runs the Linux image's binary on the host's network: elsewhere GitHub CI runs it.
        if cfg!(target_os = "linux") {
            steps.push(("update smoke test (Docker)", Box::new(update_smoke::docker_smoke)));
        }
        steps.push(("actionlint", Box::new(actionlint)));
    }
    // Again at the end, so the cache rests small between runs (ADR-114).
    steps.push(("prune the build cache again", Box::new(prune)));
    run_steps(
        &steps,
        if quick {
            " (quick: skipped e2e, the compose files, the Docker build, the update smoke test and actionlint)"
        } else if cfg!(target_os = "linux") {
            ""
        } else {
            " (not on Linux: skipped the update smoke test, which GitHub CI runs)"
        },
    )
}

/// The Dockerfile's `artifact` stage, which a release publishes (ADR-142), holds the very binary the
/// image `loreforge:ci` runs: built from the same cached build stage, as the release workflow builds
/// both and compares them.
fn artifact_matches_image() -> Result {
    let root = root();
    let out = target_dir().join("ci-artifact");
    let _ = fs::remove_dir_all(&out);
    run(cmd("docker", &root).args([
        "build",
        "--target",
        "artifact",
        "--output",
        &format!("type=local,dest={}", out.display()),
        ".",
    ]))?;
    let from_image = target_dir().join("ci-artifact-image");
    let _ = fs::remove_file(&from_image);
    let container = output(cmd("docker", &root).args(["create", "loreforge:ci"]))?
        .trim()
        .to_owned();
    let copied = run(cmd("docker", &root).args([
        "cp",
        &format!("{container}:/usr/local/bin/loreforge"),
        &from_image.display().to_string(),
    ]));
    run(cmd("docker", &root).args(["rm", &container]))?;
    copied?;
    let artifact = fs::read(out.join("loreforge")).map_err(|err| format!("reading the artifact: {err}"))?;
    let image = fs::read(&from_image).map_err(|err| format!("reading the image's binary: {err}"))?;
    let _ = fs::remove_dir_all(&out);
    let _ = fs::remove_file(&from_image);
    if artifact != image {
        return Err("the artifact stage's /loreforge is not the image's /usr/local/bin/loreforge".to_owned());
    }
    println!(
        "The artifact stage holds the image's binary ({} bytes).",
        artifact.len()
    );
    Ok(())
}

fn run_steps(steps: &[Step], note: &str) -> Result {
    let started = Instant::now();
    let total = steps.len();
    for (index, (name, step)) in steps.iter().enumerate() {
        println!("\n=== [{}/{total}] {name} ===", index + 1);
        let step_started = Instant::now();
        step().map_err(|err| format!("{name}: {err}"))?;
        println!("--- {name}: ok ({:.1}s)", step_started.elapsed().as_secs_f32());
    }
    println!(
        "\nAll {total} checks passed in {:.0}s{note}.",
        started.elapsed().as_secs_f32()
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The optional Sourcebooks module (ADR-133)

/// The module's checks, on top of `ci`: the service's Python tests in its Docker test image with no
/// network, the test suite of the default build (`ci` tests with every feature), the browser tests
/// with the module, the Loreforge image with the module, the compose files, and the module manager's
/// image started against this Docker (ADR-152).
/// `--full` also builds the service's runtime image (several GB of CUDA wheels).
fn rag_ci(full: bool) -> Result {
    let mut steps: Vec<Step> = vec![
        ("prune the build cache", Box::new(prune)),
        (
            "Sourcebooks service tests (Docker, no network)",
            Box::new(|| {
                run(cmd("docker", &root()).args([
                    "build",
                    "--target",
                    "test",
                    "--tag",
                    "loreforge-rag:test",
                    "modules/dnd-rag",
                ]))?;
                run(cmd("docker", &root()).args(["run", "--rm", "--network", "none", "loreforge-rag:test"]))
            }),
        ),
        (
            "cargo test (default features)",
            Box::new(|| run(offline(cargo()).args(["test", "--workspace"]))),
        ),
        ("end-to-end tests with Sourcebooks", Box::new(e2e_rag)),
        (
            "docker build with Sourcebooks",
            Box::new(|| {
                run(cmd("docker", &root()).args([
                    "build",
                    "--build-arg",
                    "LOREFORGE_FEATURES=rag",
                    "--tag",
                    "loreforge:rag-ci",
                    ".",
                ]))
            }),
        ),
        ("compose files", Box::new(compose_checks)),
        (
            "module manager image and smoke test",
            Box::new(module_manager_smoke),
        ),
        (
            "listed modules on a real Docker",
            Box::new(|| {
                run(cargo().args([
                    "test",
                    "--package",
                    "loreforge-modman",
                    "--test",
                    "docker",
                    "--",
                    "--ignored",
                    "--nocapture",
                ]))
            }),
        ),
    ];
    if full {
        steps.push((
            "Sourcebooks service image",
            Box::new(|| {
                run(cmd("docker", &root()).args([
                    "build",
                    "--target",
                    "runtime",
                    "--tag",
                    "loreforge-rag:ci",
                    "modules/dnd-rag",
                ]))
            }),
        ));
    }
    steps.push(("prune the build cache again", Box::new(prune)));
    run_steps(
        &steps,
        if full {
            ""
        } else {
            " (without --full: the service's runtime image was not built)"
        },
    )
}

/// The image `docker-compose.yml` runs, which the release workflow publishes (ADR-142).
const IMAGE: &str = "ghcr.io/betterchipsai/loreforge";

/// The compose setups: the published image, and with `docker-compose.build.yml` a build of this
/// checkout.
const COMPOSE_SETUPS: [&[&str]; 2] = [
    &["docker-compose.yml"],
    &["docker-compose.yml", "docker-compose.build.yml"],
];

/// The compose files as `docker compose config` reads them (the Docker CLI with Compose is enough,
/// no daemon), in both setups:
/// - Loreforge runs `IMAGE:<LOREFORGE_TAG or latest>-rag` by default (ADR-158); an empty
///   `LOREFORGE_FEATURES` picks the base image without the suffix. Nothing builds it; or, with the
///   override, it is built from this checkout with those features under a local name and never
///   pulled.
/// - Either way it restarts by itself (an update that fails relies on that to be rolled back,
///   ADR-141), stops gracefully, keeps its data volume and gets `UPDATE_CHECK`.
/// - A plain `up` starts Loreforge and the module manager (scale 1, `MODULE_MANAGER_SCALE=0`
///   keeps it from running). The rag profile's services publish no port and sit on
///   internal networks only, and the service is built from `modules/dnd-rag`; the GPU file adds on.
/// - The Assistant (ADR-155): the assistant profile runs exactly Loreforge, the marker `assistant`
///   (no network at all) and the shared model server `rag-ollama`. Loreforge reaches that server
///   only over the internal `ollama-gateway`, whose members are exactly those two.
///
/// A `.env` here and the shell's settings don't count: compose reads an empty env file instead,
/// with only the variables each case sets.
fn compose_checks() -> Result {
    upgrade_command_check()?;
    let env_file = target_dir().join("compose-checks.env");
    fs::create_dir_all(target_dir())
        .and_then(|()| fs::write(&env_file, ""))
        .map_err(|err| format!("could not write {}: {err}", env_file.display()))?;
    let compose = |files: &[&str], vars: &[(&str, &str)], args: &[&str]| {
        let mut command = cmd("docker", &root());
        command.arg("compose").arg("--env-file").arg(&env_file);
        for file in files {
            command.args(["--file", file]);
        }
        for name in [
            "COMPOSE_FILE",
            "COMPOSE_PROFILES",
            "LOREFORGE_TAG",
            "LOREFORGE_FEATURES",
            "MODULE_MANAGER_SCALE",
            "UPDATE_CHECK",
        ] {
            command.env_remove(name);
        }
        if !vars.is_empty() {
            println!("  with {}", show_vars(vars));
        }
        output(command.envs(vars.iter().copied()).args(args))
    };
    let config = |files: &[&str], vars: &[(&str, &str)], args: &[&str]| {
        let text = compose(files, vars, &[args, &["--format", "json"]].concat())?;
        serde_json::from_str::<serde_json::Value>(&text)
            .map_err(|err| format!("docker compose config printed no JSON: {err}"))
    };
    // Whether the service is built from that directory of this checkout.
    let builds = |service: &serde_json::Value, dir: &str| {
        let context = service["build"]["context"]
            .as_str()
            .and_then(|context| fs::canonicalize(context).ok());
        context.is_some() && context == fs::canonicalize(root().join(dir)).ok()
    };

    for files in COMPOSE_SETUPS {
        let from_source = files.len() > 1;
        let setup = files.join(" + ");
        let services = compose(files, &[], &["config", "--services"])?;
        let services: Vec<&str> = services
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let mut sorted = services.clone();
        sorted.sort_unstable();
        if sorted != ["loreforge", "module-manager"] {
            return Err(format!(
                "{setup}: without a profile, compose would run {services:?}, not loreforge and module-manager"
            ));
        }
        let base = compose(files, &[], &["config"])?;
        for module_only in [
            "loreforge-rag",
            "rag-pdfs",
            "rag-state",
            "rag-models",
            "rag-ollama",
            "rag-internal",
        ] {
            if base.contains(module_only) {
                return Err(format!("{setup}: the base configuration mentions {module_only}"));
            }
        }

        for (vars, tag, features, update_check) in [
            (&[][..], "latest-rag", "rag", "manual"),
            (&[("LOREFORGE_FEATURES", "")][..], "latest", "", "manual"),
            (
                &[("LOREFORGE_FEATURES", "rag")][..],
                "latest-rag",
                "rag",
                "manual",
            ),
            (
                &[
                    ("LOREFORGE_TAG", "1.2.3"),
                    ("LOREFORGE_FEATURES", "rag"),
                    ("UPDATE_CHECK", "daily"),
                ][..],
                "1.2.3-rag",
                "rag",
                "daily",
            ),
            (
                &[
                    ("LOREFORGE_TAG", "1.2.3"),
                    ("LOREFORGE_FEATURES", ""),
                    ("UPDATE_CHECK", "off"),
                ][..],
                "1.2.3",
                "",
                "off",
            ),
        ] {
            let config = config(files, vars, &["config", "loreforge"])?;
            let service = &config["services"]["loreforge"];
            let fail = |problem: String| {
                if vars.is_empty() {
                    Err(format!("{setup}: {problem}"))
                } else {
                    Err(format!("{setup} with {}: {problem}", show_vars(vars)))
                }
            };
            let image = service["image"].as_str().unwrap_or_default();
            if from_source {
                if image != "loreforge:local" {
                    return fail(format!("the build is named {image:?}, not loreforge:local"));
                }
                if service["pull_policy"] != "build" {
                    return fail("the build may be pulled (pull_policy isn't `build`)".to_owned());
                }
                if !builds(service, ".") {
                    return fail(format!("it doesn't build this checkout: {}", service["build"]));
                }
                if service["build"]["args"]["LOREFORGE_FEATURES"] != features {
                    return fail(format!(
                        "it doesn't build with {features:?}: {}",
                        service["build"]
                    ));
                }
            } else {
                if image != format!("{IMAGE}:{tag}") {
                    return fail(format!("it runs {image:?}, not {IMAGE}:{tag}"));
                }
                if !service["build"].is_null() {
                    return fail("it builds Loreforge instead of pulling the image".to_owned());
                }
            }
            if service["restart"] != "unless-stopped" {
                return fail(format!(
                    "restart is {}, not unless-stopped: a failed update would not roll back",
                    service["restart"]
                ));
            }
            if service["stop_grace_period"] != "30s" {
                return fail(format!("stop_grace_period is {}", service["stop_grace_period"]));
            }
            let volumes = service["volumes"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            if !volumes
                .iter()
                .any(|volume| volume["source"] == "loreforge-data" && volume["target"] == "/data")
            {
                return fail("loreforge-data isn't mounted at /data".to_owned());
            }
            if service["environment"]["UPDATE_CHECK"] != update_check {
                return fail(format!(
                    "UPDATE_CHECK is {}, not {update_check}",
                    service["environment"]["UPDATE_CHECK"]
                ));
            }
            // The way to the module manager (ADR-153): its token read-only, its internal network.
            if !volumes.iter().any(|volume| {
                volume["source"] == "modman-auth"
                    && volume["target"] == "/run/modman"
                    && volume["read_only"] == true
            }) {
                return fail("modman-auth isn't mounted read-only at /run/modman".to_owned());
            }
            if service["networks"].get("modman").is_none() || config["networks"]["modman"]["internal"] != true
            {
                return fail("it isn't on the internal network modman".to_owned());
            }
            // The token file is mode 0640 for group 10001, which isn't the image's own group.
            if !joins_token_group(service) {
                return fail(format!(
                    "it doesn't join group {TOKEN_GROUP}, so it can't read the module manager's token"
                ));
            }
            // The way to the shared model server (ADR-155): an internal network, empty until the
            // rag or assistant profile runs.
            if service["networks"].get("ollama-gateway").is_none()
                || config["networks"]["ollama-gateway"]["internal"] != true
            {
                return fail("it isn't on the internal network ollama-gateway".to_owned());
            }
            if service["environment"]["MODMAN_URL"] != "http://module-manager:8090" {
                return fail(format!(
                    "MODMAN_URL is {}, not http://module-manager:8090",
                    service["environment"]["MODMAN_URL"]
                ));
            }
        }

        let rag_services = compose(files, &[], &["--profile", "rag", "config", "--services"])?;
        for service in ["loreforge", "rag", "rag-ollama"] {
            if !rag_services.lines().any(|line| line.trim() == service) {
                return Err(format!("{setup}: the rag profile has no {service} service"));
            }
        }
        let module = config(files, &[], &["--profile", "rag", "config", "rag", "rag-ollama"])?;
        if module["services"]["rag"]["image"] != "loreforge-rag:local"
            || !builds(&module["services"]["rag"], "modules/dnd-rag")
        {
            return Err(format!(
                "{setup}: the Sourcebooks service isn't built from modules/dnd-rag as loreforge-rag:local"
            ));
        }
        for name in ["rag", "rag-ollama"] {
            let service = &module["services"][name];
            if service["ports"].as_array().is_some_and(|ports| !ports.is_empty()) {
                return Err(format!("{setup}: {name} publishes a port"));
            }
            let networks = service["networks"].as_object().cloned().unwrap_or_default();
            if networks.is_empty()
                || networks
                    .keys()
                    .any(|network| module["networks"][network]["internal"] != true)
            {
                return Err(format!(
                    "{setup}: {name} must sit on internal networks only, not {:?}",
                    networks.keys().collect::<Vec<_>>()
                ));
            }
        }
        compose(
            &[files, &["modules/dnd-rag/compose.gpu.yml"]].concat(),
            &[],
            &["--profile", "rag", "config", "--quiet"],
        )?;
        compose(
            &[files, &["modules/dnd-rag/compose.gpu.yml"]].concat(),
            &[],
            &["--profile", "assistant", "config", "--quiet"],
        )?;
        assistant_checks(
            &setup,
            &compose(files, &[], &["--profile", "assistant", "config", "--services"])?,
            &config(files, &[], &["--profile", "assistant", "config"])?,
        )?;
        module_manager_checks(
            &setup,
            &config(files, &[], &["config", "module-manager"])?,
            &config(
                files,
                &[("MODULE_MANAGER_SCALE", "0")],
                &["config", "module-manager"],
            )?,
            builds,
        )?;
        // Only the module manager mounts the Docker socket, whatever profiles run.
        for profiles in [
            &[][..],
            &["--profile", "rag"][..],
            &["--profile", "assistant"][..],
            &["--profile", "tls"][..],
            &["--profile", "rag", "--profile", "assistant", "--profile", "tls"][..],
        ] {
            let everything = config(files, &[], &[profiles, &["config"]].concat())?;
            for (name, service) in everything["services"].as_object().into_iter().flatten() {
                if name != "module-manager" && mounts_docker_socket(service) {
                    return Err(format!("{setup}: {name} mounts the Docker socket"));
                }
            }
        }
    }
    println!(
        "Compose: Loreforge runs {IMAGE} (or a local build with docker-compose.build.yml) and restarts \
         by itself, with Sourcebooks compiled in by default (an empty LOREFORGE_FEATURES picks the base \
         image); a plain up runs loreforge and the module manager (MODULE_MANAGER_SCALE=0 stops it); Sourcebooks publishes no port and has no route out; \
         the Assistant's marker has no network and the shared model server is reached only over the \
         internal ollama-gateway (Loreforge and the server, nothing else); only the module manager \
         has the Docker socket, locked down and on an internal network that Loreforge joins with its \
         token read-only."
    );
    Ok(())
}

/// The Assistant's part of the compose file (ADR-155), from `docker compose --profile assistant
/// config`: the profile runs exactly Loreforge, the module manager, the marker and the model server; the marker and the
/// server publish no port; the marker has no network at all and the server only internal ones; and
/// Loreforge and the server are the only members of `ollama-gateway`, which is internal.
fn assistant_checks(setup: &str, services: &str, config: &serde_json::Value) -> Result {
    let mut listed: Vec<&str> = services
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    listed.sort_unstable();
    if listed != ["assistant", "loreforge", "module-manager", "rag-ollama"] {
        return Err(format!(
            "{setup}: the assistant profile runs {listed:?}, not assistant, loreforge, module-manager and rag-ollama"
        ));
    }
    for name in ["assistant", "rag-ollama"] {
        let service = &config["services"][name];
        if service["ports"].as_array().is_some_and(|ports| !ports.is_empty()) {
            return Err(format!("{setup}: {name} publishes a port"));
        }
    }
    let marker = &config["services"]["assistant"];
    if marker["network_mode"] != "none" || marker["networks"].as_object().is_some_and(|n| !n.is_empty()) {
        return Err(format!(
            "{setup}: the assistant marker must have no network (network_mode: none)"
        ));
    }
    let ollama = &config["services"]["rag-ollama"];
    let networks = ollama["networks"].as_object().cloned().unwrap_or_default();
    if networks.is_empty()
        || networks
            .keys()
            .any(|network| config["networks"][network]["internal"] != true)
    {
        return Err(format!(
            "{setup}: rag-ollama must sit on internal networks only, not {:?}",
            networks.keys().collect::<Vec<_>>()
        ));
    }
    let alias_ok = ollama["networks"]["ollama-gateway"]["aliases"]
        .as_array()
        .is_some_and(|aliases| aliases.iter().any(|a| a == "ollama"));
    if !alias_ok {
        return Err(format!("{setup}: rag-ollama isn't on ollama-gateway as `ollama`"));
    }
    if config["networks"]["ollama-gateway"]["internal"] != true {
        return Err(format!("{setup}: ollama-gateway isn't an internal network"));
    }
    let mut members: Vec<&str> = config["services"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, service)| service["networks"].get("ollama-gateway").is_some())
        .map(|(name, _)| name.as_str())
        .collect();
    members.sort_unstable();
    if members != ["loreforge", "rag-ollama"] {
        return Err(format!(
            "{setup}: ollama-gateway has {members:?} as members, not exactly loreforge and rag-ollama"
        ));
    }
    Ok(())
}

/// The one command an owner runs by hand to move to the shared model server (ADR-155) names the
/// services and keeps `--no-deps`, so compose never recreates `rag` with an empty token. Wherever
/// the docs, the changelog or the web app print that line, it must have both.
fn upgrade_command_check() -> Result {
    let mut files = vec![root().join("README.md"), root().join("CHANGELOG.md")];
    let mut dirs = vec![root().join("web/src")];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| matches!(ext.to_str(), Some("ts" | "tsx" | "json" | "md")))
            {
                files.push(path);
            }
        }
    }
    for file in files {
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        for line in text
            .lines()
            .filter(|l| l.contains("module-manager rag-ollama loreforge"))
        {
            if !line.contains("--no-deps") || !line.contains("up -d") {
                return Err(format!(
                    "{}: the upgrade command must contain `up -d` and `--no-deps` before the services: {}",
                    file.display(),
                    line.trim()
                ));
            }
        }
    }
    Ok(())
}

fn mounts_docker_socket(service: &serde_json::Value) -> bool {
    service["volumes"].as_array().into_iter().flatten().any(|volume| {
        volume["source"]
            .as_str()
            .is_some_and(|source| source.ends_with("docker.sock"))
    })
}

/// The module manager (ADR-152) holds the Docker socket, so it is locked down: built from this
/// checkout under a local name, no port, internal networks only, a read-only root with every
/// capability dropped, and nothing from the host but the socket.
fn module_manager_checks(
    setup: &str,
    config: &serde_json::Value,
    switched_off: &serde_json::Value,
    builds: impl Fn(&serde_json::Value, &str) -> bool,
) -> Result {
    let service = &config["services"]["module-manager"];
    let fail = |problem: &str| Err(format!("{setup}: the module manager {problem}"));
    if service.is_null() {
        return fail("is missing from the default services");
    }
    if !service["profiles"].is_null() {
        return fail("is in a profile, so a plain `up` wouldn't start it");
    }
    if service["scale"] != 1 {
        return fail("doesn't run once by default (scale isn't 1)");
    }
    if switched_off["services"]["module-manager"]["scale"] != 0 {
        return fail("keeps running with MODULE_MANAGER_SCALE=0");
    }
    if service["image"] != "loreforge-modman:local"
        || service["pull_policy"] != "build"
        || !builds(service, ".")
        || service["build"]["dockerfile"] != "modules/manager/Dockerfile"
    {
        return fail("isn't built from modules/manager/Dockerfile as loreforge-modman:local");
    }
    if service["ports"].as_array().is_some_and(|ports| !ports.is_empty()) {
        return fail("publishes a port");
    }
    let networks = service["networks"].as_object().cloned().unwrap_or_default();
    if networks.is_empty()
        || networks
            .keys()
            .any(|network| config["networks"][network]["internal"] != true)
    {
        return fail("must sit on internal networks only");
    }
    if service["read_only"] != true || service["init"] != true {
        return fail("must have a read-only root and an init process");
    }
    if !service["cap_drop"]
        .as_array()
        .is_some_and(|caps| caps.iter().any(|c| c == "ALL"))
        || service["cap_add"].as_array().is_some_and(|caps| !caps.is_empty())
        || service["privileged"] == true
    {
        return fail("must drop every capability");
    }
    if !service["security_opt"]
        .as_array()
        .is_some_and(|opts| opts.iter().any(|o| o == "no-new-privileges:true"))
    {
        return fail("must set no-new-privileges");
    }
    if !joins_token_group(service) {
        return fail("doesn't join the token's group, so it can't give the token file to it");
    }
    // The release it accepted, and with it which modules may run, is out of Loreforge's reach.
    for (name, other) in config["services"].as_object().into_iter().flatten() {
        let mounts = other["volumes"]
            .as_array()
            .is_some_and(|volumes| volumes.iter().any(|volume| volume["source"] == "modman-state"));
        if mounts != (name == "module-manager") {
            return fail(&format!(
                "must be the only one that mounts modman-state, and {name} breaks that"
            ));
        }
    }
    let mut socket = false;
    for volume in service["volumes"].as_array().into_iter().flatten() {
        match volume["type"].as_str() {
            Some("volume") => {}
            Some("bind") if volume["source"] == "/var/run/docker.sock" => socket = true,
            _ => {
                return fail(&format!(
                    "mounts something from the host besides the Docker socket: {volume}"
                ));
            }
        }
    }
    if !socket {
        return fail("doesn't get the Docker socket");
    }
    Ok(())
}

/// The group the module manager gives its token file to (mode 0640), and that Loreforge joins to
/// read it: Loreforge's image user is uid 10001, but its own group is a system group.
const TOKEN_GROUP: &str = "10001";

/// Whether a compose service joins [`TOKEN_GROUP`].
fn joins_token_group(service: &serde_json::Value) -> bool {
    service["group_add"]
        .as_array()
        .is_some_and(|groups| groups.iter().any(|group| group == TOKEN_GROUP))
}

/// The module manager's image, started from the compose file in a throwaway project: it finds its
/// project from its own labels, makes its token for Loreforge's group, and reads Docker's state
/// with a read-only root and no capabilities. Installing a module is left to the live check: the
/// service image alone is several GB.
fn module_manager_smoke() -> Result {
    const PROJECT: &str = "loreforge-modman-ci";
    /// Built by the step before (`docker build with Sourcebooks`).
    const LOREFORGE_IMAGE: &str = "loreforge:rag-ci";
    /// The tag the compose file's `loreforge` image takes for this check, with the `-rag` it adds.
    const SMOKE_TAG: &str = "modman-ci";
    let smoke_image = format!("ghcr.io/betterchipsai/loreforge:{SMOKE_TAG}-rag");
    let env_file = target_dir().join("compose-checks.env");
    fs::create_dir_all(target_dir())
        .and_then(|()| fs::write(&env_file, ""))
        .map_err(|err| format!("could not write {}: {err}", env_file.display()))?;
    let compose = || {
        let mut command = cmd("docker", &root());
        command.args(["compose", "--env-file"]).arg(&env_file).args([
            "--project-name",
            PROJECT,
            "--file",
            "docker-compose.yml",
        ]);
        for name in [
            "COMPOSE_FILE",
            "COMPOSE_PROFILES",
            "RAG_TOKEN",
            "RAG_PDF_DIR",
            "RAG_MODELS_DIR",
        ] {
            command.env_remove(name);
        }
        command
    };
    let exec = |args: &[&str]| output(compose().args(["exec", "-T", "module-manager"]).args(args));
    let checks = || -> Result {
        run(compose().args([
            "up",
            "--detach",
            "--build",
            "--wait",
            "--wait-timeout",
            "120",
            "module-manager",
        ]))?;
        let token = exec(&["stat", "-c", "%a %g", "/run/modman/token"])?;
        if token.trim() != format!("640 {TOKEN_GROUP}") {
            return Err(format!(
                "the token file is {}, not mode 640 for group {TOKEN_GROUP}",
                token.trim()
            ));
        }
        // Loreforge's own image, as compose runs it, must be able to read the file. The step
        // before built the image; compose names it by LOREFORGE_TAG.
        run(cmd("docker", &root()).args(["tag", LOREFORGE_IMAGE, &smoke_image]))?;
        let read = output(
            compose()
                .env("LOREFORGE_TAG", SMOKE_TAG)
                .env_remove("LOREFORGE_FEATURES")
                .args([
                    "run",
                    "--rm",
                    "--no-deps",
                    "-T",
                    "--entrypoint",
                    "cat",
                    "loreforge",
                ])
                .arg("/run/modman/token"),
        )
        .map_err(|err| format!("Loreforge can't read the module manager's token: {err}"))?;
        if read.trim().len() != 64 || !read.trim().bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Loreforge read something other than a token from /run/modman/token".to_owned());
        }
        let status: serde_json::Value = serde_json::from_str(&exec(&["loreforge-modman", "status"])?)
            .map_err(|err| format!("status printed no JSON: {err}"))?;
        if status["modules"][0]["key"] != "sourcebooks" || status["modules"][0]["state"] != "not_installed" {
            return Err(format!("unexpected status: {status}"));
        }
        let preflight: serde_json::Value =
            serde_json::from_str(&exec(&["loreforge-modman", "preflight", "sourcebooks"])?)
                .map_err(|err| format!("preflight printed no JSON: {err}"))?;
        if !preflight["dockerVersion"].is_string() || !preflight["freeBytes"].is_u64() {
            return Err(format!("unexpected preflight: {preflight}"));
        }
        // The Assistant is the second module: read only here too, and it needs no secret.
        if status["modules"][1]["key"] != "assistant" || status["modules"][1]["state"] != "not_installed" {
            return Err(format!("unexpected status of the assistant: {status}"));
        }
        let preflight: serde_json::Value =
            serde_json::from_str(&exec(&["loreforge-modman", "preflight", "assistant"])?)
                .map_err(|err| format!("preflight of the assistant printed no JSON: {err}"))?;
        if !preflight["dockerVersion"].is_string() || preflight["components"][0]["key"] != "ollama" {
            return Err(format!("unexpected preflight of the assistant: {preflight}"));
        }
        // It can keep a release on its own volume, with a read-only root and no capabilities:
        // a module being tried is kept there too.
        let entry = r#"{"format":1,"key":"smoke","kind":"service","version":"0.1.0","targets":["x86_64-linux-gnu","aarch64-linux-gnu"]}"#;
        run(compose()
            .args(["exec", "-T", "module-manager", "sh", "-c"])
            .arg(format!(
                "echo '{entry}' | loreforge-modman try --image smoke:none"
            )))?;
        let status: serde_json::Value =
            serde_json::from_str(&exec(&["loreforge-modman", "status", "smoke"])?)
                .map_err(|err| format!("status of the tried module printed no JSON: {err}"))?;
        if status["state"] != "not_installed" || status["listed"]["trial"] != true {
            return Err(format!("unexpected status of the tried module: {status}"));
        }
        exec(&["loreforge-modman", "try", "--remove", "smoke"])?;
        let release: serde_json::Value = serde_json::from_str(&exec(&["loreforge-modman", "release"])?)
            .map_err(|err| format!("release printed no JSON: {err}"))?;
        if !release["release"].is_null() {
            return Err(format!("a new manager has accepted a release: {release}"));
        }
        Ok(())
    };
    let result = checks();
    if result.is_err() {
        let _ = run(compose().args(["logs", "module-manager"]));
    }
    let down = run(compose().args(["down", "--volumes"]));
    // Removes only the extra tag: the image stays as loreforge:rag-ci.
    let _ = cmd("docker", &root())
        .args(["image", "rm", &smoke_image])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    result.and(down)
}

fn show_vars(vars: &[(&str, &str)]) -> String {
    let vars: Vec<String> = vars
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    vars.join(" ")
}

/// actionlint 1.7.12 (with shellcheck), pinned by digest like the workflows' actions: a new
/// release can't change what passes without a commit here.
const ACTIONLINT_IMAGE: &str =
    "rhysd/actionlint:1.7.12@sha256:b1934ee5f1c509618f2508e6eb47ee0d3520686341fec936f3b79331f9315667";

fn actionlint() -> Result {
    let mount = format!("{}:/repo", root().display());
    run(cmd("docker", &root()).args([
        "run",
        "--rm",
        "--volume",
        &mount,
        "--workdir",
        "/repo",
        ACTIONLINT_IMAGE,
        "-color",
    ]))
}

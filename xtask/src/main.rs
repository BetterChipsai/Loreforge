//! Project automation, runnable on Windows and Linux alike:
//!
//! ```text
//! cargo xtask openapi            regenerate web/src/api/openapi.json and schema.gen.ts
//! cargo xtask sqlx-prepare       regenerate .sqlx offline query data (needs sqlx-cli)
//! cargo xtask ci [--quick]       the full definition of done (--quick skips e2e, Docker, actionlint)
//! cargo xtask e2e                build the SPA and an e2e server binary, then run Playwright
//! ```

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

type Result<T = ()> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|arg| arg == name);
    let result = match args.first().map(String::as_str) {
        Some("openapi") => openapi(Mode::Write),
        Some("sqlx-prepare") => sqlx_prepare(Mode::Write),
        Some("ci") => ci(flag("--quick")),
        Some("e2e") => web_build().and_then(|()| e2e()),
        _ => {
            eprintln!("usage: cargo xtask <openapi | sqlx-prepare | ci [--quick] | e2e>");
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Write,
    Check,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the workspace")
        .to_path_buf()
}

fn web() -> PathBuf {
    root().join("web")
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

fn openapi(mode: Mode) -> Result {
    let spec = output(offline(cargo()).args([
        "run",
        "--quiet",
        "-p",
        "loreforge-server",
        "--bin",
        "loreforge",
        "--",
        "openapi",
    ]))?;
    let spec = normalize_newlines(&spec);

    let out_dir = match mode {
        Mode::Write => web(),
        Mode::Check => {
            let dir = root().join("target").join("xtask").join("openapi-check");
            fs::create_dir_all(dir.join("src/api")).map_err(|e| e.to_string())?;
            dir
        }
    };
    let json_path = out_dir.join(OPENAPI_JSON);
    let ts_path = out_dir.join(SCHEMA_TS);
    fs::write(&json_path, &spec).map_err(|e| format!("writing {}: {e}", json_path.display()))?;
    run(cmd("npx", &web())
        .arg("openapi-typescript")
        .arg(&json_path)
        .arg("-o")
        .arg(&ts_path))?;

    if mode == Mode::Check {
        for relative in [OPENAPI_JSON, SCHEMA_TS] {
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

fn e2e() -> Result {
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
    let binary = root().join("target").join("e2e").join(if cfg!(windows) {
        "loreforge.exe"
    } else {
        "loreforge"
    });
    run(cmd("npx", &web()).args(["playwright", "install", "chromium"]))?;
    run(cmd("npx", &web())
        .args(["playwright", "test"])
        .env("LOREFORGE_BIN", &binary))
}

// ---------------------------------------------------------------------------------------------
// ci

type Step = (&'static str, Box<dyn Fn() -> Result>);

fn ci(quick: bool) -> Result {
    let mut steps: Vec<Step> = vec![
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
        (
            "npm audit",
            Box::new(|| run(cmd("npm", &web()).args(["audit", "--audit-level=high"]))),
        ),
    ];
    if !quick {
        steps.push(("end-to-end tests", Box::new(e2e)));
        steps.push((
            "docker build",
            Box::new(|| run(cmd("docker", &root()).args(["build", "--tag", "loreforge:ci", "."]))),
        ));
        steps.push(("actionlint", Box::new(actionlint)));
    }

    let started = Instant::now();
    let total = steps.len();
    for (index, (name, step)) in steps.iter().enumerate() {
        println!("\n=== [{}/{total}] {name} ===", index + 1);
        let step_started = Instant::now();
        step().map_err(|err| format!("{name}: {err}"))?;
        println!("--- {name}: ok ({:.1}s)", step_started.elapsed().as_secs_f32());
    }
    println!(
        "\nAll {total} checks passed in {:.0}s{}.",
        started.elapsed().as_secs_f32(),
        if quick {
            " (quick: skipped e2e, Docker and actionlint)"
        } else {
            ""
        }
    );
    Ok(())
}

fn actionlint() -> Result {
    let mount = format!("{}:/repo", root().display());
    run(cmd("docker", &root()).args([
        "run",
        "--rm",
        "--volume",
        &mount,
        "--workdir",
        "/repo",
        "rhysd/actionlint:latest",
        "-color",
    ]))
}

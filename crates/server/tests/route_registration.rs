//! INV-2 guard rails that clippy cannot express. Every `/api` route must be registered with
//! `api_routes!` (which type-checks the handler's reply), and the clippy bans on raw routing and
//! response types may only be lifted inside the HTTP plumbing.

use std::fs;
use std::path::{Path, PathBuf};

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("readable source directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn server_sources() -> Vec<(String, String)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_sources(&src, &mut files);
    assert!(!files.is_empty(), "no sources found under {}", src.display());
    files
        .into_iter()
        .map(|path| {
            let relative = path
                .strip_prefix(&src)
                .expect("under src")
                .to_string_lossy()
                .replace('\\', "/");
            let text = fs::read_to_string(&path).expect("readable source file");
            (relative, text)
        })
        .collect()
}

#[test]
fn routes_are_registered_only_through_api_routes() {
    let mut offenders = Vec::new();
    for (file, text) in server_sources() {
        if file == "http/routing.rs" {
            continue;
        }
        for (index, line) in text.lines().enumerate() {
            let bare = line.replace("api_routes!(", "");
            if bare.contains("routes!(") {
                offenders.push(format!("{file}:{}: {}", index + 1, line.trim()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "register routes with api_routes!, not utoipa_axum::routes! directly:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn clippy_bans_are_only_lifted_in_http_plumbing() {
    let mut offenders = Vec::new();
    for (file, text) in server_sources() {
        if file.starts_with("http/") || file == "app.rs" {
            continue;
        }
        for (index, line) in text.lines().enumerate() {
            if line.contains("allow(clippy::disallowed_") {
                offenders.push(format!("{file}:{}: {}", index + 1, line.trim()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "clippy's INV-2 bans may only be lifted in src/http or src/app.rs:\n{}",
        offenders.join("\n")
    );
}

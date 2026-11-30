//! INV-2 guard rails that clippy cannot express. Every `/api` route must be registered with
//! `api_routes!` (which type-checks the handler's reply), and the clippy bans on raw routing and
//! response types may only be lifted inside the HTTP plumbing. The ban on reqwest's constructors
//! is lifted once, in `net.rs`, the one place HTTP clients are built.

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

/// Lint names that lift the clippy.toml bans: the lints themselves, and the groups that hold them
/// (`disallowed_*` is in `clippy::style`, which is in `clippy::all`).
fn lifts_a_ban(line: &str) -> bool {
    line.match_indices("clippy::").any(|(at, prefix)| {
        let name: String = line[at + prefix.len()..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        name.starts_with("disallowed_") || name == "style" || name == "all"
    })
}

#[test]
fn clippy_bans_are_only_lifted_in_http_plumbing() {
    let mut offenders = Vec::new();
    for (file, text) in server_sources() {
        if file.starts_with("http/") || file == "app.rs" {
            continue;
        }
        // Any mention, so `allow`, `expect`, `cfg_attr` and attributes over several lines count.
        let lifts: Vec<String> = text
            .lines()
            .enumerate()
            .filter(|(_, line)| lifts_a_ban(line))
            .map(|(index, line)| format!("{file}:{}: {}", index + 1, line.trim()))
            .collect();
        // net.rs: the one `reqwest::Client::builder()`.
        let sanctioned = file == "net.rs"
            && matches!(lifts.as_slice(), [only] if only.ends_with("#[allow(clippy::disallowed_methods)]"));
        if !sanctioned {
            offenders.extend(lifts);
        }
    }
    assert!(
        offenders.is_empty(),
        "clippy's INV-2 bans may only be lifted in src/http or src/app.rs, and the reqwest ban once in src/net.rs:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_lift_check_sees_every_way_to_lift_a_ban() {
    for lifted in [
        "#[allow(clippy::disallowed_methods)]",
        "#[expect(clippy::disallowed_types)]",
        "#[allow(dead_code, clippy::disallowed_methods)]",
        "#![allow(clippy::style)]",
        "#[cfg_attr(test, allow(clippy::all))]",
        "    clippy::disallowed_methods,",
    ] {
        assert!(lifts_a_ban(lifted), "{lifted}");
    }
    for other in [
        "#[allow(clippy::allow_attributes)]",
        "#[allow(clippy::unwrap_used)]",
    ] {
        assert!(!lifts_a_ban(other), "{other}");
    }
}

/// clippy.toml can't name reqwest's `Default` impls, which build a client without
/// `net::client_builder()` (it panics in `build()`): no source may call them.
#[test]
fn no_http_client_is_built_from_its_default() {
    let mut offenders = Vec::new();
    for (file, text) in server_sources() {
        for (index, line) in text.lines().enumerate() {
            let defaulted = ["Client::default()", "ClientBuilder::default()"]
                .iter()
                .any(|call| line.contains(call));
            if defaulted || line.contains("<reqwest::Client") {
                offenders.push(format!("{file}:{}: {}", index + 1, line.trim()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "build HTTP clients with net::client_builder():\n{}",
        offenders.join("\n")
    );
}

//! SPEC §2: `crates/domain` must not depend on axum, sqlx or tokio.
//! This test inspects the resolved dependency graph so a violation fails `cargo test` locally,
//! independent of the cargo-deny run in CI (crates/domain/deny.toml keeps the same list).

const BANNED: &[&str] = &[
    // HTTP
    "axum",
    "axum-core",
    "hyper",
    "hyper-util",
    "tower",
    "tower-http",
    // Databases
    "sqlx",
    "sqlx-core",
    "rusqlite",
    "libsqlite3-sys",
    // Async runtimes and I/O reactors
    "tokio",
    "mio",
    "async-std",
    "smol",
];

#[test]
fn domain_has_no_io_dependencies() {
    let output = std::process::Command::new(env!("CARGO"))
        .args([
            "tree",
            "--package",
            env!("CARGO_PKG_NAME"),
            "--all-features",
            "--edges",
            "normal,build",
            "--target",
            "all",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("failed to run cargo tree");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("cargo tree output is UTF-8");
    let names: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();

    // Guard against a vacuous pass (e.g. an empty or reformatted tree).
    assert!(
        names.contains(&env!("CARGO_PKG_NAME")),
        "cargo tree output did not list the domain crate:\n{stdout}"
    );
    assert!(
        names.contains(&"serde"),
        "cargo tree output did not list serde:\n{stdout}"
    );

    let offenders: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| BANNED.contains(name))
        .collect();
    assert!(
        offenders.is_empty(),
        "loreforge-domain depends on forbidden crates: {offenders:?}"
    );
}

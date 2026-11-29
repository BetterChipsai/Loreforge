//! The `healthcheck` subcommand backs the container HEALTHCHECK (ADR-033). It reads only
//! `BIND_ADDR`: after an in-app update the image binary probes a newer server, whose environment
//! may hold values that only the newer version accepts.

#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::process::{Command, Output};

use common::TestApp;
use loreforge_server::commands::healthcheck;
use loreforge_server::config::{Config, bind_addr_from_lookup};
use tokio::net::TcpListener;

/// Settings this version refuses, as if a newer version had accepted them.
const NEWER_SETTINGS: &[(&str, &str)] = &[
    ("MAX_UPLOAD_MB", "lots"),
    ("PUBLIC_URL", "not a url"),
    ("LOG_FORMAT", "something-new"),
];

async fn running_server(app: &TestApp) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app.router.clone();
    tokio::spawn(async move { axum::serve(listener, router).await });
    addr
}

/// A port that is (almost certainly) closed: bound and dropped.
async fn closed_port() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
}

/// Runs `loreforge healthcheck` as the container does, with `BIND_ADDR` and the settings given.
async fn probe(bind_addr: &str, settings: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_loreforge"));
    command.arg("healthcheck").env("BIND_ADDR", bind_addr);
    for (key, value) in settings {
        command.env(key, value);
    }
    tokio::task::spawn_blocking(move || command.output())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn healthcheck_passes_against_a_running_server() {
    let app = TestApp::new().await;
    let addr = running_server(&app).await;
    assert!(healthcheck(addr).await);
}

#[tokio::test]
async fn healthcheck_fails_when_nothing_listens() {
    assert!(!healthcheck(closed_port().await).await);
}

#[test]
fn an_invalid_max_upload_mb_leaves_the_healthcheck_address_alone() {
    let lookup = |key: &str| match key {
        "BIND_ADDR" => Some("0.0.0.0:9000".to_owned()),
        "MAX_UPLOAD_MB" => Some("lots".to_owned()),
        _ => None,
    };
    assert_eq!(Config::from_lookup(lookup).unwrap_err().var, "MAX_UPLOAD_MB");
    assert_eq!(
        bind_addr_from_lookup(lookup).unwrap(),
        "0.0.0.0:9000".parse::<SocketAddr>().unwrap()
    );
}

#[tokio::test]
async fn the_healthcheck_command_ignores_settings_it_does_not_need() {
    let app = TestApp::new().await;
    let addr = running_server(&app).await;

    let healthy = probe(&addr.to_string(), NEWER_SETTINGS).await;
    assert_eq!(healthy.status.code(), Some(0), "{healthy:?}");
    assert!(
        healthy.stdout.is_empty() && healthy.stderr.is_empty(),
        "{healthy:?}"
    );

    let down = probe(&closed_port().await.to_string(), NEWER_SETTINGS).await;
    assert_eq!(down.status.code(), Some(1), "{down:?}");
}

#[tokio::test]
async fn an_invalid_bind_addr_is_a_configuration_error() {
    let output = probe("8080", &[]).await;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "configuration error: BIND_ADDR: expected an address like 0.0.0.0:8080, got \"8080\"\n"
    );
}

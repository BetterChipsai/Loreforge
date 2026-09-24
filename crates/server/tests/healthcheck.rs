//! The `healthcheck` subcommand backs the container HEALTHCHECK (ADR-033).

#![allow(clippy::unwrap_used)]

mod common;

use common::TestApp;
use loreforge_server::commands::healthcheck;
use loreforge_server::config::Config;
use tokio::net::TcpListener;

fn config_for(addr: &str) -> Config {
    let addr = addr.to_owned();
    Config::from_lookup(move |key| (key == "BIND_ADDR").then(|| addr.clone())).unwrap()
}

#[tokio::test]
async fn healthcheck_passes_against_a_running_server() {
    let app = TestApp::new().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app.router.clone();
    tokio::spawn(async move { axum::serve(listener, router).await });

    assert!(healthcheck(&config_for(&addr.to_string())).await);
}

#[tokio::test]
async fn healthcheck_fails_when_nothing_listens() {
    // Bind and drop to find a port that is (almost certainly) closed.
    let port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert!(!healthcheck(&config_for(&format!("127.0.0.1:{port}"))).await);
}

//! A base build (no `rag` feature) has no module manager client: the Assistant's install routes
//! are not there, not even for a DM (ADR-155).

#![cfg(not(feature = "rag"))]
#![allow(clippy::unwrap_used, clippy::disallowed_methods)]

mod common;

use axum::http::{Method, StatusCode};
use common::TestApp;
use loreforge_server::openapi;

#[tokio::test]
async fn base_build_has_no_installer_routes() {
    let app = TestApp::new().await;
    let dm = app.setup_dm("gamemaster").await;
    for (method, path) in [
        (Method::GET, "installer"),
        (Method::GET, "install-check"),
        (Method::POST, "install"),
        (Method::POST, "uninstall"),
    ] {
        let response = app
            .call(
                method,
                &format!("/api/v1/admin/modules/assistant/{path}"),
                Some(&dm.cookie),
                None,
            )
            .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let document = serde_json::to_string(&openapi::document()).unwrap();
    for id in [
        "installAssistant",
        "uninstallAssistant",
        "getAssistantInstaller",
        "getAssistantInstallCheck",
    ] {
        assert!(!document.contains(id), "{id}");
    }
    assert!(document.contains("getAssistantModule"));
}

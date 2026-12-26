//! A base build (no `rag` feature) has no Sourcebooks: no `/api/v1/rag` route and no Sourcebooks
//! operation in the OpenAPI document. The Assistant's installer is in every build (ADR-158): its
//! four operations exist, and without a module manager they answer 503 `unavailable`.

#![cfg(not(feature = "rag"))]
#![allow(clippy::unwrap_used, clippy::disallowed_methods)]

mod common;

use axum::http::{Method, StatusCode};
use common::{TestApp, assert_error};
use loreforge_server::openapi;

const ASSISTANT: &str = "/api/v1/admin/modules/assistant";

#[tokio::test]
async fn base_build_has_no_sourcebooks_routes_or_operations() {
    let app = TestApp::new().await;
    let dm = app.setup_dm("gamemaster").await;
    for (method, path) in [
        (Method::GET, "/api/v1/rag/status"),
        (Method::GET, "/api/v1/rag/lookup?q=ash"),
        (Method::GET, "/api/v1/admin/modules/sourcebooks"),
        // The routes for the modules a release lists take any key; Sourcebooks isn't one of them.
        (Method::GET, "/api/v1/admin/modules/sourcebooks/installer"),
        (Method::POST, "/api/v1/admin/modules/sourcebooks/install-check"),
        (Method::POST, "/api/v1/admin/modules/sourcebooks/install"),
        (Method::POST, "/api/v1/admin/modules/sourcebooks/uninstall"),
    ] {
        let body = path
            .ends_with("/uninstall")
            .then(|| serde_json::json!({"deleteLibrary": false, "deleteModels": false}));
        let response = app.call(method, path, Some(&dm.cookie), body).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let document = openapi::document();
    let text = serde_json::to_string(&document).unwrap();
    for id in [
        "getRagModule",
        "setRagModule",
        "getRagInstallCheck",
        "installRagModule",
        "uninstallRagModule",
        "getRagStatus",
        "lookupRag",
    ] {
        assert!(!text.contains(id), "{id}");
    }
    assert!(!text.contains("/api/v1/rag/"));
    assert!(!text.contains("/modules/sourcebooks"));
    assert!(text.contains("getAssistantModule"));
}

#[tokio::test]
async fn base_build_has_the_assistant_installer_and_answers_unavailable_without_a_manager() {
    let app = TestApp::new().await;
    let dm = app.setup_dm("gamemaster").await;
    for (method, path) in [
        (Method::GET, "installer"),
        (Method::GET, "install-check"),
        (Method::POST, "install"),
        (Method::POST, "uninstall"),
    ] {
        let body = (method == Method::POST && path == "uninstall")
            .then(|| serde_json::json!({"deleteModels": false}));
        let response = app
            .call(method, &format!("{ASSISTANT}/{path}"), Some(&dm.cookie), body)
            .await;
        assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    }
    let text = serde_json::to_string(&openapi::document()).unwrap();
    for id in [
        "installAssistant",
        "uninstallAssistant",
        "getAssistantInstaller",
        "getAssistantInstallCheck",
        "ModuleInstallerView",
        "ModulePreflightView",
    ] {
        assert!(text.contains(id), "{id}");
    }
}

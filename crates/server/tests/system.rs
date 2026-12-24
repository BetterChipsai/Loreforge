//! M1: health, error shape, OpenAPI document, SPA serving and baseline security headers.

#![allow(clippy::unwrap_used)]

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{TestApp, body_bytes, body_json, header};

#[tokio::test]
async fn health_reports_ok_with_cache_headers() {
    let app = TestApp::new().await;
    let response = app.get("/api/v1/health").await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "content-type"), Some("application/json"));
    assert_eq!(header(&response, "cache-control"), Some("private, no-cache"));
    assert_eq!(header(&response, "vary"), Some("Cookie, X-View-As"));
    assert!(header(&response, "etag").unwrap().starts_with("W/\""));
    assert!(header(&response, "x-request-id").is_some());

    let body = body_json(response).await;
    assert_eq!(body["status"], "ok");
    assert_eq!(
        body["product"],
        loreforge_domain::brand::brand().product_name.as_str()
    );
    assert!(body["version"].is_string());
}

#[tokio::test]
async fn matching_if_none_match_returns_304() {
    let app = TestApp::new().await;
    let first = app.get("/api/v1/health").await;
    let etag = header(&first, "etag").unwrap().to_owned();

    let second = app
        .send(
            Request::get("/api/v1/health")
                .header("if-none-match", &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(second.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(header(&second, "etag"), Some(etag.as_str()));
    assert!(body_bytes(second).await.is_empty());

    let stale = app
        .send(
            Request::get("/api/v1/health")
                .header("if-none-match", "W/\"stale\"")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(stale.status(), StatusCode::OK);
}

#[tokio::test]
async fn unknown_api_paths_return_the_json_error_shape() {
    let app = TestApp::new().await;
    for uri in ["/api/v1/nope", "/api/nope", "/api", "/api/", "/api/v2/health"] {
        let response = app.get(uri).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(header(&response, "cache-control"), Some("no-store"));
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "not_found", "{uri}");
        assert!(body["error"]["message"].is_string());
    }
}

#[tokio::test]
async fn wrong_method_returns_json_405() {
    let app = TestApp::new().await;
    // Same-origin, as a browser would send it (a cross-origin DELETE is a CSRF 403 first).
    let response = app.call(Method::DELETE, "/api/v1/health", None, None).await;
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body_json(response).await["error"]["code"], "method_not_allowed");
}

#[tokio::test]
async fn openapi_document_lists_the_health_operation() {
    let app = TestApp::new().await;
    let response = app.get("/api/v1/openapi.json").await;
    assert_eq!(response.status(), StatusCode::OK);
    let doc = body_json(response).await;
    assert!(doc["openapi"].as_str().unwrap().starts_with("3.1"));
    assert_eq!(
        doc["info"]["title"],
        format!("{} API", loreforge_domain::brand::brand().product_name)
    );
    assert_eq!(doc["paths"]["/api/v1/health"]["get"]["operationId"], "getHealth");
}

#[tokio::test]
async fn spa_index_carries_a_fresh_csp_nonce() {
    let app = TestApp::new().await;
    let mut nonces = Vec::new();
    for uri in ["/", "/some/client/route"] {
        let response = app.get(uri).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        assert_eq!(
            header(&response, "content-type"),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(header(&response, "cache-control"), Some("no-store"));
        let csp = header(&response, "content-security-policy").unwrap().to_owned();
        assert!(csp.contains("script-src 'self';"), "{csp}");
        assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
        let nonce = csp
            .split("'nonce-")
            .nth(1)
            .and_then(|rest| rest.split('\'').next())
            .unwrap()
            .to_owned();
        let html = String::from_utf8(body_bytes(response).await).unwrap();
        assert!(html.contains(&nonce), "the document must embed its nonce");
        assert!(!html.contains("__LOREFORGE_NONCE__"));
        nonces.push(nonce);
    }
    assert_ne!(nonces[0], nonces[1], "nonces are single-use");
}

#[tokio::test]
async fn the_app_s_page_names_the_version_that_served_it() {
    let app = TestApp::new().await;
    let version = loreforge_server::version::current();
    for uri in ["/", "/index.html", "/p/some-page"] {
        let response = app.get(uri).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        let html = String::from_utf8(body_bytes(response).await).unwrap();
        let tag = format!("<meta name=\"loreforge-version\" content=\"{version}\">\n</head>");
        assert_eq!(html.matches(&tag).count(), 1, "{uri}: {html}");
        assert_eq!(html.matches("loreforge-version").count(), 1, "{uri}");
    }
}

#[tokio::test]
async fn every_response_names_the_version_that_answered_it() {
    // The app's open pages compare it with the version they were loaded from (ADR-141): API JSON,
    // the app's HTML, static files, a 304, and errors of both.
    let app = TestApp::new().await;
    let version = loreforge_server::version::current();
    for uri in [
        "/api/v1/health",
        "/",
        "/p/some-page",
        // A static file of the web build (a 404 without one).
        "/favicon.svg",
        "/api/v1/no-such-thing",
        "/assets/missing.js",
        "/api/v1/universes",
    ] {
        let response = app.get(uri).await;
        assert_eq!(
            header(&response, "x-loreforge-version"),
            Some(version),
            "{uri} ({})",
            response.status()
        );
    }
    let response = app.call(Method::DELETE, "/api/v1/health", None, None).await;
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(header(&response, "x-loreforge-version"), Some(version));

    let etag = header(&app.get("/api/v1/health").await, "etag")
        .unwrap()
        .to_owned();
    let not_modified = app
        .send(
            Request::get("/api/v1/health")
                .header("if-none-match", &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(header(&not_modified, "x-loreforge-version"), Some(version));
}

#[tokio::test]
async fn missing_static_files_are_404_not_the_spa() {
    let app = TestApp::new().await;
    for uri in ["/assets/does-not-exist.js", "/favicon-missing.svg"] {
        let response = app.get(uri).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }
    // Client routes may contain dots (e.g. slugs); they still get the SPA.
    let response = app.get("/p/0199/mr.-smith").await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn unsafe_paths_never_reach_the_filesystem() {
    let app = TestApp::new().await;
    // Raw backslashes and colons are accepted by the HTTP parser, so the handler must reject them.
    for raw in [
        "/\\\\attacker\\share\\x",
        "/C:/Windows/win.ini",
        "/a//b",
        "/assets/../x",
    ] {
        let response = app.send(Request::get(raw).body(Body::empty()).unwrap()).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{raw}");
    }
}

#[tokio::test]
async fn non_get_on_the_spa_is_405_with_allow() {
    let app = TestApp::new().await;
    let response = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/some/page")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(header(&response, "allow"), Some("GET, HEAD"));
}

#[tokio::test]
async fn security_headers_are_present() {
    // SPEC §11 headers on every kind of response: API JSON, the app's HTML, and errors of both.
    let app = TestApp::new().await;
    for uri in [
        "/api/v1/health",
        "/",
        "/p/some-page",
        "/api/v1/no-such-thing",
        "/assets/missing.js",
    ] {
        let response = app.get(uri).await;
        assert_eq!(
            header(&response, "x-content-type-options"),
            Some("nosniff"),
            "{uri}"
        );
        assert_eq!(header(&response, "x-frame-options"), Some("DENY"), "{uri}");
        assert_eq!(
            header(&response, "referrer-policy"),
            Some("strict-origin-when-cross-origin"),
            "{uri}"
        );
        assert_eq!(
            header(&response, "permissions-policy"),
            Some("camera=(), microphone=(), geolocation=(), payment=(), usb=()"),
            "{uri}"
        );
        assert_eq!(
            header(&response, "cross-origin-opener-policy"),
            Some("same-origin"),
            "{uri}"
        );
        assert_eq!(
            header(&response, "cross-origin-resource-policy"),
            Some("same-origin"),
            "{uri}"
        );
        let csp = header(&response, "content-security-policy").unwrap();
        assert!(csp.contains("frame-ancestors 'none'"), "{uri}: {csp}");
        assert!(csp.contains("base-uri 'none'"), "{uri}: {csp}");
        if header(&response, "content-type").is_some_and(|kind| kind.starts_with("text/html")) {
            assert!(csp.contains("script-src 'self'"), "{uri}: {csp}");
        } else {
            assert!(csp.contains("default-src 'none'"), "{uri}: {csp}");
        }
        // HSTS only means something over TLS.
        assert!(header(&response, "strict-transport-security").is_none(), "{uri}");
    }

    let tls = TestApp::with_env(&[("PUBLIC_URL", "https://wiki.example.com")]).await;
    for uri in ["/api/v1/health", "/"] {
        let response = tls.get(uri).await;
        assert_eq!(
            header(&response, "strict-transport-security"),
            Some("max-age=31536000"),
            "{uri}"
        );
    }
}

/// A `dev-tools` build reports `LOREFORGE_DEV_VERSION` in the health endpoint and in `--version`,
/// so a test can stand it in for a newer release, and ignores a value that isn't a version.
#[cfg(feature = "dev-tools")]
#[test]
fn a_development_build_reports_the_version_it_is_given() {
    use common::process::{Server, get, loreforge, serve_command};

    let dir = tempfile::tempdir().unwrap();
    let mut command = serve_command(dir.path());
    command.env("LOREFORGE_DEV_VERSION", "9.9.9");
    let server = Server::start_with(command);
    let (status, body) = get(server.addr, "/api/v1/health");
    assert_eq!(status, "HTTP/1.1 200 OK", "{body}");
    let health: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(health["version"], "9.9.9");
    drop(server);

    let version = |value: &str| {
        let output = loreforge(dir.path())
            .arg("--version")
            .env("LOREFORGE_DEV_VERSION", value)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(version("9.9.9").trim_end().ends_with(" 9.9.9"));
    for ignored in ["v9.9.9", "9.9", "09.9.9"] {
        let reported = version(ignored);
        assert!(
            reported
                .trim_end()
                .ends_with(&format!(" {}", env!("CARGO_PKG_VERSION"))),
            "{ignored}: {reported}"
        );
    }
}

/// A `dev-tools` build also trusts the release key in `LOREFORGE_DEV_UPDATE_KEY`, says so once
/// logging is up, and ignores a value that isn't a minisign public key. A release build never
/// reads the variable.
#[test]
fn only_a_development_build_reads_the_development_release_key() {
    use common::process::loreforge;

    // minisign's example key, and the ID minisign prints for it.
    const KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    let dir = tempfile::tempdir().unwrap();
    let log = |value: &str| {
        let output = loreforge(dir.path())
            .arg("migrate")
            .env("LOREFORGE_DEV_UPDATE_KEY", value)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let (valid, invalid) = (log(KEY), log("not a key"));
    if cfg!(feature = "dev-tools") {
        assert!(
            valid.contains("trusting a development release key") && valid.contains("E7620F1842B4E81F"),
            "{valid}"
        );
        assert!(
            invalid.contains("LOREFORGE_DEV_UPDATE_KEY is not a minisign public key; ignoring it"),
            "{invalid}"
        );
    } else {
        for log in [valid, invalid] {
            assert!(
                !log.contains("LOREFORGE_DEV_UPDATE_KEY") && !log.contains("release key"),
                "{log}"
            );
        }
    }
}

/// A `dev-tools` build checks for updates at the server `LOREFORGE_DEV_UPDATE_SOURCE` names, and
/// says so; given something else, it checks nowhere. A release build never reads the variable.
#[test]
fn only_a_development_build_reads_the_development_update_source() {
    use common::process::{Server, serve_command};

    for (value, says) in [
        (
            "http://127.0.0.1:1",
            "checking for updates at a development source, not GitHub (LOREFORGE_DEV_UPDATE_SOURCE)",
        ),
        (
            "not an address",
            "LOREFORGE_DEV_UPDATE_SOURCE can't be used, so update checks reach nothing",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut command = serve_command(dir.path());
        command.env("LOREFORGE_DEV_UPDATE_SOURCE", value);
        let mut server = Server::start_with(command);
        let log = server.log();
        if cfg!(feature = "dev-tools") {
            assert!(log.contains(says), "{log}");
        } else {
            assert!(
                !log.contains("LOREFORGE_DEV_UPDATE_SOURCE") && !log.contains("development source"),
                "{log}"
            );
        }
    }
}

/// A release build trusts no key from the environment: an update installed and signed with the key
/// in `LOREFORGE_DEV_UPDATE_KEY` is never started, and the launcher says why: the release is not
/// signed by a trusted key, or, while `TRUSTED_KEYS` is empty, no release key is configured. A
/// `dev-tools` build would start it.
#[cfg(all(unix, not(feature = "dev-tools")))]
#[test]
fn a_release_build_never_starts_an_update_signed_with_a_key_from_the_environment() {
    use std::os::unix::fs::PermissionsExt;

    use common::process::loreforge;
    use loreforge_server::update::keys::TrustRoots;
    use loreforge_server::update::launch_state::{self, LaunchState};
    use loreforge_server::update::layout::{Layout, ReleaseVersion};
    use loreforge_server::update::manifest::ManifestError;
    use loreforge_server::version::{RUNTIME, TARGET, VARIANT};
    use sha2::{Digest, Sha256};

    // The Sourcebooks contract this build speaks; the base build doesn't check it.
    #[cfg(feature = "rag")]
    const SOURCEBOOKS_CONTRACT: u32 = loreforge_server::rag::CONTRACT_VERSION;
    #[cfg(not(feature = "rag"))]
    const SOURCEBOOKS_CONTRACT: u32 = 1;

    let Some(target) = TARGET else {
        return;
    };
    let key = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let data = tempfile::tempdir().unwrap();
    let layout = Layout::new(data.path());
    let version = ReleaseVersion::parse("9.9.9").unwrap();
    std::fs::create_dir_all(layout.version_dir(&version)).unwrap();
    let script = b"#!/bin/sh\necho STARTED-THE-UNTRUSTED-UPDATE\n";
    std::fs::write(layout.binary(&version), script).unwrap();
    std::fs::set_permissions(layout.binary(&version), std::fs::Permissions::from_mode(0o755)).unwrap();
    let digest: String = Sha256::digest(script)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let manifest = serde_json::to_vec(&serde_json::json!({
        "format": "loreforge-release", "formatVersion": 1, "product": "Loreforge",
        "version": "9.9.9", "tag": "v9.9.9", "publishedAt": 1, "notes": "",
        "runtime": RUNTIME, "requiresLauncher": 1, "sourcebooksContract": SOURCEBOOKS_CONTRACT,
        "imageRequired": { "base": null, "rag": null },
        "assets": [{
            "target": target, "variant": VARIANT, "file": "loreforge.gz", "size": 1,
            "sha256": "00".repeat(32), "binarySize": script.len(), "binarySha256": digest,
        }],
        "keyEndorsements": [],
    }))
    .unwrap();
    let signature = minisign::sign(
        Some(&key.pk),
        &key.sk,
        manifest.as_slice(),
        Some("loreforge-release 9.9.9"),
        None,
    )
    .unwrap();
    std::fs::write(layout.release(&version), &manifest).unwrap();
    std::fs::write(layout.signature(&version), signature.to_string()).unwrap();
    launch_state::write(
        &layout,
        &LaunchState {
            active: Some(version),
            ..LaunchState::default()
        },
    )
    .unwrap();

    let output = loreforge(data.path())
        .arg("--version")
        .env("LOREFORGE_DEV_UPDATE_KEY", key.pk.to_base64())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stdout.contains("STARTED-THE-UNTRUSTED-UPDATE"), "{stdout}");
    assert!(stdout.trim_end().ends_with(env!("CARGO_PKG_VERSION")), "{stdout}");
    // The throwaway key is never one of the compiled-in keys, so the refusal names the keys this
    // build has: none yet, or the owner's release key (ADR-140).
    let refusal = if TrustRoots::embedded().is_empty() {
        ManifestError::NoReleaseKey
    } else {
        ManifestError::UntrustedKey
    };
    assert!(stderr.contains(&refusal.to_string()), "{stderr}");
}

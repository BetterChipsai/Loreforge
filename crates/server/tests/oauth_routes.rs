//! The OAuth routes that are not part of `/api` (ADR-151) are registered by hand in
//! `http/oauth.rs`, like `/mcp`. This pins them: what each answers while OAuth is on and off,
//! which carry CORS, and that no other file registers a route outside the API macro.

#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::mcp::enable;
use common::{World, header};
use serde_json::json;

/// (path, methods the route allows, whether it carries CORS)
const ROUTES: &[(&str, &[&str], bool)] = &[
    (
        "/.well-known/oauth-protected-resource",
        &["GET", "HEAD", "OPTIONS"],
        true,
    ),
    (
        "/.well-known/oauth-protected-resource/mcp",
        &["GET", "HEAD", "OPTIONS"],
        true,
    ),
    (
        "/.well-known/oauth-authorization-server",
        &["GET", "HEAD", "OPTIONS"],
        true,
    ),
    (
        "/.well-known/oauth-authorization-server/mcp",
        &["GET", "HEAD", "OPTIONS"],
        true,
    ),
    ("/oauth/register", &["POST", "OPTIONS"], true),
    ("/oauth/token", &["POST", "OPTIONS"], true),
    ("/oauth/revoke", &["POST", "OPTIONS"], true),
];

async fn send(app: &common::TestApp, method: &str, path: &str) -> axum::http::Response<Body> {
    app.send(
        Request::builder()
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap(),
    )
    .await
}

#[tokio::test]
async fn every_route_answers_as_the_table_says_with_oauth_on_and_off() {
    let off = World::new().await;
    let on = World::new().await;
    enable(&on).await;
    for (path, methods, cors) in ROUTES {
        for method in ["GET", "HEAD", "POST", "PUT", "DELETE", "OPTIONS"] {
            // Off: the API's own 404, whatever the method.
            let response = send(&off.app, method, path).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "off {method} {path}");
            assert!(response.headers().get("access-control-allow-origin").is_none());
            // On.
            let response = send(&on.app, method, path).await;
            if methods.contains(&method) {
                assert_ne!(
                    response.status(),
                    StatusCode::METHOD_NOT_ALLOWED,
                    "{method} {path}"
                );
                assert_ne!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
            } else {
                assert_eq!(
                    response.status(),
                    StatusCode::METHOD_NOT_ALLOWED,
                    "{method} {path}"
                );
                assert!(header(&response, "allow").is_some(), "{method} {path}");
            }
            assert_eq!(
                header(&response, "access-control-allow-origin").is_some(),
                *cors && methods.contains(&method)
                    || *cors && response.status() == StatusCode::METHOD_NOT_ALLOWED,
                "{method} {path}"
            );
            assert!(
                response
                    .headers()
                    .get("access-control-allow-credentials")
                    .is_none()
            );
        }
    }
}

#[tokio::test]
async fn the_authorize_page_is_the_spa_with_the_opener_kept_and_no_referrer() {
    let w = World::new().await;
    enable(&w).await;
    let page = w.app.get("/oauth/authorize?client_id=x").await;
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(header(&page, "cross-origin-opener-policy"), Some("unsafe-none"));
    assert_eq!(header(&page, "referrer-policy"), Some("no-referrer"));
    assert_eq!(header(&page, "x-frame-options"), Some("DENY"));
    let csp = header(&page, "content-security-policy").unwrap();
    assert!(
        csp.contains("frame-ancestors 'none'") && csp.contains("form-action 'self'"),
        "{csp}"
    );
    assert!(header(&page, "access-control-allow-origin").is_none());
    // A POST to it is the SPA's 405, and no other page loses its isolation.
    let post = send(&w.app, "POST", "/oauth/authorize").await;
    assert_eq!(post.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(header(&post, "allow"), Some("GET, HEAD"));
    let other = w.app.get("/account").await;
    assert_eq!(header(&other, "cross-origin-opener-policy"), Some("same-origin"));
    assert_eq!(
        header(&other, "referrer-policy"),
        Some("strict-origin-when-cross-origin")
    );
    // The sign-in page it sends signed-out people through keeps the opener too, but only then.
    let login = w
        .app
        .get("/login?redirect=%2Foauth%2Fauthorize%3Fclient_id%3Dx")
        .await;
    assert_eq!(header(&login, "cross-origin-opener-policy"), Some("unsafe-none"));
    assert_eq!(header(&login, "referrer-policy"), Some("no-referrer"));
    // Both document loads on the way back to the consent page (the sign-in page, with and
    // without the app's query) keep the opener and send no referrer.
    for uri in [
        "/login?redirect=%2Foauth%2Fauthorize",
        "/login?x=1&redirect=%2Foauth%2Fauthorize%3Fstate%3Da%2526b",
    ] {
        let hop = w.app.get(uri).await;
        assert_eq!(
            header(&hop, "cross-origin-opener-policy"),
            Some("unsafe-none"),
            "{uri}"
        );
        assert_eq!(header(&hop, "referrer-policy"), Some("no-referrer"), "{uri}");
    }
    // Anything else, including a query that only mentions oauth, stays isolated.
    for uri in [
        "/login",
        "/login?x=oauth",
        "/login?redirect=%2Fpages%2Foauth-notes",
        "/login?redirect=%2Foauth%2Fauthorized",
        "/login?redirect=%2Fpages%3Fnext%3D%2Foauth%2Fauthorize",
        "/login?next=%2Foauth%2Fauthorize",
    ] {
        let plain = w.app.get(uri).await;
        assert_eq!(
            header(&plain, "cross-origin-opener-policy"),
            Some("same-origin"),
            "{uri}"
        );
        assert_eq!(
            header(&plain, "referrer-policy"),
            Some("strict-origin-when-cross-origin"),
            "{uri}"
        );
    }
    // The API stays isolated.
    let api = w.app.get("/api/v1/health").await;
    assert_eq!(header(&api, "cross-origin-opener-policy"), Some("same-origin"));
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn only_the_sanctioned_files_register_routes_by_hand() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_sources(&src, &mut files);
    let mut offenders = Vec::new();
    let mut oauth_in_macro = false;
    for path in files {
        let relative = path
            .strip_prefix(&src)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let text = fs::read_to_string(&path).unwrap();
        let by_hand = text.lines().any(|line| {
            let line = line.trim_start();
            !line.starts_with("//")
                && (line.contains(".route(")
                    || line.contains(".route_service(")
                    || line.contains(".fallback("))
        });
        let allowed = matches!(
            relative.as_str(),
            // middleware.rs: a router inside its own unit test.
            "app.rs" | "http/mcp.rs" | "http/oauth.rs" | "http/routing.rs" | "http/middleware.rs"
        );
        if by_hand && !allowed {
            offenders.push(relative.clone());
        }
        // The consent API is an `api_routes!` registration and nowhere else.
        if text.contains("/oauth/consent") && relative != "routes/oauth.rs" && relative != "openapi.rs" {
            offenders.push(format!("{relative} names the consent routes"));
        }
        if relative == "routes/oauth.rs" {
            oauth_in_macro = text.contains("api_routes!(preview_oauth_consent)")
                && text.contains("api_routes!(decide_oauth_consent)")
                && !text.contains(".route(");
        }
    }
    assert!(offenders.is_empty(), "{offenders:?}");
    assert!(oauth_in_macro, "the consent API is registered with api_routes!");
}

#[tokio::test]
async fn the_consent_api_is_in_the_openapi_document_as_session_protected() {
    let w = World::new().await;
    let document = common::body_json(w.app.get("/api/v1/openapi.json").await).await;
    for (path, operation) in [
        ("/api/v1/oauth/consent/preview", "previewOAuthConsent"),
        ("/api/v1/oauth/consent/decision", "decideOAuthConsent"),
    ] {
        let post = &document["paths"][path]["post"];
        assert_eq!(post["operationId"], operation);
        assert_eq!(post["security"], json!([{"session": []}]));
    }
    // The protocol endpoints are not part of the API document.
    for path in [
        "/oauth/token",
        "/oauth/register",
        "/.well-known/oauth-authorization-server",
    ] {
        assert!(document["paths"].get(path).is_none(), "{path}");
    }
}

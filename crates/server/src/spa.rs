//! Serves the embedded single-page app with history fallback (SPEC §2).
//!
//! `index.html` is rendered per request with a fresh CSP nonce (ADR-032): the SPA reads it from
//! `<meta name="csp-nonce">` and hands it to the libraries that insert `<style>` elements.
//! Files are always embedded (rust-embed `debug-embed`), so no request path reaches the filesystem.

use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use base64::prelude::*;
use loreforge_domain::brand::brand;
use rust_embed::Embed;

use crate::http::ApiError;
use crate::http::reply::weak_etag_from_digest;

#[derive(Embed)]
#[folder = "../../web/dist/"]
#[allow_missing = true]
struct Assets;

const NONCE_PLACEHOLDER: &str = "__LOREFORGE_NONCE__";

/// Extensions of files the SPA build emits. A missing file with one of these is a 404; any other
/// unknown path is a client-side route and gets `index.html`.
const STATIC_EXTENSIONS: &[&str] = &[
    "js",
    "mjs",
    "css",
    "map",
    "json",
    "txt",
    "ico",
    "svg",
    "png",
    "jpg",
    "jpeg",
    "webp",
    "gif",
    "woff",
    "woff2",
    "ttf",
    "webmanifest",
];

pub async fn serve(method: Method, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');

    // Unknown API paths (including `/api/` with a trailing slash) keep the JSON error shape.
    if path == "api" || path.starts_with("api/") {
        return if method == Method::GET || method == Method::HEAD {
            ApiError::not_found().into_response()
        } else {
            ApiError::method_not_allowed().into_response()
        };
    }
    if method != Method::GET && method != Method::HEAD {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, HeaderValue::from_static("GET, HEAD"))],
        )
            .into_response();
    }
    if !is_safe_path(path) {
        return not_found();
    }
    if path.is_empty() || path == "index.html" {
        return index();
    }
    if let Some(file) = Assets::get(path) {
        return asset(path, file);
    }
    if path.starts_with("assets/") || has_static_extension(path) {
        return not_found();
    }
    // Client-side route: let the SPA router handle it.
    index()
}

/// Rejects anything that is not a plain relative path: backslashes and colons (Windows drive and
/// UNC forms), control characters, and empty, `.` or `..` segments.
fn is_safe_path(path: &str) -> bool {
    if path.is_empty() {
        return true;
    }
    !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn has_static_extension(path: &str) -> bool {
    let last = path.rsplit('/').next().unwrap_or(path);
    last.rsplit_once('.').is_some_and(|(_, ext)| {
        STATIC_EXTENSIONS
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Not found").into_response()
}

fn asset(path: &str, file: rust_embed::EmbeddedFile) -> Response {
    // Vite fingerprints everything under /assets, so those files never change.
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let etag = weak_etag_from_digest(&file.metadata.sha256_hash());
    let mut response = file.data.into_owned().into_response();
    let headers = response.headers_mut();
    if let Ok(mime) = HeaderValue::from_str(file.metadata.mimetype()) {
        headers.insert(header::CONTENT_TYPE, mime);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    headers.insert(header::ETAG, etag);
    response
}

fn index() -> Response {
    let nonce = new_nonce();
    let html = match Assets::get("index.html") {
        Some(file) => String::from_utf8_lossy(&file.data).replace(NONCE_PLACEHOLDER, &nonce),
        None => placeholder_page(&nonce),
    };
    let mut response = html.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    // The nonce is single-use, so the document must never be cached.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(csp) = HeaderValue::from_str(&document_csp(&nonce)) {
        headers.insert(header::CONTENT_SECURITY_POLICY, csp);
    }
    response
}

/// Policy for HTML documents: scripts only from our origin, styles from our origin or carrying
/// this request's nonce, no inline style attributes, no framing.
pub(crate) fn document_csp(nonce: &str) -> String {
    format!(
        "default-src 'self'; script-src 'self'; style-src 'self' 'nonce-{nonce}'; img-src 'self' blob:; \
         font-src 'self'; connect-src 'self'; form-action 'self'; object-src 'none'; base-uri 'none'; \
         frame-ancestors 'none'; manifest-src 'self'"
    )
}

fn new_nonce() -> String {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).expect("the operating system provides randomness");
    BASE64_URL_SAFE_NO_PAD.encode(bytes)
}

fn placeholder_page(nonce: &str) -> String {
    let product = &brand().product_name;
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"csp-nonce\" content=\"{nonce}\">\n<title>{product}</title>\n</head>\n<body>\n\
         <h1>{product}</h1>\n<p>The web interface has not been built. Run <code>npm run build --prefix web</code> \
         and rebuild the server.</p>\n</body>\n</html>\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_paths_are_rejected() {
        assert!(!is_safe_path("\\\\attacker\\share\\x"));
        assert!(!is_safe_path("/attacker/share"));
        assert!(!is_safe_path("C:/Windows/win.ini"));
        assert!(!is_safe_path("assets/../../secret"));
        assert!(!is_safe_path("./index.html"));
        assert!(!is_safe_path("a//b"));
        assert!(!is_safe_path("a\u{0}b"));
        assert!(is_safe_path("p/0199/the-old-tower"));
        assert!(is_safe_path("assets/index-abc.js"));
        assert!(is_safe_path(""));
    }

    #[test]
    fn only_static_extensions_skip_the_history_fallback() {
        assert!(has_static_extension("assets/app.js"));
        assert!(has_static_extension("favicon.SVG"));
        assert!(!has_static_extension("p/0199/mr.-smith"));
        assert!(!has_static_extension("maps/42"));
    }
}

//! Serves the embedded single-page app with history fallback (SPEC §2).
//!
//! `index.html` is rendered per request with a fresh CSP nonce (ADR-032): the SPA reads it from
//! `<meta name="csp-nonce">` and hands it to the libraries that insert `<style>` elements. It also
//! names the version that served it in `<meta name="loreforge-version">`, which the SPA compares
//! with each response's `x-loreforge-version` to offer a reload once the server was updated, and
//! which a new version's trial checks before it confirms (ADR-141).
//! Files are always embedded (rust-embed `debug-embed`), so no request path reaches the filesystem.

use axum::http::{HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use base64::prelude::*;
use loreforge_domain::brand::brand;
use rust_embed::Embed;

use crate::http::ApiError;
use crate::http::reply::weak_etag_from_digest;
use crate::version;

#[derive(Embed)]
#[folder = "../../web/dist/"]
#[allow_missing = true]
struct Assets;

const NONCE_PLACEHOLDER: &str = "__LOREFORGE_NONCE__";

/// The `name` of the `<meta>` tag in `index.html` whose `content` is the version that served it.
pub const VERSION_META: &str = "loreforge-version";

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
    let mut response = index();
    if keeps_opener(path, uri.query()) {
        // The consent screen of an OAuth connection (ADR-151) is opened by the app's own window
        // (claude.ai uses a popup): keep that window's reference to it, and send no referrer.
        let headers = response.headers_mut();
        headers.insert(
            HeaderName::from_static("cross-origin-opener-policy"),
            HeaderValue::from_static("unsafe-none"),
        );
        headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    }
    response
}

/// Whether a page is part of connecting an app: the consent screen, and the sign-in page it sends
/// people through when they are signed out.
fn keeps_opener(path: &str, query: Option<&str>) -> bool {
    path == "oauth/authorize" || (path == "login" && query.is_some_and(returns_to_consent))
}

/// Whether a login query sends the person back to the consent screen: its `redirect` is exactly
/// `/oauth/authorize`, with or without a query of its own.
fn returns_to_consent(query: &str) -> bool {
    url::form_urlencoded::parse(query.as_bytes()).any(|(key, value)| {
        key == "redirect"
            && value
                .strip_prefix("/oauth/authorize")
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('?'))
    })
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
    let html = with_version(&html, version::current());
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

/// `html` with a `<meta name="loreforge-version">` naming `version` at the end of its `<head>`.
/// A document without a `</head>` stays as it is, and fails a trial's self-check.
fn with_version(html: &str, version: &str) -> String {
    html.replacen("</head>", &format!("{}\n</head>", version_tag(version)), 1)
}

/// The tag [`with_version`] adds.
fn version_tag(version: &str) -> String {
    format!(
        "<meta name=\"{VERSION_META}\" content=\"{}\">",
        escape_attribute(version)
    )
}

/// The version an `index.html` names in its `<meta name="loreforge-version">`, still escaped as
/// [`escape_attribute`] wrote it, or `None` when it names none.
pub(crate) fn version_in_page(html: &str) -> Option<&str> {
    html.match_indices("<meta ").find_map(|(at, _)| {
        // The attributes, from the space after `<meta` to the tag's end.
        let start = at + "<meta".len();
        let tag = &html[start..start + html[start..].find('>')?];
        (attribute(tag, "name")? == VERSION_META)
            .then(|| attribute(tag, "content"))
            .flatten()
    })
}

/// The value of the double-quoted attribute `name` among a tag's attributes, as written.
fn attribute<'a>(attributes: &'a str, name: &str) -> Option<&'a str> {
    let key = format!(" {name}=\"");
    let start = attributes.find(&key)? + key.len();
    attributes[start..].split_once('"').map(|(value, _)| value)
}

/// Escapes a value for a double-quoted HTML attribute.
pub(crate) fn escape_attribute(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            other => escaped.push(other),
        }
    }
    escaped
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

    #[test]
    fn the_page_names_its_version_once_at_the_end_of_its_head() {
        let page = "<html><head><meta charset=\"utf-8\"></head><body></head></body></html>";
        let named = with_version(page, "1.2.3");
        assert_eq!(
            named,
            "<html><head><meta charset=\"utf-8\"><meta name=\"loreforge-version\" content=\"1.2.3\">\n\
             </head><body></head></body></html>"
        );
        assert_eq!(version_in_page(&named), Some("1.2.3"));
        assert_eq!(version_in_page(page), None);
        assert_eq!(with_version("<p>no head</p>", "1.2.3"), "<p>no head</p>");

        let placeholder = with_version(&placeholder_page("n"), "1.2.3");
        assert_eq!(version_in_page(&placeholder), Some("1.2.3"));
    }

    #[test]
    fn the_version_is_escaped_in_its_attribute() {
        let named = with_version("<head></head>", "1.0.0\"><script>'&");
        assert_eq!(
            version_in_page(&named),
            Some("1.0.0&quot;&gt;&lt;script&gt;&#39;&amp;")
        );
        assert!(!named.contains("<script>"));
    }

    #[test]
    fn only_the_version_tag_names_the_version() {
        let page = "<head><meta name=\"csp-nonce\" content=\"abc\"><meta content=\"9.9.9\" \
                    name=\"loreforge-version\" /><meta name=\"loreforge-version\"></head>";
        assert_eq!(version_in_page(page), Some("9.9.9"));
        assert_eq!(version_in_page("<meta name=\"loreforge-version\">"), None);
        let lookalike = "<meta data-name=\"loreforge-version\" content=\"1.0.0\">\
                         <meta name=\"loreforge-version-old\" content=\"2.0.0\">";
        assert_eq!(version_in_page(lookalike), None);
    }
}

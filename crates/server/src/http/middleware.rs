//! The middleware stack applied to every response.

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tower::ServiceBuilder;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::sensitive_headers::SetSensitiveRequestHeadersLayer;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

use super::error::ApiError;
use crate::config::Config;
use crate::version;

/// Content-Security-Policy for every non-HTML response. The SPA handler sets its own, stricter
/// per-request policy on HTML documents (ADR-032).
const API_CSP: &str = "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

/// The version that answered, on every response (as `/api/v1/health` tells anyone): the SPA
/// compares it with the version its page was loaded from, and offers a reload once the server was
/// updated (ADR-141).
pub const VERSION_HEADER: HeaderName = HeaderName::from_static("x-loreforge-version");

pub fn apply<S: Clone + Send + Sync + 'static>(router: Router<S>, config: &Config) -> Router<S> {
    let hsts = config
        .uses_tls()
        .then(|| HeaderValue::from_static("max-age=31536000"));

    let router = router.layer(axum::middleware::from_fn(conditional_get));

    router.layer(
        ServiceBuilder::new()
            .layer(SetSensitiveRequestHeadersLayer::new([
                header::COOKIE,
                header::AUTHORIZATION,
            ]))
            .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
            .layer(
                TraceLayer::new_for_http().make_span_with(|request: &Request<Body>| {
                    let request_id = request
                        .headers()
                        .get("x-request-id")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or("-");
                    // Only the path is recorded: query strings may carry search terms.
                    tracing::info_span!(
                        "request",
                        method = %request.method(),
                        path = %request.uri().path(),
                        request_id,
                    )
                }),
            )
            .layer(PropagateRequestIdLayer::x_request_id())
            // Backups are mostly JPEG and PNG files already: compressing them only costs CPU (ADR-128).
            // Zip archives (the Sourcebooks module's Foundry export) are compressed already.
            // Recordings are compressed sound, sent in ranges of the file as it is.
            .layer(
                CompressionLayer::new().compress_when(
                    DefaultPredicate::new()
                        .and(NotForContentType::const_new("application/x-tar"))
                        .and(NotForContentType::const_new("application/zip"))
                        .and(NotForContentType::const_new("audio/")),
                ),
            )
            .layer(header_layer(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
            .layer(header_layer(header::X_FRAME_OPTIONS, "DENY"))
            .layer(header_layer(
                header::REFERRER_POLICY,
                "strict-origin-when-cross-origin",
            ))
            .layer(header_layer(
                HeaderName::from_static("permissions-policy"),
                "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
            ))
            .layer(header_layer(
                HeaderName::from_static("cross-origin-opener-policy"),
                "same-origin",
            ))
            .layer(header_layer(
                HeaderName::from_static("cross-origin-resource-policy"),
                "same-origin",
            ))
            .layer(header_layer(header::CONTENT_SECURITY_POLICY, API_CSP))
            .layer(SetResponseHeaderLayer::if_not_present(
                header::STRICT_TRANSPORT_SECURITY,
                move |_: &_| hsts.clone(),
            ))
            .layer(SetResponseHeaderLayer::overriding(
                VERSION_HEADER,
                HeaderValue::from_str(version::current()).ok(),
            ))
            // Innermost, so a panic response still passes through every header layer above.
            .layer(CatchPanicLayer::custom(|_panic| {
                ApiError::internal("handler panicked").into_response()
            })),
    )
}

fn header_layer(name: HeaderName, value: &'static str) -> SetResponseHeaderLayer<HeaderValue> {
    SetResponseHeaderLayer::if_not_present(name, HeaderValue::from_static(value))
}

/// Answers `304 Not Modified` when a GET's `If-None-Match` matches the ETag of the response the
/// handler produced. Because the handler runs first, a hidden resource still yields its 404 and
/// never a 304 (INV-4).
pub async fn conditional_get(request: Request, next: Next) -> Response {
    let is_read = matches!(*request.method(), Method::GET | Method::HEAD);
    let if_none_match = request.headers().get(header::IF_NONE_MATCH).cloned();
    let response = next.run(request).await;

    let (true, Some(if_none_match)) = (is_read, if_none_match) else {
        return response;
    };
    if response.status() != StatusCode::OK {
        return response;
    }
    let Some(etag) = response.headers().get(header::ETAG) else {
        return response;
    };
    if !etag_matches(&if_none_match, etag) {
        return response;
    }

    let mut not_modified = StatusCode::NOT_MODIFIED.into_response();
    for name in [
        header::ETAG,
        header::CACHE_CONTROL,
        header::VARY,
        header::CONTENT_LOCATION,
        // A refreshed session cookie (sliding expiry) must survive a 304.
        header::SET_COOKIE,
    ] {
        for value in response.headers().get_all(&name) {
            not_modified.headers_mut().append(name.clone(), value.clone());
        }
    }
    not_modified
}

/// Weak comparison (RFC 9110 §13.1.2): `W/` prefixes are ignored; `*` matches anything.
fn etag_matches(if_none_match: &HeaderValue, etag: &HeaderValue) -> bool {
    let (Ok(candidates), Ok(etag)) = (if_none_match.to_str(), etag.to_str()) else {
        return false;
    };
    let etag = etag.trim_start_matches("W/");
    candidates
        .split(',')
        .map(str::trim)
        .any(|candidate| candidate == "*" || candidate.trim_start_matches("W/") == etag)
}

#[cfg(test)]
mod tests {
    use axum::routing::get;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;

    #[tokio::test]
    async fn panics_become_json_errors_with_security_headers() {
        let config = Config::from_lookup(|_| None).expect("default config");
        #[allow(clippy::disallowed_methods)]
        let router: Router = Router::new().route(
            "/boom",
            get(|| async {
                panic!("boom");
                #[allow(unreachable_code)]
                ""
            }),
        );
        let response = apply(router, &config)
            .oneshot(Request::get("/boom").body(Body::empty()).expect("request"))
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let headers = response.headers();
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[VERSION_HEADER], version::current());
        assert!(headers.contains_key(header::CONTENT_SECURITY_POLICY));
        assert!(headers.contains_key("x-request-id"));
        let body = response.into_body().collect().await.expect("body").to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["error"]["code"], "internal");
    }

    #[test]
    fn etag_matching_is_weak() {
        let etag = HeaderValue::from_static("W/\"abc\"");
        assert!(etag_matches(&HeaderValue::from_static("\"abc\""), &etag));
        assert!(etag_matches(
            &HeaderValue::from_static("W/\"x\", W/\"abc\""),
            &etag
        ));
        assert!(etag_matches(&HeaderValue::from_static("*"), &etag));
        assert!(!etag_matches(&HeaderValue::from_static("W/\"abd\""), &etag));
    }
}

//! Session cookies (SPEC §11, ADR-028): a random 256-bit token in an `HttpOnly; SameSite=Lax`
//! cookie; `Secure` and the `__Host-` prefix whenever `PUBLIC_URL` is https.

use std::sync::{Arc, Mutex, PoisonError};

use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::middleware::Next;
use axum::response::Response;
use sqlx::SqliteConnection;
use uuid::Uuid;

use super::tokens::{Token, parse_token};
use crate::clock::{HOUR_MS, now_ms};
use crate::config::Config;
use crate::repo::{sessions, users};

/// Fixed storage identifiers (ADR-049): renaming the product must not log everyone out.
const COOKIE_HTTP: &str = "lf_session";
const COOKIE_HTTPS: &str = "__Host-lf_session";

/// A session's expiry slides forward at most this often, so reads rarely write.
pub const TOUCH_INTERVAL_MS: i64 = HOUR_MS;

pub fn cookie_name(config: &Config) -> &'static str {
    if config.uses_tls() {
        COOKIE_HTTPS
    } else {
        COOKIE_HTTP
    }
}

pub fn set_cookie(config: &Config, token: &str) -> HeaderValue {
    let max_age = config.session_ttl.as_secs();
    let secure = if config.uses_tls() { "; Secure" } else { "" };
    let value = format!(
        "{}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}",
        cookie_name(config)
    );
    HeaderValue::from_str(&value).expect("session cookie is a valid header value")
}

pub fn clear_cookie(config: &Config) -> HeaderValue {
    let secure = if config.uses_tls() { "; Secure" } else { "" };
    let value = format!(
        "{}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{secure}",
        cookie_name(config)
    );
    HeaderValue::from_str(&value).expect("session cookie is a valid header value")
}

/// Tells the browser to drop cached responses on logout, so a shared device cannot show the
/// previous user's pages from its HTTP cache.
pub fn clear_site_data() -> HeaderValue {
    HeaderValue::from_static("\"cache\"")
}

/// The session token hash from the request's cookie, if the cookie is present and well-formed.
pub fn read_token_hash(headers: &HeaderMap, config: &Config) -> Option<[u8; 32]> {
    read_token(headers, config).map(|(_, hash)| hash)
}

/// The raw session token and its hash from the request's cookie.
pub fn read_token(headers: &HeaderMap, config: &Config) -> Option<(String, [u8; 32])> {
    let name = cookie_name(config);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .and_then(|(_, value)| parse_token(value).map(|hash| (value.trim().to_owned(), hash)))
}

/// A per-request slot through which the session extractor asks for a refreshed cookie after it
/// slid the session's expiry forward, so the browser keeps the cookie as long as the server keeps
/// the session.
#[derive(Debug, Clone, Default)]
pub struct CookieRefresh(Arc<Mutex<Option<HeaderValue>>>);

impl CookieRefresh {
    pub fn request(&self, cookie: HeaderValue) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(cookie);
    }

    fn take(&self) -> Option<HeaderValue> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// Middleware: appends the refreshed session cookie requested during the request, unless the
/// handler set a cookie itself (sign-in, logout).
pub async fn refresh_cookie(mut request: Request, next: Next) -> Response {
    let slot = CookieRefresh::default();
    request.extensions_mut().insert(slot.clone());
    let mut response = next.run(request).await;
    if let Some(cookie) = slot.take()
        && !response.headers().contains_key(header::SET_COOKIE)
    {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

/// The session lifetime in milliseconds.
pub fn ttl_ms(config: &Config) -> i64 {
    i64::try_from(config.session_ttl.as_millis()).unwrap_or(i64::MAX)
}

/// Starts a session for `user_id` and returns its raw token (for the cookie). Signing in counts as
/// activity, so the account's "last seen" moves too.
pub async fn start(
    conn: &mut SqliteConnection,
    config: &Config,
    user_id: Uuid,
) -> Result<Token, sqlx::Error> {
    let token = Token::generate();
    let now = now_ms();
    sessions::insert(
        &mut *conn,
        &token.hash(),
        user_id,
        now,
        now.saturating_add(ttl_ms(config)),
    )
    .await?;
    users::touch_last_seen(&mut *conn, user_id, now).await?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(public_url: &str) -> Config {
        let url = public_url.to_owned();
        Config::from_lookup(move |key| (key == "PUBLIC_URL").then(|| url.clone())).expect("valid config")
    }

    #[test]
    fn cookie_attributes_follow_the_scheme() {
        let http = config("http://localhost:8080");
        let cookie = set_cookie(&http, "tok");
        let cookie = cookie.to_str().expect("ascii");
        assert!(cookie.starts_with("lf_session=tok; Path=/; HttpOnly; SameSite=Lax; Max-Age="));
        assert!(!cookie.contains("Secure"));

        let https = config("https://wiki.example.com");
        let cookie = set_cookie(&https, "tok");
        let cookie = cookie.to_str().expect("ascii");
        assert!(cookie.starts_with("__Host-lf_session=tok;"));
        assert!(cookie.ends_with("; Secure"));
    }

    #[test]
    fn reads_only_the_right_cookie() {
        let http = config("http://localhost:8080");
        let token = Token::generate();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("other=1; lf_session={}; x=y", token.raw())).expect("header"),
        );
        assert_eq!(read_token_hash(&headers, &http), Some(token.hash()));

        let https = config("https://wiki.example.com");
        assert_eq!(read_token_hash(&headers, &https), None);
    }
}

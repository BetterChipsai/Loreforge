//! `Reply<T>`: the only way a handler can return a JSON body (INV-2). It accepts nothing but a
//! [`Projected<T>`], serializes it, and derives the ETag from the exact bytes sent, so the ETag can
//! never reflect anything the body doesn't (INV-4).

use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::prelude::*;
use loreforge_domain::assets::AccessGrant;
use loreforge_domain::visibility::Projected;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::error::ApiError;

pub struct Reply<T> {
    status: StatusCode,
    body: Projected<T>,
    headers: HeaderMap,
    no_store: bool,
}

impl<T: Serialize> Reply<T> {
    pub fn ok(body: Projected<T>) -> Self {
        Self {
            status: StatusCode::OK,
            body,
            headers: HeaderMap::new(),
            no_store: false,
        }
    }

    pub fn created(body: Projected<T>) -> Self {
        Self {
            status: StatusCode::CREATED,
            body,
            headers: HeaderMap::new(),
            no_store: false,
        }
    }

    /// 202: the request was taken and finishes in the background (map image processing).
    pub fn accepted(body: Projected<T>) -> Self {
        Self {
            status: StatusCode::ACCEPTED,
            body,
            headers: HeaderMap::new(),
            no_store: false,
        }
    }

    /// For a body that holds a secret shown only once (a recovery key, ADR-157): no cache may
    /// keep it, not even the browser's.
    pub fn no_store(mut self) -> Self {
        self.no_store = true;
        self
    }

    /// Adds a response header (used for `Set-Cookie`). May be called repeatedly.
    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.append(name, value);
        self
    }
}

impl<T: Serialize> IntoResponse for Reply<T> {
    fn into_response(self) -> Response {
        let bytes = match serde_json::to_vec(self.body.get()) {
            Ok(bytes) => bytes,
            Err(err) => return ApiError::internal(err).into_response(),
        };
        let etag = weak_etag(&bytes);
        let cache_control = if self.no_store {
            "no-store"
        } else {
            "private, no-cache"
        };
        let mut response = (
            self.status,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
                (header::CACHE_CONTROL, HeaderValue::from_static(cache_control)),
                (header::VARY, HeaderValue::from_static("Cookie, X-View-As")),
                (header::ETAG, etag),
            ],
            bytes,
        )
            .into_response();
        for (name, value) in self.headers {
            if let Some(name) = name {
                response.headers_mut().append(name, value);
            }
        }
        response
    }
}

/// An asset's file. It can only be made from a domain-issued [`AccessGrant`], so no handler can
/// send image bytes the viewer wasn't granted (INV-1). Like JSON replies, it is cached privately
/// and revalidated on every use, so a later change in access takes effect at once (INV-4).
pub struct AssetFile {
    content_type: &'static str,
    bytes: Vec<u8>,
}

impl AssetFile {
    pub fn new(grant: &AccessGrant, bytes: Vec<u8>) -> Self {
        Self {
            content_type: grant.format().content_type(),
            bytes,
        }
    }
}

impl IntoResponse for AssetFile {
    fn into_response(self) -> Response {
        let etag = weak_etag(&self.bytes);
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static(self.content_type)),
                (
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-cache"),
                ),
                (header::VARY, HeaderValue::from_static("Cookie, X-View-As")),
                (header::ETAG, etag),
            ],
            self.bytes,
        )
            .into_response()
    }
}

/// A `204 No Content` reply for mutations that return nothing.
#[derive(Default)]
pub struct NoContent {
    headers: HeaderMap,
}

impl NoContent {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.append(name, value);
        self
    }
}

impl IntoResponse for NoContent {
    fn into_response(self) -> Response {
        let mut response = (
            StatusCode::NO_CONTENT,
            [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        )
            .into_response();
        response.headers_mut().extend(self.headers);
        response
    }
}

/// Weak validator over the serialized body (weak because compression may re-encode it).
pub(crate) fn weak_etag(bytes: &[u8]) -> HeaderValue {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    weak_etag_from_digest(&digest)
}

/// Weak validator from an existing SHA-256 digest (used for embedded static files).
pub(crate) fn weak_etag_from_digest(digest: &[u8; 32]) -> HeaderValue {
    let tag = BASE64_URL_SAFE_NO_PAD.encode(&digest[..18]);
    HeaderValue::from_str(&format!("W/\"{tag}\"")).expect("base64url is a valid header value")
}

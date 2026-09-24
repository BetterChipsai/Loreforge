//! `Reply<T>`: the only way a handler can return a JSON body (INV-2). It accepts nothing but a
//! [`Projected<T>`], serializes it, and derives the ETag from the exact bytes sent, so the ETag can
//! never reflect anything the body doesn't (INV-4).

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::prelude::*;
use loreforge_domain::visibility::Projected;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::error::ApiError;

pub struct Reply<T> {
    status: StatusCode,
    body: Projected<T>,
}

impl<T: Serialize> Reply<T> {
    pub fn ok(body: Projected<T>) -> Self {
        Self {
            status: StatusCode::OK,
            body,
        }
    }

    pub fn created(body: Projected<T>) -> Self {
        Self {
            status: StatusCode::CREATED,
            body,
        }
    }
}

impl<T: Serialize> IntoResponse for Reply<T> {
    fn into_response(self) -> Response {
        let bytes = match serde_json::to_vec(self.body.get()) {
            Ok(bytes) => bytes,
            Err(err) => return ApiError::internal(err).into_response(),
        };
        let etag = weak_etag(&bytes);
        (
            self.status,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
                (
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-cache"),
                ),
                (header::VARY, HeaderValue::from_static("Cookie, X-View-As")),
                (header::ETAG, etag),
            ],
            bytes,
        )
            .into_response()
    }
}

/// A `204 No Content` reply for mutations that return nothing.
pub struct NoContent;

impl IntoResponse for NoContent {
    fn into_response(self) -> Response {
        (
            StatusCode::NO_CONTENT,
            [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        )
            .into_response()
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

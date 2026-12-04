//! `RagFile`: a file from the RAG service (a page picture, a Foundry document, the library export),
//! streamed to the DM. Like `AssetFile` and `Download`, only a domain-issued grant makes one, here
//! a [`RagGrant`] (INV-1, INV-2). Nothing of the service's answer but its bytes passes: the content
//! type comes from a fixed list, the file name is made here, the service's headers are dropped and
//! Loreforge's own security headers apply. The stream stops at a size cap.

use std::io;

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use loreforge_domain::rag::RagGrant;
use tokio::sync::OwnedSemaphorePermit;

use super::client::{Failure, UpstreamBody};
use crate::http::ApiError;

const MIB: u64 = 1024 * 1024;

/// What a file is. Each kind fixes its content type, disposition, caching and size cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RagFileKind {
    /// A page picture (or an entity's crop of one), shown in the app.
    Page,
    /// One entity as a Foundry VTT document, saved by the DM.
    FoundryDocument,
    /// The whole library for Foundry VTT, saved by the DM.
    FoundryLibrary,
}

impl RagFileKind {
    fn content_type(self) -> &'static str {
        match self {
            Self::Page => "image/png",
            Self::FoundryDocument => "application/json",
            Self::FoundryLibrary => "application/zip",
        }
    }

    fn cap(self) -> u64 {
        match self {
            Self::Page | Self::FoundryDocument => 32 * MIB,
            Self::FoundryLibrary => 4 * 1024 * MIB,
        }
    }

    fn disposition(self) -> &'static str {
        match self {
            Self::Page => "inline",
            Self::FoundryDocument | Self::FoundryLibrary => "attachment",
        }
    }

    /// Book pages don't change; downloads aren't kept.
    fn cache_control(self) -> &'static str {
        match self {
            Self::Page => "private, max-age=3600",
            Self::FoundryDocument | Self::FoundryLibrary => "no-store",
        }
    }
}

pub struct RagFile {
    kind: RagFileKind,
    disposition: HeaderValue,
    length: Option<u64>,
    body: UpstreamBody,
    permit: OwnedSemaphorePermit,
}

impl RagFile {
    /// Streams `body` as a file of `kind` named `file_name`, holding `permit` until it is sent (or
    /// the DM goes away). The name is made by the server from checked ids: ASCII letters, digits,
    /// `-`, `_` and `.` only.
    pub fn new(
        _grant: &RagGrant,
        kind: RagFileKind,
        file_name: &str,
        body: UpstreamBody,
        permit: OwnedSemaphorePermit,
    ) -> Result<Self, ApiError> {
        let safe = !file_name.is_empty()
            && file_name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
        if !safe {
            return Err(ApiError::internal("a Sourcebooks file name is not plain ASCII"));
        }
        if body.length.is_some_and(|length| length > kind.cap()) {
            return Err(ApiError::unavailable(Failure::TooLarge));
        }
        let disposition = HeaderValue::from_str(&format!("{}; filename=\"{file_name}\"", kind.disposition()))
            .map_err(ApiError::internal)?;
        Ok(Self {
            kind,
            disposition,
            length: body.length,
            body,
            permit,
        })
    }
}

impl IntoResponse for RagFile {
    fn into_response(self) -> Response {
        let cap = self.kind.cap();
        let permit = self.permit;
        let mut sent: u64 = 0;
        // The permit lives as long as the body stream; past the cap the stream fails, which
        // aborts the response.
        let chunks = self.body.chunks.map(move |chunk| {
            let _held = &permit;
            let chunk = chunk?;
            sent += chunk.len() as u64;
            if sent > cap {
                return Err(io::Error::other("a Sourcebooks file exceeded its size cap"));
            }
            Ok(chunk)
        });
        let mut response = (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static(self.kind.content_type()),
                ),
                (header::CONTENT_DISPOSITION, self.disposition),
                (
                    header::CACHE_CONTROL,
                    HeaderValue::from_static(self.kind.cache_control()),
                ),
                (
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                ),
                (header::VARY, HeaderValue::from_static("Cookie, X-View-As")),
            ],
            Body::from_stream(chunks),
        )
            .into_response();
        if let Some(length) = self.length {
            response
                .headers_mut()
                .insert(header::CONTENT_LENGTH, HeaderValue::from(length));
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Bytes;
    use futures_util::stream;
    use loreforge_domain::accounts::Role;
    use loreforge_domain::rag::authorize_rag;
    use loreforge_domain::viewer::Viewer;
    use tokio::sync::Semaphore;
    use uuid::Uuid;

    use super::*;

    fn file(length: Option<u64>) -> Response {
        let grant = authorize_rag(&Viewer::new(Uuid::nil(), Role::Dm)).expect("a DM");
        let permit = Arc::new(Semaphore::new(1)).try_acquire_owned().expect("a permit");
        let body = UpstreamBody {
            length,
            chunks: stream::iter([Ok(Bytes::from_static(b"abc"))]).boxed(),
        };
        RagFile::new(&grant, RagFileKind::Page, "page.png", body, permit)
            .unwrap_or_else(|_| panic!("a file"))
            .into_response()
    }

    #[test]
    fn the_declared_length_is_sent_and_none_is_invented() {
        let declared = file(Some(3));
        assert_eq!(declared.headers()[header::CONTENT_LENGTH], "3");
        assert_eq!(declared.headers()[header::CONTENT_TYPE], "image/png");
        assert!(!file(None).headers().contains_key(header::CONTENT_LENGTH));
    }
}

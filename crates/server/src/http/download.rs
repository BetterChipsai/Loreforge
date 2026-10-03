//! `Download`: a file the DM saves (a backup or the export). Like [`super::reply::AssetFile`], it
//! can only be made from a domain-issued grant, here an [`AdminGrant`], which only a DM's own
//! session gets (INV-1, INV-2).

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use loreforge_domain::admin::AdminGrant;
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::io::ReaderStream;

pub struct Download {
    file: tokio::fs::File,
    length: u64,
    content_type: &'static str,
    file_name: String,
    permit: Option<OwnedSemaphorePermit>,
}

impl Download {
    /// Sends `file` from its start. `file_name` is made by the server (ASCII, no quotes).
    pub async fn new(
        _grant: &AdminGrant,
        file: std::fs::File,
        content_type: &'static str,
        file_name: String,
    ) -> std::io::Result<Self> {
        let length = file.metadata()?.len();
        let mut file = tokio::fs::File::from_std(file);
        tokio::io::AsyncSeekExt::rewind(&mut file).await?;
        Ok(Self {
            file,
            length,
            content_type,
            file_name,
            permit: None,
        })
    }

    /// Keeps `permit` until the whole file is sent (or the client goes away).
    pub fn holding(mut self, permit: OwnedSemaphorePermit) -> Self {
        self.permit = Some(permit);
        self
    }
}

impl IntoResponse for Download {
    fn into_response(self) -> Response {
        let disposition = format!("attachment; filename=\"{}\"", self.file_name);
        let Ok(disposition) = HeaderValue::from_str(&disposition) else {
            return super::ApiError::internal("download file name is not a valid header").into_response();
        };
        let permit = self.permit;
        let stream = ReaderStream::new(self.file);
        // The permit lives as long as the body stream.
        let body = Body::from_stream(futures_util::StreamExt::map(stream, move |chunk| {
            let _held = &permit;
            chunk
        }));
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static(self.content_type)),
                (header::CONTENT_LENGTH, HeaderValue::from(self.length)),
                (header::CONTENT_DISPOSITION, disposition),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            ],
            body,
        )
            .into_response()
    }
}

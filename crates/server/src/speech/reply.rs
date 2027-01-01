//! `SpeechSound`: a recording, or a part of it, streamed from the service to the DM who plays it.
//! Like `AssetFile`, only a domain-issued grant makes one (INV-1, INV-2). The content type comes
//! from a fixed list, and of the service's headers only the length and the part pass.

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use loreforge_domain::transcripts::TranscriptsGrant;

use super::client::Sound;

/// What the service can say a recording is (`modules/speech-to-text/src/audio.py`).
const MEDIA_TYPES: &[&str] = &[
    "audio/mpeg",
    "audio/wav",
    "audio/flac",
    "audio/aac",
    "audio/ogg",
    "audio/mp4",
    "audio/webm",
];

pub struct SpeechSound(Sound);

impl SpeechSound {
    pub fn new(_grant: &TranscriptsGrant, sound: Sound) -> Self {
        Self(sound)
    }
}

impl IntoResponse for SpeechSound {
    fn into_response(self) -> Response {
        let Sound {
            status,
            media_type,
            length,
            range,
            chunks,
            permit,
        } = self.0;
        let media_type = media_type
            .and_then(|found| MEDIA_TYPES.iter().find(|known| **known == found))
            .unwrap_or(&"application/octet-stream");
        let chunks = chunks.inspect(move |_| {
            // Held until the last byte is sent, or the DM goes away.
            let _ = &permit;
        });
        let mut response = (
            [
                (header::CONTENT_TYPE, HeaderValue::from_static(media_type)),
                (header::CONTENT_DISPOSITION, HeaderValue::from_static("inline")),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                (header::ACCEPT_RANGES, HeaderValue::from_static("bytes")),
                (
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                ),
                (header::VARY, HeaderValue::from_static("Cookie, X-View-As")),
            ],
            Body::from_stream(chunks),
        )
            .into_response();
        let headers = response.headers_mut();
        if let Some(length) = length {
            headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
        }
        if let Some(range) = range.filter(|_| status == StatusCode::PARTIAL_CONTENT) {
            headers.insert(header::CONTENT_RANGE, range);
            *response.status_mut() = StatusCode::PARTIAL_CONTENT;
        }
        response
    }
}

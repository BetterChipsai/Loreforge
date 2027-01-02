//! Recordings as files (ADR-165). Like [`super::download::Download`], each reply can only be made
//! with an [`AdminGrant`], which only a DM's own session gets (INV-1, INV-2).
//!
//! - [`AudioFile`]: one person's sound, whole or the range a player asks for, so the browser can
//!   jump to any place in it without loading what comes before.
//! - [`TrackArchive`]: all of them in one ZIP file, made while it is sent.
//!
//! Neither may be kept by a cache: they are what people said at the table.

use std::io::SeekFrom;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt as _;
use loreforge_domain::admin::AdminGrant;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};
use tokio_util::io::ReaderStream;

use crate::recorder::zip;

const NO_STORE: HeaderValue = HeaderValue::from_static("private, no-store");

/// An Ogg Opus file.
pub struct AudioFile {
    file: tokio::fs::File,
    length: u64,
    etag: HeaderValue,
    part: Part,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Whole,
    /// Both ends are included.
    Range {
        first: u64,
        last: u64,
    },
    /// The range asked for begins after the end.
    Nothing,
}

impl AudioFile {
    /// Sends `file`, or the part of it `request` asks for. `name` tells the file from every other
    /// one, as letters, digits and `-`; a file never changes.
    pub async fn new(
        _grant: &AdminGrant,
        file: std::fs::File,
        name: &str,
        request: &HeaderMap,
    ) -> std::io::Result<Self> {
        let length = file.metadata()?.len();
        let etag = HeaderValue::from_str(&format!("\"{name}-{length:x}\"")).map_err(std::io::Error::other)?;
        let part = part(request, &etag, length);
        let mut file = tokio::fs::File::from_std(file);
        if let Part::Range { first, .. } = part {
            file.seek(SeekFrom::Start(first)).await?;
        }
        Ok(Self {
            file,
            length,
            etag,
            part,
        })
    }
}

/// What a request's `Range` and `If-Range` ask for. One range is served; a header that isn't
/// understood, or asks for several, gets the whole file, as RFC 9110 allows.
fn part(request: &HeaderMap, etag: &HeaderValue, length: u64) -> Part {
    let Some(range) = request
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("bytes="))
    else {
        return Part::Whole;
    };
    // The rest of a download is only wanted if it is still the same file.
    if request.get(header::IF_RANGE).is_some_and(|wanted| wanted != etag) {
        return Part::Whole;
    }
    let Some((first, last)) = range.split_once('-') else {
        return Part::Whole;
    };
    let number = |text: &str| -> Option<u64> {
        text.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| text.parse().ok())?
    };
    match (first.trim(), last.trim()) {
        ("", last) => match number(last) {
            None => Part::Whole,
            Some(0) => Part::Nothing,
            Some(_) if length == 0 => Part::Nothing,
            Some(count) => Part::Range {
                first: length.saturating_sub(count),
                last: length - 1,
            },
        },
        (first, last) => {
            let (Some(first), Some(last)) = (
                number(first),
                if last.is_empty() {
                    Some(u64::MAX)
                } else {
                    number(last)
                },
            ) else {
                return Part::Whole;
            };
            if last < first {
                Part::Whole
            } else if first >= length {
                Part::Nothing
            } else {
                Part::Range {
                    first,
                    last: last.min(length - 1),
                }
            }
        }
    }
}

impl IntoResponse for AudioFile {
    fn into_response(self) -> Response {
        let (status, range, count) = match self.part {
            Part::Whole => (StatusCode::OK, None, self.length),
            Part::Range { first, last } => (
                StatusCode::PARTIAL_CONTENT,
                Some(format!("bytes {first}-{last}/{}", self.length)),
                last - first + 1,
            ),
            Part::Nothing => (
                StatusCode::RANGE_NOT_SATISFIABLE,
                Some(format!("bytes */{}", self.length)),
                0,
            ),
        };
        let mut response = (
            status,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("audio/ogg")),
                (header::CONTENT_LENGTH, HeaderValue::from(count)),
                (header::ACCEPT_RANGES, HeaderValue::from_static("bytes")),
                (header::ETAG, self.etag),
                (header::CACHE_CONTROL, NO_STORE),
            ],
            Body::from_stream(ReaderStream::new(self.file.take(count))),
        )
            .into_response();
        if let Some(Ok(range)) = range.map(|range| HeaderValue::from_str(&range)) {
            response.headers_mut().insert(header::CONTENT_RANGE, range);
        }
        response
    }
}

/// The tracks of a recording as one ZIP file.
pub struct TrackArchive {
    layout: zip::Layout,
    files: Vec<tokio::fs::File>,
    sizes: Vec<u64>,
}

impl TrackArchive {
    /// `files` come with their entries, whose sizes and checksums must be theirs. `at` is the time
    /// the archive gives them, in Unix milliseconds.
    pub fn new(
        _grant: &AdminGrant,
        files: Vec<(zip::Entry, std::fs::File)>,
        at: i64,
    ) -> std::io::Result<Self> {
        let (entries, files): (Vec<_>, Vec<_>) = files.into_iter().unzip();
        for (entry, file) in entries.iter().zip(&files) {
            if file.metadata()?.len() != entry.size {
                return Err(std::io::Error::other("a track isn't as long as it was"));
            }
        }
        Ok(Self {
            layout: zip::layout(&entries, at),
            files: files.into_iter().map(tokio::fs::File::from_std).collect(),
            sizes: entries.iter().map(|entry| entry.size).collect(),
        })
    }
}

impl IntoResponse for TrackArchive {
    fn into_response(self) -> Response {
        let bytes = |bytes: Vec<u8>| futures_util::stream::iter([Ok(axum::body::Bytes::from(bytes))]);
        let parts = self.layout.headers.into_iter().zip(self.files).zip(self.sizes);
        let body = futures_util::stream::iter(parts)
            .flat_map(move |((header, file), size)| bytes(header).chain(ReaderStream::new(file.take(size))))
            .chain(bytes(self.layout.end));
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("application/zip")),
                (header::CONTENT_LENGTH, HeaderValue::from(self.layout.length)),
                // Without a name: the link that starts the download gives one in the DM's language
                // and time zone.
                (
                    header::CONTENT_DISPOSITION,
                    HeaderValue::from_static("attachment"),
                ),
                (header::CACHE_CONTROL, NO_STORE),
            ],
            Body::from_stream(body),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(range: &str, if_range: Option<&str>, length: u64) -> Part {
        let mut headers = HeaderMap::new();
        headers.insert(header::RANGE, HeaderValue::from_str(range).expect("header"));
        if let Some(wanted) = if_range {
            headers.insert(header::IF_RANGE, HeaderValue::from_str(wanted).expect("header"));
        }
        part(&headers, &HeaderValue::from_static("\"a\""), length)
    }

    #[test]
    fn ranges() {
        let range = |first, last| Part::Range { first, last };
        assert_eq!(
            part(&HeaderMap::new(), &HeaderValue::from_static("\"a\""), 9),
            Part::Whole
        );
        for (text, length, expected) in [
            ("bytes=0-", 10, range(0, 9)),
            ("bytes=0-0", 10, range(0, 0)),
            ("bytes=3-5", 10, range(3, 5)),
            ("bytes=3-500", 10, range(3, 9)),
            ("bytes=9-", 10, range(9, 9)),
            ("bytes=-4", 10, range(6, 9)),
            ("bytes=-40", 10, range(0, 9)),
            ("bytes=10-", 10, Part::Nothing),
            ("bytes=-0", 10, Part::Nothing),
            ("bytes=0-", 0, Part::Nothing),
            ("bytes=-1", 0, Part::Nothing),
            ("bytes=5-3", 10, Part::Whole),
            ("bytes=0-1,4-5", 10, Part::Whole),
            ("bytes=+1-2", 10, Part::Whole),
            ("bytes=99999999999999999999-", 10, Part::Whole),
            ("bytes=", 10, Part::Whole),
            ("bytes=-", 10, Part::Whole),
            ("seconds=0-", 10, Part::Whole),
        ] {
            assert_eq!(asks(text, None, length), expected, "{text} of {length}");
        }
    }

    #[test]
    fn the_rest_of_another_file_is_not_sent() {
        assert_eq!(
            asks("bytes=3-5", Some("\"a\""), 10),
            Part::Range { first: 3, last: 5 }
        );
        assert_eq!(asks("bytes=3-5", Some("\"b\""), 10), Part::Whole);
        assert_eq!(asks("bytes=3-5", Some("W/\"a\""), 10), Part::Whole);
    }
}

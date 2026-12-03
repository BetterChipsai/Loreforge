//! `ChatStream`: the assistant's answer as server-sent events (ADR-149). It is the one reply type
//! for the chat's stream and it only carries [`ChatEvent`]s, which only code holding a `ChatGrant`
//! (the turn loop) can make, so no handler can write text of its own into a chat stream. The
//! model's text counts as derived from the viewer's projection: everything the model is sent is
//! the fixed prompt, the person's own conversation and what the tools returned for that viewer.
//!
//! Frames are `event: <type>\ndata: <json>\n\n`; a comment line keeps idle connections open. The
//! body ends after the terminal event, or when the turn is over and its sender dropped. Dropping
//! the body does not cancel the turn (a phone that sleeps finds the answer when it wakes).

use std::convert::Infallible;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use loreforge_domain::chat::{ChatEvent, ChatGrant};
use tokio::sync::mpsc;

/// How long the stream may stay silent before a comment line goes out.
const PING_EVERY: Duration = Duration::from_secs(15);

pub struct ChatStream {
    events: mpsc::Receiver<ChatEvent>,
}

impl ChatStream {
    /// The stream of one turn's events. The grant proves the caller is the chat.
    pub fn new(_grant: &ChatGrant, events: mpsc::Receiver<ChatEvent>) -> Self {
        Self { events }
    }
}

fn frame(event: &ChatEvent) -> Option<Bytes> {
    let view = event.view();
    // serde_json output has no raw newline, so one `data:` line carries the whole event.
    let json = serde_json::to_string(view).ok()?;
    Some(Bytes::from(format!("event: {}\ndata: {json}\n\n", view.name())))
}

impl IntoResponse for ChatStream {
    fn into_response(self) -> Response {
        let state = (self.events, false);
        let body = futures_util::stream::unfold(state, |(mut events, ended)| async move {
            if ended {
                return None;
            }
            loop {
                match tokio::time::timeout(PING_EVERY, events.recv()).await {
                    Err(_) => {
                        return Some((
                            Ok::<_, Infallible>(Bytes::from_static(b": ping\n\n")),
                            (events, false),
                        ));
                    }
                    Ok(None) => return None,
                    Ok(Some(event)) => {
                        let Some(bytes) = frame(&event) else { continue };
                        return Some((Ok(bytes), (events, event.view().is_terminal())));
                    }
                }
            }
        });
        (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream; charset=utf-8"),
                ),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                (header::VARY, HeaderValue::from_static("Cookie, X-View-As")),
                (
                    HeaderName::from_static("x-accel-buffering"),
                    HeaderValue::from_static("no"),
                ),
            ],
            Body::from_stream(body),
        )
            .into_response()
    }
}

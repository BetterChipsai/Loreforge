//! Route registration. Every `/api` handler is registered through [`api_routes!`], which
//! 1. records the operation in the OpenAPI document (via `utoipa_axum::routes!`), so the leak
//!    canary and the generated client see every endpoint, and
//! 2. checks at compile time that the handler returns `Result<R, ApiError>` where `R` is one of
//!    the sanctioned reply types, so no handler can send an unprojected body (INV-2).

use std::future::Future;

use super::chat_stream::ChatStream;
use super::download::Download;
use super::error::ApiError;
use super::media::{AudioFile, TrackArchive};
use super::reply::{AssetFile, NoContent, Reply};

mod sealed {
    pub trait Sealed {}
}

/// Reply types a handler may return. Sealed so the list stays in this module.
pub trait ApiResponse: sealed::Sealed {}

impl<T> sealed::Sealed for Reply<T> {}
impl<T> ApiResponse for Reply<T> {}
impl sealed::Sealed for NoContent {}
impl ApiResponse for NoContent {}
impl sealed::Sealed for AssetFile {}
impl ApiResponse for AssetFile {}
// The assistant's answer stream, made only from events the turn loop minted.
impl sealed::Sealed for ChatStream {}
impl ApiResponse for ChatStream {}
impl sealed::Sealed for Download {}
impl ApiResponse for Download {}
// Recordings of the Discord recorder, made only with a DM's grant (ADR-165).
impl sealed::Sealed for AudioFile {}
impl ApiResponse for AudioFile {}
impl sealed::Sealed for TrackArchive {}
impl ApiResponse for TrackArchive {}
// A session's recording from the speech-to-text service, made only with its grant.
impl sealed::Sealed for crate::speech::reply::SpeechSound {}
impl ApiResponse for crate::speech::reply::SpeechSound {}
// Files from the Sourcebooks module's service, made only with its grant (feature `rag`).
#[cfg(feature = "rag")]
impl sealed::Sealed for crate::rag::reply::RagFile {}
#[cfg(feature = "rag")]
impl ApiResponse for crate::rag::reply::RagFile {}

/// Implemented for async handler functions whose output is `Result<impl ApiResponse, ApiError>`.
pub trait ApiHandler<Args> {}

macro_rules! impl_api_handler {
    ($($arg:ident),*) => {
        impl<F, Fut, R, $($arg,)*> ApiHandler<($($arg,)*)> for F
        where
            F: FnOnce($($arg),*) -> Fut,
            Fut: Future<Output = Result<R, ApiError>>,
            R: ApiResponse,
        {
        }
    };
}

impl_api_handler!();
impl_api_handler!(A1);
impl_api_handler!(A1, A2);
impl_api_handler!(A1, A2, A3);
impl_api_handler!(A1, A2, A3, A4);
impl_api_handler!(A1, A2, A3, A4, A5);
impl_api_handler!(A1, A2, A3, A4, A5, A6);
impl_api_handler!(A1, A2, A3, A4, A5, A6, A7);
impl_api_handler!(A1, A2, A3, A4, A5, A6, A7, A8);

/// Compile-time check used by [`api_routes!`].
pub const fn assert_api_handler<Args, H: ApiHandler<Args>>(_handler: &H) {}

/// Registers handlers that share one path (one per HTTP method). Use it as
/// `OpenApiRouter::new().routes(api_routes!(get_thing, update_thing))`, with the handlers in scope.
#[macro_export]
macro_rules! api_routes {
    ($($handler:ident),+ $(,)?) => {{
        $( $crate::http::routing::assert_api_handler(&$handler); )+
        // The only sanctioned use of utoipa_axum's macro (tests/route_registration.rs enforces this).
        ::utoipa_axum::routes!($($handler),+)
    }};
}

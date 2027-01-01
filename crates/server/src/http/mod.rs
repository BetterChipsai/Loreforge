//! HTTP plumbing shared by every route: the reply and error types, request extractors, route
//! registration and the middleware stack. `axum::Json`, `Html` and raw route registration are only
//! allowed in here (see clippy.toml), so content can only leave the server as a `Projected<T>` (INV-2).

pub mod chat_stream;
pub mod csrf;
pub mod download;
pub mod error;
pub mod json;
pub mod mcp;
pub mod media;
pub mod middleware;
pub mod oauth;
pub mod path;
pub mod reply;
pub mod routing;
pub mod view_as;

pub use chat_stream::ChatStream;
pub use download::Download;
pub use error::ApiError;
pub use json::ApiJson;
pub use path::ApiPath;
pub use reply::{AssetFile, NoContent, Reply};
pub use view_as::CurrentViewer;

//! HTTP plumbing shared by every route: the reply and error types, route registration and the
//! middleware stack. `axum::Json`, `Html` and raw route registration are only allowed in here
//! (see clippy.toml), so content can only leave the server as a `Projected<T>` (INV-2).

pub mod error;
pub mod middleware;
pub mod reply;
pub mod routing;

pub use error::ApiError;
pub use reply::Reply;

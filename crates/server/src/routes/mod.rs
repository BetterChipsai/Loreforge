//! API route tree. Each area module exposes `router()`; paths are relative to `/api/v1`.

use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;

use crate::app::AppState;
use crate::openapi::ApiDoc;

pub mod account;
pub mod admin;
pub mod agents;
pub mod assets;
pub mod assistant;
pub mod assistant_cloud;
pub mod auth;
pub mod chat;
pub mod health;
pub mod home;
pub mod invites;
pub mod listed_modules;
pub mod maps;
pub mod oauth;
pub mod pages;
pub mod plot_holes;
pub mod recorder;
pub mod relations;
pub mod search;
pub mod suggestions;
pub mod tags;
pub mod transcripts;
pub mod universes;
pub mod updates;
pub mod users;

/// The full API, nested under `/api/v1`, with its OpenAPI document.
pub fn api() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi()).nest("/api/v1", v1())
}

fn v1() -> OpenApiRouter<AppState> {
    let router = OpenApiRouter::new()
        .merge(health::router())
        .merge(auth::router())
        .merge(account::router())
        .merge(agents::router())
        .merge(assistant::router())
        .merge(assistant_cloud::router())
        .merge(listed_modules::router())
        .merge(chat::router())
        .merge(suggestions::router())
        .merge(plot_holes::router())
        .merge(recorder::router())
        .merge(transcripts::router())
        .merge(oauth::router())
        .merge(users::router())
        .merge(invites::router())
        .merge(universes::router())
        .merge(pages::router())
        .merge(relations::router())
        .merge(assets::router())
        .merge(maps::router())
        .merge(search::router())
        .merge(home::router())
        .merge(tags::router())
        .merge(admin::router())
        .merge(updates::router());
    // The optional Sourcebooks module (feature `rag`).
    #[cfg(feature = "rag")]
    let router = router.merge(crate::rag::routes::router());
    router
}

//! Application state and the top-level router.

use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::assets::AssetStore;
use crate::auth::limits::{RateLimitConfig, RateLimits};
use crate::auth::password::Passwords;
use crate::auth::session;
use crate::clock::Clock;
use crate::config::Config;
use crate::db::Db;
use crate::http;
use crate::jobs::DeriveJobs;
use crate::maps::{MapJobs, MapStore};
use crate::setup::SetupGate;
use crate::update::Updates;
use crate::{openapi, spa};

/// JSON request bodies are small; upload routes set their own, larger limits (ADR-106, ADR-111).
const JSON_BODY_LIMIT: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: Db,
    /// Cancelled when the server shuts down; background jobs watch it.
    pub shutdown: CancellationToken,
    pub setup: Arc<SetupGate>,
    pub limits: Arc<RateLimits>,
    pub passwords: Passwords,
    /// Where uploaded images live.
    pub assets: AssetStore,
    /// One large image decode at a time: decoding is the memory-hungry step (ADR-036).
    pub images: Arc<Semaphore>,
    /// One map upload's header check at a time (a JPEG's reads the whole file), apart from
    /// `images` so that an upload never waits for the build it supersedes (ADR-037).
    pub image_headers: Arc<Semaphore>,
    /// Where map and layer images live.
    pub map_store: MapStore,
    /// Map uploads waiting to be processed, and their progress.
    pub map_jobs: MapJobs,
    /// The time behind visits, the feed and `visible_changed_at` (tests can stop it).
    pub clock: Clock,
    /// The background job keeping per-viewer derived data fresh (SPEC §7).
    pub derive: DeriveJobs,
    /// One backup or export at a time: each holds a copy of the campaign on disk (ADR-128).
    pub admin_downloads: Arc<Semaphore>,
    /// Checks of GitHub for a newer release, and what DMs see of updates (ADR-139).
    pub updates: Updates,
    /// The assistant chat: its model and limits (off unless `OLLAMA_URL` is set, ADR-149).
    pub chat: crate::chat::Chat,
    /// The Plothole finder's running check, if any (ADR-162).
    pub plot_holes: crate::plot_holes::PlotHoles,
    /// The Discord recorder: its bot while it is on, and the recordings (ADR-165).
    pub recorder: crate::recorder::DiscordRecorder,
    /// Speech to text: the client for the module's service (ADR-164).
    pub speech: crate::speech::Speech,
    /// The client for the module manager, which installs the Assistant's model server and
    /// Sourcebooks (`MODMAN_URL`, ADR-158). Read it with [`AppState::installer`].
    modman: Option<Arc<crate::module_manager::Installer>>,
    /// The Sourcebooks module's client for the RAG service (off unless `RAG_URL` or `MODMAN_URL`
    /// is set).
    #[cfg(feature = "rag")]
    pub rag: crate::rag::Gateway,
}

impl AppState {
    pub fn new(config: Config, db: Db, shutdown: CancellationToken) -> Self {
        Self::with_rate_limits(config, db, shutdown, RateLimitConfig::default())
    }

    pub fn with_rate_limits(
        config: Config,
        db: Db,
        shutdown: CancellationToken,
        rate_limits: RateLimitConfig,
    ) -> Self {
        let assets = AssetStore::new(&config.data_dir);
        let map_store = MapStore::new(&config.data_dir);
        let updates = Updates::new(&config);
        let chat = crate::chat::Chat::new(&config);
        let recorder = crate::recorder::DiscordRecorder::new(&config, &updates);
        let speech = crate::speech::Speech::new(&config.data_dir, config.modman.is_some());
        let modman = config
            .modman
            .as_ref()
            .map(|settings| Arc::new(crate::module_manager::Installer::new(settings)));
        #[cfg(feature = "rag")]
        let rag = crate::rag::Gateway::new(config.rag.as_ref(), &config.data_dir);
        let state = Self {
            assets,
            images: Arc::new(Semaphore::new(1)),
            image_headers: Arc::new(Semaphore::new(1)),
            map_store,
            map_jobs: MapJobs::new(),
            clock: Clock::system(),
            derive: DeriveJobs::default(),
            admin_downloads: Arc::new(Semaphore::new(1)),
            updates,
            chat,
            plot_holes: crate::plot_holes::PlotHoles::default(),
            recorder,
            speech,
            config: Arc::new(config),
            db,
            shutdown,
            setup: Arc::new(SetupGate::default()),
            limits: Arc::new(RateLimits::new(rate_limits)),
            passwords: Passwords::new(),
            modman,
            #[cfg(feature = "rag")]
            rag,
        };
        // The workers for map uploads and derived data; they stop with the server.
        MapJobs::start(&state);
        DeriveJobs::start(&state);
        crate::speech::work::start(&state);
        // An install or uninstall that was running when the server stopped.
        crate::module_manager::follow(&state);
        // The Assistant's switch and cloud model are rows: the chat is settled from them once the
        // server is up (until then it is what the configuration says, ADR-155).
        {
            let state = state.clone();
            tokio::spawn(async move { crate::chat::module::refresh(&state).await });
        }
        state
    }
}

impl AppState {
    /// The module manager's client, when this server has one (`MODMAN_URL`).
    pub fn installer(&self) -> Option<&crate::module_manager::Installer> {
        self.modman.as_deref()
    }

    /// Whether OAuth for `/mcp` is on (ADR-151): the instance is on HTTPS (or loopback) and a DM
    /// has switched agent access on. The one predicate every OAuth surface uses.
    pub async fn oauth_enabled(&self) -> Result<bool, sqlx::Error> {
        Ok(self.config.oauth_transport_ok()
            && crate::repo::modules::agent_access_enabled(&self.db.reader).await?)
    }
}

/// Builds the complete router: the versioned API, its OpenAPI document, JSON 404s for unknown
/// API paths, and the embedded single-page app for everything else.
pub fn build_router(state: AppState) -> Router {
    let (api, document) = crate::routes::api().split_for_parts();
    let document = openapi::finalize(document);
    let spec: Bytes = serde_json::to_vec(&document)
        .expect("the OpenAPI document serializes")
        .into();

    // The routes below are infrastructure, not content handlers, so they are registered directly.
    #[allow(clippy::disallowed_methods)]
    let router = Router::new()
        .merge(api)
        .merge(http::mcp::router(&state))
        .merge(http::oauth::router())
        .route(
            "/api/v1/openapi.json",
            get(move || std::future::ready(openapi_json(spec.clone()))),
        )
        .route("/api", any(http::error::api_not_found))
        .route("/api/{*rest}", any(http::error::api_not_found))
        .method_not_allowed_fallback(http::error::method_not_allowed)
        .fallback(spa::serve)
        .layer(DefaultBodyLimit::max(JSON_BODY_LIMIT))
        // Runs after the CSRF check and inside the cookie refresh (its session lookup may slide it).
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            http::view_as::view_as,
        ))
        .layer(axum::middleware::from_fn(session::refresh_cookie))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            http::csrf::require_same_origin,
        ));

    http::middleware::apply(router, &state.config).with_state(state)
}

fn openapi_json(spec: Bytes) -> Response {
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ],
        spec,
    )
        .into_response()
}

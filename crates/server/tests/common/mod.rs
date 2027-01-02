//! Shared helpers for integration tests: a fresh app on a temporary SQLite database, request
//! helpers that behave like a browser on `PUBLIC_URL`, and a test world (DM, players A and B)
//! built through the real setup and invite flows.

#![allow(dead_code, clippy::unwrap_used, clippy::missing_panics_doc)]

pub mod canary;
pub mod canary_chat;
pub mod canary_maps;
pub mod canary_mcp;
pub mod canary_sheets;
pub mod chat;
pub mod fake_claude;
pub mod manager_fake;
pub mod mcp;
pub mod oauth;
pub mod process;
#[cfg(feature = "rag")]
pub mod rag_fake;
pub mod speech_fake;

use std::collections::HashMap;
use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, Response, StatusCode};
use http_body_util::BodyExt;
use loreforge_server::app::{AppState, build_router};
use loreforge_server::auth::limits::RateLimitConfig;
use loreforge_server::config::Config;
use loreforge_server::db::Db;
use loreforge_server::update::github::ReleaseSource;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

pub const ORIGIN: &str = "http://localhost:8080";
pub const PASSWORD: &str = "correct horse battery staple";

pub struct TestApp {
    pub router: Router,
    pub state: AppState,
    pub db: Db,
    // Keeps the temporary data directory alive for the duration of the test.
    _data_dir: TempDir,
}

pub struct Options<'a> {
    pub env: &'a [(&'a str, &'a str)],
    pub rate_limits: RateLimitConfig,
    pub peer: SocketAddr,
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            env: &[],
            rate_limits: RateLimitConfig::relaxed(),
            peer: SocketAddr::from(([198, 51, 100, 1], 50_000)),
        }
    }
}

impl TestApp {
    pub async fn new() -> Self {
        Self::with_options(Options::default()).await
    }

    /// An app whose `PUBLIC_URL` is `url` (for the https and non-loopback variants).
    pub async fn with_public_url(url: &str) -> Self {
        Self::with_env(&[("PUBLIC_URL", url)]).await
    }

    pub async fn with_env(env: &[(&str, &str)]) -> Self {
        Self::with_options(Options {
            env,
            ..Options::default()
        })
        .await
    }

    pub async fn with_options(options: Options<'_>) -> Self {
        let data_dir = tempfile::tempdir().unwrap();
        let mut vars: HashMap<String, String> = HashMap::from([
            (
                "DATA_DIR".to_owned(),
                data_dir.path().to_string_lossy().into_owned(),
            ),
            ("PUBLIC_URL".to_owned(), ORIGIN.to_owned()),
        ]);
        for (key, value) in options.env {
            vars.insert((*key).to_owned(), (*value).to_owned());
        }
        let config = Config::from_lookup(|key| vars.get(key).cloned()).unwrap();
        let db = Db::open(&config.database_path()).await.unwrap();
        let state =
            AppState::with_rate_limits(config, db.clone(), CancellationToken::new(), options.rate_limits);
        // No test may reach GitHub: update checks go nowhere unless a test sets up its own source.
        state.updates.use_source(ReleaseSource::unreachable());
        // Nor Discord: nothing listens there unless a test sets up its own stand-in.
        state.recorder.use_discord("http://127.0.0.1:1");
        let router = build_router(state.clone()).layer(MockConnectInfo(options.peer));
        Self {
            router,
            state,
            db,
            _data_dir: data_dir,
        }
    }

    /// Runs the derive job's queue to the end now (search and feeds are then complete).
    pub async fn drain(&self) -> usize {
        self.state.derive.drain(&self.db).await.unwrap()
    }

    pub async fn send(&self, request: Request<Body>) -> Response<Body> {
        self.router.clone().oneshot(request).await.unwrap()
    }

    pub async fn get(&self, uri: &str) -> Response<Body> {
        self.send(Request::get(uri).body(Body::empty()).unwrap()).await
    }

    /// A request as a browser on `PUBLIC_URL` would send it (same-origin `Origin` header).
    pub async fn call(
        &self,
        method: Method,
        uri: &str,
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> Response<Body> {
        let mut builder = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header("origin", self.state.config.public_origin.as_str());
        if let Some(cookie) = cookie {
            builder = builder.header("cookie", cookie);
        }
        let body = match body {
            Some(json) => {
                builder = builder.header("content-type", "application/json");
                Body::from(serde_json::to_vec(&json).unwrap())
            }
            None => Body::empty(),
        };
        self.send(builder.body(body).unwrap()).await
    }

    /// A request as someone viewing the wiki as another account (`X-View-As`).
    pub async fn call_viewing_as(
        &self,
        method: Method,
        uri: &str,
        cookie: Option<&str>,
        view_as: &str,
        body: Option<Value>,
    ) -> Response<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("origin", ORIGIN)
            .header("x-view-as", view_as);
        if let Some(cookie) = cookie {
            builder = builder.header("cookie", cookie);
        }
        let body = match body {
            Some(json) => {
                builder = builder.header("content-type", "application/json");
                Body::from(serde_json::to_vec(&json).unwrap())
            }
            None => Body::empty(),
        };
        self.send(builder.body(body).unwrap()).await
    }

    pub async fn get_as(&self, uri: &str, cookie: &str) -> Response<Body> {
        self.call(Method::GET, uri, Some(cookie), None).await
    }

    pub async fn post(&self, uri: &str, cookie: Option<&str>, body: Value) -> Response<Body> {
        self.call(Method::POST, uri, cookie, Some(body)).await
    }

    /// Completes first-run setup and returns the DM.
    pub async fn setup_dm(&self, username: &str) -> Actor {
        let token = self.state.setup.arm();
        let response = self
            .post(
                "/api/v1/auth/setup",
                None,
                json!({
                    "token": token.raw(),
                    "username": username,
                    "displayName": format!("DM {username}"),
                    "password": PASSWORD,
                }),
            )
            .await;
        Actor::from_sign_in(response, username).await
    }

    /// Creates an invite as `dm` and accepts it as a new player.
    pub async fn invite_player(&self, dm: &Actor, username: &str, display_name: &str) -> Actor {
        let created = self.post("/api/v1/invites", Some(&dm.cookie), json!({})).await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let token = invite_token(&body_json(created).await);
        let response = self
            .post(
                "/api/v1/invites/accept",
                None,
                json!({
                    "token": token,
                    "username": username,
                    "displayName": display_name,
                    "password": PASSWORD,
                }),
            )
            .await;
        Actor::from_sign_in(response, username).await
    }

    /// Signs in and returns a fresh session cookie.
    pub async fn login(&self, username: &str, password: &str) -> Response<Body> {
        self.post(
            "/api/v1/auth/login",
            None,
            json!({ "username": username, "password": password }),
        )
        .await
    }

    /// Uploads a file as a browser would (multipart, field `file`).
    pub async fn upload(&self, cookie: &str, filename: &str, bytes: &[u8]) -> Response<Body> {
        self.send(upload_request(cookie, filename, bytes)).await
    }

    /// A deterministic dump of the account tables, to prove a rejected request changed nothing.
    pub async fn snapshot(&self) -> Vec<String> {
        let mut rows = Vec::new();
        for query in [
            "SELECT hex(id) || '|' || username || '|' || display_name || '|' || role || '|' || active FROM users ORDER BY id",
            "SELECT hex(user_id) || '|' || password_hash FROM password_credentials ORDER BY user_id",
            "SELECT hex(token_hash) || '|' || hex(user_id) FROM sessions ORDER BY token_hash",
            "SELECT hex(id) || '|' || hex(user_id) || '|' || name || '|' || hex(token_hash) || '|' || scopes || '|' || tool_set || '|' || expires_at || '|' || coalesce(last_used_at, '') FROM api_tokens ORDER BY id",
            "SELECT key || '|' || state FROM modules ORDER BY key",
            "SELECT hex(id) || '|' || coalesce(used_at, '') || '|' || coalesce(revoked_at, '') FROM invites ORDER BY id",
            "SELECT hex(token_hash) || '|' || coalesce(used_at, '') FROM password_resets ORDER BY token_hash",
            "SELECT hex(id) || '|' || name || '|' || coalesce(summary, '') || '|' || audience_kind || coalesce(audience_players, '') || '|' || coalesce(hex(home_page_id), '') FROM universes ORDER BY id",
            "SELECT hex(id) || '|' || title || '|' || coalesce(summary, '') || '|' || coalesce(hex(parent_id), '') || '|' || audience_kind || coalesce(audience_players, '') || '|' || body || '|' || version || '|' || coalesce(deleted_at, '') FROM pages ORDER BY id",
            "SELECT hex(id) || '|' || name || '|' || player_visible FROM tags ORDER BY id",
            "SELECT hex(page_id) || '|' || hex(tag_id) FROM page_tags ORDER BY page_id, tag_id",
            "SELECT hex(id) || '|' || updated_at || '|' || snapshot FROM page_revisions ORDER BY id",
            "SELECT hex(source_page_id) || '|' || hex(target_page_id) || '|' || coalesce(slot_audience_kind, '') FROM page_refs ORDER BY source_page_id, target_page_id",
            "SELECT hex(id) || '|' || coalesce(hex(image_asset_id), '') || '|' || coalesce(image_alt, '') FROM pages ORDER BY id",
            "SELECT hex(id) || '|' || filename || '|' || format FROM assets ORDER BY id",
            "SELECT hex(asset_id) || '|' || hex(page_id) || '|' || coalesce(slot_audience_kind, '') FROM asset_refs ORDER BY asset_id, page_id",
            "SELECT hex(id) || '|' || title || '|' || coalesce(description, '') || '|' || coalesce(base_label, '') || '|' || audience_kind || coalesce(audience_players, '') || '|' || coalesce(hex(depicts_page_id), '') || '|' || coalesce(scale_distance, '') || coalesce(scale_unit, '') || '|' || coalesce(view_x, '') || coalesce(view_y, '') || coalesce(view_zoom, '') || '|' || updated_at FROM maps ORDER BY id",
            "SELECT hex(id) || '|' || kind || '|' || name || '|' || audience_kind || coalesce(audience_players, '') || '|' || default_on || '|' || opacity || '|' || position FROM map_layers ORDER BY id",
            "SELECT hex(id) || '|' || name || '|' || color || '|' || icon || '|' || audience_kind || coalesce(audience_players, '') || '|' || default_on || '|' || position FROM pin_groups ORDER BY id",
            "SELECT hex(id) || '|' || x || '|' || y || '|' || label || '|' || show_label || '|' || coalesce(icon, '') || coalesce(color, '') || '|' || coalesce(description, '') || '|' || coalesce(hex(link_page_id), '') || coalesce(hex(link_map_id), '') || '|' || coalesce(hex(floor_id), '') || coalesce(hex(group_id), '') || '|' || audience_kind || coalesce(audience_players, '') FROM pins ORDER BY id",
            "SELECT hex(id) || '|' || shape || '|' || label || '|' || show_label || '|' || coalesce(color, '') || '|' || coalesce(description, '') || '|' || coalesce(hex(link_page_id), '') || coalesce(hex(link_map_id), '') || '|' || coalesce(hex(floor_id), '') || coalesce(hex(group_id), '') || '|' || audience_kind || coalesce(audience_players, '') FROM map_areas ORDER BY id",
            "SELECT hex(id) || '|' || hex(map_id) || '|' || coalesce(hex(layer_id), '') || '|' || status || '|' || coalesce(format, '') FROM map_images ORDER BY id",
            "SELECT hex(id) || '|' || hex(user_id) || '|' || coalesce(hex(bound_viewer), '') || '|' || title || '|' || updated_at FROM conversations ORDER BY id",
            "SELECT hex(id) || '|' || hex(conversation_id) || '|' || seq || '|' || role || '|' || text || '|' || status || '|' || coalesce(tool, '') || '|' || coalesce(label, '') || '|' || coalesce(hex(target_id), '') FROM messages ORDER BY id",
            "SELECT hex(id) || '|' || hex(universe_id) || '|' || scope || '|' || status || '|' || pages_done FROM plot_hole_checks ORDER BY id",
            "SELECT hex(id) || '|' || hex(check_id) || '|' || title || '|' || coalesce(dismissed_at, '') FROM plot_hole_findings ORDER BY id",
            "SELECT hex(id) || '|' || title || '|' || coalesce(hex(page_id), '') || '|' || language || '|' || keep_audio FROM transcripts ORDER BY id",
            "SELECT hex(id) || '|' || hex(transcript_id) || '|' || speaker || '|' || status || '|' || has_audio FROM transcript_recordings ORDER BY id",
            "SELECT hex(recording_id) || '|' || seq || '|' || text || '|' || edited FROM transcript_lines ORDER BY recording_id, seq",
        ] {
            let found: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
                .fetch_all(&self.db.reader)
                .await
                .unwrap();
            rows.extend(found);
        }
        rows
    }
}

/// An upload as a browser would send it (multipart, field `file`).
pub fn upload_request(cookie: &str, filename: &str, bytes: &[u8]) -> Request<Body> {
    upload_to(Method::POST, "/api/v1/assets", cookie, filename, bytes)
}

/// A multipart upload (field `file`) to any endpoint.
pub fn upload_to(method: Method, uri: &str, cookie: &str, filename: &str, bytes: &[u8]) -> Request<Body> {
    let boundary = "loreforge-test-boundary";
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Request::builder()
        .method(method)
        .uri(uri)
        .header("origin", ORIGIN)
        .header("cookie", cookie)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap()
}

/// A signed-in person in a test.
#[derive(Debug, Clone)]
pub struct Actor {
    pub id: Uuid,
    pub username: String,
    /// The `Cookie` header value carrying the session.
    pub cookie: String,
}

impl Actor {
    pub async fn from_sign_in(response: Response<Body>, username: &str) -> Self {
        if response.status() != StatusCode::OK {
            let status = response.status();
            let body = String::from_utf8_lossy(&body_bytes(response).await).into_owned();
            panic!("sign-in for {username} failed with {status}: {body}");
        }
        let cookie = session_cookie(&response).expect("sign-in sets the session cookie");
        let body = body_json(response).await;
        // Setup and a recovery answer with the account next to the new recovery key (ADR-157).
        let me = if body["account"].is_object() {
            &body["account"]
        } else {
            &body
        };
        Self {
            id: me["id"].as_str().unwrap().parse().unwrap(),
            username: username.to_owned(),
            cookie,
        }
    }
}

/// The `name=value` part of the session `Set-Cookie`, usable as a `Cookie` header.
pub fn session_cookie(response: &Response<Body>) -> Option<String> {
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.contains("lf_session="))
        .and_then(|value| value.split(';').next())
        .map(str::to_owned)
}

/// Extracts the raw token from a created invite's `url` (`…/invite#token=…`).
pub fn invite_token(created: &Value) -> String {
    token_from_url(created["url"].as_str().unwrap())
}

pub fn token_from_url(url: &str) -> String {
    url.split("#token=").nth(1).unwrap().to_owned()
}

pub async fn body_bytes(response: Response<Body>) -> Vec<u8> {
    response.into_body().collect().await.unwrap().to_bytes().to_vec()
}

pub async fn body_json(response: Response<Body>) -> Value {
    serde_json::from_slice(&body_bytes(response).await).unwrap()
}

pub fn header<'a>(response: &'a Response<Body>, name: &str) -> Option<&'a str> {
    response.headers().get(name).and_then(|value| value.to_str().ok())
}

/// Asserts the status and the error code of an error response.
pub async fn assert_error(response: Response<Body>, status: StatusCode, code: &str) {
    assert_eq!(response.status(), status);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], code, "{body}");
}

/// A world with a DM and two players, built through the real flows.
pub struct World {
    pub app: TestApp,
    pub dm: Actor,
    pub a: Actor,
    pub b: Actor,
}

impl World {
    pub async fn new() -> Self {
        Self::on(TestApp::new().await).await
    }

    /// A world on an app with the given `PUBLIC_URL`.
    pub async fn with_public_url(url: &str) -> Self {
        Self::on(TestApp::with_public_url(url).await).await
    }

    /// A world on an app with extra environment (`RAG_URL`, ...).
    pub async fn with_env(env: &[(&str, &str)]) -> Self {
        Self::on(TestApp::with_env(env).await).await
    }

    async fn on(app: TestApp) -> Self {
        let dm = app.setup_dm("gamemaster").await;
        let a = app.invite_player(&dm, "player-a", "Player A").await;
        let b = app.invite_player(&dm, "player-b", "Player B").await;
        Self { app, dm, a, b }
    }
}

/// Builds world content through the API, as the DM.
impl World {
    /// Creates a universe with the given audience and returns its id.
    pub async fn universe(&self, name: &str, audience: Value) -> Uuid {
        let response = self
            .app
            .post(
                "/api/v1/universes",
                Some(&self.dm.cookie),
                json!({"name": name, "audience": audience}),
            )
            .await;
        assert_eq!(response.status(), StatusCode::CREATED, "creating universe {name}");
        body_json(response).await["id"].as_str().unwrap().parse().unwrap()
    }

    /// Creates a page and returns its id.
    pub async fn page(
        &self,
        universe: Uuid,
        title: &str,
        audience: Value,
        body: Value,
        parent: Option<Uuid>,
    ) -> Uuid {
        let response = self
            .app
            .post(
                "/api/v1/pages",
                Some(&self.dm.cookie),
                json!({"universeId": universe, "title": title, "audience": audience, "body": body, "parentId": parent}),
            )
            .await;
        let status = response.status();
        let created = body_json(response).await;
        assert_eq!(status, StatusCode::CREATED, "creating page {title}: {created}");
        created["id"].as_str().unwrap().parse().unwrap()
    }

    /// Creates a page of a kind with a sheet, and returns its id.
    pub async fn typed_page(
        &self,
        universe: Uuid,
        kind: &str,
        title: &str,
        audience: Value,
        sheet: Value,
        parent: Option<Uuid>,
    ) -> Uuid {
        let response = self
            .app
            .post(
                "/api/v1/pages",
                Some(&self.dm.cookie),
                json!({"universeId": universe, "kind": kind, "title": title, "audience": audience,
                       "sheet": sheet, "parentId": parent}),
            )
            .await;
        let status = response.status();
        let created = body_json(response).await;
        assert_eq!(status, StatusCode::CREATED, "creating {kind} {title}: {created}");
        created["id"].as_str().unwrap().parse().unwrap()
    }

    /// Creates a relation as the DM and returns its id.
    pub async fn relation(&self, request: Value) -> Uuid {
        let response = self
            .app
            .post("/api/v1/relations", Some(&self.dm.cookie), request.clone())
            .await;
        let status = response.status();
        let created = body_json(response).await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "creating relation {request}: {created}"
        );
        created["id"].as_str().unwrap().parse().unwrap()
    }

    /// Uploads a small test image as the DM and returns its id. Each `seed` gives other pixels,
    /// so other files and ETags.
    pub async fn image(&self, filename: &str, seed: u16) -> Uuid {
        let response = self.app.upload(&self.dm.cookie, filename, &test_png(seed)).await;
        let status = response.status();
        let created = body_json(response).await;
        assert_eq!(status, StatusCode::CREATED, "uploading {filename}: {created}");
        created["id"].as_str().unwrap().parse().unwrap()
    }

    /// Creates a map and returns its id.
    pub async fn map(&self, universe: Uuid, title: &str, audience: Value) -> Uuid {
        self.map_with(json!({"universeId": universe, "title": title, "audience": audience}))
            .await
    }

    /// Creates a map from a full request and returns its id.
    pub async fn map_with(&self, request: Value) -> Uuid {
        let response = self
            .app
            .post("/api/v1/maps", Some(&self.dm.cookie), request.clone())
            .await;
        let status = response.status();
        let created = body_json(response).await;
        assert_eq!(status, StatusCode::CREATED, "creating map {request}: {created}");
        created["id"].as_str().unwrap().parse().unwrap()
    }

    /// Adds a layer, group, pin or area (`part` is `layers`, `groups`, `pins` or `areas`) and returns
    /// its id.
    pub async fn map_part(&self, map: Uuid, part: &str, request: Value) -> Uuid {
        let response = self
            .app
            .post(
                &format!("/api/v1/maps/{map}/{part}"),
                Some(&self.dm.cookie),
                request.clone(),
            )
            .await;
        let status = response.status();
        let created = body_json(response).await;
        assert_eq!(status, StatusCode::CREATED, "adding {part} {request}: {created}");
        created["id"].as_str().unwrap().parse().unwrap()
    }

    /// Uploads an image to a map (`maps/{id}/image`) or a layer (`map-layers/{id}/image`),
    /// waits until it is processed, and returns the image's id.
    pub async fn map_image_at(&self, path: &str, bytes: &[u8]) -> Uuid {
        let response = self
            .app
            .send(upload_to(
                Method::PUT,
                &format!("/api/v1/{path}"),
                &self.dm.cookie,
                "map.png",
                bytes,
            ))
            .await;
        let status = response.status();
        let accepted = body_json(response).await;
        assert_eq!(status, StatusCode::ACCEPTED, "uploading to {path}: {accepted}");
        self.app.state.map_jobs.wait_idle().await;
        accepted["id"].as_str().unwrap().parse().unwrap()
    }

    pub async fn map_image(&self, map: Uuid, width: u32, height: u32, seed: u16) -> Uuid {
        self.map_image_at(&format!("maps/{map}/image"), &test_map_png(width, height, seed))
            .await
    }

    pub async fn layer_image(&self, layer: Uuid, width: u32, height: u32, seed: u16) -> Uuid {
        self.map_image_at(
            &format!("map-layers/{layer}/image"),
            &test_map_png(width, height, seed),
        )
        .await
    }

    /// A map as `cookie` sees it (`None` for a 404).
    pub async fn map_view(&self, map: Uuid, cookie: &str) -> Option<Value> {
        let response = self.app.get_as(&format!("/api/v1/maps/{map}"), cookie).await;
        if response.status() == StatusCode::NOT_FOUND {
            return None;
        }
        assert_eq!(response.status(), StatusCode::OK);
        Some(body_json(response).await)
    }

    /// A page as `cookie` sees it (`None` for a 404).
    pub async fn view(&self, page: Uuid, cookie: &str) -> Option<Value> {
        let response = self.app.get_as(&format!("/api/v1/pages/{page}"), cookie).await;
        if response.status() == StatusCode::NOT_FOUND {
            return None;
        }
        assert_eq!(response.status(), StatusCode::OK);
        Some(body_json(response).await)
    }

    /// The page's current version, as the DM sees it.
    pub async fn version(&self, page: Uuid) -> i64 {
        let view = body_json(
            self.app
                .get_as(&format!("/api/v1/pages/{page}"), &self.dm.cookie)
                .await,
        )
        .await;
        view["dm"]["version"].as_i64().unwrap()
    }

    /// Applies a change to a page as the DM, based on its current version.
    pub async fn update_page(&self, page: Uuid, mut change: Value) -> Response<Body> {
        change["version"] = json!(self.version(page).await);
        self.app
            .call(
                Method::PATCH,
                &format!("/api/v1/pages/{page}"),
                Some(&self.dm.cookie),
                Some(change),
            )
            .await
    }
}

/// Audience JSON shapes.
pub fn everyone() -> Value {
    json!({"kind": "allPlayers"})
}

pub fn dm_only() -> Value {
    json!({"kind": "dm"})
}

pub fn only(players: &[Uuid]) -> Value {
    json!({"kind": "players", "players": players})
}

/// Rich-text building blocks (TipTap JSON).
pub fn doc(content: Vec<Value>) -> Value {
    json!({"type": "doc", "content": content})
}

pub fn paragraph(text: &str) -> Value {
    json!({"type": "paragraph", "content": [{"type": "text", "text": text}]})
}

pub fn secret(audience: Value, text: &str) -> Value {
    json!({"type": "secretBlock", "attrs": {"id": null, "audience": audience, "label": null}, "content": [paragraph(text)]})
}

/// A PNG of 24 × 16 pixels whose colors depend on `seed`: its low byte sets the red channel, its
/// high byte shifts the green one.
pub fn test_png(seed: u16) -> Vec<u8> {
    let [low, high] = seed.to_le_bytes();
    let image = image::RgbImage::from_fn(24, 16, |x, y| {
        let x = u8::try_from(x).unwrap();
        let y = u8::try_from(y).unwrap();
        image::Rgb([
            low.wrapping_mul(37),
            x.wrapping_mul(9).wrapping_add(high.wrapping_mul(97)),
            y.wrapping_mul(13),
        ])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

/// A PNG map of `width` × `height` whose pixels depend on `seed` (so files and ETags differ).
pub fn test_map_png(width: u32, height: u32, seed: u16) -> Vec<u8> {
    let [low, high] = seed.to_le_bytes();
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        let x = u8::try_from(x % 256).unwrap();
        let y = u8::try_from(y % 256).unwrap();
        image::Rgb([
            low.wrapping_mul(37).wrapping_add(x),
            high.wrapping_mul(97).wrapping_add(y),
            x ^ y,
        ])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

/// A JPEG of `width` × `height` stored pixels tagged EXIF orientation 6 ("turn 90° clockwise"),
/// as phones write photos taken upright: it shows as `height` × `width`.
pub fn turned_jpeg(width: u32, height: u32, seed: u16) -> Vec<u8> {
    let [low, high] = seed.to_le_bytes();
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        let x = u8::try_from(x % 256).unwrap();
        let y = u8::try_from(y % 256).unwrap();
        image::Rgb([low.wrapping_add(x), high.wrapping_add(y), x ^ y])
    });
    let mut plain = std::io::Cursor::new(Vec::new());
    image.write_to(&mut plain, image::ImageFormat::Jpeg).unwrap();
    let plain = plain.into_inner();
    let mut exif = b"Exif\0\0".to_vec();
    exif.extend_from_slice(&turn_clockwise_exif());
    // An APP1 segment right after the start-of-image marker, as cameras write it.
    let mut tagged = plain[..2].to_vec();
    tagged.extend_from_slice(&[0xFF, 0xE1]);
    tagged.extend_from_slice(&u16::try_from(exif.len() + 2).unwrap().to_be_bytes());
    tagged.extend_from_slice(&exif);
    tagged.extend_from_slice(&plain[2..]);
    tagged
}

/// An image block (TipTap JSON).
pub fn image_block(asset: Uuid, alt: &str, caption: &str) -> Value {
    json!({"type": "image", "attrs": {"assetId": asset, "alt": alt, "caption": caption, "size": "medium"}})
}

pub fn mention(page: Uuid, label: &str) -> Value {
    json!({"type": "paragraph", "content": [
        {"type": "text", "text": "See "},
        {"type": "pageMention", "attrs": {"pageId": page, "label": label}}
    ]})
}

/// An EXIF block (TIFF, little-endian) whose one entry is orientation 6, "turn 90° clockwise".
fn turn_clockwise_exif() -> Vec<u8> {
    let mut exif = b"II*\0".to_vec();
    exif.extend_from_slice(&8u32.to_le_bytes());
    exif.extend_from_slice(&1u16.to_le_bytes());
    exif.extend_from_slice(&0x0112u16.to_le_bytes());
    exif.extend_from_slice(&3u16.to_le_bytes());
    exif.extend_from_slice(&1u32.to_le_bytes());
    exif.extend_from_slice(&6u32.to_le_bytes());
    exif.extend_from_slice(&0u32.to_le_bytes());
    exif
}

/// A valid RGBA PNG header claiming `width` × `height` pixels and tagged "turn 90° clockwise" (an
/// eXIf chunk), with no pixel data behind it.
pub fn turned_png_header(width: u32, height: u32) -> Vec<u8> {
    let mut png = oversized_png(width, height);
    // RGBA instead of RGB: the colour type in IHDR, and its checksum.
    png[25] = 6;
    let crc = crc32(&png[12..29]);
    png[29..33].copy_from_slice(&crc.to_be_bytes());
    let mut chunk = b"eXIf".to_vec();
    chunk.extend_from_slice(&turn_clockwise_exif());
    let mut exif = u32::try_from(chunk.len() - 4).unwrap().to_be_bytes().to_vec();
    exif.extend_from_slice(&chunk);
    exif.extend_from_slice(&crc32(&chunk).to_be_bytes());
    png.splice(33..33, exif);
    png
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A valid PNG header claiming `width` × `height` pixels, with no pixel data behind it.
pub fn oversized_png(width: u32, height: u32) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = b"IHDR".to_vec();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(&ihdr);
    png.extend_from_slice(&crc32(&ihdr).to_be_bytes());
    for (kind, data) in [(&b"IDAT"[..], &[0x78u8, 0x9c][..]), (b"IEND", &[])] {
        let mut chunk = kind.to_vec();
        chunk.extend_from_slice(data);
        png.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        png.extend_from_slice(&chunk);
        png.extend_from_slice(&crc32(&chunk).to_be_bytes());
    }
    png
}

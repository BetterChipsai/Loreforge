//! Shared helpers for integration tests: a fresh app on a temporary SQLite database.

#![allow(dead_code, clippy::unwrap_used)]

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use http_body_util::BodyExt;
use loreforge_server::app::{AppState, build_router};
use loreforge_server::config::Config;
use loreforge_server::db::Db;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

pub struct TestApp {
    pub router: Router,
    pub db: Db,
    // Keeps the temporary data directory alive for the duration of the test.
    _data_dir: TempDir,
}

impl TestApp {
    pub async fn new() -> Self {
        Self::with_env(&[]).await
    }

    pub async fn with_env(extra: &[(&str, &str)]) -> Self {
        let data_dir = tempfile::tempdir().unwrap();
        let mut vars: HashMap<String, String> = HashMap::from([
            (
                "DATA_DIR".to_owned(),
                data_dir.path().to_string_lossy().into_owned(),
            ),
            ("PUBLIC_URL".to_owned(), "http://localhost:8080".to_owned()),
        ]);
        for (key, value) in extra {
            vars.insert((*key).to_owned(), (*value).to_owned());
        }
        let config = Config::from_lookup(|key| vars.get(key).cloned()).unwrap();
        let db = Db::open(&config.database_path()).await.unwrap();
        let state = AppState::new(config, db.clone(), CancellationToken::new());
        Self {
            router: build_router(state),
            db,
            _data_dir: data_dir,
        }
    }

    pub async fn send(&self, request: Request<Body>) -> Response<Body> {
        self.router.clone().oneshot(request).await.unwrap()
    }

    pub async fn get(&self, uri: &str) -> Response<Body> {
        self.send(Request::get(uri).body(Body::empty()).unwrap()).await
    }
}

pub async fn body_bytes(response: Response<Body>) -> Vec<u8> {
    response.into_body().collect().await.unwrap().to_bytes().to_vec()
}

pub async fn body_json(response: Response<Body>) -> serde_json::Value {
    serde_json::from_slice(&body_bytes(response).await).unwrap()
}

pub fn header<'a>(response: &'a Response<Body>, name: &str) -> Option<&'a str> {
    response.headers().get(name).and_then(|value| value.to_str().ok())
}

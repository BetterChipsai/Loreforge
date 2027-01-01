//! The client for the speech-to-text service. Every answer is read up to a limit, as the contract
//! describes it, and nothing of it reaches a browser unread: lines are cleaned by the domain, errors
//! become codes of Loreforge's own.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, Method, StatusCode, header};
use futures_util::StreamExt;
use futures_util::stream::{self, BoxStream};
use loreforge_domain::transcripts::SpokenLanguage;
use reqwest::{RequestBuilder, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::sync::{Notify, OnceCell, Semaphore};
use url::Url;
use uuid::Uuid;

use super::{CONTRACT_HEADER, CONTRACT_VERSION, KEY};
use crate::http::ApiError;

/// The largest recording the service takes unless it says otherwise (`SPEECH_MAX_UPLOAD_MB`).
pub const MAX_UPLOAD_BYTES: u64 = 4096 * 1024 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// An answer without a file: the service reads a few small files for it.
const TIMEOUT: Duration = Duration::from_secs(15);
/// The longest pause within an upload or a playback.
const IDLE: Duration = Duration::from_secs(60);
/// An upload may take its size at this rate, and [`UPLOAD_MARGIN`] on top.
const SLOWEST_UPLOAD: u64 = 100 * 1024;
const UPLOAD_MARGIN: Duration = Duration::from_secs(600);
/// A transcript of many hours has a few megabytes.
const MAX_JSON: usize = 32 * 1024 * 1024;
const MAX_ERROR: usize = 16 * 1024;
/// Uploads at once: a DM adds one file after the other.
const UPLOADS: usize = 2;
const PLAYBACKS: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("this server has no module manager, so no speech-to-text service")]
    NotSetUp,
    #[error("the speech-to-text service can't be reached: {0}")]
    Transport(#[source] reqwest::Error),
    #[error("the speech-to-text service took too long")]
    Timeout,
    #[error("the speech-to-text service answered with {status} ({code})")]
    Refused { status: StatusCode, code: String },
    #[error("the speech-to-text service speaks another contract ({0})")]
    OtherContract(String),
    #[error("the speech-to-text service sent an answer that can't be read: {0}")]
    Malformed(String),
    #[error("the token for the speech-to-text service can't be read or made: {0}")]
    Token(#[source] io::Error),
}

impl Failure {
    fn is(&self, expected: StatusCode) -> bool {
        matches!(self, Self::Refused { status, .. } if *status == expected)
    }

    pub fn is_missing(&self) -> bool {
        self.is(StatusCode::NOT_FOUND)
    }

    /// What a DM who waits for the answer is told.
    pub fn into_api(self) -> ApiError {
        match &self {
            Self::Refused { code, .. } if code == "not_audio" => return ApiError::recording_not_audio(),
            Self::Refused { code, .. } if code == "insufficient_storage" => {
                return ApiError::recording_no_space();
            }
            Self::Refused { code, .. } if code == "too_large" => return crate::routes::assets::too_large(),
            Self::Refused { code, .. } if code == "not_found" => return ApiError::not_found(),
            _ => {}
        }
        tracing::warn!(error = %self, "speech to text is unavailable");
        ApiError::speech_unavailable()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Status {
    pub ready: bool,
    pub device: Option<String>,
    pub max_upload_bytes: u64,
    pub running: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Recording {
    pub id: String,
    pub duration_ms: Option<i64>,
}

#[derive(Deserialize)]
struct Recordings {
    recordings: Vec<Recording>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Transcript {
    pub status: String,
    pub position_ms: i64,
    pub error: Option<String>,
    #[serde(default)]
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Line {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
}

/// Sound streaming from the service: a whole recording, or the part a player asked for.
pub struct Sound {
    pub status: StatusCode,
    pub media_type: Option<String>,
    pub length: Option<u64>,
    /// Which part it is, as `bytes 0-99/200`.
    pub range: Option<HeaderValue>,
    pub chunks: BoxStream<'static, io::Result<Bytes>>,
    pub permit: tokio::sync::OwnedSemaphorePermit,
}

#[derive(Debug, Clone)]
struct Service {
    base: Url,
    token: String,
}

/// Loreforge's side of the module: the service's client, and what the background work shares.
#[derive(Clone)]
pub struct Speech {
    inner: Arc<Inner>,
}

struct Inner {
    http: reqwest::Client,
    /// Where the service's token is kept; `None` without a module manager.
    data_dir: Option<PathBuf>,
    service: OnceCell<Service>,
    uploads: Semaphore,
    playbacks: Arc<Semaphore>,
    on_its_way: Mutex<HashSet<Uuid>>,
    wake: Notify,
    poll: Mutex<Duration>,
    /// Whether the service is a development one, which nobody installs ([`development_service`]).
    development: bool,
}

/// `LOREFORGE_DEV_SPEECH_URL`, in `dev-tools` builds only (development and end-to-end tests, never
/// the release image): a service at this `http` address counts as the installed module. Its token
/// is [`DEVELOPMENT_TOKEN`].
#[cfg(feature = "dev-tools")]
fn development_service() -> Option<Service> {
    const ENV: &str = "LOREFORGE_DEV_SPEECH_URL";
    let raw = std::env::var(ENV).ok()?;
    match Url::parse(raw.trim()) {
        Ok(base) if base.scheme() == "http" && base.host_str().is_some() => {
            tracing::warn!("speech to text uses a development service ({ENV})");
            Some(Service {
                base,
                token: DEVELOPMENT_TOKEN.to_owned(),
            })
        }
        _ => {
            tracing::warn!("{ENV} is not an http address; ignoring it");
            None
        }
    }
}

#[cfg(feature = "dev-tools")]
const DEVELOPMENT_TOKEN: &str = "development-speech-to-text-token";

#[cfg(not(feature = "dev-tools"))]
fn development_service() -> Option<Service> {
    None
}

impl std::fmt::Debug for Speech {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Speech").finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A recording's name at the service.
pub fn name(id: Uuid) -> String {
    id.simple().to_string()
}

impl Speech {
    /// `managed`: whether a module manager can install the service.
    pub fn new(data_dir: &Path, managed: bool) -> Self {
        let http = crate::net::client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .connect_timeout(CONNECT_TIMEOUT)
            .user_agent(format!("loreforge-speech/{}", crate::version::current()))
            .build()
            .expect("the speech client always builds");
        let service = development_service();
        let development = service.is_some();
        Self {
            inner: Arc::new(Inner {
                http,
                data_dir: managed.then(|| data_dir.to_owned()),
                service: OnceCell::new_with(service),
                uploads: Semaphore::new(UPLOADS),
                playbacks: Arc::new(Semaphore::new(PLAYBACKS)),
                on_its_way: Mutex::default(),
                wake: Notify::new(),
                // A fake is done at once, so the browser tests needn't wait.
                poll: Mutex::new(match development {
                    true => Duration::from_millis(250),
                    false => super::work::POLL,
                }),
                development,
            }),
        }
    }

    /// Uses the service at `base` instead of the one the manager installs (tests). Only before the
    /// first request.
    pub fn serve_from(&self, base: Url, token: &str) {
        let token = token.to_owned();
        let _ = self.inner.service.set(Service { base, token });
    }

    /// Whether the service is there without having been installed.
    pub(super) fn is_development(&self) -> bool {
        self.inner.development
    }

    /// How often the background work asks while something is being transcribed (tests shorten it).
    pub fn set_poll(&self, every: Duration) {
        *lock(&self.inner.poll) = every;
    }

    pub(super) fn poll(&self) -> Duration {
        *lock(&self.inner.poll)
    }

    /// Tells the background work that there is something to do.
    pub fn wake(&self) {
        self.inner.wake.notify_one();
    }

    pub(super) async fn woken(&self) {
        self.inner.wake.notified().await;
    }

    pub(super) fn on_its_way(&self) -> MutexGuard<'_, HashSet<Uuid>> {
        lock(&self.inner.on_its_way)
    }

    async fn service(&self) -> Result<&Service, Failure> {
        self.inner
            .service
            .get_or_try_init(|| async {
                let data_dir = self.inner.data_dir.clone().ok_or(Failure::NotSetUp)?;
                let token = tokio::task::spawn_blocking(move || {
                    crate::module_manager::token::service_token(&data_dir, KEY)
                })
                .await
                .map_err(|err| Failure::Token(io::Error::other(err)))?
                .map_err(Failure::Token)?;
                // Its name on the network it shares with Loreforge (ADR-163).
                let base = Url::parse(&format!("http://mod-{KEY}:8000/"))
                    .map_err(|err| Failure::Malformed(err.to_string()))?;
                Ok(Service { base, token })
            })
            .await
    }

    async fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder, Failure> {
        let service = self.service().await?;
        let mut url = service.base.clone();
        if let Ok(mut segments) = url.path_segments_mut() {
            segments.pop_if_empty().push("api").extend(path);
        }
        Ok(self.inner.http.request(method, url).bearer_auth(&service.token))
    }

    async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, Failure> {
        let bytes = within(TIMEOUT, async { read(send(request).await?, MAX_JSON).await }).await?;
        serde_json::from_slice(&bytes).map_err(|err| Failure::Malformed(err.to_string()))
    }

    async fn done(&self, request: RequestBuilder) -> Result<(), Failure> {
        within(TIMEOUT, send(request)).await.map(drop)
    }

    pub async fn status(&self) -> Result<Status, Failure> {
        self.json(self.request(Method::GET, &["status"]).await?).await
    }

    /// Every recording the service has.
    pub async fn recordings(&self) -> Result<Vec<Recording>, Failure> {
        let all: Recordings = self
            .json(self.request(Method::GET, &["recordings"]).await?)
            .await?;
        Ok(all.recordings)
    }

    /// Passes a recording of `length` bytes on as it arrives.
    pub async fn upload(&self, id: Uuid, length: u64, body: Body) -> Result<Recording, ApiError> {
        let _permit = self.inner.uploads.try_acquire().map_err(|_| ApiError::busy())?;
        let broke_off = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let request = self
            .request(Method::PUT, &["recordings", &name(id)])
            .await
            .map_err(Failure::into_api)?
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_LENGTH, HeaderValue::from(length))
            .body(reqwest::Body::wrap_stream(passed_on(
                body,
                length,
                broke_off.clone(),
            )));
        let longest = UPLOAD_MARGIN + Duration::from_secs(length / SLOWEST_UPLOAD);
        let answer = within(longest, async { read(send(request).await?, MAX_JSON).await }).await;
        if broke_off.load(std::sync::atomic::Ordering::Acquire) {
            return Err(ApiError::recording_broke_off());
        }
        let bytes = answer.map_err(Failure::into_api)?;
        serde_json::from_slice(&bytes).map_err(|err| Failure::Malformed(err.to_string()).into_api())
    }

    /// Deletes a recording and its transcript. One the service doesn't have is no failure.
    pub async fn delete(&self, id: Uuid) -> Result<(), Failure> {
        self.done(self.request(Method::DELETE, &["recordings", &name(id)]).await?)
            .await
    }

    /// Has a recording transcribed, from its beginning.
    pub async fn transcribe(&self, id: Uuid, language: SpokenLanguage) -> Result<(), Failure> {
        let request = self
            .request(Method::PUT, &["recordings", &name(id), "transcript"])
            .await?
            .header(header::CONTENT_TYPE, "application/json")
            .body(serde_json::json!({ "language": language.as_str() }).to_string());
        self.done(request).await
    }

    /// Deletes a recording's transcript at the service, or stops it. The recording stays.
    pub async fn forget_transcript(&self, id: Uuid) -> Result<(), Failure> {
        self.done(
            self.request(Method::DELETE, &["recordings", &name(id), "transcript"])
                .await?,
        )
        .await
    }

    pub async fn transcript(&self, id: Uuid) -> Result<Transcript, Failure> {
        self.json(
            self.request(Method::GET, &["recordings", &name(id), "transcript"])
                .await?,
        )
        .await
    }

    /// The sound of a recording, or the part `range` names.
    pub async fn sound(&self, id: Uuid, range: Option<HeaderValue>) -> Result<Sound, ApiError> {
        let permit = self
            .inner
            .playbacks
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::busy())?;
        let mut request = self
            .request(Method::GET, &["recordings", &name(id), "audio"])
            .await
            .map_err(Failure::into_api)?;
        if let Some(range) = range {
            request = request.header(header::RANGE, range);
        }
        let response = match within(TIMEOUT, send(request)).await {
            Ok(response) => response,
            Err(err) if err.is(StatusCode::RANGE_NOT_SATISFIABLE) => {
                return Err(ApiError::invalid_range());
            }
            Err(err) => return Err(err.into_api()),
        };
        let header = |name| response.headers().get(name).cloned();
        Ok(Sound {
            status: response.status(),
            media_type: header(header::CONTENT_TYPE).and_then(|value| value.to_str().ok().map(str::to_owned)),
            length: response.content_length(),
            range: header(header::CONTENT_RANGE),
            chunks: chunks(response),
            permit,
        })
    }
}

async fn within<T>(
    timeout: Duration,
    answer: impl Future<Output = Result<T, Failure>>,
) -> Result<T, Failure> {
    tokio::time::timeout(timeout, answer)
        .await
        .map_err(|_| Failure::Timeout)?
}

fn transport(err: reqwest::Error) -> Failure {
    Failure::Transport(err.without_url())
}

/// Sends a request. Anything but a success is a [`Failure`].
async fn send(request: RequestBuilder) -> Result<Response, Failure> {
    let response = request.send().await.map_err(transport)?;
    let version = response
        .headers()
        .get(CONTRACT_HEADER)
        .map(|value| value.to_str().unwrap_or("unreadable").to_owned());
    if version.as_deref().and_then(|version| version.parse().ok()) != Some(CONTRACT_VERSION) {
        return Err(Failure::OtherContract(
            version.map_or("none".to_owned(), |version| version.chars().take(20).collect()),
        ));
    }
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let code = read(response, MAX_ERROR)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ErrorBody>(&bytes).ok())
        .map(|body| body.error.chars().take(64).collect())
        .unwrap_or_default();
    Err(Failure::Refused { status, code })
}

async fn read(mut response: Response, most: usize) -> Result<Vec<u8>, Failure> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport)? {
        if body.len() + chunk.len() > most {
            return Err(Failure::Malformed("it is too long".to_owned()));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn chunks(response: Response) -> BoxStream<'static, io::Result<Bytes>> {
    stream::try_unfold(response, |mut response| async move {
        match tokio::time::timeout(IDLE, response.chunk()).await {
            Err(_) => Err(io::Error::from(io::ErrorKind::TimedOut)),
            Ok(Err(err)) => Err(io::Error::other(err.without_url())),
            Ok(Ok(chunk)) => Ok(chunk.map(|chunk| (chunk, response))),
        }
    })
    .boxed()
}

/// The browser's upload for the service. It ends with an error, and sets `broke_off`, if the
/// browser stops sending or sends another length than it said.
fn passed_on(
    body: Body,
    length: u64,
    broke_off: Arc<std::sync::atomic::AtomicBool>,
) -> impl futures_util::Stream<Item = io::Result<Bytes>> + Send + 'static {
    stream::try_unfold((body.into_data_stream(), 0u64), move |(mut body, sent)| {
        let broke_off = broke_off.clone();
        async move {
            let next = match tokio::time::timeout(IDLE, body.next()).await {
                Ok(Some(Ok(chunk))) if sent + chunk.len() as u64 <= length => {
                    let sent = sent + chunk.len() as u64;
                    return Ok(Some((chunk, (body, sent))));
                }
                Ok(None) if sent == length => return Ok(None),
                other => other,
            };
            broke_off.store(true, std::sync::atomic::Ordering::Release);
            Err(io::Error::other(match next {
                Err(_) => "the browser stopped sending",
                Ok(Some(Err(_))) => "the browser went away",
                Ok(_) => "the browser sent another length than it said",
            }))
        }
    })
}

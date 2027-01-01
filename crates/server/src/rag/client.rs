//! The gateway's client for the RAG service (`modules/dnd-rag/contract/README.md`).
//!
//! Plain HTTP/1 on the internal network: no proxy, no redirects, no cookies, a 3 s connect timeout
//! and a timeout per call. The bearer token goes on every request, marked sensitive; it, the
//! service's session ids and its headers never reach the browser. JSON answers are read up to
//! 8 MiB and converted by [`super::upstream`]; files stream through. Each kind of call has its own
//! small concurrency limit, so one DM can't flood the service.
//!
//! Every failure maps to an existing error code: the service being away, slow, misconfigured or
//! talking nonsense is `503 unavailable`; what it doesn't have is `404 not_found`; a full queue or
//! limit is `429 busy`.

use std::fmt;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, StatusCode, header};
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use loreforge_domain::rag::{RagEntityView, RagJobView, RagLookupView, RagStatusView, RagTurnView};
use reqwest::{Method, RequestBuilder, Response};
use serde::Serialize;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, oneshot};
use url::Url;

use super::config::{RagSettings, RagToken};
use super::upstream::{self, Malformed};
use crate::http::ApiError;

const MIB: u64 = 1024 * 1024;
/// The largest JSON answer read from the service.
const MAX_JSON: u64 = 8 * MIB;
/// The largest error body read, for its code.
const MAX_ERROR: u64 = 64 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(30);
/// Jobs, the upload check and forgetting a conversation.
const LIGHT_TIMEOUT: Duration = Duration::from_secs(15);
/// Page pictures and single Foundry documents: until the headers, then between chunks.
const FILE_TIMEOUT: Duration = Duration::from_secs(60);
const FILE_IDLE: Duration = Duration::from_secs(30);
/// The whole-library export is built before it is sent.
const EXPORT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const EXPORT_IDLE: Duration = Duration::from_secs(60);
/// The slowest an upload may be on average: 256 KiB/s (a 2 Mbit/s uplink)…
const UPLOAD_MIN_RATE: u64 = 256 * 1024;
/// …with this much more time on top, for the answer and slow patches.
const UPLOAD_GRACE: Duration = Duration::from_secs(10 * 60);

/// An upload's time limits, besides its overall one ([`upload_cap`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadTimeouts {
    /// While the body is sent, the longest pause in it: the browser not sending, or the service
    /// not reading.
    pub idle: Duration,
    /// After the last byte, how long the service has to store the book and answer.
    pub answer: Duration,
}

impl Default for UploadTimeouts {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(60),
            answer: Duration::from_secs(5 * 60),
        }
    }
}

/// The longest a whole upload of `length` bytes may take, from its first byte to the answer.
pub fn upload_cap(length: u64) -> Duration {
    Duration::from_secs(length / UPLOAD_MIN_RATE) + UPLOAD_GRACE
}

/// The chat request's body.
#[derive(Serialize)]
struct ChatRequest<'a> {
    session_id: &'a str,
    message: &'a str,
    llm: ChatLlm<'a>,
}

/// The language model for a turn: the service has none of its own (ADR-161).
#[derive(Serialize)]
struct ChatLlm<'a> {
    model: &'a str,
    /// Ollama's `think`; `null` sends nothing.
    think: &'a Option<serde_json::Value>,
}

/// The model Sourcebooks asks for: the one the Assistant uses (ADR-161), with its thinking.
#[derive(Debug, Clone, PartialEq)]
pub struct RagModel {
    /// The Ollama name, as the Assistant asks for it.
    pub name: String,
    /// Ollama's `think` for it; `None` sends nothing.
    pub think: Option<serde_json::Value>,
}

/// The upload preflight's body.
#[derive(Serialize)]
struct PreflightRequest<'a> {
    name: &'a str,
    size: u64,
}

/// The gateway, shared by every request. Off (every call `503`, the status says so) unless
/// `RAG_URL` and `RAG_TOKEN` are set, or `MODMAN_URL` (the module manager installs the service).
#[derive(Clone, Default)]
pub struct Gateway {
    inner: Option<Arc<Inner>>,
}

struct Inner {
    http: reqwest::Client,
    base: Url,
    token: RagToken,
    /// Whether `RAG_URL` and `RAG_TOKEN` were set by hand.
    manual: bool,
    max_upload_bytes: u64,
    chat_timeout: Duration,
    /// Status, jobs, the upload check and forgetting a conversation.
    light: Arc<Semaphore>,
    /// Lookups and entities.
    lookups: Arc<Semaphore>,
    /// Page pictures.
    images: Arc<Semaphore>,
    /// Single Foundry documents.
    foundry: Arc<Semaphore>,
    /// The whole-library export.
    export: Arc<Semaphore>,
    /// One chat answer at a time: each runs the language model. Held until the service has
    /// answered, even when the DM went away before.
    chat: Arc<Semaphore>,
    /// One book upload at a time.
    uploads: Arc<Semaphore>,
    upload_timeouts: Mutex<UploadTimeouts>,
}

impl fmt::Debug for Gateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.inner {
            None => f.write_str("Gateway(not configured)"),
            Some(inner) => f
                .debug_struct("Gateway")
                .field("base", &inner.base.as_str())
                .field("token", &inner.token)
                .finish_non_exhaustive(),
        }
    }
}

/// Why a call to the service failed. Logged (as the source of a `503`), never sent.
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("could not reach the RAG service: {0}")]
    Transport(reqwest::Error),
    #[error("the RAG service did not answer in time")]
    Timeout,
    #[error("the RAG service refused RAG_TOKEN: set the same token on both sides")]
    Unauthorized,
    #[error(
        "the RAG service speaks version {0} of its contract, not {ours}: update Loreforge and Sourcebooks",
        ours = super::CONTRACT_VERSION
    )]
    OtherContract(String),
    #[error("the RAG service answered {status} ({code})")]
    Status { status: StatusCode, code: String },
    #[error(transparent)]
    Malformed(#[from] Malformed),
    #[error("the RAG service's answer is larger than this gateway accepts")]
    TooLarge,
}

impl Failure {
    fn transport(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            Self::Timeout
        } else {
            // Without the URL: it can carry the DM's query.
            Self::Transport(err.without_url())
        }
    }
}

/// What a call was, for mapping the service's answers to this API's errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    Lookup,
    /// An entity, a page picture, a Foundry document or a job, by id.
    ById,
    ExportAll,
    Chat,
    Forget,
    Upload,
    Jobs,
}

/// Sourcebooks isn't set up: an expected state, so nothing is logged.
pub fn not_configured() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
        "Sourcebooks is not set up on this server.",
    )
}

pub fn invalid_query() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_query",
        "The lookup parameters are not valid.",
    )
}

pub fn invalid_upload() -> ApiError {
    ApiError::bad_request(
        "invalid_upload",
        "Send one PDF with its Content-Length and a valid file name ending in .pdf.",
    )
}

pub fn book_exists() -> ApiError {
    ApiError::conflict(
        "invalid_upload",
        "A book with this file name is already in the library. Rename the file to add it again.",
    )
}

pub fn export_in_progress() -> ApiError {
    ApiError::conflict(
        "download_in_progress",
        "The library is already being exported. Try again when that download has finished.",
    )
}

pub fn invalid_message() -> ApiError {
    ApiError::invalid_field("invalid_body", "Messages are 1–2000 characters.", "message")
}

impl Failure {
    /// The error this API answers with.
    pub fn into_api(self, call: Call) -> ApiError {
        let (status, code) = match self {
            Self::Status { status, code } => (status, code),
            // `unavailable` logs the source at error level: a wrong token, or a service that
            // waits for its update, says so.
            other => return ApiError::unavailable(other),
        };
        match (status.as_u16(), call) {
            (429, _) => ApiError::busy(),
            // Every id was checked against the contract: a 400 means the service doesn't have it.
            (400 | 404, Call::ById) => ApiError::not_found(),
            (400, Call::Lookup) => invalid_query(),
            (400, Call::Chat) => invalid_message(),
            (400, Call::Upload) => invalid_upload(),
            (409, Call::Upload) if code == "exists" => book_exists(),
            (409, Call::ExportAll) => export_in_progress(),
            (413, Call::Upload) => crate::routes::assets::too_large(),
            _ => ApiError::unavailable(Self::Status { status, code }),
        }
    }
}

/// A file streaming from the service, read with an idle timeout.
pub struct UpstreamBody {
    /// The length the service declared.
    pub length: Option<u64>,
    pub chunks: BoxStream<'static, io::Result<Bytes>>,
}

fn body_stream(response: Response, idle: Duration) -> BoxStream<'static, io::Result<Bytes>> {
    futures_util::stream::try_unfold(response, move |mut response| async move {
        match tokio::time::timeout(idle, response.chunk()).await {
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the RAG service stopped sending",
            )),
            Ok(Err(err)) => Err(io::Error::other(err.without_url())),
            Ok(Ok(None)) => Ok(None),
            Ok(Ok(Some(chunk))) => Ok(Some((chunk, response))),
        }
    })
    .boxed()
}

impl Gateway {
    /// The gateway for `settings`. When the module manager installs the service, its token is
    /// read from `data_dir`, or made there on first start; if that fails, the module stays off.
    pub fn new(settings: Option<&RagSettings>, data_dir: &std::path::Path) -> Self {
        let Some(settings) = settings else {
            return Self { inner: None };
        };
        let (token, manual) = match &settings.token {
            Some(token) => (token.clone(), true),
            None => match super::config::token_in(data_dir) {
                Ok(token) => (token, false),
                Err(err) => {
                    tracing::error!(
                        error = %err,
                        "Sourcebooks stays off: its token in DATA_DIR can't be read or made"
                    );
                    return Self { inner: None };
                }
            },
        };
        let http = crate::net::client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .connect_timeout(CONNECT_TIMEOUT)
            .pool_idle_timeout(Duration::from_secs(30))
            .user_agent(format!("loreforge-gateway/{}", crate::version::current()))
            .build()
            .expect("the gateway's client always builds");
        let semaphore = |permits| Arc::new(Semaphore::new(permits));
        Self {
            inner: Some(Arc::new(Inner {
                http,
                base: settings.url.clone(),
                token,
                manual,
                max_upload_bytes: settings.max_upload_bytes,
                chat_timeout: settings.chat_timeout,
                light: semaphore(4),
                lookups: semaphore(4),
                images: semaphore(3),
                foundry: semaphore(2),
                export: semaphore(1),
                chat: semaphore(1),
                uploads: semaphore(1),
                upload_timeouts: Mutex::new(UploadTimeouts::default()),
            })),
        }
    }

    pub fn is_configured(&self) -> bool {
        self.inner.is_some()
    }

    /// Whether `RAG_URL` and `RAG_TOKEN` were set by hand (not by the module manager's install).
    pub fn is_manual(&self) -> bool {
        self.inner.as_ref().is_some_and(|inner| inner.manual)
    }

    /// The token the service expects, which an install hands to the manager.
    pub fn service_token(&self) -> Option<&RagToken> {
        self.inner.as_ref().map(|inner| &inner.token)
    }

    /// Changes the upload time limits (tests: a service that stops reading or never answers).
    pub fn set_upload_timeouts(&self, timeouts: UploadTimeouts) {
        if let Some(inner) = &self.inner {
            *lock(&inner.upload_timeouts) = timeouts;
        }
    }

    fn inner(&self) -> Result<&Inner, ApiError> {
        self.inner.as_deref().ok_or_else(not_configured)
    }

    /// The largest upload passed on, once configured.
    pub fn max_upload_bytes(&self) -> Result<u64, ApiError> {
        self.inner().map(|inner| inner.max_upload_bytes)
    }

    /// The module's status. Never fails: an unconfigured module answers without a network call,
    /// and a service that doesn't answer properly is `reachable: false`.
    pub async fn status(&self, model: Option<&RagModel>) -> RagStatusView {
        let Some(inner) = self.inner.as_deref() else {
            return upstream::unconfigured_status();
        };
        let max_upload_mb = inner.max_upload_bytes / MIB;
        let mut url = inner.url(&["api", "status"]);
        if let Some(model) = model {
            url.query_pairs_mut().append_pair("model", &model.name);
        }
        let fetched = tokio::time::timeout(STATUS_TIMEOUT, async {
            let _permit = inner.light.acquire().await;
            let bytes = inner
                .json(inner.request(Method::GET, url), STATUS_TIMEOUT)
                .await?;
            Ok::<_, Failure>(upstream::parse::<upstream::Status>(&bytes)?)
        })
        .await;
        match fetched {
            Ok(Ok(status)) => status.into_view(max_upload_mb, model.map(|model| model.name.as_str())),
            Ok(Err(err @ Failure::OtherContract(_))) => {
                tracing::warn!(error = %err, "Sourcebooks is paused");
                upstream::outdated_status(max_upload_mb)
            }
            Ok(Err(Failure::Unauthorized)) => {
                tracing::error!("the RAG service refused RAG_TOKEN: set the same token on both sides");
                upstream::unreachable_status(max_upload_mb)
            }
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "the RAG service is unavailable");
                upstream::unreachable_status(max_upload_mb)
            }
            Err(_) => {
                tracing::warn!("the RAG service did not answer its status in time");
                upstream::unreachable_status(max_upload_mb)
            }
        }
    }

    /// A lookup: `q` and `pick` are already validated.
    pub async fn lookup(&self, q: &str, pick: Option<u8>) -> Result<RagLookupView, ApiError> {
        let inner = self.inner()?;
        let _permit = try_permit(&inner.lookups)?;
        let mut url = inner.url(&["api", "ask"]);
        url.query_pairs_mut().append_pair("q", q);
        if let Some(pick) = pick {
            url.query_pairs_mut().append_pair("pick", &pick.to_string());
        }
        let bytes = inner
            .json(inner.request(Method::GET, url), LOOKUP_TIMEOUT)
            .await
            .map_err(|err| err.into_api(Call::Lookup))?;
        let lookup: upstream::Lookup = upstream::parse(&bytes).map_err(unavailable)?;
        Ok(lookup.into_view())
    }

    pub async fn entity(&self, id: &str) -> Result<RagEntityView, ApiError> {
        let inner = self.inner()?;
        let _permit = try_permit(&inner.lookups)?;
        let bytes = inner
            .json(inner.get(&["api", "entities", id]), LOOKUP_TIMEOUT)
            .await
            .map_err(|err| err.into_api(Call::ById))?;
        upstream::parse::<upstream::Entity>(&bytes)
            .and_then(upstream::Entity::into_view)
            .map_err(unavailable)
    }

    /// The picture of an entity (its region, or one of its whole pages).
    pub async fn entity_source(
        &self,
        id: &str,
        page: Option<u32>,
    ) -> Result<(UpstreamBody, OwnedSemaphorePermit), ApiError> {
        let inner = self.inner()?;
        let permit = try_owned_permit(&inner.images)?;
        let mut url = inner.url(&["api", "entities", id, "source"]);
        if let Some(page) = page {
            url.query_pairs_mut().append_pair("page", &page.to_string());
        }
        let body = inner
            .stream(inner.request(Method::GET, url), FILE_TIMEOUT, FILE_IDLE)
            .await
            .map_err(|err| err.into_api(Call::ById))?;
        Ok((body, permit))
    }

    /// A whole page of a book.
    pub async fn book_page(
        &self,
        id: &str,
        page: u32,
    ) -> Result<(UpstreamBody, OwnedSemaphorePermit), ApiError> {
        let inner = self.inner()?;
        let permit = try_owned_permit(&inner.images)?;
        let page = page.to_string();
        let body = inner
            .stream(
                inner.get(&["api", "books", id, "pages", &page]),
                FILE_TIMEOUT,
                FILE_IDLE,
            )
            .await
            .map_err(|err| err.into_api(Call::ById))?;
        Ok((body, permit))
    }

    /// An entity as a Foundry VTT document.
    pub async fn foundry_entity(&self, id: &str) -> Result<(UpstreamBody, OwnedSemaphorePermit), ApiError> {
        let inner = self.inner()?;
        let permit = try_owned_permit(&inner.foundry)?;
        let body = inner
            .stream(
                inner.get(&["api", "entities", id, "foundry"]),
                FILE_TIMEOUT,
                FILE_IDLE,
            )
            .await
            .map_err(|err| err.into_api(Call::ById))?;
        Ok((body, permit))
    }

    /// The whole library for Foundry VTT, one at a time.
    pub async fn foundry_library(&self) -> Result<(UpstreamBody, OwnedSemaphorePermit), ApiError> {
        let inner = self.inner()?;
        let permit = inner
            .export
            .clone()
            .try_acquire_owned()
            .map_err(|_| export_in_progress())?;
        let body = inner
            .stream(
                inner.get(&["api", "foundry", "library.zip"]),
                EXPORT_TIMEOUT,
                EXPORT_IDLE,
            )
            .await
            .map_err(|err| err.into_api(Call::ExportAll))?;
        Ok((body, permit))
    }

    /// One chat turn in the service's session `session`, answered by `model`.
    ///
    /// The exchange with the service runs as a task of its own, which holds the chat permit until
    /// the service has answered or the chat timeout passed. A DM who goes away (a reload, another
    /// page) only stops waiting for it: the service still writes that answer, so the next chat
    /// waits its turn (`429 busy`) instead of running a second language-model turn beside it.
    pub async fn chat(
        &self,
        session: &str,
        message: &str,
        model: &RagModel,
    ) -> Result<RagTurnView, ApiError> {
        let inner = self.inner.clone().ok_or_else(not_configured)?;
        let permit = try_owned_permit(&inner.chat)?;
        let body = serde_json::to_vec(&ChatRequest {
            session_id: session,
            message,
            llm: ChatLlm {
                model: &model.name,
                think: &model.think,
            },
        })
        .map_err(ApiError::internal)?;
        let request = inner
            .request(Method::POST, inner.url(&["api", "chat"]))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body);
        let (answer, answered) = oneshot::channel();
        tokio::spawn(async move {
            let _permit = permit;
            let bytes = inner.json(request, inner.chat_timeout).await;
            // Nobody may be waiting any more; the permit goes either way.
            let _ = answer.send(bytes);
        });
        let bytes = answered
            .await
            .map_err(|_| ApiError::internal("the Sourcebooks chat task ended without an answer"))?
            .map_err(|err| err.into_api(Call::Chat))?;
        upstream::turn(&bytes).map_err(unavailable)
    }

    /// Forgets a conversation's history (idempotent).
    pub async fn forget(&self, session: &str) -> Result<(), ApiError> {
        let inner = self.inner()?;
        let _permit = try_permit(&inner.light)?;
        let request = inner.request(Method::DELETE, inner.url(&["api", "chat", "sessions", session]));
        inner
            .json(request, LIGHT_TIMEOUT)
            .await
            .map(drop)
            .map_err(|err| err.into_api(Call::Forget))
    }

    /// Whether the service would take a book of `size` bytes named `name` now.
    pub async fn check_upload(&self, name: &str, size: u64) -> Result<(), ApiError> {
        let inner = self.inner()?;
        let _permit = try_permit(&inner.light)?;
        inner.preflight(name, size).await
    }

    /// Streams a book to the service: `body` must be exactly `length` bytes of PDF. `name` and
    /// `length` are already validated.
    ///
    /// Every phase has a limit, so a stalled browser or service can't hold the one upload permit:
    /// while the body is sent, something must move at least every [`UploadTimeouts::idle`] (the
    /// browser sending, the service reading); after the last byte the service has
    /// [`UploadTimeouts::answer`] to answer; and the whole exchange ends after [`upload_cap`].
    pub async fn upload(&self, name: &str, length: u64, body: Body) -> Result<RagJobView, ApiError> {
        let inner = self.inner()?;
        let _permit = try_permit(&inner.uploads)?;
        // Ask first, so a refused upload doesn't stream the whole file.
        inner.preflight(name, length).await?;

        let timeouts = *lock(&inner.upload_timeouts);
        let watch = Arc::new(UploadWatch::default());
        let stream = upload_stream(body, length, watch.clone());
        let request = inner
            .request(Method::PUT, inner.url(&["api", "books", name]))
            .header(header::CONTENT_TYPE, "application/pdf")
            .header(header::CONTENT_LENGTH, HeaderValue::from(length))
            .body(reqwest::Body::wrap_stream(stream));
        let answered = async {
            let response = inner.send(request).await?;
            read_capped(response, MAX_JSON).await
        };
        let outcome = tokio::select! {
            outcome = answered => outcome,
            failure = watch.overdue(timeouts) => Err(failure),
            () = tokio::time::sleep(upload_cap(length)) => Err(Failure::Timeout),
        };
        // Why the body stopped decides first: the service may have answered while it was cut off.
        if let Some(stop) = watch.stop() {
            return Err(match stop {
                Stop::TooLong => crate::routes::assets::too_large(),
                Stop::NotPdf | Stop::Short | Stop::Stalled | Stop::ClientGone => invalid_upload(),
            });
        }
        let bytes = outcome.map_err(|err| err.into_api(Call::Upload))?;
        upstream::parse::<upstream::Job>(&bytes)
            .and_then(upstream::Job::into_view)
            .map_err(unavailable)
    }

    pub async fn jobs(&self) -> Result<Vec<RagJobView>, ApiError> {
        let inner = self.inner()?;
        let _permit = try_permit(&inner.light)?;
        let bytes = inner
            .json(inner.get(&["api", "jobs"]), LIGHT_TIMEOUT)
            .await
            .map_err(|err| err.into_api(Call::Jobs))?;
        upstream::parse::<upstream::Jobs>(&bytes)
            .map(upstream::Jobs::into_view)
            .map_err(unavailable)
    }

    pub async fn job(&self, id: &str) -> Result<RagJobView, ApiError> {
        let inner = self.inner()?;
        let _permit = try_permit(&inner.light)?;
        let bytes = inner
            .json(inner.get(&["api", "jobs", id]), LIGHT_TIMEOUT)
            .await
            .map_err(|err| err.into_api(Call::ById))?;
        upstream::parse::<upstream::Job>(&bytes)
            .and_then(upstream::Job::into_view)
            .map_err(unavailable)
    }
}

fn unavailable(err: Malformed) -> ApiError {
    ApiError::unavailable(Failure::Malformed(err))
}

fn try_permit(semaphore: &Semaphore) -> Result<tokio::sync::SemaphorePermit<'_>, ApiError> {
    semaphore.try_acquire().map_err(|_| ApiError::busy())
}

fn try_owned_permit(semaphore: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, ApiError> {
    semaphore
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::busy())
}

impl Inner {
    /// `base` with `segments` appended, each percent-encoded.
    fn url(&self, segments: &[&str]) -> Url {
        let mut url = self.base.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().extend(segments);
        }
        url
    }

    fn request(&self, method: Method, url: Url) -> RequestBuilder {
        self.http.request(method, url).bearer_auth(self.token.expose())
    }

    fn get(&self, segments: &[&str]) -> RequestBuilder {
        self.request(Method::GET, self.url(segments))
    }

    /// Sends a request; a success is returned as is, anything else becomes a [`Failure`].
    async fn send(&self, request: RequestBuilder) -> Result<Response, Failure> {
        let response = request.send().await.map_err(Failure::transport)?;
        if let Some(theirs) = other_contract(&response) {
            return Err(Failure::OtherContract(theirs));
        }
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(Failure::Unauthorized);
        }
        let code = read_capped(response, MAX_ERROR)
            .await
            .ok()
            .and_then(|bytes| upstream::parse::<upstream::ErrorBody>(&bytes).ok())
            .map(|body| body.error.chars().take(64).collect())
            .unwrap_or_default();
        Err(Failure::Status { status, code })
    }

    /// A JSON call: the whole exchange within `timeout`, the answer at most 8 MiB.
    async fn json(&self, request: RequestBuilder, timeout: Duration) -> Result<Bytes, Failure> {
        tokio::time::timeout(timeout, async {
            let response = self.send(request).await?;
            read_capped(response, MAX_JSON).await
        })
        .await
        .map_err(|_| Failure::Timeout)?
    }

    /// A file: the headers within `timeout`, then chunks at most `idle` apart.
    async fn stream(
        &self,
        request: RequestBuilder,
        timeout: Duration,
        idle: Duration,
    ) -> Result<UpstreamBody, Failure> {
        let response = tokio::time::timeout(timeout, self.send(request))
            .await
            .map_err(|_| Failure::Timeout)??;
        Ok(UpstreamBody {
            length: response.content_length(),
            chunks: body_stream(response, idle),
        })
    }

    async fn preflight(&self, name: &str, size: u64) -> Result<(), ApiError> {
        let body = serde_json::to_vec(&PreflightRequest { name, size }).map_err(ApiError::internal)?;
        let request = self
            .request(Method::POST, self.url(&["api", "books", "preflight"]))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body);
        self.json(request, LIGHT_TIMEOUT)
            .await
            .map(drop)
            .map_err(|err| err.into_api(Call::Upload))
    }
}

/// The contract version of an answer, when it isn't the gateway's own.
fn other_contract(response: &Response) -> Option<String> {
    let theirs = response.headers().get(super::CONTRACT_HEADER);
    let version = theirs.map_or(Some(super::CONTRACT_WITHOUT_HEADER), |value| {
        value.to_str().ok()?.parse().ok()
    });
    (version != Some(super::CONTRACT_VERSION)).then(|| {
        theirs.map_or_else(
            || super::CONTRACT_WITHOUT_HEADER.to_string(),
            |value| {
                String::from_utf8_lossy(value.as_bytes())
                    .chars()
                    .take(20)
                    .collect()
            },
        )
    })
}

/// Reads a whole answer of at most `cap` bytes.
async fn read_capped(mut response: Response, cap: u64) -> Result<Bytes, Failure> {
    if response.content_length().is_some_and(|length| length > cap) {
        return Err(Failure::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(Failure::transport)? {
        if (body.len() + chunk.len()) as u64 > cap {
            return Err(Failure::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(body))
}

// ---- uploads ------------------------------------------------------------------------------------

/// Why an upload's body stopped before its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// More bytes than its Content-Length.
    TooLong,
    /// Fewer bytes than its Content-Length.
    Short,
    /// It doesn't start with `%PDF-`.
    NotPdf,
    /// The browser paused too long.
    Stalled,
    /// The browser's connection failed.
    ClientGone,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Shared between the body stream (which the HTTP client polls) and the handler.
///
/// The HTTP client stops polling the stream once it has sent the Content-Length's bytes, and
/// while the service doesn't read; so the stream marks its own progress, and the handler's
/// [`UploadWatch::overdue`] keeps time from it.
#[derive(Default)]
struct UploadWatch {
    stop: Mutex<Option<Stop>>,
    /// Signalled for each chunk passed on, and once the last byte was.
    progress: Notify,
    /// Whether every byte was passed on.
    sent: AtomicBool,
    /// Whether the stream is waiting for the browser's next chunk.
    waiting_for_browser: AtomicBool,
}

impl UploadWatch {
    fn stop(&self) -> Option<Stop> {
        *lock(&self.stop)
    }

    /// Records why the body stopped (the first reason wins) as the stream's error.
    fn fail(&self, stop: Stop) -> io::Error {
        lock(&self.stop).get_or_insert(stop);
        io::Error::other(format!("the upload stopped: {stop:?}"))
    }

    fn progressed(&self, last: bool) {
        if last {
            self.sent.store(true, Ordering::Release);
        }
        self.progress.notify_one();
    }

    /// Resolves once the upload is overdue: nothing moved for `idle` while the body was sent (the
    /// browser stalled, recorded as [`Stop::Stalled`], or the service stopped reading), or the
    /// service didn't answer within `answer` of the last byte.
    async fn overdue(&self, timeouts: UploadTimeouts) -> Failure {
        while !self.sent.load(Ordering::Acquire) {
            let moved = tokio::time::timeout(timeouts.idle, self.progress.notified()).await;
            if moved.is_err() && !self.sent.load(Ordering::Acquire) {
                if self.waiting_for_browser.load(Ordering::Acquire) {
                    self.fail(Stop::Stalled);
                }
                return Failure::Timeout;
            }
        }
        tokio::time::sleep(timeouts.answer).await;
        Failure::Timeout
    }
}

/// Marks the stream as waiting for the browser while it lives.
struct WaitingForBrowser(Arc<UploadWatch>);

impl WaitingForBrowser {
    fn start(watch: &Arc<UploadWatch>) -> Self {
        watch.waiting_for_browser.store(true, Ordering::Release);
        Self(watch.clone())
    }
}

impl Drop for WaitingForBrowser {
    fn drop(&mut self) {
        self.0.waiting_for_browser.store(false, Ordering::Release);
    }
}

const PDF_MAGIC: &[u8] = b"%PDF-";

struct UploadState {
    data: axum::body::BodyDataStream,
    declared: u64,
    seen: u64,
    watch: Arc<UploadWatch>,
}

/// The browser's body, passed on chunk by chunk: never more than `declared` bytes (the request's
/// Content-Length, already within the limit), starting with `%PDF-`. Pauses are timed by
/// [`UploadWatch::overdue`].
fn upload_stream(
    body: Body,
    declared: u64,
    watch: Arc<UploadWatch>,
) -> impl futures_util::Stream<Item = io::Result<Bytes>> + Send + 'static {
    let state = UploadState {
        data: body.into_data_stream(),
        declared,
        seen: 0,
        watch,
    };
    futures_util::stream::try_unfold(state, |mut state| async move {
        let waiting = WaitingForBrowser::start(&state.watch);
        let next = state.data.next().await;
        drop(waiting);
        let chunk = match next {
            None => {
                if state.seen < state.declared {
                    return Err(state.watch.fail(Stop::Short));
                }
                state.watch.progressed(true);
                return Ok(None);
            }
            Some(Err(_)) => return Err(state.watch.fail(Stop::ClientGone)),
            Some(Ok(chunk)) => chunk,
        };
        let start = state.seen;
        state.seen += chunk.len() as u64;
        if state.seen > state.declared {
            return Err(state.watch.fail(Stop::TooLong));
        }
        // The first five bytes, wherever the chunks split them.
        let checked = usize::try_from(start).unwrap_or(usize::MAX);
        if checked < PDF_MAGIC.len() {
            let expected = &PDF_MAGIC[checked..];
            let n = expected.len().min(chunk.len());
            if chunk[..n] != expected[..n] {
                return Err(state.watch.fail(Stop::NotPdf));
            }
        }
        // The client won't ask for more after the last byte: this is the end of the body.
        state.watch.progressed(state.seen == state.declared);
        Ok(Some((chunk, state)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The gateway's client comes from `net::client_builder()`; reqwest's own builder would panic
    /// for want of a crypto provider.
    #[test]
    fn a_configured_gateway_builds_its_client() {
        let lookup = |key: &str| match key {
            "RAG_URL" => Some("http://rag:8000".to_owned()),
            "RAG_TOKEN" => Some("0123456789abcdef0123456789abcdef".to_owned()),
            _ => None,
        };
        let settings = crate::rag::config::from_lookup(&lookup)
            .expect("valid settings")
            .expect("configured");
        let data_dir = tempfile::tempdir().expect("temp dir");
        let gateway = Gateway::new(Some(&settings), data_dir.path());
        assert!(gateway.is_configured());
        assert!(gateway.is_manual());
    }

    /// With only the module manager set, the service's token is made in the data directory and
    /// kept there, and the module isn't one set up by hand.
    #[test]
    fn a_managed_gateway_makes_its_token_once() {
        let lookup = |key: &str| (key == "MODMAN_URL").then(|| "http://module-manager:8090".to_owned());
        let settings = crate::rag::config::from_lookup(&lookup)
            .expect("valid settings")
            .expect("set up");
        let data_dir = tempfile::tempdir().expect("temp dir");
        let gateway = Gateway::new(Some(&settings), data_dir.path());
        assert!(gateway.is_configured());
        assert!(!gateway.is_manual());
        let token = gateway.service_token().expect("token").clone();
        let again = Gateway::new(Some(&settings), data_dir.path());
        assert_eq!(again.service_token(), Some(&token));

        // A data directory it can't write to leaves the module off.
        let missing = data_dir.path().join("missing");
        assert!(!Gateway::new(Some(&settings), &missing).is_configured());
    }

    #[test]
    fn an_upload_may_take_its_size_at_a_slow_rate_and_ten_minutes() {
        assert_eq!(upload_cap(0), Duration::from_secs(600));
        assert_eq!(upload_cap(1536 * MIB), Duration::from_secs(6144 + 600));
    }

    #[tokio::test]
    async fn the_watch_times_every_phase() {
        let timeouts = UploadTimeouts {
            idle: Duration::from_millis(1000),
            answer: Duration::from_millis(300),
        };

        // Chunks keep coming, more often than `idle`, then the last byte, then no answer: overdue
        // `answer` after the last byte.
        let watch = Arc::new(UploadWatch::default());
        let started = std::time::Instant::now();
        let overdue = tokio::spawn({
            let watch = watch.clone();
            async move { watch.overdue(timeouts).await }
        });
        for _ in 0..12 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            watch.progressed(false);
        }
        watch.progressed(true);
        let sent = started.elapsed();
        assert!(matches!(overdue.await.expect("runs"), Failure::Timeout));
        assert!(
            started.elapsed() >= sent + timeouts.answer,
            "{:?}",
            started.elapsed()
        );
        assert_eq!(watch.stop(), None);

        // The service stops reading: nothing moves while the stream isn't waiting for the browser.
        let timeouts = UploadTimeouts {
            idle: Duration::from_millis(200),
            ..timeouts
        };
        let watch = UploadWatch::default();
        let started = std::time::Instant::now();
        assert!(matches!(watch.overdue(timeouts).await, Failure::Timeout));
        assert!(started.elapsed() >= timeouts.idle);
        assert_eq!(watch.stop(), None, "the service's fault, not the browser's");

        // The browser stops sending while the stream waits for it.
        let watch = Arc::new(UploadWatch::default());
        let waiting = WaitingForBrowser::start(&watch);
        assert!(matches!(watch.overdue(timeouts).await, Failure::Timeout));
        assert_eq!(watch.stop(), Some(Stop::Stalled));
        drop(waiting);
        assert!(!watch.waiting_for_browser.load(Ordering::Acquire));
    }
}

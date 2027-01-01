//! Asking GitHub whether a newer release exists, and reading its signed manifest (ADR-139).
//!
//! A check is at most three requests, all made by [`check`] through one client from
//! [`crate::net::client_builder`]:
//! 1. `GET https://api.github.com/repos/BetterChipsai/Loreforge/releases/latest`, with `Accept:
//!    application/vnd.github+json`, `X-GitHub-Api-Version` and, when an earlier answer had one, its
//!    `ETag` as `If-None-Match` (a `304 Not Modified` stands for that answer, without its body; for
//!    an anonymous request it still counts against GitHub's rate limit). Only `tag_name` is read, and only a tag like `v1.2.3` (a stable
//!    version written the canonical way) counts; GitHub's release text is never shown. `draft` and
//!    `prerelease` are only looked at to skip such a release. 404 means no release yet.
//! 2. and 3. Only when that tag is newer than the running version: the release's
//!    `loreforge-release.json` and its `.minisig`, from URLs built from constants and the validated
//!    tag, verified with [`super::manifest::verify`] and the source's trust roots (the keys compiled
//!    in). A release that doesn't verify is not offered.
//!
//! **What GitHub sees:** the server's address and `User-Agent: Loreforge-updater`. No version, no
//! instance data, no cookies, no credentials.
//!
//! **Limits:** https only; at most [`MAX_REDIRECTS`] redirects, each to https on one of
//! [`ALLOWED_HOSTS`] (a test source allows its own origin instead); a connect timeout of
//! [`CONNECT_TIMEOUT`] and [`REQUEST_TIMEOUT`] per request; bodies read with a hard cap while they
//! stream ([`Caps`]); no retries; no compression (reqwest is built without it), so a cap is the size
//! read.
//!
//! **Downloads** ([`download`]): an install fetches the binary of the release it installs from the
//! same place, through the same client: capped at the size its signed manifest lists and hashed
//! while it streams, with [`DOWNLOAD_READ_TIMEOUT`] for the next bytes and a deadline that grows
//! with the size ([`download_deadline`]).
//!
//! **Proxies:** reqwest, built without its `system-proxy` feature, reads `HTTPS_PROXY` (or
//! `https_proxy`), `ALL_PROXY` and `NO_PROXY` from the environment when the client is built, the
//! way curl does, but no operating-system proxy settings. HTTPS goes through the proxy with
//! `CONNECT`, so TLS stays end to end and a proxy that inspects TLS is refused (no CA can be added,
//! see [`crate::net`]).

use std::cmp::Ordering;
use std::fmt;
use std::sync::OnceLock;
use std::time::Duration;

use reqwest::header::{ACCEPT, ETAG, HeaderMap, HeaderValue, IF_NONE_MATCH, RETRY_AFTER};
use reqwest::{Client, StatusCode, Url};
use semver::Version;
use serde::Deserialize;

use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use super::keys::TrustRoots;
use super::manifest::{self, Asset, Manifest, ManifestError, VerifiedManifest};
use super::status::Latest;

/// The repository releases are published in.
pub const REPOSITORY: &str = "BetterChipsai/Loreforge";
/// GitHub's API.
pub const API_BASE: &str = "https://api.github.com";
/// Where GitHub serves a release's page and files.
pub const DOWNLOAD_BASE: &str = "https://github.com";
/// The hosts a request may be redirected to (https only): GitHub's API and site, and the hosts
/// GitHub serves release files from.
pub const ALLOWED_HOSTS: [&str; 4] = [
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
/// The `User-Agent` of every request: no version, nothing about the instance.
pub const USER_AGENT: &str = "Loreforge-updater";
/// The media type GitHub's API is asked for.
pub const API_ACCEPT: &str = "application/vnd.github+json";
/// The API version asked for (`X-GitHub-Api-Version`).
pub const API_VERSION: &str = "2022-11-28";
/// The signed release manifest among a release's files (ADR-140).
pub const MANIFEST_FILE: &str = "loreforge-release.json";
/// Its minisign signature.
pub const SIGNATURE_FILE: &str = "loreforge-release.json.minisig";
/// The most redirects followed for one request.
pub const MAX_REDIRECTS: usize = 5;
/// How long connecting may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one request of a check may take, its body included.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a download may wait for its next bytes.
pub const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// The slowest a download may be on average, in bytes a second ([`download_deadline`]).
pub const DOWNLOAD_MIN_RATE: u64 = 100 * 1024;
/// What a download gets on top of its size at [`DOWNLOAD_MIN_RATE`].
pub const DOWNLOAD_SLACK: Duration = Duration::from_secs(5 * 60);

/// The longest `ETag` remembered.
const MAX_ETAG_BYTES: usize = 512;
/// The wait a rate limit gets when GitHub names none, and the longest wait passed on.
const DEFAULT_RETRY_SECS: u64 = 60;
const MAX_RETRY_SECS: u64 = 60 * 60;

/// The most bytes read of each response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// The API's answer about the latest release: a bound on memory, not on the release. The
    /// answer carries the release text (GitHub allows 125,000 characters) and an entry for each
    /// file, none of which is read.
    pub api: usize,
    /// The release manifest.
    pub manifest: usize,
    /// Its signature.
    pub signature: usize,
}

impl Caps {
    pub const DEFAULT: Self = Self {
        api: 1024 * 1024,
        manifest: manifest::MAX_MANIFEST_BYTES,
        signature: manifest::MAX_SIGNATURE_BYTES,
    };
}

/// Where a request may be redirected to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Redirects {
    /// https on the default port of one of [`ALLOWED_HOSTS`].
    GitHub,
    /// Only these origins (scheme, host and port): a source serving releases itself (tests, and
    /// `LOREFORGE_DEV_UPDATE_SOURCE` in `dev-tools` builds).
    Origins(Vec<url::Origin>),
}

/// Why a redirect wasn't followed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RedirectRefused {
    #[error("more than {MAX_REDIRECTS} redirects")]
    TooMany,
    #[error("a redirect to a scheme, host or port that isn't allowed")]
    Elsewhere,
}

/// Whether a redirect to `next` may be followed, when `previous` addresses (the first request's
/// included) came before it.
pub fn redirect_allowed(next: &Url, previous: usize, redirects: &Redirects) -> Result<(), RedirectRefused> {
    if previous > MAX_REDIRECTS {
        return Err(RedirectRefused::TooMany);
    }
    let plain = next.username().is_empty() && next.password().is_none();
    let allowed = plain
        && match redirects {
            Redirects::GitHub => {
                next.scheme() == "https"
                    && next.port().is_none()
                    && next.host_str().is_some_and(|host| ALLOWED_HOSTS.contains(&host))
            }
            Redirects::Origins(origins) => origins.contains(&next.origin()),
        };
    if allowed {
        Ok(())
    } else {
        Err(RedirectRefused::Elsewhere)
    }
}

/// A release tag as Loreforge publishes it: `v`, then a stable version `x.y.z` of ASCII digits
/// written the canonical way (no leading zeros, no pre-release or build metadata). Its version, or
/// `None` for any other tag.
pub fn parse_tag(tag: &str) -> Option<Version> {
    let version = tag.strip_prefix('v')?;
    let parts: Vec<&str> = version.split('.').collect();
    let digits = parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
    if !digits {
        return None;
    }
    manifest::parse_release_version(version)
}

/// Where releases come from: GitHub ([`ReleaseSource::github`]) or, for tests and `dev-tools`
/// builds, a server of their own ([`ReleaseSource::serving`]).
pub struct ReleaseSource {
    /// Without a trailing slash.
    api_base: String,
    /// Without a trailing slash.
    download_base: String,
    allow_http: bool,
    redirects: Redirects,
    /// Whether the environment's proxy settings apply.
    proxy: bool,
    caps: Caps,
    /// How long a download may wait for its next bytes ([`DOWNLOAD_READ_TIMEOUT`]).
    download_read_timeout: Duration,
    roots: TrustRoots,
    client: OnceLock<Result<Client, String>>,
}

impl fmt::Debug for ReleaseSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReleaseSource")
            .field("api_base", &self.api_base)
            .field("download_base", &self.download_base)
            .field("allow_http", &self.allow_http)
            .field("redirects", &self.redirects)
            .field("proxy", &self.proxy)
            .field("caps", &self.caps)
            .field("download_read_timeout", &self.download_read_timeout)
            .field("roots", &self.roots)
            .finish_non_exhaustive()
    }
}

impl ReleaseSource {
    /// GitHub, https only, with the keys compiled into this binary.
    pub fn github() -> Self {
        Self {
            api_base: API_BASE.to_owned(),
            download_base: DOWNLOAD_BASE.to_owned(),
            allow_http: false,
            redirects: Redirects::GitHub,
            proxy: true,
            caps: Caps::DEFAULT,
            download_read_timeout: DOWNLOAD_READ_TIMEOUT,
            roots: super::keys::trust_roots(),
            client: OnceLock::new(),
        }
    }

    /// A server that answers like GitHub at `base` (an `http` or `https` origin, optionally with a
    /// path), for both the API and the release files, trusting `roots`. Redirects may only stay on
    /// its origin, and no proxy is used. For tests, and `LOREFORGE_DEV_UPDATE_SOURCE` in `dev-tools`
    /// builds.
    pub fn serving(base: &str, roots: TrustRoots) -> Result<Self, String> {
        let url = Url::parse(base).map_err(|err| format!("{base:?} is not a URL: {err}"))?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(format!(
                "{base:?} is not an http or https address without credentials, query or fragment"
            ));
        }
        let base = url.as_str().trim_end_matches('/').to_owned();
        Ok(Self {
            api_base: base.clone(),
            download_base: base,
            allow_http: url.scheme() == "http",
            redirects: Redirects::Origins(vec![url.origin()]),
            proxy: false,
            caps: Caps::DEFAULT,
            download_read_timeout: DOWNLOAD_READ_TIMEOUT,
            roots,
            client: OnceLock::new(),
        })
    }

    /// A source no request reaches (a closed port on this machine) and that trusts no key: what
    /// the tests' app checks against unless a test sets up its own.
    pub fn unreachable() -> Self {
        Self::serving("http://127.0.0.1:1", TrustRoots::new([], [])).expect("a valid address")
    }

    /// The same source with other caps.
    #[must_use]
    pub fn with_caps(mut self, caps: Caps) -> Self {
        self.caps = caps;
        self.client = OnceLock::new();
        self
    }

    /// The same source with downloads waiting at most `timeout` for their next bytes (tests).
    #[must_use]
    pub fn with_download_read_timeout(mut self, timeout: Duration) -> Self {
        self.download_read_timeout = timeout;
        self
    }

    /// The keys a release's signature is checked with.
    pub fn roots(&self) -> &TrustRoots {
        &self.roots
    }

    pub fn caps(&self) -> Caps {
        self.caps
    }

    /// The API address of the latest release.
    pub fn latest_url(&self) -> String {
        format!("{}/repos/{REPOSITORY}/releases/latest", self.api_base)
    }

    /// The address of `file` of the release tagged `tag` (a tag [`parse_tag`] accepted).
    pub fn download_url(&self, tag: &str, file: &str) -> String {
        format!(
            "{}/{REPOSITORY}/releases/download/{tag}/{file}",
            self.download_base
        )
    }

    /// The page of the release tagged `tag` (a tag [`parse_tag`] accepted).
    pub fn release_url(&self, tag: &str) -> String {
        format!("{}/{REPOSITORY}/releases/tag/{tag}", self.download_base)
    }

    /// The client, built on first use.
    fn client(&self) -> Result<&Client, CheckError> {
        self.client
            .get_or_init(|| self.build_client())
            .as_ref()
            .map_err(|err| CheckError::Unavailable(format!("no HTTP client: {err}")))
    }

    fn build_client(&self) -> Result<Client, String> {
        let redirects = self.redirects.clone();
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            match redirect_allowed(attempt.url(), attempt.previous().len(), &redirects) {
                Ok(()) => attempt.follow(),
                Err(refused) => attempt.error(refused),
            }
        });
        let builder = crate::net::client_builder()
            .https_only(!self.allow_http)
            .redirect(policy)
            .retry(reqwest::retry::never())
            .referer(false)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .user_agent(USER_AGENT);
        let builder = if self.proxy { builder } else { builder.no_proxy() };
        builder.build().map_err(|err| err.to_string())
    }
}

/// Why a check found nothing to offer, when it didn't simply find the running version current.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CheckError {
    /// GitHub couldn't be reached, timed out, answered with an error or with something that can't
    /// be read, or redirected where requests may not go.
    #[error("GitHub couldn't be asked: {0}")]
    Unavailable(String),
    /// GitHub refused: too many requests from this address.
    #[error("GitHub refused, too many requests; try again in {retry_after_secs} s")]
    RateLimited { retry_after_secs: u64 },
    /// A newer release exists, but its signed manifest is missing or doesn't verify.
    #[error("the release {tag} is not offered: {reason}")]
    Unverified { tag: String, reason: String },
}

/// A release whose signed manifest verified, with the exact bytes it was verified from: what an
/// install writes beside the binary as `release.json` and `release.json.minisig`, for the launcher
/// to verify again before every start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedRelease {
    verified: VerifiedManifest,
    manifest: Vec<u8>,
    signature: Vec<u8>,
}

impl SignedRelease {
    /// Verifies `manifest` with `signature`, and keeps both as they are.
    pub fn verify(manifest: Vec<u8>, signature: Vec<u8>, roots: &TrustRoots) -> Result<Self, ManifestError> {
        let verified = manifest::verify(&manifest, &signature, roots)?;
        Ok(Self {
            verified,
            manifest,
            signature,
        })
    }

    pub fn manifest(&self) -> &Manifest {
        self.verified.manifest()
    }

    pub fn verified(&self) -> &VerifiedManifest {
        &self.verified
    }

    /// The manifest's bytes, as signed.
    pub fn manifest_bytes(&self) -> &[u8] {
        &self.manifest
    }

    /// The signature's bytes, as published.
    pub fn signature_bytes(&self) -> &[u8] {
        &self.signature
    }
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// No release newer than the running version (or none published yet).
    UpToDate,
    /// A newer release whose manifest verified.
    Available(Box<SignedRelease>),
    /// A newer release whose manifest is authentic but of a format only a newer image reads.
    NewerFormat(Version),
}

/// What to remember of the API's answer for the next check's `If-None-Match`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remember {
    /// Keep what was remembered (the API wasn't asked, didn't answer, or answered 304).
    Keep,
    /// Forget it (the answer had no `ETag`).
    Forget,
    Set(Latest),
}

/// The outcome of [`check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub remember: Remember,
    pub found: Result<Found, CheckError>,
}

/// The API's answer about the latest release: only these fields are read.
#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// Asks `source` for its latest release and, when that is newer than `current`, reads and verifies
/// its manifest. `previous` is what the API answered last, if anything, for `If-None-Match`.
pub async fn check(source: &ReleaseSource, current: &Version, previous: Option<&Latest>) -> Checked {
    let url = source.latest_url();
    let previous = previous.filter(|latest| latest.url == url && HeaderValue::from_str(&latest.etag).is_ok());
    let (remember, tag) = match latest_tag(source, &url, previous).await {
        Ok(answer) => answer,
        Err(err) => {
            return Checked {
                remember: Remember::Keep,
                found: Err(err),
            };
        }
    };
    let found = match tag {
        None => Ok(Found::UpToDate),
        Some(tag) => newer_release(source, current, &tag).await,
    };
    Checked { remember, found }
}

/// The tag of the latest release (`None` without a usable one), and what to remember of the answer.
async fn latest_tag(
    source: &ReleaseSource,
    url: &str,
    previous: Option<&Latest>,
) -> Result<(Remember, Option<String>), CheckError> {
    let client = source.client()?;
    let mut request = client
        .get(url)
        .header(ACCEPT, API_ACCEPT)
        .header("x-github-api-version", API_VERSION);
    if let Some(previous) = previous {
        request = request.header(IF_NONE_MATCH, &previous.etag);
    }
    let response = request.send().await.map_err(unreachable)?;
    let status = response.status();
    match status {
        StatusCode::OK => {
            let etag = response
                .headers()
                .get(ETAG)
                .and_then(|value| value.to_str().ok())
                .filter(|etag| !etag.is_empty() && etag.len() <= MAX_ETAG_BYTES)
                .map(ToOwned::to_owned);
            let body = read_capped(response, source.caps.api)
                .await
                .map_err(|err| match err {
                    ReadError::TooLarge => CheckError::Unavailable(format!(
                        "GitHub's answer about the latest release is larger than {} bytes",
                        source.caps.api
                    )),
                    ReadError::Failed(err) => unreachable(err),
                })?;
            // An object, as GitHub answers: serde would also read a struct from an array.
            let release = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .filter(serde_json::Value::is_object)
                .and_then(|value| serde_json::from_value::<ApiRelease>(value).ok())
                .ok_or_else(|| {
                    CheckError::Unavailable(
                        "GitHub's answer about the latest release can't be read".to_owned(),
                    )
                })?;
            let tag = if release.draft || release.prerelease {
                None
            } else if parse_tag(&release.tag_name).is_some() {
                Some(release.tag_name)
            } else {
                tracing::warn!(
                    tag = %release.tag_name.escape_debug(),
                    "the latest release on GitHub has a tag that isn't a release version like v1.2.3; ignoring it"
                );
                None
            };
            let remember = match etag {
                Some(etag) => Remember::Set(Latest {
                    url: url.to_owned(),
                    etag,
                    tag: tag.clone(),
                }),
                None => Remember::Forget,
            };
            Ok((remember, tag))
        }
        StatusCode::NOT_MODIFIED => match previous {
            Some(previous) => Ok((Remember::Keep, previous.tag.clone())),
            None => Err(CheckError::Unavailable(
                "GitHub answered 304 Not Modified to a request without If-None-Match".to_owned(),
            )),
        },
        StatusCode::NOT_FOUND => Ok((Remember::Forget, None)),
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
            match rate_limit(status, response.headers(), crate::clock::now_ms() / 1000) {
                Some(retry_after_secs) => Err(CheckError::RateLimited { retry_after_secs }),
                None => Err(CheckError::Unavailable(format!("GitHub answered {status}"))),
            }
        }
        status => Err(CheckError::Unavailable(format!("GitHub answered {status}"))),
    }
}

/// The release tagged `tag`, when it is newer than `current`.
async fn newer_release(source: &ReleaseSource, current: &Version, tag: &str) -> Result<Found, CheckError> {
    let Some(version) = parse_tag(tag) else {
        return Ok(Found::UpToDate);
    };
    if version.cmp_precedence(current) != Ordering::Greater {
        return Ok(Found::UpToDate);
    }
    let unverified = |reason: String| CheckError::Unverified {
        tag: tag.to_owned(),
        reason,
    };
    let Some((manifest, signature)) = signed_files(source, tag).await? else {
        return Err(unverified(format!("the release has no {MANIFEST_FILE}")));
    };
    match SignedRelease::verify(manifest, signature, &source.roots) {
        Ok(release) => {
            if release.manifest().tag != tag {
                return Err(unverified(format!(
                    "its signed manifest is the one of {}",
                    release.manifest().tag
                )));
            }
            Ok(Found::Available(Box::new(release)))
        }
        // Authentic, but whether it is this release's only its trusted comment says: the tag
        // came from the API, which anyone who can publish a release controls.
        Err(ManifestError::UnsupportedFormat { signed_version, .. }) => {
            if signed_version == version.to_string() {
                Ok(Found::NewerFormat(version))
            } else {
                Err(unverified(format!(
                    "its signed manifest is the one of {}",
                    signed_version.escape_debug()
                )))
            }
        }
        Err(err) => Err(unverified(err.to_string())),
    }
}

/// The signed manifest of the release tagged `tag` and its signature, not verified yet: `None` when
/// there is no such release, or it has no manifest.
async fn signed_files(source: &ReleaseSource, tag: &str) -> Result<Option<(Vec<u8>, Vec<u8>)>, CheckError> {
    if source.roots.is_empty() {
        return Err(CheckError::Unverified {
            tag: tag.to_owned(),
            reason: ManifestError::NoReleaseKey.to_string(),
        });
    }
    let client = source.client()?;
    let fetched = fetch(
        client,
        &source.download_url(tag, MANIFEST_FILE),
        source.caps.manifest,
        MANIFEST_FILE,
    )
    .await;
    let manifest = match fetched {
        Ok(manifest) => manifest,
        Err(FetchError::Missing(_)) => return Ok(None),
        Err(err) => return Err(err.for_tag(tag)),
    };
    let signature = fetch(
        client,
        &source.download_url(tag, SIGNATURE_FILE),
        source.caps.signature,
        SIGNATURE_FILE,
    )
    .await
    .map_err(|err| err.for_tag(tag))?;
    Ok(Some((manifest, signature)))
}

/// The signed release of `version`, the one that runs, for its module list (ADR-163): `None` when
/// that version isn't published.
pub async fn own_release(
    source: &ReleaseSource,
    version: &Version,
) -> Result<Option<SignedRelease>, CheckError> {
    let tag = format!("v{version}");
    let Some((manifest, signature)) = signed_files(source, &tag).await? else {
        return Ok(None);
    };
    let unverified = |reason: String| CheckError::Unverified {
        tag: tag.clone(),
        reason,
    };
    let release = SignedRelease::verify(manifest, signature, &source.roots)
        .map_err(|err| unverified(err.to_string()))?;
    if release.manifest().version != *version {
        return Err(unverified(format!(
            "its signed manifest is the one of {}",
            release.manifest().tag
        )));
    }
    Ok(Some(release))
}

/// Why fetching a release file failed, before the tag is known to the error.
enum FetchError {
    Missing(&'static str),
    TooLarge(&'static str, usize),
    Unavailable(String),
}

impl FetchError {
    fn for_tag(self, tag: &str) -> CheckError {
        let unverified = |reason: String| CheckError::Unverified {
            tag: tag.to_owned(),
            reason,
        };
        match self {
            Self::Missing(file) => unverified(format!("the release has no {file}")),
            Self::TooLarge(file, cap) => unverified(format!("its {file} is larger than {cap} bytes")),
            Self::Unavailable(reason) => CheckError::Unavailable(reason),
        }
    }
}

/// One of a release's files, at most `cap` bytes.
async fn fetch(client: &Client, url: &str, cap: usize, file: &'static str) -> Result<Vec<u8>, FetchError> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|err| FetchError::Unavailable(describe(&err)))?;
    match response.status() {
        StatusCode::OK => read_capped(response, cap).await.map_err(|err| match err {
            ReadError::TooLarge => FetchError::TooLarge(file, cap),
            ReadError::Failed(err) => FetchError::Unavailable(describe(&err)),
        }),
        StatusCode::NOT_FOUND | StatusCode::GONE => Err(FetchError::Missing(file)),
        status => Err(FetchError::Unavailable(format!(
            "GitHub answered {status} for the release's {file}"
        ))),
    }
}

enum ReadError {
    TooLarge,
    Failed(reqwest::Error),
}

/// The body of `response`, refused once it would pass `cap` bytes (before reading at all when it
/// says it is larger).
async fn read_capped(mut response: reqwest::Response, cap: usize) -> Result<Vec<u8>, ReadError> {
    if response
        .content_length()
        .is_some_and(|length| length > cap as u64)
    {
        return Err(ReadError::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(ReadError::Failed)? {
        if chunk.len() > cap - body.len() {
            return Err(ReadError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// A rate limit GitHub answered with (403 or 429): how many seconds to wait, from `Retry-After`,
/// else `X-RateLimit-Reset` (unix seconds) when `X-RateLimit-Remaining` is 0; `None` for a 403
/// that isn't a rate limit. Kept between 1 s and an hour.
pub fn rate_limit(status: StatusCode, headers: &HeaderMap, now_secs: i64) -> Option<u64> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
    };
    let retry_after = header(RETRY_AFTER.as_str()).and_then(|value| value.parse::<u64>().ok());
    let exhausted = header("x-ratelimit-remaining") == Some("0");
    let limited = status == StatusCode::TOO_MANY_REQUESTS || exhausted || retry_after.is_some();
    if !limited {
        return None;
    }
    let until_reset = || {
        let reset = header("x-ratelimit-reset")?.parse::<i64>().ok()?;
        u64::try_from(reset.saturating_sub(now_secs)).ok()
    };
    let wait = retry_after
        .or_else(|| exhausted.then(until_reset).flatten())
        .unwrap_or(DEFAULT_RETRY_SECS);
    Some(wait.clamp(1, MAX_RETRY_SECS))
}

/// Why a download failed.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    /// It couldn't be fetched: GitHub unreachable or answering with an error, a redirect elsewhere,
    /// or too slow.
    #[error("the download couldn't be fetched: {0}")]
    Unavailable(String),
    #[error("the download is larger than the release's signed size")]
    TooLarge,
    #[error("the download is smaller than the release's signed size")]
    TooSmall,
    #[error("the download doesn't match the release's signed SHA-256")]
    Hash,
    #[error("the download couldn't be saved: {0}")]
    Write(#[source] std::io::Error),
}

impl DownloadError {
    /// It is not what the release signed: a different file, or one changed on the way.
    pub fn is_mismatch(&self) -> bool {
        matches!(self, Self::TooLarge | Self::TooSmall | Self::Hash)
    }
}

/// How long the download of `size` bytes may take in all: at [`DOWNLOAD_MIN_RATE`], plus
/// [`DOWNLOAD_SLACK`].
pub fn download_deadline(size: u64) -> Duration {
    DOWNLOAD_SLACK.saturating_add(Duration::from_secs(size.div_ceil(DOWNLOAD_MIN_RATE)))
}

/// Downloads `asset`'s file of the release tagged `tag` (a tag [`parse_tag`] accepted, from a
/// verified manifest) into `out`, and syncs it: refused once it would pass the asset's signed
/// `size` (at once when its length says so), hashed while it streams and refused when it doesn't
/// have exactly that size and SHA-256. `progress` gets the bytes received so far.
pub async fn download(
    source: &ReleaseSource,
    tag: &str,
    asset: &Asset,
    out: &mut tokio::fs::File,
    mut progress: impl FnMut(u64),
) -> Result<(), DownloadError> {
    let client = source
        .client()
        .map_err(|err| DownloadError::Unavailable(err.to_string()))?;
    let unavailable = |err: reqwest::Error| DownloadError::Unavailable(describe(&err));
    let mut response = client
        .get(source.download_url(tag, &asset.file))
        .timeout(download_deadline(asset.size))
        .send()
        .await
        .map_err(unavailable)?;
    let status = response.status();
    if status != StatusCode::OK {
        return Err(DownloadError::Unavailable(format!(
            "GitHub answered {status} for the release's {}",
            asset.file
        )));
    }
    if response
        .content_length()
        .is_some_and(|length| length > asset.size)
    {
        return Err(DownloadError::TooLarge);
    }
    let mut hasher = Sha256::new();
    let mut received: u64 = 0;
    loop {
        let chunk = tokio::time::timeout(source.download_read_timeout, response.chunk())
            .await
            .map_err(|_| {
                DownloadError::Unavailable(format!(
                    "no data for {} seconds",
                    source.download_read_timeout.as_secs_f64()
                ))
            })?
            .map_err(unavailable)?;
        let Some(chunk) = chunk else { break };
        if chunk.len() as u64 > asset.size - received {
            return Err(DownloadError::TooLarge);
        }
        hasher.update(&chunk);
        out.write_all(&chunk).await.map_err(DownloadError::Write)?;
        received += chunk.len() as u64;
        progress(received);
    }
    if received != asset.size {
        return Err(DownloadError::TooSmall);
    }
    let digest: [u8; 32] = hasher.finalize().into();
    if digest != *asset.sha256.as_bytes() {
        return Err(DownloadError::Hash);
    }
    out.flush().await.map_err(DownloadError::Write)?;
    out.sync_all().await.map_err(DownloadError::Write)
}

fn unreachable(err: reqwest::Error) -> CheckError {
    CheckError::Unavailable(describe(&err))
}

/// An error with its causes, for the log: a refused redirect says so.
fn describe(err: &reqwest::Error) -> String {
    let mut text = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn redirects_on_github_stay_on_its_hosts_over_https() {
        for allowed in [
            "https://api.github.com/repos/BetterChipsai/Loreforge/releases/latest",
            "https://github.com/BetterChipsai/Loreforge/releases/download/v1.2.3/loreforge-release.json",
            "https://objects.githubusercontent.com/github-production-release-asset/1?x=y",
            "https://release-assets.githubusercontent.com/github-production-release-asset/1",
            "https://github.com:443/x",
            "https://GitHub.com/x",
        ] {
            assert_eq!(
                redirect_allowed(&url(allowed), 1, &Redirects::GitHub),
                Ok(()),
                "{allowed}"
            );
        }
        for refused in [
            "http://github.com/BetterChipsai/Loreforge/releases/download/v1.2.3/loreforge-release.json",
            "http://objects.githubusercontent.com/x",
            "https://github.com:8443/x",
            "https://evil.example/x",
            "https://github.com.evil.example/x",
            "https://evilgithub.com/x",
            "https://gist.github.com/x",
            "https://user:pass@github.com/x",
            "https://token@github.com/x",
            "https://140.82.112.3/x",
            "ftp://github.com/x",
            "file:///etc/passwd",
        ] {
            assert_eq!(
                redirect_allowed(&url(refused), 1, &Redirects::GitHub),
                Err(RedirectRefused::Elsewhere),
                "{refused}"
            );
        }
    }

    #[test]
    fn at_most_five_redirects_are_followed() {
        let next = url("https://github.com/x");
        for previous in 1..=MAX_REDIRECTS {
            assert_eq!(redirect_allowed(&next, previous, &Redirects::GitHub), Ok(()));
        }
        assert_eq!(
            redirect_allowed(&next, MAX_REDIRECTS + 1, &Redirects::GitHub),
            Err(RedirectRefused::TooMany)
        );
    }

    #[test]
    fn a_source_of_its_own_redirects_only_to_its_origin() {
        let source = ReleaseSource::serving("http://127.0.0.1:8123/fake", TrustRoots::new([], [])).unwrap();
        let redirects = &source.redirects;
        assert_eq!(
            redirect_allowed(&url("http://127.0.0.1:8123/elsewhere"), 1, redirects),
            Ok(())
        );
        for refused in [
            "http://127.0.0.1:8124/x",
            "https://127.0.0.1:8123/x",
            "http://localhost:8123/x",
            "https://github.com/x",
            "http://user@127.0.0.1:8123/x",
        ] {
            assert_eq!(
                redirect_allowed(&url(refused), 1, redirects),
                Err(RedirectRefused::Elsewhere),
                "{refused}"
            );
        }
    }

    #[test]
    fn only_release_tags_count() {
        for (tag, version) in [
            ("v0.1.0", Version::new(0, 1, 0)),
            ("v1.2.3", Version::new(1, 2, 3)),
            ("v10.20.300", Version::new(10, 20, 300)),
        ] {
            assert_eq!(parse_tag(tag), Some(version), "{tag}");
        }
        for tag in [
            "",
            "v",
            "1.2.3",
            "V1.2.3",
            "v1.2",
            "v1.2.3.4",
            "v1.2.3-rc.1",
            "v1.2.3+build",
            "v01.2.3",
            "v1.02.3",
            "v1..3",
            "v 1.2.3",
            "v1.2.3 ",
            " v1.2.3",
            "v1.2.3\n",
            "vv1.2.3",
            "v+1.2.3",
            "v1.2.-3",
            "v١.٢.٣",
            "v１.2.3",
            "v99999999999999999999.0.0",
            "release-1.2.3",
            "v1.2.3/../../x",
        ] {
            assert_eq!(parse_tag(tag), None, "{tag:?}");
        }
    }

    #[test]
    fn urls_are_built_from_constants_and_the_tag() {
        let github = ReleaseSource::github();
        assert_eq!(
            github.latest_url(),
            "https://api.github.com/repos/BetterChipsai/Loreforge/releases/latest"
        );
        assert_eq!(
            github.download_url("v1.2.3", MANIFEST_FILE),
            "https://github.com/BetterChipsai/Loreforge/releases/download/v1.2.3/loreforge-release.json"
        );
        assert_eq!(
            github.release_url("v1.2.3"),
            "https://github.com/BetterChipsai/Loreforge/releases/tag/v1.2.3"
        );
        assert!(!github.allow_http && github.proxy && github.redirects == Redirects::GitHub);
        assert_eq!(github.caps(), Caps::DEFAULT);
        assert_eq!(
            (Caps::DEFAULT.api, Caps::DEFAULT.manifest, Caps::DEFAULT.signature),
            (1024 * 1024, 64 * 1024, 4 * 1024)
        );

        let local = ReleaseSource::serving("http://127.0.0.1:9000/", TrustRoots::new([], [])).unwrap();
        assert_eq!(
            local.latest_url(),
            "http://127.0.0.1:9000/repos/BetterChipsai/Loreforge/releases/latest"
        );
        assert_eq!(
            local.download_url("v1.2.3", SIGNATURE_FILE),
            "http://127.0.0.1:9000/BetterChipsai/Loreforge/releases/download/v1.2.3/loreforge-release.json.minisig"
        );
        assert!(local.allow_http && !local.proxy);
        for bad in [
            "",
            "127.0.0.1:9000",
            "ftp://127.0.0.1/",
            "http://user:pw@127.0.0.1/",
            "http://127.0.0.1/?q=1",
            "http://127.0.0.1/#f",
            "file:///tmp",
        ] {
            assert!(
                ReleaseSource::serving(bad, TrustRoots::new([], [])).is_err(),
                "{bad:?}"
            );
        }
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    #[test]
    fn rate_limits_say_how_long_to_wait() {
        let now = 1_764_400_000;
        let exhausted = headers(&[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", "1764400120"),
        ]);
        assert_eq!(rate_limit(StatusCode::FORBIDDEN, &exhausted, now), Some(120));
        assert_eq!(
            rate_limit(StatusCode::TOO_MANY_REQUESTS, &exhausted, now),
            Some(120)
        );
        // Retry-After wins; a reset in the past (a clock that is off) waits the default.
        assert_eq!(
            rate_limit(
                StatusCode::FORBIDDEN,
                &headers(&[("retry-after", "30"), ("x-ratelimit-remaining", "0")]),
                now
            ),
            Some(30)
        );
        assert_eq!(
            rate_limit(
                StatusCode::FORBIDDEN,
                &headers(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "1")]),
                now
            ),
            Some(DEFAULT_RETRY_SECS)
        );
        assert_eq!(
            rate_limit(
                StatusCode::FORBIDDEN,
                &headers(&[
                    ("x-ratelimit-remaining", "0"),
                    ("x-ratelimit-reset", "1764400000")
                ]),
                now
            ),
            Some(1)
        );
        // A 429 without headers, or with a reset that isn't a number, waits the default.
        assert_eq!(
            rate_limit(StatusCode::TOO_MANY_REQUESTS, &HeaderMap::new(), now),
            Some(DEFAULT_RETRY_SECS)
        );
        assert_eq!(
            rate_limit(
                StatusCode::FORBIDDEN,
                &headers(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "soon")]),
                now
            ),
            Some(DEFAULT_RETRY_SECS)
        );
        // Never more than an hour.
        assert_eq!(
            rate_limit(StatusCode::FORBIDDEN, &headers(&[("retry-after", "999999")]), now),
            Some(MAX_RETRY_SECS)
        );
        // A 403 that isn't a rate limit is not one.
        assert_eq!(rate_limit(StatusCode::FORBIDDEN, &HeaderMap::new(), now), None);
        assert_eq!(
            rate_limit(
                StatusCode::FORBIDDEN,
                &headers(&[("x-ratelimit-remaining", "12")]),
                now
            ),
            None
        );
    }
}

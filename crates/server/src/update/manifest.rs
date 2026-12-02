//! The signed release manifest, `loreforge-release.json`, and whether a release can be installed
//! here (ADR-140).
//!
//! Each release publishes one manifest with a detached minisign signature
//! (`loreforge-release.json.minisig`). The manifest names the release, carries its notes and lists
//! every binary with its size and SHA-256, so the signature covers everything an update installs.
//! [`verify`] reads both files:
//! 1. **Caps first.** At most [`MAX_MANIFEST_BYTES`] and [`MAX_SIGNATURE_BYTES`]; the signature must
//!    be a prehashed minisign signature in its canonical layout. Legacy signatures are refused.
//! 2. **The trust set.** It starts from the [`TrustRoots`] (the keys compiled in, without revoked
//!    ones) and walks the manifest's `keyEndorsements` in order: an endorsement adds its key when its
//!    signature over [`ENDORSEMENT_CONTEXT`] followed by that key verifies with a key already in the
//!    set. An endorsement by any other key is ignored, and so is one whose key or signature this
//!    version can't read (it could only have added a key); a revoked key is never added.
//! 3. **The signature** must verify with a key in the set. Only then is the rest of the manifest
//!    read: the signature's trusted comment must be exactly `loreforge-release <version>`, binding it
//!    to this manifest's version, and a `formatVersion` other than 1 means the release needs a newer
//!    image.
//! 4. **Strict validation** of every field the updater uses (unknown fields are ignored).
//!
//! `format`, `formatVersion` and `keyEndorsements` keep their shape in every format version, so an
//! older Loreforge can still authenticate a newer manifest and say that it needs a newer image.
//!
//! [`installability`] then says whether a verified release can replace this binary, or why not.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt;

use base64::prelude::*;
use semver::Version;
use serde::{Deserialize, Deserializer, Serialize};

use super::keys::{KeyId, ReleaseKey, TrustRoots};
use super::launcher::{ENV_LAUNCHED, ENV_LAUNCHER_FORMAT, is_launched};
use crate::version;

/// The `format` of a release manifest.
pub const FORMAT: &str = "loreforge-release";
/// The manifest format this version reads.
pub const FORMAT_VERSION: u64 = 1;
/// A release signature's trusted comment is this, a space and the release's version.
pub const TRUSTED_COMMENT_PREFIX: &str = "loreforge-release";
/// What a key endorsement signs, followed by the endorsed public key (base64) as the manifest
/// lists it. The prefix keeps an endorsement from ever passing as a release signature, and back.
pub const ENDORSEMENT_CONTEXT: &str = "loreforge-key-endorsement-v1\n";

/// The largest manifest read.
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
/// The largest signature read.
pub const MAX_SIGNATURE_BYTES: usize = 4 * 1024;
/// The longest release notes (UTF-8 bytes).
pub const MAX_NOTES_BYTES: usize = 16 * 1024;
/// The longest `imageRequired` message (UTF-8 bytes).
pub const MAX_IMAGE_REASON_BYTES: usize = 1024;
/// The most key endorsements one manifest may carry.
pub const MAX_ENDORSEMENTS: usize = 16;
/// The largest compressed binary a release may list.
pub const MAX_ASSET_BYTES: u64 = 256 * 1024 * 1024;
/// The largest binary a release may list, once decompressed.
pub const MAX_BINARY_BYTES: u64 = 512 * 1024 * 1024;

/// The longest asset file name.
const MAX_FILE_NAME_BYTES: usize = 128;
/// The longest runtime name.
const MAX_RUNTIME_BYTES: usize = 64;

/// The platforms releases are built for. A new one is a new manifest format: a manifest naming a
/// target outside this closed set is invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    X86_64LinuxGnu,
    Aarch64LinuxGnu,
}

impl Target {
    pub const ALL: [Self; 2] = [Self::X86_64LinuxGnu, Self::Aarch64LinuxGnu];

    pub fn name(self) -> &'static str {
        match self {
            Self::X86_64LinuxGnu => "x86_64-linux-gnu",
            Self::Aarch64LinuxGnu => "aarch64-linux-gnu",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|target| target.name() == name)
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The builds of each release: without and with the Sourcebooks module (feature `rag`). A closed
/// set, like [`Target`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Variant {
    Base,
    Rag,
}

impl Variant {
    pub const ALL: [Self; 2] = [Self::Base, Self::Rag];

    pub fn name(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Rag => "rag",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|variant| variant.name() == name)
    }
}

impl fmt::Display for Variant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A SHA-256 digest, written in a manifest as 64 lower-case hex digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sha256Digest([u8; 32]);

impl Sha256Digest {
    pub fn from_hex(hex: &str) -> Option<Self> {
        /// A lower-case hex digit's value.
        fn nibble(digit: u8) -> Option<u8> {
            match digit {
                b'0'..=b'9' => Some(digit - b'0'),
                b'a'..=b'f' => Some(digit - b'a' + 10),
                _ => None,
            }
        }
        let (pairs, []) = hex.as_bytes().as_chunks::<2>() else {
            return None;
        };
        if pairs.len() != 32 {
            return None;
        }
        let mut digest = [0; 32];
        for (byte, [high, low]) in digest.iter_mut().zip(pairs) {
            *byte = (nibble(*high)? << 4) | nibble(*low)?;
        }
        Some(Self(digest))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for Sha256Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Sha256Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256Digest({self})")
    }
}

/// One binary of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub target: Target,
    pub variant: Variant,
    /// The gzip file's name among the release's files: a plain file name.
    pub file: String,
    /// The gzip file's size, at most [`MAX_ASSET_BYTES`].
    pub size: u64,
    pub sha256: Sha256Digest,
    /// The binary's size once decompressed, at most [`MAX_BINARY_BYTES`].
    pub binary_size: u64,
    pub binary_sha256: Sha256Digest,
}

/// Why a variant of a release can't be installed in the app, if it can't: the release changed
/// something only a new image brings (shown to DMs as written).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageRequired {
    pub base: Option<String>,
    pub rag: Option<String>,
}

impl ImageRequired {
    pub fn for_variant(&self, variant: Variant) -> Option<&str> {
        match variant {
            Variant::Base => self.base.as_deref(),
            Variant::Rag => self.rag.as_deref(),
        }
    }
}

/// A release manifest whose fields have been validated. Only [`verify`] makes a
/// [`VerifiedManifest`] of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// A stable release version, `x.y.z`.
    pub version: Version,
    /// `v` followed by the version.
    pub tag: String,
    /// Unix milliseconds.
    pub published_at: i64,
    /// Plain text (line breaks and tabs only), at most [`MAX_NOTES_BYTES`].
    pub notes: String,
    /// The runtime image's operating system the binaries are built for ([`version::RUNTIME`]).
    pub runtime: String,
    /// The lowest launcher format ([`version::LAUNCHER_FORMAT`]) that can start this release.
    pub requires_launcher: u32,
    /// The Sourcebooks service contract the `rag` variant speaks.
    pub sourcebooks_contract: u32,
    pub image_required: ImageRequired,
    /// At most one per target and variant.
    pub assets: Vec<Asset>,
}

impl Manifest {
    pub fn asset(&self, target: Target, variant: Variant) -> Option<&Asset> {
        self.assets
            .iter()
            .find(|asset| asset.target == target && asset.variant == variant)
    }

    /// The manifest's fields as the manifest writes them, without what only authenticates it
    /// (`format`, `formatVersion`, `keyEndorsements`): how the server remembers a release it has
    /// verified (`updates/status.json`), to show it again later.
    pub fn to_stored(&self) -> serde_json::Value {
        serde_json::to_value(WireManifest::from(self)).expect("a manifest serializes")
    }

    /// Reads back what [`Manifest::to_stored`] wrote, validated as a manifest is. It is not
    /// authenticated again: only for showing a release verified before. Installing one takes a
    /// [`VerifiedManifest`].
    pub fn from_stored(value: serde_json::Value) -> Result<Self, Invalid> {
        let wire: WireManifest = serde_json::from_value(value).map_err(|err| Invalid::Json {
            line: err.line(),
            column: err.column(),
        })?;
        validate(wire)
    }
}

/// A manifest whose signature verified with a trusted key, and whose fields are valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedManifest {
    manifest: Manifest,
    signer: KeyId,
}

impl VerifiedManifest {
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The key that signed the manifest: an embedded one, or one they endorsed.
    pub fn signer(&self) -> KeyId {
        self.signer
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    /// No key may sign releases: this build has none (`TRUSTED_KEYS` is empty), or all are revoked.
    #[error("no release key configured")]
    NoReleaseKey,
    #[error("the release manifest is larger than {MAX_MANIFEST_BYTES} bytes")]
    ManifestTooLarge,
    #[error("the release signature is larger than {MAX_SIGNATURE_BYTES} bytes")]
    SignatureTooLarge,
    #[error("the release signature is not a minisign signature")]
    MalformedSignature,
    #[error("the release signature is a legacy minisign signature, which is not accepted")]
    LegacySignature,
    #[error("the release is not signed by a trusted key")]
    UntrustedKey,
    #[error("the release signature does not match the manifest")]
    BadSignature,
    #[error("the release signature's trusted comment does not name this release")]
    TrustedComment,
    /// A manifest format this version can't read: the release needs a newer image. Authentic,
    /// and signed for `signed_version` (the trusted comment's, not yet read as a version), which
    /// whoever acts on it must match against the release it was fetched for.
    #[error(
        "the release manifest has format version {format_version}, but this version reads only \
         format {FORMAT_VERSION}: the release needs a newer image"
    )]
    UnsupportedFormat {
        format_version: u64,
        signed_version: String,
    },
    #[error("the release manifest is invalid: {0}")]
    Invalid(#[from] Invalid),
}

/// What is wrong with a manifest's content. No message quotes the manifest itself.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Invalid {
    #[error("not JSON of the expected shape (line {line}, column {column})")]
    Json { line: usize, column: usize },
    #[error("`format` is not \"{FORMAT}\"")]
    Format,
    #[error("more than {MAX_ENDORSEMENTS} key endorsements")]
    TooManyEndorsements,
    #[error("`version` is not a release version like 1.2.3")]
    Version,
    #[error("`tag` is not \"v\" followed by the version")]
    Tag,
    #[error("`publishedAt` is not a time between 1970 and the year 275760")]
    PublishedAt,
    #[error("`notes` are longer than {MAX_NOTES_BYTES} bytes or not plain text")]
    Notes,
    #[error("`runtime` is not a plain name")]
    Runtime,
    #[error("`requiresLauncher` is 0")]
    RequiresLauncher,
    #[error("`sourcebooksContract` is 0")]
    SourcebooksContract,
    #[error(
        "an `imageRequired` message is empty, longer than {MAX_IMAGE_REASON_BYTES} bytes or not one line of text"
    )]
    ImageRequired,
    #[error("asset {index}: {problem}")]
    Asset { index: usize, problem: AssetProblem },
    #[error("two assets for {target} {variant}")]
    DuplicateAsset { target: Target, variant: Variant },
    #[error("two assets with one file name")]
    DuplicateFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AssetProblem {
    #[error("unknown `target`")]
    Target,
    #[error("unknown `variant`")]
    Variant,
    #[error("`file` is not a plain file name")]
    File,
    #[error("`size` is 0 or larger than {MAX_ASSET_BYTES}")]
    Size,
    #[error("`sha256` is not 64 lower-case hex digits")]
    Sha256,
    #[error("`binarySize` is 0 or larger than {MAX_BINARY_BYTES}")]
    BinarySize,
    #[error("`binarySha256` is not 64 lower-case hex digits")]
    BinarySha256,
}

/// Verifies a release manifest and its minisign signature with `roots`, then validates it. See the
/// module documentation for the order of the checks.
pub fn verify(
    manifest: &[u8],
    signature: &[u8],
    roots: &TrustRoots,
) -> Result<VerifiedManifest, ManifestError> {
    if roots.is_empty() {
        return Err(ManifestError::NoReleaseKey);
    }
    if manifest.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::ManifestTooLarge);
    }
    let signature = parse_signature(signature)?;
    // Read before the signature is checked, for the endorsements it may need: only these fields,
    // which keep their shape in every format version.
    let envelope: Envelope = serde_json::from_slice(manifest).map_err(json_error)?;
    if envelope.key_endorsements.len() > MAX_ENDORSEMENTS {
        return Err(Invalid::TooManyEndorsements.into());
    }
    let keys = trust_set(roots, &envelope.key_endorsements);
    let signer = signer(&keys, manifest, &signature)?;

    // The manifest is authentic from here on.
    if envelope.format != FORMAT {
        return Err(Invalid::Format.into());
    }
    let Some(signed_version) = signature
        .signature
        .trusted_comment()
        .strip_prefix(TRUSTED_COMMENT_PREFIX)
        .and_then(|rest| rest.strip_prefix(' '))
    else {
        return Err(ManifestError::TrustedComment);
    };
    if envelope.format_version != FORMAT_VERSION {
        return Err(ManifestError::UnsupportedFormat {
            format_version: envelope.format_version,
            signed_version: signed_version.to_owned(),
        });
    }
    let wire: WireManifest = serde_json::from_slice(manifest).map_err(json_error)?;
    let manifest = validate(wire)?;
    if signed_version != manifest.version.to_string() {
        return Err(ManifestError::TrustedComment);
    }
    Ok(VerifiedManifest { manifest, signer })
}

/// A release version: stable SemVer `x.y.z`, without pre-release or build metadata, written the one
/// way SemVer writes it (no leading zeros or spaces).
pub fn parse_release_version(text: &str) -> Option<Version> {
    Version::parse(text)
        .ok()
        .filter(|version| version.pre.is_empty() && version.build.is_empty() && version.to_string() == text)
}

/// The binary this host runs, which an update must be able to replace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    /// The version running now.
    pub current: Version,
    /// `None` where no release is built: nothing can be installed there.
    pub target: Option<Target>,
    pub variant: Variant,
    /// The runtime image's operating system.
    pub runtime: String,
    /// The format of the launcher that starts the next version: the image binary's.
    pub launcher_format: u32,
    /// The Sourcebooks service contract this build speaks (`rag` builds only).
    pub sourcebooks_contract: Option<u32>,
}

impl Host {
    /// This binary, from [`version`], with the launcher format [`launcher_format`] reads from the
    /// environment: only the image's launcher ever starts the next version.
    pub fn this() -> Self {
        #[cfg(feature = "rag")]
        let sourcebooks_contract = Some(crate::rag::CONTRACT_VERSION);
        #[cfg(not(feature = "rag"))]
        let sourcebooks_contract = None;
        Self {
            current: Version::parse(version::current()).expect("the reported version is a SemVer version"),
            target: version::TARGET.and_then(Target::from_name),
            variant: Variant::from_name(version::VARIANT).expect("VARIANT is a release variant"),
            runtime: version::RUNTIME.to_owned(),
            launcher_format: launcher_format(
                is_launched(std::env::var_os(ENV_LAUNCHED).as_deref()),
                std::env::var_os(ENV_LAUNCHER_FORMAT).as_deref(),
            ),
            sourcebooks_contract,
        }
    }
}

/// The format of the launcher that would start the next version. The image's binary is that
/// launcher: its own format. A version a launcher started uses the format that launcher handed
/// down (`LOREFORGE_LAUNCHER_FORMAT`), never more than its own; when it handed down none that
/// reads, 0, so every release needs a newer launcher and nothing is offered that the image's
/// launcher would then refuse to start.
pub fn launcher_format(launched: bool, handed_down: Option<&std::ffi::OsStr>) -> u32 {
    if !launched {
        return version::LAUNCHER_FORMAT;
    }
    handed_down
        .and_then(|format| format.to_str())
        .filter(|format| !format.is_empty() && format.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|format| format.parse::<u32>().ok())
        .map_or(0, |format| format.min(version::LAUNCHER_FORMAT))
}

/// Why a verified release can't be installed in the app.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Blocked {
    #[error("the release is not newer than the version running")]
    NotNewer,
    /// The release changed something only a new image brings; the message says what.
    #[error("the release needs a new image: {0}")]
    ImageRequired(String),
    #[error("the release is built for another runtime image")]
    Runtime,
    #[error("the release needs a newer launcher, which comes with a newer image")]
    LauncherTooOld,
    #[error("the release speaks another version of the Sourcebooks service contract")]
    SourcebooksContract,
    #[error("the release has no binary for this platform and variant")]
    NoAsset,
}

/// The asset `host` would install from `release`, or the first reason it can't, in this order: not
/// newer, an image required for this variant, another runtime, a newer launcher needed, another
/// Sourcebooks contract (`rag` only), no binary for this target and variant.
pub fn installability<'a>(release: &'a VerifiedManifest, host: &Host) -> Result<&'a Asset, Blocked> {
    shown_installability(&release.manifest, host)
}

/// [`installability`] for a release verified before and remembered ([`Manifest::from_stored`]), to
/// show whether it could be installed. Installing takes a [`VerifiedManifest`].
pub fn shown_installability<'a>(manifest: &'a Manifest, host: &Host) -> Result<&'a Asset, Blocked> {
    if manifest.version.cmp_precedence(&host.current) != Ordering::Greater {
        return Err(Blocked::NotNewer);
    }
    if let Some(reason) = manifest.image_required.for_variant(host.variant) {
        return Err(Blocked::ImageRequired(reason.to_owned()));
    }
    if manifest.runtime != host.runtime {
        return Err(Blocked::Runtime);
    }
    if manifest.requires_launcher > host.launcher_format {
        return Err(Blocked::LauncherTooOld);
    }
    if host.variant == Variant::Rag && host.sourcebooks_contract != Some(manifest.sourcebooks_contract) {
        return Err(Blocked::SourcebooksContract);
    }
    host.target
        .and_then(|target| manifest.asset(target, host.variant))
        .ok_or(Blocked::NoAsset)
}

/// The fields read before the signature is checked.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    format: String,
    format_version: u64,
    #[serde(default)]
    key_endorsements: Vec<Endorsement>,
}

/// One key endorsing the next: `signature` is a minisign signature of [`ENDORSEMENT_CONTEXT`]
/// followed by `public_key`. Its trusted comment carries no meaning.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Endorsement {
    public_key: String,
    signature: String,
}

/// Format 1, as signed. Unknown fields are ignored.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireManifest {
    version: String,
    tag: String,
    published_at: i64,
    notes: String,
    runtime: String,
    requires_launcher: u32,
    sourcebooks_contract: u32,
    image_required: WireImageRequired,
    assets: Vec<WireAsset>,
}

/// Both variants must be present; `null` means "installable in the app".
#[derive(Serialize, Deserialize)]
struct WireImageRequired {
    #[serde(deserialize_with = "nullable")]
    base: Option<String>,
    #[serde(deserialize_with = "nullable")]
    rag: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAsset {
    target: String,
    variant: String,
    file: String,
    size: u64,
    sha256: String,
    binary_size: u64,
    binary_sha256: String,
}

impl From<&Manifest> for WireManifest {
    fn from(manifest: &Manifest) -> Self {
        Self {
            version: manifest.version.to_string(),
            tag: manifest.tag.clone(),
            published_at: manifest.published_at,
            notes: manifest.notes.clone(),
            runtime: manifest.runtime.clone(),
            requires_launcher: manifest.requires_launcher,
            sourcebooks_contract: manifest.sourcebooks_contract,
            image_required: WireImageRequired {
                base: manifest.image_required.base.clone(),
                rag: manifest.image_required.rag.clone(),
            },
            assets: manifest
                .assets
                .iter()
                .map(|asset| WireAsset {
                    target: asset.target.name().to_owned(),
                    variant: asset.variant.name().to_owned(),
                    file: asset.file.clone(),
                    size: asset.size,
                    sha256: asset.sha256.to_string(),
                    binary_size: asset.binary_size,
                    binary_sha256: asset.binary_sha256.to_string(),
                })
                .collect(),
        }
    }
}

/// A required field that may be `null` (a plain `Option` field may also be left out).
fn nullable<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Option::deserialize(deserializer)
}

fn json_error(err: serde_json::Error) -> ManifestError {
    Invalid::Json {
        line: err.line(),
        column: err.column(),
    }
    .into()
}

/// The latest time a manifest may name: the last one a JavaScript `Date` holds, which the Updates
/// page shows it with.
const MAX_PUBLISHED_AT_MS: i64 = 8_640_000_000_000_000;

fn validate(wire: WireManifest) -> Result<Manifest, Invalid> {
    let version = parse_release_version(&wire.version).ok_or(Invalid::Version)?;
    if wire.tag != format!("v{version}") {
        return Err(Invalid::Tag);
    }
    if !(0..=MAX_PUBLISHED_AT_MS).contains(&wire.published_at) {
        return Err(Invalid::PublishedAt);
    }
    if wire.notes.len() > MAX_NOTES_BYTES || !is_plain_text(&wire.notes) {
        return Err(Invalid::Notes);
    }
    if !is_runtime_name(&wire.runtime) {
        return Err(Invalid::Runtime);
    }
    if wire.requires_launcher == 0 {
        return Err(Invalid::RequiresLauncher);
    }
    if wire.sourcebooks_contract == 0 {
        return Err(Invalid::SourcebooksContract);
    }
    let image_required = ImageRequired {
        base: image_reason(wire.image_required.base)?,
        rag: image_reason(wire.image_required.rag)?,
    };
    let mut assets = Vec::with_capacity(wire.assets.len());
    let mut builds = BTreeSet::new();
    let mut files = BTreeSet::new();
    for (index, asset) in wire.assets.into_iter().enumerate() {
        let asset = validate_asset(asset).map_err(|problem| Invalid::Asset { index, problem })?;
        if !builds.insert((asset.target, asset.variant)) {
            return Err(Invalid::DuplicateAsset {
                target: asset.target,
                variant: asset.variant,
            });
        }
        if !files.insert(asset.file.clone()) {
            return Err(Invalid::DuplicateFile);
        }
        assets.push(asset);
    }
    Ok(Manifest {
        version,
        tag: wire.tag,
        published_at: wire.published_at,
        notes: wire.notes,
        runtime: wire.runtime,
        requires_launcher: wire.requires_launcher,
        sourcebooks_contract: wire.sourcebooks_contract,
        image_required,
        assets,
    })
}

fn validate_asset(wire: WireAsset) -> Result<Asset, AssetProblem> {
    let target = Target::from_name(&wire.target).ok_or(AssetProblem::Target)?;
    let variant = Variant::from_name(&wire.variant).ok_or(AssetProblem::Variant)?;
    if !is_file_name(&wire.file) {
        return Err(AssetProblem::File);
    }
    if !(1..=MAX_ASSET_BYTES).contains(&wire.size) {
        return Err(AssetProblem::Size);
    }
    let sha256 = Sha256Digest::from_hex(&wire.sha256).ok_or(AssetProblem::Sha256)?;
    if !(1..=MAX_BINARY_BYTES).contains(&wire.binary_size) {
        return Err(AssetProblem::BinarySize);
    }
    let binary_sha256 = Sha256Digest::from_hex(&wire.binary_sha256).ok_or(AssetProblem::BinarySha256)?;
    Ok(Asset {
        target,
        variant,
        file: wire.file,
        size: wire.size,
        sha256,
        binary_size: wire.binary_size,
        binary_sha256,
    })
}

/// Text with no control characters but line breaks and tabs.
fn is_plain_text(text: &str) -> bool {
    !text.chars().any(|c| c.is_control() && c != '\n' && c != '\t')
}

/// An `imageRequired` message: one line of text, not blank.
fn image_reason(reason: Option<String>) -> Result<Option<String>, Invalid> {
    match reason {
        Some(reason)
            if reason.trim().is_empty()
                || reason.len() > MAX_IMAGE_REASON_BYTES
                || reason.chars().any(char::is_control) =>
        {
            Err(Invalid::ImageRequired)
        }
        reason => Ok(reason),
    }
}

/// A plain file name: ASCII letters, digits, `.`, `_` and `-`, starting with a letter or digit.
fn is_file_name(name: &str) -> bool {
    name.len() <= MAX_FILE_NAME_BYTES
        && name
            .bytes()
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// A runtime such as `debian-trixie`: lower-case letters, digits, `.` and `-`.
fn is_runtime_name(name: &str) -> bool {
    name.len() <= MAX_RUNTIME_BYTES
        && name
            .bytes()
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-'))
}

/// How the comment lines of a minisign signature start: the first line (untrusted, free text) and
/// the third (trusted: signed with the signature).
const UNTRUSTED_COMMENT: &str = "untrusted comment: ";
const TRUSTED_COMMENT: &str = "trusted comment: ";
/// Signature algorithm tags: Ed25519 over the BLAKE2b-512 hash of the file, and the legacy one over
/// the file itself.
const PREHASHED: &[u8] = b"ED";
const LEGACY: &[u8] = b"Ed";
/// Algorithm tag, key ID and signature; the global signature.
const SIGNATURE_BYTES: usize = 74;
const GLOBAL_SIGNATURE_BYTES: usize = 64;

struct ParsedSignature {
    signature: minisign_verify::Signature,
    key_id: KeyId,
}

/// A prehashed minisign signature in its canonical layout: four lines (the last line break is
/// optional), no carriage returns, and canonical base64. Only the untrusted comment's text is free,
/// and nothing reads it.
fn parse_signature(bytes: &[u8]) -> Result<ParsedSignature, ManifestError> {
    use ManifestError::MalformedSignature;

    if bytes.len() > MAX_SIGNATURE_BYTES {
        return Err(ManifestError::SignatureTooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| MalformedSignature)?;
    if text.contains('\r') {
        return Err(MalformedSignature);
    }
    let text = text.strip_suffix('\n').unwrap_or(text);
    let lines: Vec<&str> = text.split('\n').collect();
    let [untrusted, signature, trusted, global] = lines.as_slice() else {
        return Err(MalformedSignature);
    };
    if !untrusted.starts_with(UNTRUSTED_COMMENT) || !trusted.starts_with(TRUSTED_COMMENT) {
        return Err(MalformedSignature);
    }
    let signature = BASE64_STANDARD
        .decode(signature)
        .map_err(|_| MalformedSignature)?;
    let global = BASE64_STANDARD.decode(global).map_err(|_| MalformedSignature)?;
    if signature.len() != SIGNATURE_BYTES || global.len() != GLOBAL_SIGNATURE_BYTES {
        return Err(MalformedSignature);
    }
    match &signature[..2] {
        PREHASHED => {}
        LEGACY => return Err(ManifestError::LegacySignature),
        _ => return Err(MalformedSignature),
    }
    let key_id: [u8; 8] = signature[2..10].try_into().map_err(|_| MalformedSignature)?;
    let signature = minisign_verify::Signature::decode(text).map_err(|_| MalformedSignature)?;
    Ok(ParsedSignature {
        signature,
        key_id: KeyId::from_bytes(key_id),
    })
}

/// The key among `keys` that signed `data`. Legacy signatures never verify.
fn signer(keys: &[ReleaseKey], data: &[u8], signature: &ParsedSignature) -> Result<KeyId, ManifestError> {
    let mut named = false;
    for key in keys.iter().filter(|key| key.id() == signature.key_id) {
        named = true;
        if key.public_key().verify(data, &signature.signature, false).is_ok() {
            return Ok(key.id());
        }
    }
    Err(if named {
        ManifestError::BadSignature
    } else {
        ManifestError::UntrustedKey
    })
}

/// The roots plus every key endorsed, in order, by a key already trusted. A revoked key is never
/// added, a key ID already trusted is not added again, and an endorsement by an unknown key, or one
/// whose key or signature this version can't read, is skipped: an endorsement can only add a key,
/// so skipping one never trusts more, and a manifest signed by a key already trusted still
/// verifies when a later release endorses a key in a form only newer versions read.
fn trust_set(roots: &TrustRoots, endorsements: &[Endorsement]) -> Vec<ReleaseKey> {
    let mut keys = roots.keys().to_vec();
    for endorsement in endorsements {
        let Ok(key) = ReleaseKey::parse(&endorsement.public_key) else {
            continue;
        };
        let Ok(signature) = parse_signature(endorsement.signature.as_bytes()) else {
            continue;
        };
        if roots.is_revoked(key.id()) || keys.iter().any(|known| known.id() == key.id()) {
            continue;
        }
        let message = [ENDORSEMENT_CONTEXT.as_bytes(), endorsement.public_key.as_bytes()].concat();
        if signer(&keys, &message, &signature).is_ok() {
            keys.push(key);
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::OnceLock;

    use proptest::prelude::*;
    use serde_json::{Value, json};

    use super::*;

    /// A throwaway minisign key pair, as the release tooling would use the owner's.
    struct Signer {
        pair: minisign::KeyPair,
    }

    impl Signer {
        fn new() -> Self {
            Self {
                pair: minisign::KeyPair::generate_unencrypted_keypair().unwrap(),
            }
        }

        fn public(&self) -> String {
            self.pair.pk.to_base64()
        }

        fn key(&self) -> ReleaseKey {
            ReleaseKey::parse(&self.public()).unwrap()
        }

        fn id(&self) -> KeyId {
            self.key().id()
        }

        /// A prehashed signature of `data`, as `minisign -S -t <comment>` makes it.
        fn sign(&self, data: &[u8], trusted_comment: &str) -> Vec<u8> {
            minisign::sign(
                Some(&self.pair.pk),
                &self.pair.sk,
                data,
                Some(trusted_comment),
                None,
            )
            .unwrap()
            .to_string()
            .into_bytes()
        }

        /// An endorsement of `other`'s key by this one.
        fn endorse(&self, other: &Self) -> Value {
            let message = format!("{ENDORSEMENT_CONTEXT}{}", other.public());
            let signature = self.sign(message.as_bytes(), "loreforge-key-endorsement");
            json!({ "publicKey": other.public(), "signature": String::from_utf8(signature).unwrap() })
        }
    }

    fn roots(signers: &[&Signer]) -> TrustRoots {
        TrustRoots::new(signers.iter().map(|signer| signer.key()), [])
    }

    fn hex(seed: u8) -> String {
        format!("{seed:02x}").repeat(32)
    }

    /// A manifest of `version` with all four binaries and unknown fields here and there.
    fn manifest(version: &str) -> Value {
        let mut assets = Vec::new();
        for (index, (target, variant)) in [
            ("x86_64-linux-gnu", "base"),
            ("aarch64-linux-gnu", "base"),
            ("x86_64-linux-gnu", "rag"),
            ("aarch64-linux-gnu", "rag"),
        ]
        .into_iter()
        .enumerate()
        {
            let index = u8::try_from(index).unwrap();
            let suffix = if variant == "rag" { "-rag" } else { "" };
            assets.push(json!({
                "target": target,
                "variant": variant,
                "file": format!("loreforge-{version}-{target}{suffix}.gz"),
                "size": 12_345_678 + u64::from(index),
                "sha256": hex(index * 2),
                "binarySize": 31_234_567 + u64::from(index),
                "binarySha256": hex(index * 2 + 1),
                "comment": "unknown fields are ignored",
            }));
        }
        json!({
            "format": "loreforge-release",
            "formatVersion": 1,
            "product": "Loreforge",
            "version": version,
            "tag": format!("v{version}"),
            "publishedAt": 1_764_400_000_000_i64,
            "notes": "Added things.\n\n- One\n\tand two.",
            "runtime": "debian-trixie",
            "requiresLauncher": 1,
            "sourcebooksContract": 1,
            "imageRequired": { "base": null, "rag": null },
            "assets": assets,
            "keyEndorsements": [],
            "future": { "anything": [1, 2, 3] },
        })
    }

    /// The manifest's bytes and `signer`'s signature with the trusted comment for its version.
    fn signed(signer: &Signer, manifest: &Value) -> (Vec<u8>, Vec<u8>) {
        let version = manifest["version"].as_str().unwrap_or_default();
        signed_as(signer, manifest, &format!("loreforge-release {version}"))
    }

    fn signed_as(signer: &Signer, manifest: &Value, trusted_comment: &str) -> (Vec<u8>, Vec<u8>) {
        let bytes = serde_json::to_vec_pretty(manifest).unwrap();
        let signature = signer.sign(&bytes, trusted_comment);
        (bytes, signature)
    }

    /// Signs `manifest` with `signer` and verifies it with `trusted`.
    fn check(
        signer: &Signer,
        manifest: &Value,
        trusted: &[&Signer],
    ) -> Result<VerifiedManifest, ManifestError> {
        let (bytes, signature) = signed(signer, manifest);
        verify(&bytes, &signature, &roots(trusted))
    }

    fn invalid(signer: &Signer, manifest: &Value) -> Invalid {
        match check(signer, manifest, &[signer]) {
            Err(ManifestError::Invalid(invalid)) => invalid,
            other => panic!("expected an invalid manifest, got {other:?}"),
        }
    }

    #[test]
    fn a_signed_manifest_verifies_and_reads_every_field() {
        let owner = Signer::new();
        let verified = check(&owner, &manifest("1.2.3"), &[&owner]).unwrap();
        assert_eq!(verified.signer(), owner.id());
        let manifest = verified.manifest();
        assert_eq!(manifest.version, Version::new(1, 2, 3));
        assert_eq!(manifest.tag, "v1.2.3");
        assert_eq!(manifest.published_at, 1_764_400_000_000);
        assert_eq!(manifest.notes, "Added things.\n\n- One\n\tand two.");
        assert_eq!(manifest.runtime, "debian-trixie");
        assert_eq!(
            (manifest.requires_launcher, manifest.sourcebooks_contract),
            (1, 1)
        );
        assert_eq!(manifest.image_required, ImageRequired::default());
        assert_eq!(manifest.assets.len(), 4);
        let asset = manifest.asset(Target::Aarch64LinuxGnu, Variant::Rag).unwrap();
        assert_eq!(asset.file, "loreforge-1.2.3-aarch64-linux-gnu-rag.gz");
        assert_eq!((asset.size, asset.binary_size), (12_345_681, 31_234_570));
        assert_eq!(asset.sha256.to_string(), hex(6));
        assert_eq!(asset.binary_sha256.to_string(), hex(7));
        assert_eq!(asset.binary_sha256.as_bytes(), &[7; 32]);
    }

    #[test]
    fn a_verified_manifest_is_remembered_as_it_reads() {
        let owner = Signer::new();
        let mut release = manifest("1.2.3");
        release["imageRequired"]["rag"] = json!("The Sourcebooks service changed.");
        let verified = check(&owner, &release, &[&owner]).unwrap();
        let stored = verified.manifest().to_stored();
        for envelope in ["format", "formatVersion", "keyEndorsements", "product", "future"] {
            assert!(stored.get(envelope).is_none(), "{envelope}");
        }
        assert_eq!(
            stored["imageRequired"],
            json!({"base": null, "rag": "The Sourcebooks service changed."})
        );
        assert_eq!(stored["assets"][0]["sha256"], json!(hex(0)));
        let read = Manifest::from_stored(stored.clone()).unwrap();
        assert_eq!(&read, verified.manifest());
        let x86 = Some(Target::X86_64LinuxGnu);
        assert_eq!(
            shown_installability(&read, &host("1.2.2", x86, Variant::Base)).map(|asset| asset.size),
            installability(&verified, &host("1.2.2", x86, Variant::Base)).map(|asset| asset.size),
        );
        assert_eq!(
            shown_installability(&read, &host("1.2.2", x86, Variant::Rag)),
            Err(Blocked::ImageRequired(
                "The Sourcebooks service changed.".to_owned()
            ))
        );
        // What was stored is validated again as it is read back.
        let mut tampered = stored;
        tampered["notes"] = json!("bell\u{7}");
        assert_eq!(Manifest::from_stored(tampered), Err(Invalid::Notes));
        assert!(matches!(
            Manifest::from_stored(json!({"version": "1.2.3"})),
            Err(Invalid::Json { .. })
        ));
    }

    #[test]
    fn the_last_line_break_of_a_signature_is_optional() {
        let owner = Signer::new();
        let (bytes, signature) = signed(&owner, &manifest("1.2.3"));
        assert_eq!(signature.last(), Some(&b'\n'));
        verify(&bytes, &signature[..signature.len() - 1], &roots(&[&owner])).unwrap();
    }

    #[test]
    fn without_a_trusted_key_nothing_verifies() {
        let owner = Signer::new();
        let (bytes, signature) = signed(&owner, &manifest("1.2.3"));
        let none = TrustRoots::new([], []);
        assert_eq!(
            verify(&bytes, &signature, &none),
            Err(ManifestError::NoReleaseKey)
        );
        assert_eq!(verify(b"", b"", &none), Err(ManifestError::NoReleaseKey));
        assert_eq!(
            ManifestError::NoReleaseKey.to_string(),
            "no release key configured"
        );
        // Every root revoked is no root either.
        let revoked = TrustRoots::new([owner.key()], [owner.id()]);
        assert_eq!(
            verify(&bytes, &signature, &revoked),
            Err(ManifestError::NoReleaseKey)
        );
    }

    /// While `TRUSTED_KEYS` is empty, a release build verifies nothing.
    #[cfg(not(feature = "dev-tools"))]
    #[test]
    fn the_embedded_keys_verify_nothing_while_there_are_none() {
        if !super::super::keys::TRUSTED_KEYS.is_empty() {
            return;
        }
        let owner = Signer::new();
        let (bytes, signature) = signed(&owner, &manifest("1.2.3"));
        assert_eq!(
            verify(&bytes, &signature, &TrustRoots::embedded()),
            Err(ManifestError::NoReleaseKey)
        );
    }

    #[test]
    fn a_signature_by_another_key_is_refused() {
        let (owner, stranger) = (Signer::new(), Signer::new());
        assert_eq!(
            check(&stranger, &manifest("1.2.3"), &[&owner]),
            Err(ManifestError::UntrustedKey)
        );
    }

    #[test]
    fn a_changed_manifest_or_another_manifest_s_signature_is_refused() {
        let owner = Signer::new();
        let (bytes, signature) = signed(&owner, &manifest("1.2.3"));
        let trusted = roots(&[&owner]);
        let changed = String::from_utf8(bytes.clone())
            .unwrap()
            .replace("12345678", "12345677");
        assert_eq!(
            verify(changed.as_bytes(), &signature, &trusted),
            Err(ManifestError::BadSignature)
        );
        let (_, other) = signed(&owner, &manifest("1.2.4"));
        assert_eq!(verify(&bytes, &other, &trusted), Err(ManifestError::BadSignature));
    }

    /// A key ID only says which key to try: a root with the signer's ID but another Ed25519 key
    /// doesn't verify the signature.
    #[test]
    fn a_key_with_the_signer_s_id_but_another_key_is_refused() {
        let (owner, other) = (Signer::new(), Signer::new());
        let owner_bytes = BASE64_STANDARD.decode(owner.public()).unwrap();
        let other_bytes = BASE64_STANDARD.decode(other.public()).unwrap();
        let impostor = BASE64_STANDARD.encode([&owner_bytes[..10], &other_bytes[10..]].concat());
        let impostor = ReleaseKey::parse(&impostor).unwrap();
        assert_eq!(impostor.id(), owner.id());
        let (bytes, signature) = signed(&owner, &manifest("1.2.3"));
        assert_eq!(
            verify(&bytes, &signature, &TrustRoots::new([impostor], [])),
            Err(ManifestError::BadSignature)
        );
    }

    /// A legacy minisign signature: Ed25519 over the file itself rather than its BLAKE2b hash.
    /// The minisign crate no longer makes them, so this builds one with ring.
    fn legacy_signed(data: &[u8], trusted_comment: &str) -> (ReleaseKey, Vec<u8>) {
        use ring::signature::{Ed25519KeyPair, KeyPair as _};

        let mut seed = [0; 32];
        getrandom::fill(&mut seed).unwrap();
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        let id = [7, 1, 2, 3, 4, 5, 6, 7];
        let public = BASE64_STANDARD.encode([b"Ed".as_slice(), &id, pair.public_key().as_ref()].concat());
        let signature = pair.sign(data);
        let global = pair.sign(&[signature.as_ref(), trusted_comment.as_bytes()].concat());
        let text = format!(
            "untrusted comment: legacy signature\n{}\ntrusted comment: {trusted_comment}\n{}\n",
            BASE64_STANDARD.encode([b"Ed".as_slice(), &id, signature.as_ref()].concat()),
            BASE64_STANDARD.encode(global.as_ref()),
        );
        (ReleaseKey::parse(&public).unwrap(), text.into_bytes())
    }

    #[test]
    fn legacy_signatures_are_refused() {
        let bytes = serde_json::to_vec_pretty(&manifest("1.2.3")).unwrap();
        let (key, signature) = legacy_signed(&bytes, "loreforge-release 1.2.3");
        // A valid legacy signature, which minisign-verify accepts only when asked to.
        let decoded = minisign_verify::Signature::decode(std::str::from_utf8(&signature).unwrap()).unwrap();
        key.public_key().verify(&bytes, &decoded, true).unwrap();
        assert!(key.public_key().verify(&bytes, &decoded, false).is_err());

        let trusted = TrustRoots::new([key.clone()], []);
        assert_eq!(
            verify(&bytes, &signature, &trusted),
            Err(ManifestError::LegacySignature)
        );

        // Nor may a legacy signature endorse a key.
        let (owner, next) = (Signer::new(), Signer::new());
        let message = format!("{ENDORSEMENT_CONTEXT}{}", next.public());
        let (legacy_key, endorsement) = legacy_signed(message.as_bytes(), "endorsement");
        let mut endorsed = manifest("1.2.3");
        endorsed["keyEndorsements"] = json!([{
            "publicKey": next.public(),
            "signature": String::from_utf8(endorsement).unwrap(),
        }]);
        let (bytes, signature) = signed(&next, &endorsed);
        assert_eq!(
            verify(
                &bytes,
                &signature,
                &TrustRoots::new([owner.key(), legacy_key], [])
            ),
            Err(ManifestError::UntrustedKey)
        );
    }

    #[test]
    fn the_trusted_comment_must_name_the_release() {
        let owner = Signer::new();
        let release = manifest("1.2.3");
        for comment in [
            "loreforge-release 1.2.4",
            "loreforge-release 1.2.3 ",
            "loreforge-release  1.2.3",
            "loreforge-release v1.2.3",
            "loreforge-release 01.2.3",
            "loreforge-release",
            "loreforge-release1.2.3",
            "Loreforge-release 1.2.3",
            "loreforge-release 1.2.3\tfile:loreforge-release.json",
            "timestamp:1764400000\tfile:loreforge-release.json",
            "",
        ] {
            let (bytes, signature) = signed_as(&owner, &release, comment);
            assert_eq!(
                verify(&bytes, &signature, &roots(&[&owner])),
                Err(ManifestError::TrustedComment),
                "{comment:?}"
            );
        }
    }

    #[test]
    fn the_version_is_a_plain_release_version_and_the_tag_matches_it() {
        let owner = Signer::new();
        for version in [
            "1.2.3-rc.1",
            "1.2.3+build.5",
            "01.2.3",
            "1.02.3",
            "1.2",
            "1.2.3.4",
            "v1.2.3",
            " 1.2.3",
            "1.2.3 ",
            "",
        ] {
            assert_eq!(
                invalid(&owner, &manifest(version)),
                Invalid::Version,
                "{version:?}"
            );
        }
        for tag in ["v1.2.4", "1.2.3", "V1.2.3", "v1.2.3 ", "v01.2.3", "release-1.2.3"] {
            let mut release = manifest("1.2.3");
            release["tag"] = json!(tag);
            assert_eq!(invalid(&owner, &release), Invalid::Tag, "{tag:?}");
        }
        assert_eq!(parse_release_version("0.10.0"), Some(Version::new(0, 10, 0)));
        assert_eq!(parse_release_version("0.10.0-alpha"), None);
    }

    #[test]
    fn an_endorsed_key_may_sign() {
        let (owner, next) = (Signer::new(), Signer::new());
        let mut release = manifest("1.2.3");
        release["keyEndorsements"] = json!([owner.endorse(&next)]);
        let verified = check(&next, &release, &[&owner]).unwrap();
        assert_eq!(verified.signer(), next.id());
        // The embedded key still signs, too.
        assert_eq!(check(&owner, &release, &[&owner]).unwrap().signer(), owner.id());
        // Without the endorsement the new key is a stranger.
        assert_eq!(
            check(&next, &manifest("1.2.3"), &[&owner]),
            Err(ManifestError::UntrustedKey)
        );
    }

    #[test]
    fn a_revoked_key_neither_signs_nor_endorses_nor_is_endorsed() {
        let (owner, spare, next) = (Signer::new(), Signer::new(), Signer::new());
        let mut release = manifest("1.2.3");
        release["keyEndorsements"] = json!([owner.endorse(&next)]);
        let (bytes, signature) = signed(&next, &release);

        // The owner's key revoked: its endorsement no longer counts, and it can't sign.
        let owner_revoked = TrustRoots::new([owner.key(), spare.key()], [owner.id()]);
        assert_eq!(
            verify(&bytes, &signature, &owner_revoked),
            Err(ManifestError::UntrustedKey)
        );
        let (own_bytes, own_signature) = signed(&owner, &release);
        assert_eq!(
            verify(&own_bytes, &own_signature, &owner_revoked),
            Err(ManifestError::UntrustedKey)
        );
        // The owner's key as the only root, revoked: no key at all.
        assert_eq!(
            verify(&bytes, &signature, &TrustRoots::new([owner.key()], [owner.id()])),
            Err(ManifestError::NoReleaseKey)
        );

        // The endorsed key revoked: the endorsement doesn't add it.
        let next_revoked = TrustRoots::new([owner.key()], [next.id()]);
        assert_eq!(
            verify(&bytes, &signature, &next_revoked),
            Err(ManifestError::UntrustedKey)
        );
    }

    #[test]
    fn endorsements_chain_in_their_order() {
        let (a, b, c) = (Signer::new(), Signer::new(), Signer::new());
        let mut in_order = manifest("1.2.3");
        in_order["keyEndorsements"] = json!([a.endorse(&b), b.endorse(&c)]);
        assert_eq!(check(&c, &in_order, &[&a]).unwrap().signer(), c.id());

        let mut out_of_order = manifest("1.2.3");
        out_of_order["keyEndorsements"] = json!([b.endorse(&c), a.endorse(&b)]);
        assert_eq!(check(&c, &out_of_order, &[&a]), Err(ManifestError::UntrustedKey));
        assert_eq!(check(&b, &out_of_order, &[&a]).unwrap().signer(), b.id());
    }

    #[test]
    fn an_endorsement_by_an_unknown_key_is_ignored() {
        let (owner, stranger, next, other) = (Signer::new(), Signer::new(), Signer::new(), Signer::new());
        let mut release = manifest("1.2.3");
        release["keyEndorsements"] = json!([stranger.endorse(&next), owner.endorse(&other)]);
        assert_eq!(
            check(&next, &release, &[&owner]),
            Err(ManifestError::UntrustedKey)
        );
        assert_eq!(
            check(&stranger, &release, &[&owner]),
            Err(ManifestError::UntrustedKey)
        );
        assert_eq!(check(&other, &release, &[&owner]).unwrap().signer(), other.id());
    }

    #[test]
    fn an_endorsement_counts_only_for_the_key_it_signed() {
        let (owner, next, other) = (Signer::new(), Signer::new(), Signer::new());
        // The owner endorsed `other`, but the entry names `next`.
        let mut swapped = owner.endorse(&other);
        swapped["publicKey"] = json!(next.public());
        // The owner signed `next`'s key without the endorsement context.
        let bare = json!({
            "publicKey": next.public(),
            "signature": String::from_utf8(owner.sign(next.public().as_bytes(), "x")).unwrap(),
        });
        // A release signature passed off as an endorsement.
        let (_, release_signature) = signed(&owner, &manifest("1.2.3"));
        let passed_off = json!({
            "publicKey": next.public(),
            "signature": String::from_utf8(release_signature).unwrap(),
        });
        for endorsement in [swapped, bare, passed_off] {
            let mut release = manifest("1.2.3");
            release["keyEndorsements"] = json!([endorsement]);
            assert_eq!(
                check(&next, &release, &[&owner]),
                Err(ManifestError::UntrustedKey)
            );
        }
    }

    #[test]
    fn an_endorsement_that_cannot_be_read_is_skipped_and_endorsements_are_few() {
        let (owner, next) = (Signer::new(), Signer::new());
        let good = owner.endorse(&next);
        let mut bad_key = good.clone();
        bad_key["publicKey"] = json!("RWQ");
        let mut bad_signature = good.clone();
        bad_signature["signature"] = json!("not a signature");
        // A key or signature in a form a later version may use: it adds no key, and the rest of
        // the manifest still counts.
        for unreadable in [&bad_key, &bad_signature] {
            let mut release = manifest("1.2.3");
            release["keyEndorsements"] = json!([unreadable]);
            assert_eq!(check(&owner, &release, &[&owner]).unwrap().signer(), owner.id());
            assert_eq!(
                check(&next, &release, &[&owner]),
                Err(ManifestError::UntrustedKey),
                "it never trusts the key it names"
            );
            release["keyEndorsements"] = json!([unreadable, good.clone()]);
            assert_eq!(check(&next, &release, &[&owner]).unwrap().signer(), next.id());
        }
        let mut release = manifest("1.2.3");
        release["keyEndorsements"] = json!(vec![good.clone(); MAX_ENDORSEMENTS]);
        assert_eq!(check(&next, &release, &[&owner]).unwrap().signer(), next.id());
        release["keyEndorsements"] = json!(vec![good; MAX_ENDORSEMENTS + 1]);
        assert_eq!(invalid(&owner, &release), Invalid::TooManyEndorsements);
    }

    #[test]
    fn a_newer_format_needs_a_newer_image_once_it_is_authentic() {
        let owner = Signer::new();
        // Format 2 may change any field but these three.
        let future = json!({
            "format": "loreforge-release",
            "formatVersion": 2,
            "version": { "major": 2 },
            "keyEndorsements": [],
        });
        let (bytes, signature) = signed_as(&owner, &future, "loreforge-release 2.0.0");
        let unsupported = ManifestError::UnsupportedFormat {
            format_version: 2,
            signed_version: "2.0.0".to_owned(),
        };
        assert_eq!(
            verify(&bytes, &signature, &roots(&[&owner])),
            Err(unsupported.clone())
        );
        assert!(unsupported.to_string().contains("newer image"));
        // Unsigned, it is only an unverified file.
        let stranger = Signer::new();
        let (bytes, signature) = signed_as(&stranger, &future, "loreforge-release 2.0.0");
        assert_eq!(
            verify(&bytes, &signature, &roots(&[&owner])),
            Err(ManifestError::UntrustedKey)
        );
        let mut zero = manifest("1.2.3");
        zero["formatVersion"] = json!(0);
        assert_eq!(
            check(&owner, &zero, &[&owner]),
            Err(ManifestError::UnsupportedFormat {
                format_version: 0,
                signed_version: "1.2.3".to_owned()
            })
        );
    }

    #[test]
    fn the_format_and_its_version_must_be_there() {
        let owner = Signer::new();
        let mut other = manifest("1.2.3");
        other["format"] = json!("something-else");
        assert_eq!(invalid(&owner, &other), Invalid::Format);
        for field in ["format", "formatVersion"] {
            let mut missing = manifest("1.2.3");
            missing.as_object_mut().unwrap().remove(field);
            assert!(
                matches!(invalid(&owner, &missing), Invalid::Json { .. }),
                "{field}"
            );
        }
    }

    #[test]
    fn the_manifest_and_signature_sizes_are_capped() {
        let owner = Signer::new();
        let trusted = roots(&[&owner]);
        let mut bytes = serde_json::to_vec_pretty(&manifest("1.2.3")).unwrap();
        bytes.resize(MAX_MANIFEST_BYTES, b' ');
        let signature = owner.sign(&bytes, "loreforge-release 1.2.3");
        verify(&bytes, &signature, &trusted).unwrap();
        bytes.push(b' ');
        let signature = owner.sign(&bytes, "loreforge-release 1.2.3");
        assert_eq!(
            verify(&bytes, &signature, &trusted),
            Err(ManifestError::ManifestTooLarge)
        );

        // A long untrusted comment brings a valid signature to exactly the cap, then past it.
        let (bytes, signature) = signed(&owner, &manifest("1.2.3"));
        let padded = |extra: usize| {
            let text = String::from_utf8(signature.clone()).unwrap();
            let (first, rest) = text.split_once('\n').unwrap();
            let padding = "x".repeat(MAX_SIGNATURE_BYTES + extra - signature.len());
            format!("{first}{padding}\n{rest}").into_bytes()
        };
        assert_eq!(padded(0).len(), MAX_SIGNATURE_BYTES);
        verify(&bytes, &padded(0), &trusted).unwrap();
        assert_eq!(
            verify(&bytes, &padded(1), &trusted),
            Err(ManifestError::SignatureTooLarge)
        );
    }

    #[test]
    fn the_notes_are_plain_text_of_at_most_16_kib() {
        let owner = Signer::new();
        let mut release = manifest("1.2.3");
        release["notes"] = json!("é".repeat(MAX_NOTES_BYTES / 2));
        check(&owner, &release, &[&owner]).unwrap();
        release["notes"] = json!(format!("{}x", "é".repeat(MAX_NOTES_BYTES / 2)));
        assert_eq!(invalid(&owner, &release), Invalid::Notes);
        for control in ["\r", "\u{0}", "\u{7}", "\u{1b}[31m", "\u{7f}", "\u{85}"] {
            release["notes"] = json!(format!("Fixed {control}things"));
            assert_eq!(invalid(&owner, &release), Invalid::Notes, "{control:?}");
        }
    }

    #[test]
    fn image_required_names_both_variants_with_one_line_of_text() {
        let owner = Signer::new();
        let mut release = manifest("1.2.3");
        release["imageRequired"] = json!({ "base": null, "rag": "The Sourcebooks service changed." });
        let verified = check(&owner, &release, &[&owner]).unwrap();
        assert_eq!(
            verified.manifest().image_required.for_variant(Variant::Rag),
            Some("The Sourcebooks service changed.")
        );
        assert_eq!(
            verified.manifest().image_required.for_variant(Variant::Base),
            None
        );

        for reason in [
            String::new(),
            "  ".to_owned(),
            "Two\nlines".to_owned(),
            "x".repeat(MAX_IMAGE_REASON_BYTES + 1),
        ] {
            release["imageRequired"] = json!({ "base": reason, "rag": null });
            assert_eq!(invalid(&owner, &release), Invalid::ImageRequired, "{reason:?}");
        }
        release["imageRequired"] = json!({ "base": "x".repeat(MAX_IMAGE_REASON_BYTES), "rag": null });
        check(&owner, &release, &[&owner]).unwrap();
        // Both variants must be named, even when null.
        release["imageRequired"] = json!({ "base": null });
        assert!(matches!(invalid(&owner, &release), Invalid::Json { .. }));
        release.as_object_mut().unwrap().remove("imageRequired");
        assert!(matches!(invalid(&owner, &release), Invalid::Json { .. }));
    }

    #[test]
    fn the_other_fields_are_checked_strictly() {
        let owner = Signer::new();
        let with = |field: &str, value: Value| {
            let mut release = manifest("1.2.3");
            release[field] = value;
            invalid(&owner, &release)
        };
        assert_eq!(with("publishedAt", json!(-1)), Invalid::PublishedAt);
        assert_eq!(
            with("publishedAt", json!(MAX_PUBLISHED_AT_MS + 1)),
            Invalid::PublishedAt
        );
        assert!(matches!(with("publishedAt", json!(1.5)), Invalid::Json { .. }));
        for runtime in [
            "",
            "Debian-trixie",
            "debian trixie",
            "-debian",
            "debian/trixie",
            &"a".repeat(65),
        ] {
            assert_eq!(with("runtime", json!(runtime)), Invalid::Runtime, "{runtime:?}");
        }
        assert_eq!(with("requiresLauncher", json!(0)), Invalid::RequiresLauncher);
        assert!(matches!(
            with("requiresLauncher", json!(-1)),
            Invalid::Json { .. }
        ));
        assert_eq!(
            with("sourcebooksContract", json!(0)),
            Invalid::SourcebooksContract
        );
        assert!(matches!(with("notes", json!(null)), Invalid::Json { .. }));
        let mut missing = manifest("1.2.3");
        missing.as_object_mut().unwrap().remove("notes");
        assert!(matches!(invalid(&owner, &missing), Invalid::Json { .. }));

        // A field given twice is refused, not read as either value.
        let bytes = serde_json::to_vec_pretty(&manifest("1.2.3")).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        let twice = text.replacen(
            "\"tag\": \"v1.2.3\",",
            "\"tag\": \"v1.2.3\", \"tag\": \"v1.2.3\",",
            1,
        );
        assert_ne!(twice, text);
        let signature = owner.sign(twice.as_bytes(), "loreforge-release 1.2.3");
        assert!(matches!(
            verify(twice.as_bytes(), &signature, &roots(&[&owner])),
            Err(ManifestError::Invalid(Invalid::Json { .. }))
        ));
    }

    #[test]
    fn assets_are_checked_strictly() {
        let owner = Signer::new();
        let with = |field: &str, value: Value| {
            let mut release = manifest("1.2.3");
            release["assets"][2][field] = value;
            invalid(&owner, &release)
        };
        let problem = |problem| Invalid::Asset { index: 2, problem };
        for target in [
            "x86_64-linux-musl",
            "x86_64-pc-windows-gnu",
            "X86_64-linux-gnu",
            "",
        ] {
            assert_eq!(
                with("target", json!(target)),
                problem(AssetProblem::Target),
                "{target:?}"
            );
        }
        for variant in ["cuda", "Rag", ""] {
            assert_eq!(
                with("variant", json!(variant)),
                problem(AssetProblem::Variant),
                "{variant:?}"
            );
        }
        for file in [
            "",
            ".gz",
            "../loreforge.gz",
            "a/b.gz",
            "a\\b.gz",
            "loreforge 1.gz",
            "-x.gz",
            "é.gz",
            &"a".repeat(129),
        ] {
            assert_eq!(with("file", json!(file)), problem(AssetProblem::File), "{file:?}");
        }
        for size in [0, MAX_ASSET_BYTES + 1] {
            assert_eq!(with("size", json!(size)), problem(AssetProblem::Size), "{size}");
        }
        for size in [0, MAX_BINARY_BYTES + 1] {
            assert_eq!(
                with("binarySize", json!(size)),
                problem(AssetProblem::BinarySize),
                "{size}"
            );
        }
        let upper = hex(171).to_uppercase();
        let short = &hex(1)[1..];
        let long = format!("{}0", hex(1));
        let not_hex = format!("{}g", &hex(1)[1..]);
        for digest in [upper.as_str(), short, long.as_str(), not_hex.as_str(), ""] {
            assert_eq!(
                with("sha256", json!(digest)),
                problem(AssetProblem::Sha256),
                "{digest:?}"
            );
            assert_eq!(
                with("binarySha256", json!(digest)),
                problem(AssetProblem::BinarySha256),
                "{digest:?}"
            );
        }
        // The largest sizes are allowed.
        let mut largest = manifest("1.2.3");
        largest["assets"][0]["size"] = json!(MAX_ASSET_BYTES);
        largest["assets"][0]["binarySize"] = json!(MAX_BINARY_BYTES);
        largest["assets"][0]["file"] = json!("a".repeat(128));
        check(&owner, &largest, &[&owner]).unwrap();

        let mut twice = manifest("1.2.3");
        twice["assets"][3]["variant"] = json!("base");
        assert_eq!(
            invalid(&owner, &twice),
            Invalid::DuplicateAsset {
                target: Target::Aarch64LinuxGnu,
                variant: Variant::Base
            }
        );
        let mut same_file = manifest("1.2.3");
        same_file["assets"][1]["file"] = same_file["assets"][0]["file"].clone();
        assert_eq!(invalid(&owner, &same_file), Invalid::DuplicateFile);
    }

    fn host(current: &str, target: Option<Target>, variant: Variant) -> Host {
        Host {
            current: Version::parse(current).unwrap(),
            target,
            variant,
            runtime: "debian-trixie".to_owned(),
            launcher_format: 1,
            sourcebooks_contract: (variant == Variant::Rag).then_some(1),
        }
    }

    #[test]
    fn the_asset_for_this_target_and_variant_is_installed() {
        let owner = Signer::new();
        let verified = check(&owner, &manifest("1.2.3"), &[&owner]).unwrap();
        for target in Target::ALL {
            for variant in Variant::ALL {
                let asset = installability(&verified, &host("1.2.2", Some(target), variant)).unwrap();
                assert_eq!((asset.target, asset.variant), (target, variant));
            }
        }
        let mut base_only = manifest("1.2.3");
        base_only["assets"] = json!([base_only["assets"][0].clone()]);
        let verified = check(&owner, &base_only, &[&owner]).unwrap();
        let x86 = Some(Target::X86_64LinuxGnu);
        assert!(installability(&verified, &host("1.2.2", x86, Variant::Base)).is_ok());
        for (target, variant) in [
            (x86, Variant::Rag),
            (Some(Target::Aarch64LinuxGnu), Variant::Base),
            (None, Variant::Base),
        ] {
            assert_eq!(
                installability(&verified, &host("1.2.2", target, variant)),
                Err(Blocked::NoAsset)
            );
        }
    }

    #[test]
    fn versions_compare_as_semver() {
        let owner = Signer::new();
        let x86 = Some(Target::X86_64LinuxGnu);
        let release = |version: &str| check(&owner, &manifest(version), &[&owner]).unwrap();
        for (current, newer) in [
            ("0.9.0", "0.10.0"),
            ("0.9.9", "0.10.0"),
            ("1.9.0", "1.10.0"),
            ("1.0.9", "1.0.10"),
            ("0.99.99", "1.0.0"),
            ("0.2.0-rc.1", "0.2.0"),
            ("0.1.0", "0.1.1"),
        ] {
            assert!(
                installability(&release(newer), &host(current, x86, Variant::Base)).is_ok(),
                "{current} -> {newer}"
            );
            assert_eq!(
                installability(
                    &release(current.split('-').next().unwrap()),
                    &host(newer, x86, Variant::Base)
                ),
                Err(Blocked::NotNewer),
                "{newer} -> {current}"
            );
        }
        for same in ["0.10.0", "1.2.3"] {
            assert_eq!(
                installability(&release(same), &host(same, x86, Variant::Base)),
                Err(Blocked::NotNewer)
            );
        }
        // Build metadata doesn't make a version newer.
        assert_eq!(
            installability(&release("1.2.3"), &host("1.2.3+local", x86, Variant::Base)),
            Err(Blocked::NotNewer)
        );
    }

    #[test]
    fn every_reason_a_release_is_blocked() {
        let owner = Signer::new();
        let x86 = Some(Target::X86_64LinuxGnu);
        let blocked = |change: &dyn Fn(&mut Value), host: &Host| {
            let mut release = manifest("1.2.3");
            change(&mut release);
            installability(&check(&owner, &release, &[&owner]).unwrap(), host).err()
        };
        let base = host("1.2.2", x86, Variant::Base);
        let rag = host("1.2.2", x86, Variant::Rag);
        assert_eq!(blocked(&|_| {}, &base), None);
        assert_eq!(blocked(&|_| {}, &rag), None);

        assert_eq!(
            blocked(&|_| {}, &host("1.2.3", x86, Variant::Base)),
            Some(Blocked::NotNewer)
        );
        let rag_image =
            |release: &mut Value| release["imageRequired"]["rag"] = json!("Rebuild the Sourcebooks service.");
        assert_eq!(
            blocked(&rag_image, &rag),
            Some(Blocked::ImageRequired(
                "Rebuild the Sourcebooks service.".to_owned()
            ))
        );
        assert_eq!(
            blocked(&rag_image, &base),
            None,
            "only the variant named needs an image"
        );
        assert_eq!(
            blocked(&|release| release["runtime"] = json!("debian-forky"), &base),
            Some(Blocked::Runtime)
        );
        assert_eq!(
            blocked(&|release| release["requiresLauncher"] = json!(2), &base),
            Some(Blocked::LauncherTooOld)
        );
        let newer_launcher = Host {
            launcher_format: 2,
            ..base.clone()
        };
        assert_eq!(
            blocked(&|release| release["requiresLauncher"] = json!(2), &newer_launcher),
            None
        );
        let contract = |release: &mut Value| release["sourcebooksContract"] = json!(2);
        assert_eq!(blocked(&contract, &rag), Some(Blocked::SourcebooksContract));
        assert_eq!(
            blocked(&contract, &base),
            None,
            "a base build has no Sourcebooks service"
        );
        let no_contract = Host {
            sourcebooks_contract: None,
            ..rag.clone()
        };
        assert_eq!(blocked(&|_| {}, &no_contract), Some(Blocked::SourcebooksContract));
        assert_eq!(
            blocked(&|release| release["assets"] = json!([]), &base),
            Some(Blocked::NoAsset)
        );

        // The first reason wins: not newer before everything else, the image before the rest.
        let everything = |release: &mut Value| {
            release["imageRequired"]["base"] = json!("Pull the new image.");
            release["runtime"] = json!("debian-forky");
            release["requiresLauncher"] = json!(9);
            release["assets"] = json!([]);
        };
        assert_eq!(
            blocked(&everything, &host("1.2.3", x86, Variant::Base)),
            Some(Blocked::NotNewer)
        );
        assert_eq!(
            blocked(&everything, &base),
            Some(Blocked::ImageRequired("Pull the new image.".to_owned()))
        );
    }

    #[test]
    fn this_host_is_this_build() {
        let host = Host::this();
        assert_eq!(host.current.to_string(), version::current());
        assert_eq!(host.target.map(Target::name), version::TARGET);
        assert_eq!(host.variant.name(), version::VARIANT);
        assert_eq!(host.variant == Variant::Rag, cfg!(feature = "rag"));
        assert_eq!(host.runtime, version::RUNTIME);
        assert_eq!(host.launcher_format, version::LAUNCHER_FORMAT);
        assert_eq!(host.sourcebooks_contract.is_some(), cfg!(feature = "rag"));
        if cfg!(all(
            target_os = "linux",
            target_env = "gnu",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )) {
            assert!(host.target.is_some());
        }
        for target in Target::ALL {
            assert_eq!(Target::from_name(target.name()), Some(target));
        }
        for variant in Variant::ALL {
            assert_eq!(Variant::from_name(variant.name()), Some(variant));
        }
    }

    #[test]
    fn a_launched_version_uses_the_launcher_format_handed_down() {
        use std::ffi::OsStr;
        let own = version::LAUNCHER_FORMAT;
        // The image's binary is the launcher.
        assert_eq!(launcher_format(false, None), own);
        assert_eq!(launcher_format(false, Some(OsStr::new("0"))), own);
        // A version the image's launcher started: that launcher's format, at most its own.
        assert_eq!(launcher_format(true, Some(OsStr::new(&own.to_string()))), own);
        assert_eq!(launcher_format(true, Some(OsStr::new("0"))), 0);
        assert_eq!(
            launcher_format(true, Some(OsStr::new(&(own + 1).to_string()))),
            own
        );
        // Handed down none that reads: nothing it could start.
        for unreadable in [
            None,
            Some(""),
            Some(" 1"),
            Some("+1"),
            Some("one"),
            Some("99999999999"),
        ] {
            assert_eq!(
                launcher_format(true, unreadable.map(OsStr::new)),
                0,
                "{unreadable:?}"
            );
        }
    }

    #[test]
    fn signatures_must_have_the_canonical_layout() {
        let owner = Signer::new();
        let trusted = roots(&[&owner]);
        let (bytes, signature) = signed(&owner, &manifest("1.2.3"));
        let text = String::from_utf8(signature).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for bad in [
            String::new(),
            format!("{text}\n"),
            format!("{text}extra\n"),
            text.replace('\n', "\r\n"),
            lines[1..].join("\n"),
            format!("comment\n{}", lines[1..].join("\n")),
            format!("{}\n{}\n# {}\n{}\n", lines[0], lines[1], lines[2], lines[3]),
            format!("{}\n {}\n{}\n{}\n", lines[0], lines[1], lines[2], lines[3]),
            format!("{}\n{}\n{}\n{}=\n", lines[0], lines[1], lines[2], lines[3]),
        ] {
            assert_eq!(
                verify(&bytes, bad.as_bytes(), &trusted),
                Err(ManifestError::MalformedSignature),
                "{bad:?}"
            );
        }
        assert_eq!(
            verify(&bytes, &[0xff, 0xfe], &trusted),
            Err(ManifestError::MalformedSignature)
        );
    }

    /// The untrusted comment is the one part of a minisign signature nothing signs. Nothing reads
    /// it either: another one changes nothing.
    #[test]
    fn the_untrusted_comment_is_never_read() {
        let owner = Signer::new();
        let (bytes, signature) = signed(&owner, &manifest("1.2.3"));
        let text = String::from_utf8(signature).unwrap();
        let (_, rest) = text.split_once('\n').unwrap();
        let other = format!("untrusted comment: signed by someone else entirely\n{rest}");
        assert_eq!(
            verify(&bytes, other.as_bytes(), &roots(&[&owner])).unwrap(),
            verify(&bytes, text.as_bytes(), &roots(&[&owner])).unwrap()
        );
    }

    /// One signed release, shared by the property test's cases.
    struct Fixture {
        owner_key: ReleaseKey,
        manifest: Vec<u8>,
        signature: Vec<u8>,
        /// The signature's bytes nothing signs: the untrusted comment's text.
        unsigned: std::ops::Range<usize>,
    }

    fn fixture() -> &'static Fixture {
        static FIXTURE: OnceLock<Fixture> = OnceLock::new();
        FIXTURE.get_or_init(|| {
            let (owner, next) = (Signer::new(), Signer::new());
            let mut release = manifest("1.2.3");
            release["keyEndorsements"] = json!([owner.endorse(&next)]);
            release["imageRequired"]["rag"] = json!("Rebuild the Sourcebooks service.");
            // Signed by the endorsed key, so a flip in the endorsement counts too.
            let (manifest, signature) = signed(&next, &release);
            let end = signature.iter().position(|&byte| byte == b'\n').unwrap();
            Fixture {
                owner_key: owner.key(),
                manifest,
                signature,
                unsigned: UNTRUSTED_COMMENT.len()..end,
            }
        })
    }

    /// Every byte of the manifest, and of the signature outside its untrusted comment, flipped in
    /// its lowest bit, its highest and all of them: whatever region a random case might miss.
    #[test]
    fn flipping_each_byte_fails() {
        let fixture = fixture();
        let roots = TrustRoots::new([fixture.owner_key.clone()], []);
        assert!(verify(&fixture.manifest, &fixture.signature, &roots).is_ok());
        for mask in [0x01_u8, 0x80, 0xff] {
            for at in 0..fixture.manifest.len() {
                let mut manifest = fixture.manifest.clone();
                manifest[at] ^= mask;
                let result = verify(&manifest, &fixture.signature, &roots);
                assert!(result.is_err(), "manifest byte {at} ^ {mask:#04x}: {result:?}");
            }
            for at in (0..fixture.signature.len()).filter(|at| !fixture.unsigned.contains(at)) {
                let mut signature = fixture.signature.clone();
                signature[at] ^= mask;
                let result = verify(&fixture.manifest, &signature, &roots);
                assert!(result.is_err(), "signature byte {at} ^ {mask:#04x}: {result:?}");
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        /// Changing any one byte of the manifest, or of the signature outside its untrusted
        /// comment, makes verification fail.
        #[test]
        fn flipping_any_byte_fails(in_signature: bool, position: prop::sample::Index, flip in 1..=u8::MAX) {
            let fixture = fixture();
            let roots = TrustRoots::new([fixture.owner_key.clone()], []);
            prop_assert!(verify(&fixture.manifest, &fixture.signature, &roots).is_ok());
            let (mut manifest, mut signature) = (fixture.manifest.clone(), fixture.signature.clone());
            if in_signature {
                let signed: Vec<usize> = (0..signature.len()).filter(|at| !fixture.unsigned.contains(at)).collect();
                signature[*position.get(&signed)] ^= flip;
            } else {
                manifest[position.index(fixture.manifest.len())] ^= flip;
            }
            let result = verify(&manifest, &signature, &roots);
            prop_assert!(result.is_err(), "{:?}", result);
        }
    }
}

//! Making a signed release (ADR-140, ADR-142): `release-keygen`, `release-manifest`,
//! `release-sign` and `release-verify`.
//!
//! The release's files, all in one directory:
//!
//! ```text
//! loreforge-<version>-<target>-<variant>.gz   each binary, gzipped (4: x86_64 and aarch64,
//!                                             base and rag)
//! loreforge-release.json                      the manifest installs read (format 1)
//! loreforge-release.json.minisig              its signature, trusted comment
//!                                             "loreforge-release <version>"
//! notes.txt                                   the notes, as the manifest carries them
//! SHA256SUMS                                  the SHA-256 of every file above
//! SHA256SUMS.minisig                          its signature, trusted comment
//!                                             "loreforge-sha256sums <version>"
//! ```
//!
//! `release-manifest` reads the binaries from a directory where each is named
//! `loreforge-<target>-<variant>` ([`artifact_name`]), as the Dockerfile's `artifact` stage gives
//! them out once named, and the digest of the runtime image that holds each from a directory where
//! each is a file named `<target>-<variant>` ([`image_digest_name`]) holding `sha256:<hex>`. The
//! manifest lists each image's digest beside its binary (`image`), so the release key signs the
//! images too (ADR-143): installs ignore the field, and an operator pins or checks an image by it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Cursor, Read, Write};
use std::path::{Path, PathBuf};

use base64::prelude::*;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use minisign::{KeyPair, PublicKey, SecretKey, SignatureBox};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::changelog;
use crate::source::{self, Tree, UpdateConstants, parse_release_version};
use crate::{Result, git_answers};

/// The manifest's file name, which installs fetch (`update::github`).
pub const MANIFEST_FILE: &str = "loreforge-release.json";
pub const SUMS_FILE: &str = "SHA256SUMS";
pub const NOTES_FILE: &str = "notes.txt";
pub const SIGNATURE_SUFFIX: &str = ".minisig";
/// The secret key's file name; `*.key` is in `.gitignore` and `.dockerignore`.
pub const SECRET_KEY_FILE: &str = "loreforge-release.key";
pub const PUBLIC_KEY_FILE: &str = "loreforge-release.pub";
/// The release environment's secrets the workflow signs with.
pub const SECRET_KEY_SECRET: &str = "RELEASE_KEY";
pub const PASSWORD_SECRET: &str = "RELEASE_KEY_PASSWORD";

/// The manifest's `format`, `formatVersion` and the trusted comment's first word
/// (`update::manifest`).
pub const FORMAT: &str = "loreforge-release";
pub const FORMAT_VERSION: u64 = 1;
/// What `SHA256SUMS.minisig`'s trusted comment starts with: never a manifest's.
pub const SUMS_COMMENT: &str = "loreforge-sha256sums";
/// What a key endorsement signs, before the endorsed key (`manifest::ENDORSEMENT_CONTEXT`).
pub const ENDORSEMENT_CONTEXT: &str = "loreforge-key-endorsement-v1\n";
const UNTRUSTED_COMMENT: &str = "signature from the Loreforge release key";

/// Caps an install applies (`update::manifest`).
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
pub const MAX_SIGNATURE_BYTES: u64 = 4 * 1024;
pub const MAX_ENDORSEMENTS: usize = 16;
pub const MAX_ASSET_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_BINARY_BYTES: u64 = 512 * 1024 * 1024;
/// The shortest password `release-keygen` accepts.
pub const MIN_PASSWORD_CHARS: usize = 12;

/// The release targets (`version::TARGET`) and variants (`version::VARIANT`): a closed set in
/// manifest format 1.
pub const TARGETS: [&str; 2] = ["x86_64-linux-gnu", "aarch64-linux-gnu"];
pub const VARIANTS: [&str; 2] = ["base", "rag"];

/// An image digest's file as `release-manifest` reads it: `x86_64-linux-gnu-base`.
pub fn image_digest_name(target: &str, variant: &str) -> String {
    format!("{target}-{variant}")
}

/// Whether `text` is an OCI digest as the release names images by: `sha256:` and 64 lower-case hex
/// digits.
pub fn is_image_digest(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// A binary as `release-manifest` reads it: `loreforge-x86_64-linux-gnu-base`.
pub fn artifact_name(target: &str, variant: &str) -> String {
    format!("loreforge-{target}-{variant}")
}

/// A binary as a release publishes it: `loreforge-0.2.0-x86_64-linux-gnu-base.gz`.
pub fn asset_name(version: &Version, target: &str, variant: &str) -> String {
    format!("loreforge-{version}-{target}-{variant}.gz")
}

/// The trusted comment of a release manifest's signature.
pub fn manifest_comment(version: &Version) -> String {
    format!("{FORMAT} {version}")
}

pub fn sums_comment(version: &Version) -> String {
    format!("{SUMS_COMMENT} {version}")
}

/// A key ID as minisign prints it: 16 upper-case hex digits.
pub fn key_id(keynum: &[u8]) -> String {
    let mut bytes = [0_u8; 8];
    bytes.copy_from_slice(&keynum[..8]);
    format!("{:016X}", u64::from_le_bytes(bytes))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn write_new(path: &Path, bytes: &[u8]) -> Result {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| format!("creating {}: {err}", path.display()))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|err| format!("writing {}: {err}", path.display()))
}

fn read_capped(path: &Path, cap: u64) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("reading {}: {err}", path.display()))?;
    if bytes.len() as u64 > cap {
        return Err(format!("{} is larger than {cap} bytes", path.display()));
    }
    Ok(bytes)
}

// ---------------------------------------------------------------------------------------------
// Keys and signatures, read as strictly as installs read them

/// A minisign public key as installs take it (`keys::ReleaseKey::parse`): the canonical base64 of
/// the `Ed` tag, the 8-byte key ID and the 32-byte Ed25519 key.
pub fn parse_public_key(text: &str) -> Result<PublicKey> {
    let bytes = BASE64_STANDARD
        .decode(text)
        .map_err(|_| "not a minisign public key (canonical base64)".to_owned())?;
    if bytes.len() != 42 || &bytes[..2] != b"Ed" {
        return Err("not a minisign Ed25519 public key".to_owned());
    }
    PublicKey::from_base64(text).map_err(|err| err.to_string())
}

/// A key ID as `REVOKED_KEY_IDS` lists it and installs read it (`keys::KeyId::parse`): 16
/// upper-case hex digits.
pub fn is_key_id(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'A'..=b'F'))
}

/// A signature as installs take it (`manifest::parse_signature`): at most 4 KiB; four lines (the
/// last line break optional) without carriage returns; the untrusted and trusted comment lines;
/// the canonical base64 of a prehashed signature and of the global signature.
pub fn parse_signature(text: &str) -> Result<SignatureBox> {
    if text.len() as u64 > MAX_SIGNATURE_BYTES {
        return Err(format!("larger than {MAX_SIGNATURE_BYTES} bytes"));
    }
    if text.contains('\r') {
        return Err("it has carriage returns (Windows line ends), which installs refuse".to_owned());
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    let lines: Vec<&str> = body.split('\n').collect();
    let [untrusted, signature, trusted, global] = lines.as_slice() else {
        return Err("not the four lines of a minisign signature".to_owned());
    };
    if !untrusted.starts_with("untrusted comment: ") || !trusted.starts_with("trusted comment: ") {
        return Err("not the comment lines of a minisign signature".to_owned());
    }
    let (Ok(signature), Ok(global)) = (BASE64_STANDARD.decode(signature), BASE64_STANDARD.decode(global))
    else {
        return Err("not the canonical base64 of a minisign signature".to_owned());
    };
    if signature.len() != 74 || global.len() != 64 {
        return Err("not a minisign signature".to_owned());
    }
    match &signature[..2] {
        b"ED" => {}
        b"Ed" => return Err("a legacy signature, which installs refuse".to_owned()),
        _ => return Err("not a minisign signature".to_owned()),
    }
    SignatureBox::from_string(text).map_err(|err| err.to_string())
}

/// The keys installs trust for a manifest carrying `endorsements` (`manifest::trust_set`): the
/// `trusted` keys whose ID isn't `revoked`, then, in order, each endorsed key that a key already
/// in the set signed, unless it is revoked or there already. An endorsement installs can't read is
/// skipped, as installs skip it. Fails on a trusted key or a revoked ID that isn't one (installs
/// would leave out the key, or every key).
pub fn trust_set(
    trusted: &[String],
    revoked: &[String],
    endorsements: &[Endorsement],
) -> Result<Vec<PublicKey>> {
    if let Some(bad) = revoked.iter().find(|id| !is_key_id(id)) {
        return Err(format!(
            "REVOKED_KEY_IDS: `{bad}` is not a key ID (16 upper-case hex digits), so installs trust no key at all"
        ));
    }
    let revoked: BTreeSet<&str> = revoked.iter().map(String::as_str).collect();
    let mut keys: Vec<PublicKey> = Vec::new();
    for key in trusted {
        let key = parse_public_key(key).map_err(|err| format!("TRUSTED_KEYS: `{key}`: {err}"))?;
        if !revoked.contains(key_id(key.keynum()).as_str()) {
            keys.push(key);
        }
    }
    for endorsement in endorsements {
        let (Ok(key), Ok(signature)) = (
            parse_public_key(&endorsement.public_key),
            parse_signature(&endorsement.signature),
        ) else {
            continue;
        };
        let id = key_id(key.keynum());
        if revoked.contains(id.as_str()) || keys.iter().any(|known| key_id(known.keynum()) == id) {
            continue;
        }
        let message = format!("{ENDORSEMENT_CONTEXT}{}", endorsement.public_key);
        if signed_by(&keys, &signature, message.as_bytes()).is_ok() {
            keys.push(key);
        }
    }
    Ok(keys)
}

// ---------------------------------------------------------------------------------------------
// release-keygen

/// What [`keygen`] made.
#[derive(Debug, Clone)]
pub struct GeneratedKey {
    pub key_id: String,
    /// The public key in base64, as `minisign -P` takes it and `TRUSTED_KEYS` lists it.
    pub public_key: String,
    pub secret_key_file: PathBuf,
    pub public_key_file: PathBuf,
}

/// Creates the release key pair: the secret key, encrypted with `password`, in
/// `<dir>/loreforge-release.key` (mode 0600 on unix), and the public key beside it. `dir` must exist,
/// and lie outside the repository at `repo` or in a part of it that git ignores; no file is
/// replaced.
pub fn keygen(repo: &Path, dir: &Path, password: String) -> Result<GeneratedKey> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(format!(
            "the password must have at least {MIN_PASSWORD_CHARS} characters"
        ));
    }
    let dir = fs::canonicalize(dir)
        .map_err(|err| format!("{}: {err} (create the directory first)", dir.display()))?;
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    refuse_tracked_place(repo, &dir)?;
    let secret_key_file = dir.join(SECRET_KEY_FILE);
    let public_key_file = dir.join(PUBLIC_KEY_FILE);
    for path in [&secret_key_file, &public_key_file] {
        if path.symlink_metadata().is_ok() {
            return Err(format!(
                "{} exists already: a release key is never replaced here. Rotating the key goes through an endorsement (ADR-140).",
                path.display()
            ));
        }
    }
    let KeyPair { pk, sk } = KeyPair::generate_encrypted_keypair(Some(password))
        .map_err(|err| format!("creating the key: {err}"))?;
    let key_id = key_id(pk.keynum());
    let secret = sk
        .to_box(Some(&format!("Loreforge release key {key_id}")))
        .map_err(|err| format!("encoding the secret key: {err}"))?
        .to_bytes();
    let public = pk
        .to_box()
        .map_err(|err| format!("encoding the public key: {err}"))?
        .to_bytes();

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&secret_key_file)
        .map_err(|err| format!("creating {}: {err}", secret_key_file.display()))?;
    file.write_all(&secret)
        .and_then(|()| file.sync_all())
        .map_err(|err| format!("writing {}: {err}", secret_key_file.display()))?;
    write_new(&public_key_file, &public)?;
    Ok(GeneratedKey {
        key_id,
        public_key: pk.to_base64(),
        secret_key_file,
        public_key_file,
    })
}

/// Refuses a directory inside the repository at `repo` that git doesn't ignore: a key there is one
/// `git add` (or one build context) away from being published.
fn refuse_tracked_place(repo: &Path, dir: &Path) -> Result {
    let Ok(repo) = fs::canonicalize(repo) else {
        return Ok(());
    };
    let Ok(inside) = dir.strip_prefix(&repo) else {
        return Ok(());
    };
    let ignored = !inside.as_os_str().is_empty()
        && git_answers(
            &repo,
            &[
                "check-ignore".as_ref(),
                "--quiet".as_ref(),
                "--no-index".as_ref(),
                "--".as_ref(),
                inside.as_os_str(),
            ],
        )?;
    if ignored {
        Ok(())
    } else {
        Err(format!(
            "{} is inside the repository and not ignored by git: keep the release key outside it (`--out <dir>`), offline",
            dir.display()
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// release-manifest

/// One key endorsing the next (ADR-140), as `docs/release-key-endorsements.json` lists them and
/// each manifest carries them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Endorsement {
    /// The endorsed key, as `minisign -P` takes it.
    pub public_key: String,
    /// The whole minisign signature (four lines) of [`ENDORSEMENT_CONTEXT`] followed by
    /// `public_key`, by a key already trusted.
    pub signature: String,
}

/// What a release takes from the repository besides its binaries and notes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseFacts {
    /// `productName` in `brand.json`.
    pub product: String,
    /// `version::RUNTIME`.
    pub runtime: String,
    /// `version::LAUNCHER_FORMAT`: the release needs a launcher of at least its own format.
    pub launcher_format: u32,
    /// `rag::CONTRACT_VERSION`.
    pub sourcebooks_contract: u32,
    pub endorsements: Vec<Endorsement>,
}

impl ReleaseFacts {
    pub fn read(tree: &Tree) -> Result<Self> {
        let brand: serde_json::Value = serde_json::from_str(&tree.require(source::BRAND)?)
            .map_err(|err| format!("{} is not JSON: {err}", source::BRAND))?;
        let product = brand["productName"]
            .as_str()
            .filter(|name| !name.trim().is_empty())
            .ok_or_else(|| format!("{} has no productName", source::BRAND))?
            .to_owned();
        let constants = UpdateConstants::read(tree)?;
        let runtime = constants
            .runtime
            .ok_or_else(|| format!("no `pub const RUNTIME` in {}", source::VERSION_RS))?;
        let launcher_format = constants
            .launcher_format
            .ok_or_else(|| format!("no `pub const LAUNCHER_FORMAT` in {}", source::VERSION_RS))?;
        let sourcebooks_contract = constants
            .sourcebooks_contract
            .ok_or_else(|| format!("no `pub const CONTRACT_VERSION` in {}", source::RAG_RS))?;
        let endorsements = match tree.read(source::ENDORSEMENTS)? {
            None => Vec::new(),
            Some(text) => parse_endorsements(&text)?,
        };
        Ok(Self {
            product,
            runtime,
            launcher_format,
            sourcebooks_contract,
            endorsements,
        })
    }
}

/// `docs/release-key-endorsements.json`: at most 16, each a public key and a prehashed signature in
/// the exact form installs read ([`parse_public_key`], [`parse_signature`]): an install skips an
/// endorsement it can't read, so one written otherwise would only fail on installs.
pub fn parse_endorsements(text: &str) -> Result<Vec<Endorsement>> {
    let endorsements: Vec<Endorsement> = serde_json::from_str(text).map_err(|err| {
        format!(
            "{} is not a JSON array of {{\"publicKey\", \"signature\"}}: {err}",
            source::ENDORSEMENTS
        )
    })?;
    if endorsements.len() > MAX_ENDORSEMENTS {
        return Err(format!(
            "{} lists more than {MAX_ENDORSEMENTS} endorsements",
            source::ENDORSEMENTS
        ));
    }
    for (index, endorsement) in endorsements.iter().enumerate() {
        parse_public_key(&endorsement.public_key)
            .map_err(|err| format!("{} entry {index}: publicKey: {err}", source::ENDORSEMENTS))?;
        parse_signature(&endorsement.signature)
            .map_err(|err| format!("{} entry {index}: signature: {err}", source::ENDORSEMENTS))?;
    }
    Ok(endorsements)
}

/// What `release-manifest` is asked to make.
pub struct ManifestRequest<'a> {
    pub version: &'a Version,
    /// The binaries, named by [`artifact_name`].
    pub artifacts: &'a Path,
    /// The digest of each binary's runtime image, in files named by [`image_digest_name`].
    pub images: &'a Path,
    /// The text of `CHANGELOG.md`.
    pub changelog: &'a str,
    /// Where the release's files go: missing or empty.
    pub out: &'a Path,
    /// Unix milliseconds.
    pub published_at: i64,
    pub facts: &'a ReleaseFacts,
}

/// The manifest as format 1 writes it (`update::manifest`), field by field in this order.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ManifestOut<'a> {
    format: &'static str,
    format_version: u64,
    product: &'a str,
    version: String,
    tag: String,
    published_at: i64,
    notes: &'a str,
    runtime: &'a str,
    requires_launcher: u32,
    sourcebooks_contract: u32,
    image_required: ImageRequiredOut<'a>,
    assets: Vec<AssetOut>,
    key_endorsements: &'a [Endorsement],
}

#[derive(Serialize)]
struct ImageRequiredOut<'a> {
    base: Option<&'a str>,
    rag: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AssetOut {
    target: &'static str,
    variant: &'static str,
    file: String,
    size: u64,
    sha256: String,
    binary_size: u64,
    binary_sha256: String,
    /// The digest of the runtime image (its manifest for this target's platform) that holds this
    /// very binary. Installs ignore it.
    image: String,
}

/// Makes a release's unsigned files in `request.out`: each binary gzipped, the manifest, the
/// notes and `SHA256SUMS`. Every binary of [`TARGETS`] × [`VARIANTS`] must be there, and nothing
/// else, and so must the digest of its image; the changelog must have the version's entry with its
/// marker. Returns the files written.
pub fn write_manifest(request: &ManifestRequest) -> Result<Vec<PathBuf>> {
    let version = request.version;
    let changelog = changelog::parse(request.changelog)?;
    let entry = changelog
        .release(version)
        .ok_or_else(|| format!("CHANGELOG.md has no `## [{version}]` entry"))?;
    let update = entry
        .update
        .as_ref()
        .ok_or_else(|| format!("CHANGELOG.md [{version}] has no `Update:` line"))?;
    let notes = entry.notes();
    if notes.trim().is_empty() {
        return Err(format!("CHANGELOG.md [{version}] has no notes"));
    }

    let binaries = find_artifacts(request.artifacts)?;
    let mut images = find_images(request.images)?;
    match fs::read_dir(request.out) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                return Err(format!(
                    "{} is not empty: a release is made into an empty directory",
                    request.out.display()
                ));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(request.out)
                .map_err(|err| format!("creating {}: {err}", request.out.display()))?;
        }
        Err(err) => return Err(format!("{}: {err}", request.out.display())),
    }

    let mut assets = Vec::new();
    let mut written = Vec::new();
    for ((target, variant), binary) in &binaries {
        let file = asset_name(version, target, variant);
        let path = request.out.join(&file);
        let (binary_size, binary_sha256, size, sha256) = gzip(binary, &path)?;
        written.push(path);
        if binary_size == 0 || binary_size > MAX_BINARY_BYTES {
            return Err(format!(
                "{}: {binary_size} bytes; a release binary has 1 to {MAX_BINARY_BYTES}",
                binary.display()
            ));
        }
        if size > MAX_ASSET_BYTES {
            return Err(format!(
                "{file}: {size} bytes gzipped; installs download at most {MAX_ASSET_BYTES}"
            ));
        }
        let image = images
            .remove(&(*target, *variant))
            .ok_or_else(|| format!("no image digest for {target} {variant}"))?;
        assets.push(AssetOut {
            target,
            variant,
            file,
            size,
            sha256,
            binary_size,
            binary_sha256,
            image,
        });
    }

    let manifest = ManifestOut {
        format: FORMAT,
        format_version: FORMAT_VERSION,
        product: &request.facts.product,
        version: version.to_string(),
        tag: format!("v{version}"),
        published_at: request.published_at,
        notes: &notes,
        runtime: &request.facts.runtime,
        requires_launcher: request.facts.launcher_format,
        sourcebooks_contract: request.facts.sourcebooks_contract,
        image_required: ImageRequiredOut {
            base: update.base.image_required(),
            rag: update.rag.image_required(),
        },
        assets,
        key_endorsements: &request.facts.endorsements,
    };
    let mut bytes =
        serde_json::to_vec_pretty(&manifest).map_err(|err| format!("writing the manifest: {err}"))?;
    bytes.push(b'\n');
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(format!(
            "the manifest has {} bytes; installs read at most {MAX_MANIFEST_BYTES}",
            bytes.len()
        ));
    }
    let manifest_path = request.out.join(MANIFEST_FILE);
    write_new(&manifest_path, &bytes)?;
    written.push(manifest_path);
    let notes_path = request.out.join(NOTES_FILE);
    write_new(&notes_path, format!("{notes}\n").as_bytes())?;
    written.push(notes_path);

    let mut sums = String::new();
    let mut named: Vec<&PathBuf> = written.iter().collect();
    named.sort();
    for path in named {
        let bytes = fs::read(path).map_err(|err| format!("reading {}: {err}", path.display()))?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        sums.push_str(&format!("{}  {name}\n", sha256_hex(&bytes)));
    }
    let sums_path = request.out.join(SUMS_FILE);
    write_new(&sums_path, sums.as_bytes())?;
    written.push(sums_path);
    Ok(written)
}

/// Each binary in `dir`, by (target, variant): all of them, and nothing else.
fn find_artifacts(dir: &Path) -> Result<BTreeMap<(&'static str, &'static str), PathBuf>> {
    let mut expected = BTreeMap::new();
    for target in TARGETS {
        for variant in VARIANTS {
            expected.insert(artifact_name(target, variant), (target, variant));
        }
    }
    let mut found = BTreeMap::new();
    let mut unexpected = Vec::new();
    let entries = fs::read_dir(dir).map_err(|err| format!("reading {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("reading {}: {err}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_file = entry.file_type().is_ok_and(|kind| kind.is_file());
        match expected.get(&name) {
            Some(build) if is_file => {
                found.insert(*build, entry.path());
            }
            _ => unexpected.push(name),
        }
    }
    if !unexpected.is_empty() {
        unexpected.sort();
        return Err(format!(
            "{} holds more than the release's binaries: {}",
            dir.display(),
            unexpected.join(", ")
        ));
    }
    let missing: Vec<&String> = expected
        .iter()
        .filter(|(_, build)| !found.contains_key(*build))
        .map(|(name, _)| name)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "{} lacks {}: a release has a binary for every target and variant",
            dir.display(),
            missing
                .iter()
                .map(|name| name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok(found)
}

/// The image digest of each build in `dir`, by (target, variant): all of them, and nothing else.
fn find_images(dir: &Path) -> Result<BTreeMap<(&'static str, &'static str), String>> {
    let mut found = BTreeMap::new();
    for target in TARGETS {
        for variant in VARIANTS {
            let path = dir.join(image_digest_name(target, variant));
            let text = fs::read_to_string(&path).map_err(|err| {
                format!(
                    "reading {}: {err}; a release names the image of every target and variant",
                    path.display()
                )
            })?;
            let digest = text.trim_end_matches('\n');
            if !is_image_digest(digest) {
                return Err(format!(
                    "{} doesn't hold an image digest (`sha256:` and 64 hex digits)",
                    path.display()
                ));
            }
            found.insert((target, variant), digest.to_owned());
        }
    }
    let entries = fs::read_dir(dir).map_err(|err| format!("reading {}: {err}", dir.display()))?;
    let mut unexpected = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("reading {}: {err}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let known = TARGETS.iter().any(|target| {
            VARIANTS
                .iter()
                .any(|variant| image_digest_name(target, variant) == name)
        });
        if !known {
            unexpected.push(name);
        }
    }
    if !unexpected.is_empty() {
        unexpected.sort();
        return Err(format!(
            "{} holds more than the release's image digests: {}",
            dir.display(),
            unexpected.join(", ")
        ));
    }
    Ok(found)
}

/// Gzips `binary` into a new file at `gz`: the binary's size and SHA-256, then the gzip file's.
fn gzip(binary: &Path, gz: &Path) -> Result<(u64, String, u64, String)> {
    let input = File::open(binary).map_err(|err| format!("reading {}: {err}", binary.display()))?;
    let mut reader = Hashing::new(BufReader::new(input));
    let output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(gz)
        .map_err(|err| format!("creating {}: {err}", gz.display()))?;
    let mut encoder = GzEncoder::new(Hashing::new(output), Compression::best());
    io::copy(&mut reader, &mut encoder).map_err(|err| format!("gzipping {}: {err}", binary.display()))?;
    let written = encoder
        .finish()
        .map_err(|err| format!("writing {}: {err}", gz.display()))?;
    written
        .inner
        .sync_all()
        .map_err(|err| format!("writing {}: {err}", gz.display()))?;
    Ok((
        reader.count,
        hex(&reader.hasher.finalize()),
        written.count,
        hex(&written.hasher.finalize()),
    ))
}

/// A reader or writer that counts and hashes what passes through it.
struct Hashing<T> {
    inner: T,
    hasher: Sha256,
    count: u64,
}

impl<T> Hashing<T> {
    fn new(inner: T) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            count: 0,
        }
    }
}

impl<T: Read> Read for Hashing<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hasher.update(&buf[..n]);
        self.count += n as u64;
        Ok(n)
    }
}

impl<T: Write> Write for Hashing<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.count += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

// ---------------------------------------------------------------------------------------------
// release-sign

/// The key that signed.
#[derive(Debug)]
pub struct Signed {
    pub version: Version,
    pub key_id: String,
    pub public_key: String,
}

/// Signs the manifest and `SHA256SUMS` in `dir` with the secret key in `key_file`, encrypted with
/// `password`: prehashed minisign signatures beside them, with the trusted comments
/// `loreforge-release <version>` and `loreforge-sha256sums <version>`. Each is checked once
/// written.
pub fn sign(dir: &Path, key_file: &Path, password: String) -> Result<Signed> {
    let manifest_path = dir.join(MANIFEST_FILE);
    let manifest = read_capped(&manifest_path, MAX_MANIFEST_BYTES as u64)?;
    let version = manifest_version(&manifest)?;
    let sums_path = dir.join(SUMS_FILE);
    let sums = read_capped(&sums_path, MAX_MANIFEST_BYTES as u64)?;

    let boxed =
        fs::read_to_string(key_file).map_err(|err| format!("reading {}: {err}", key_file.display()))?;
    let secret = SecretKey::from_box(boxed.into(), Some(password))
        .map_err(|err| format!("{}: {err}", key_file.display()))?;
    let public =
        PublicKey::from_secret_key(&secret).map_err(|err| format!("{}: {err}", key_file.display()))?;

    for (path, bytes, comment) in [
        (&manifest_path, &manifest, manifest_comment(&version)),
        (&sums_path, &sums, sums_comment(&version)),
    ] {
        let signature = minisign::sign(
            Some(&public),
            &secret,
            Cursor::new(bytes),
            Some(&comment),
            Some(UNTRUSTED_COMMENT),
        )
        .map_err(|err| format!("signing {}: {err}", path.display()))?;
        let text = signature.into_string();
        let check = parse_signature(&text).map_err(|err| format!("signing {}: {err}", path.display()))?;
        minisign::verify(&public, &check, Cursor::new(bytes), true, false, false)
            .map_err(|err| format!("the signature of {} doesn't verify: {err}", path.display()))?;
        write_new(&signature_path(path), text.as_bytes())?;
    }
    Ok(Signed {
        version,
        key_id: key_id(public.keynum()),
        public_key: public.to_base64(),
    })
}

fn signature_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(SIGNATURE_SUFFIX);
    path.with_file_name(name)
}

/// The manifest's `version`, a release version.
fn manifest_version(manifest: &[u8]) -> Result<Version> {
    let value: serde_json::Value =
        serde_json::from_slice(manifest).map_err(|err| format!("{MANIFEST_FILE} is not JSON: {err}"))?;
    value["version"]
        .as_str()
        .and_then(parse_release_version)
        .ok_or_else(|| format!("{MANIFEST_FILE} has no release version"))
}

// ---------------------------------------------------------------------------------------------
// release-verify

/// What [`verify`] checked.
#[derive(Debug)]
pub struct Verified {
    pub version: Version,
    /// The key that signed the manifest.
    pub signer: String,
    pub assets: usize,
}

/// The manifest as `release-verify` reads it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestIn {
    format: String,
    format_version: u64,
    version: String,
    tag: String,
    #[serde(default)]
    key_endorsements: Vec<Endorsement>,
    assets: Vec<AssetIn>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssetIn {
    target: String,
    variant: String,
    file: String,
    size: u64,
    sha256: String,
    binary_size: u64,
    binary_sha256: String,
    image: String,
}

/// Checks a release in `dir` as installs will: both signatures against `trusted` (the keys compiled
/// into the server, without `revoked` ones) and the keys they endorse in the manifest, in order;
/// the trusted comments; every file in `SHA256SUMS`; each binary, gzipped and unpacked, against the
/// manifest; and that each names the digest of its image. Fails closed when no key is trusted.
pub fn verify(dir: &Path, trusted: &[String], revoked: &[String]) -> Result<Verified> {
    if trusted.is_empty() {
        return Err(format!(
            "no release key configured: TRUSTED_KEYS in {} is empty, so no install would accept this release. The owner creates the key with `cargo xtask release-keygen` (ADR-140).",
            source::KEYS_RS
        ));
    }
    let manifest_path = dir.join(MANIFEST_FILE);
    let manifest_bytes = read_capped(&manifest_path, MAX_MANIFEST_BYTES as u64)?;
    let manifest: ManifestIn = serde_json::from_slice(&manifest_bytes)
        .map_err(|err| format!("{MANIFEST_FILE} is not a release manifest: {err}"))?;
    if manifest.key_endorsements.len() > MAX_ENDORSEMENTS {
        return Err(format!(
            "{MANIFEST_FILE} has more than {MAX_ENDORSEMENTS} endorsements"
        ));
    }
    let keys = trust_set(trusted, revoked, &manifest.key_endorsements)?;
    if keys.is_empty() {
        return Err("no release key configured: every key in TRUSTED_KEYS is revoked".to_owned());
    }

    let version = parse_release_version(&manifest.version)
        .ok_or_else(|| format!("{MANIFEST_FILE}: `version` is not a release version"))?;
    let signer = check_signature(
        &keys,
        &manifest_path,
        &manifest_bytes,
        &manifest_comment(&version),
    )?;
    if manifest.format != FORMAT || manifest.format_version != FORMAT_VERSION {
        return Err(format!("{MANIFEST_FILE} is not format {FORMAT} {FORMAT_VERSION}"));
    }
    if manifest.tag != format!("v{version}") {
        return Err(format!("{MANIFEST_FILE}: `tag` is not v{version}"));
    }

    let sums_path = dir.join(SUMS_FILE);
    let sums_bytes = read_capped(&sums_path, MAX_MANIFEST_BYTES as u64)?;
    check_signature(&keys, &sums_path, &sums_bytes, &sums_comment(&version))?;
    let sums = String::from_utf8(sums_bytes).map_err(|_| format!("{SUMS_FILE} is not text"))?;
    let mut listed = BTreeSet::new();
    for line in sums.lines() {
        let (digest, name) = line
            .split_once("  ")
            .ok_or_else(|| format!("{SUMS_FILE}: `{line}` is not `<sha256>  <file>`"))?;
        if name.contains(['/', '\\']) || name.starts_with('.') {
            return Err(format!("{SUMS_FILE} names a file outside the release: {name}"));
        }
        let actual = file_sha256(&dir.join(name))?;
        if actual != digest {
            return Err(format!("{name}: its SHA-256 isn't the one {SUMS_FILE} lists"));
        }
        listed.insert(name.to_owned());
    }
    if !listed.contains(MANIFEST_FILE) {
        return Err(format!("{SUMS_FILE} doesn't list {MANIFEST_FILE}"));
    }

    let mut builds = BTreeSet::new();
    for asset in &manifest.assets {
        if !TARGETS.contains(&asset.target.as_str()) || !VARIANTS.contains(&asset.variant.as_str()) {
            return Err(format!("{}: unknown target or variant", asset.file));
        }
        if !builds.insert((asset.target.as_str(), asset.variant.as_str())) {
            return Err(format!("two binaries for {} {}", asset.target, asset.variant));
        }
        if !listed.contains(&asset.file) {
            return Err(format!("{SUMS_FILE} doesn't list {}", asset.file));
        }
        if !is_image_digest(&asset.image) {
            return Err(format!("{}: `image` is not an image digest", asset.file));
        }
        check_asset(dir, asset)?;
    }
    if builds.len() != TARGETS.len() * VARIANTS.len() {
        return Err("the manifest doesn't list a binary for every target and variant".to_owned());
    }
    Ok(Verified {
        version,
        signer,
        assets: manifest.assets.len(),
    })
}

/// Verifies the signature beside `path` over `bytes` with one of `keys`, prehashed and with the
/// trusted comment `comment`: the key ID that signed.
fn check_signature(keys: &[PublicKey], path: &Path, bytes: &[u8], comment: &str) -> Result<String> {
    let signature_path = signature_path(path);
    let text = read_capped(&signature_path, MAX_SIGNATURE_BYTES)?;
    let text = String::from_utf8(text).map_err(|_| format!("{} is not text", signature_path.display()))?;
    let signature = parse_signature(&text).map_err(|err| format!("{}: {err}", signature_path.display()))?;
    let signer =
        signed_by(keys, &signature, bytes).map_err(|err| format!("{}: {err}", signature_path.display()))?;
    let trusted = signature
        .trusted_comment()
        .map_err(|err| format!("{}: {err}", signature_path.display()))?;
    if trusted != comment {
        return Err(format!(
            "{}: the trusted comment is `{trusted}`, not `{comment}`",
            signature_path.display()
        ));
    }
    Ok(signer)
}

/// The ID of the key among `keys` that made `signature` over `bytes`: prehashed signatures only.
fn signed_by(keys: &[PublicKey], signature: &SignatureBox, bytes: &[u8]) -> Result<String> {
    if !signature.is_prehashed() {
        return Err("a legacy signature, which installs refuse".to_owned());
    }
    let key = keys
        .iter()
        .find(|key| key.keynum() == signature.keynum())
        .ok_or_else(|| {
            format!(
                "signed by key {}, which is not trusted",
                key_id(signature.keynum())
            )
        })?;
    minisign::verify(key, signature, Cursor::new(bytes), true, false, false)
        .map_err(|err| err.to_string())?;
    Ok(key_id(key.keynum()))
}

fn file_sha256(path: &Path) -> Result<String> {
    let file = File::open(path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    let mut reader = Hashing::new(BufReader::new(file));
    io::copy(&mut reader, &mut io::sink()).map_err(|err| format!("reading {}: {err}", path.display()))?;
    Ok(hex(&reader.hasher.finalize()))
}

/// A binary's gzip file against its size and SHA-256, and what it unpacks to against the binary's.
fn check_asset(dir: &Path, asset: &AssetIn) -> Result {
    let path = dir.join(&asset.file);
    let size = fs::metadata(&path)
        .map_err(|err| format!("{}: {err}", path.display()))?
        .len();
    if size != asset.size || size > MAX_ASSET_BYTES {
        return Err(format!("{}: {size} bytes, not {}", asset.file, asset.size));
    }
    if file_sha256(&path)? != asset.sha256 {
        return Err(format!("{}: its SHA-256 isn't the manifest's", asset.file));
    }
    let file = File::open(&path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    let mut binary =
        Hashing::new(GzDecoder::new(BufReader::new(file)).take(asset.binary_size.min(MAX_BINARY_BYTES) + 1));
    io::copy(&mut binary, &mut io::sink()).map_err(|err| format!("unpacking {}: {err}", asset.file))?;
    if binary.count != asset.binary_size {
        return Err(format!(
            "{}: unpacks to {} bytes, not {}",
            asset.file, binary.count, asset.binary_size
        ));
    }
    if hex(&binary.hasher.finalize()) != asset.binary_sha256 {
        return Err(format!(
            "{}: the binary's SHA-256 isn't the manifest's",
            asset.file
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::changelog::{Delivery, Update};

    pub(crate) const PASSWORD: &str = "a test password, not a secret";

    pub(crate) fn facts() -> ReleaseFacts {
        ReleaseFacts {
            product: "Loreforge".to_owned(),
            runtime: "debian-trixie.1".to_owned(),
            launcher_format: 1,
            sourcebooks_contract: 1,
            endorsements: Vec::new(),
        }
    }

    pub(crate) const CHANGELOG: &str = "# Changelog\n\n## [0.3.0] - 2026-12-24\n\nUpdate: image (rag): The Sourcebooks service changed.\n\n### Added\n- A thing.\n";

    /// Four small binaries named as `release-manifest` reads them.
    pub(crate) fn artifacts() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for target in TARGETS {
            for variant in VARIANTS {
                fs::write(
                    dir.path().join(artifact_name(target, variant)),
                    format!("#!/bin/sh\n# {target} {variant}\n").repeat(50),
                )
                .unwrap();
            }
        }
        dir
    }

    /// The digest of each build's image, named as `release-manifest` reads them.
    pub(crate) fn images() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (index, target) in TARGETS.iter().enumerate() {
            for (other, variant) in VARIANTS.iter().enumerate() {
                fs::write(
                    dir.path().join(image_digest_name(target, variant)),
                    format!("sha256:{}\n", format!("{index}{other}").repeat(32)),
                )
                .unwrap();
            }
        }
        dir
    }

    /// A release made, then signed with a fresh key: the directory holding the release (in
    /// `release/`) and the key's.
    fn made_and_signed() -> (tempfile::TempDir, tempfile::TempDir, GeneratedKey) {
        let keys = tempfile::tempdir().unwrap();
        let key = keygen(
            Path::new("/nonexistent-repository"),
            keys.path(),
            PASSWORD.to_owned(),
        )
        .unwrap();
        let artifacts = artifacts();
        let images = images();
        let out = tempfile::tempdir().unwrap();
        let release = out.path().join("release");
        let version = Version::parse("0.3.0").unwrap();
        write_manifest(&ManifestRequest {
            version: &version,
            artifacts: artifacts.path(),
            images: images.path(),
            changelog: CHANGELOG,
            out: &release,
            published_at: 1_766_534_400_000,
            facts: &facts(),
        })
        .unwrap();
        let signed = sign(&release, &key.secret_key_file, PASSWORD.to_owned()).unwrap();
        assert_eq!(signed.key_id, key.key_id);
        assert_eq!(signed.public_key, key.public_key);
        (out, keys, key)
    }

    #[test]
    fn a_release_is_made_signed_and_verified() {
        let (out, _keys, key) = made_and_signed();
        let release = out.path().join("release");
        let mut names: Vec<String> = fs::read_dir(&release)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "SHA256SUMS",
                "SHA256SUMS.minisig",
                "loreforge-0.3.0-aarch64-linux-gnu-base.gz",
                "loreforge-0.3.0-aarch64-linux-gnu-rag.gz",
                "loreforge-0.3.0-x86_64-linux-gnu-base.gz",
                "loreforge-0.3.0-x86_64-linux-gnu-rag.gz",
                "loreforge-release.json",
                "loreforge-release.json.minisig",
                "notes.txt",
            ]
        );
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(release.join(MANIFEST_FILE)).unwrap()).unwrap();
        assert_eq!(manifest["format"], "loreforge-release");
        assert_eq!(manifest["formatVersion"], 1);
        assert_eq!(manifest["product"], "Loreforge");
        assert_eq!(manifest["tag"], "v0.3.0");
        assert_eq!(manifest["notes"], "Added\n- A thing.");
        assert_eq!(manifest["runtime"], "debian-trixie.1");
        assert_eq!(manifest["requiresLauncher"], 1);
        assert_eq!(manifest["sourcebooksContract"], 1);
        assert_eq!(manifest["imageRequired"]["base"], serde_json::Value::Null);
        assert_eq!(
            manifest["imageRequired"]["rag"],
            "The Sourcebooks service changed."
        );
        assert_eq!(manifest["assets"].as_array().unwrap().len(), 4);
        // Each binary names its image, which the signature then covers too.
        for asset in manifest["assets"].as_array().unwrap() {
            let (index, other) = match (asset["target"].as_str(), asset["variant"].as_str()) {
                (Some("x86_64-linux-gnu"), Some("base")) => (0, 0),
                (Some("x86_64-linux-gnu"), Some("rag")) => (0, 1),
                (Some("aarch64-linux-gnu"), Some("base")) => (1, 0),
                _ => (1, 1),
            };
            assert_eq!(
                asset["image"],
                format!("sha256:{}", format!("{index}{other}").repeat(32)),
                "{asset}"
            );
        }
        assert_eq!(manifest["keyEndorsements"], serde_json::json!([]));
        assert_eq!(
            fs::read_to_string(release.join(NOTES_FILE)).unwrap(),
            "Added\n- A thing.\n"
        );
        let signature = fs::read_to_string(release.join("loreforge-release.json.minisig")).unwrap();
        assert!(
            signature.contains("trusted comment: loreforge-release 0.3.0\n"),
            "{signature}"
        );
        let sums = fs::read_to_string(release.join("SHA256SUMS.minisig")).unwrap();
        assert!(
            sums.contains("trusted comment: loreforge-sha256sums 0.3.0\n"),
            "{sums}"
        );

        let verified = verify(&release, std::slice::from_ref(&key.public_key), &[]).unwrap();
        assert_eq!(verified.version, Version::parse("0.3.0").unwrap());
        assert_eq!(verified.signer, key.key_id);
        assert_eq!(verified.assets, 4);
    }

    #[test]
    fn verify_fails_closed_and_on_any_change() {
        let (out, _keys, key) = made_and_signed();
        let release = out.path().join("release");
        let trusted = [key.public_key.clone()];
        assert!(
            verify(&release, &[], &[])
                .unwrap_err()
                .contains("no release key configured")
        );
        assert!(
            verify(&release, &trusted, std::slice::from_ref(&key.key_id))
                .unwrap_err()
                .contains("revoked")
        );
        let other = KeyPair::generate_unencrypted_keypair().unwrap();
        assert!(
            verify(&release, &[other.pk.to_base64()], &[])
                .unwrap_err()
                .contains("not trusted")
        );

        // A changed byte in a binary: its hash no longer matches the manifest and SHA256SUMS.
        let gz = release.join("loreforge-0.3.0-x86_64-linux-gnu-rag.gz");
        let mut bytes = fs::read(&gz).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(&gz, &bytes).unwrap();
        assert!(verify(&release, &trusted, &[]).unwrap_err().contains("SHA-256"));
        bytes[last] ^= 1;
        fs::write(&gz, &bytes).unwrap();
        verify(&release, &trusted, &[]).unwrap();

        // A signature over another release's manifest (here: SHA256SUMS's in its place).
        let manifest_sig = release.join("loreforge-release.json.minisig");
        let original = fs::read(&manifest_sig).unwrap();
        fs::copy(release.join("SHA256SUMS.minisig"), &manifest_sig).unwrap();
        assert!(verify(&release, &trusted, &[]).is_err());
        fs::write(&manifest_sig, original).unwrap();

        // A changed manifest.
        let manifest_path = release.join(MANIFEST_FILE);
        let text = fs::read_to_string(&manifest_path).unwrap();
        fs::write(&manifest_path, text.replace("A thing.", "A thing!")).unwrap();
        assert!(
            verify(&release, &trusted, &[])
                .unwrap_err()
                .contains("verification failed")
        );
    }

    #[test]
    fn a_wrong_password_or_a_signed_release_is_refused() {
        let (out, _keys, key) = made_and_signed();
        let release = out.path().join("release");
        // Signatures are never replaced.
        assert!(
            sign(&release, &key.secret_key_file, PASSWORD.to_owned())
                .unwrap_err()
                .contains("creating")
        );
        fs::remove_file(release.join("loreforge-release.json.minisig")).unwrap();
        assert!(
            sign(&release, &key.secret_key_file, "not the password".to_owned())
                .unwrap_err()
                .contains("Wrong password")
        );
    }

    #[test]
    fn the_manifest_wants_every_binary_and_nothing_else() {
        let version = Version::parse("0.3.0").unwrap();
        let images = images();
        let make = |artifacts: &Path, changelog: &str| {
            let out = tempfile::tempdir().unwrap();
            write_manifest(&ManifestRequest {
                version: &version,
                artifacts,
                images: images.path(),
                changelog,
                out: out.path(),
                published_at: 0,
                facts: &facts(),
            })
        };
        let artifacts = artifacts();
        fs::remove_file(artifacts.path().join("loreforge-aarch64-linux-gnu-rag")).unwrap();
        assert!(
            make(artifacts.path(), CHANGELOG)
                .unwrap_err()
                .contains("lacks loreforge-aarch64-linux-gnu-rag")
        );
        let artifacts = self::artifacts();
        fs::write(artifacts.path().join("loreforge"), "x").unwrap();
        assert!(
            make(artifacts.path(), CHANGELOG)
                .unwrap_err()
                .contains("more than")
        );
        let artifacts = self::artifacts();
        assert!(
            make(artifacts.path(), "# Changelog\n")
                .unwrap_err()
                .contains("no `## [0.3.0]` entry")
        );
        assert!(
            make(artifacts.path(), "## [0.3.0]\nUpdate: in-app\n")
                .unwrap_err()
                .contains("no notes")
        );
        // Into an empty directory only.
        let out = tempfile::tempdir().unwrap();
        fs::write(out.path().join("old"), "x").unwrap();
        let err = write_manifest(&ManifestRequest {
            version: &version,
            artifacts: artifacts.path(),
            images: images.path(),
            changelog: CHANGELOG,
            out: out.path(),
            published_at: 0,
            facts: &facts(),
        })
        .unwrap_err();
        assert!(err.contains("not empty"), "{err}");

        // Every image's digest, and nothing else.
        let with_images = |images: &Path| {
            let out = tempfile::tempdir().unwrap();
            write_manifest(&ManifestRequest {
                version: &version,
                artifacts: artifacts.path(),
                images,
                changelog: CHANGELOG,
                out: out.path(),
                published_at: 0,
                facts: &facts(),
            })
        };
        let images = self::images();
        fs::remove_file(images.path().join("aarch64-linux-gnu-rag")).unwrap();
        let err = with_images(images.path()).unwrap_err();
        assert!(err.contains("aarch64-linux-gnu-rag"), "{err}");
        for wrong in [
            "sha256:abc".to_owned(),
            "sha512:".to_owned() + &"0".repeat(64),
            "0".repeat(64),
            format!("sha256:{}", "A".repeat(64)),
        ] {
            let images = self::images();
            fs::write(images.path().join("x86_64-linux-gnu-base"), &wrong).unwrap();
            let err = with_images(images.path()).unwrap_err();
            assert!(err.contains("doesn't hold an image digest"), "{wrong}: {err}");
        }
        let images = self::images();
        fs::write(
            images.path().join("riscv64-linux-gnu-base"),
            "sha256:".to_owned() + &"0".repeat(64),
        )
        .unwrap();
        let err = with_images(images.path()).unwrap_err();
        assert!(err.contains("more than the release's image digests"), "{err}");
    }

    #[test]
    fn the_marker_becomes_image_required() {
        let log = changelog::parse(CHANGELOG).unwrap();
        let entry = log.release(&Version::parse("0.3.0").unwrap()).unwrap();
        assert_eq!(
            entry.update,
            Some(Update {
                base: Delivery::InApp,
                rag: Delivery::Image("The Sourcebooks service changed.".to_owned())
            })
        );
    }

    #[test]
    fn endorsements_are_checked_before_a_release_carries_them() {
        let old = KeyPair::generate_unencrypted_keypair().unwrap();
        let new = KeyPair::generate_unencrypted_keypair().unwrap();
        let message = format!("{ENDORSEMENT_CONTEXT}{}", new.pk.to_base64());
        let signature = minisign::sign(Some(&old.pk), &old.sk, Cursor::new(message), None, None)
            .unwrap()
            .into_string();
        let file =
            serde_json::json!([{ "publicKey": new.pk.to_base64(), "signature": signature }]).to_string();
        assert_eq!(parse_endorsements(&file).unwrap().len(), 1);
        assert!(parse_endorsements("{}").is_err());
        assert!(parse_endorsements(r#"[{"publicKey": "nope", "signature": "nope"}]"#).is_err());
        assert!(
            parse_endorsements(&format!(
                r#"[{{"publicKey": "{}", "signature": "x", "extra": 1}}]"#,
                new.pk.to_base64()
            ))
            .is_err()
        );
    }

    #[test]
    fn keys_stay_out_of_the_repository_and_are_never_replaced() {
        let repo = crate::testing::repo();
        fs::write(repo.path().join(".gitignore"), "/ignored/\n").unwrap();
        fs::create_dir_all(repo.path().join("ignored")).unwrap();
        fs::create_dir_all(repo.path().join("tracked")).unwrap();
        for dir in [repo.path().to_owned(), repo.path().join("tracked")] {
            let err = keygen(repo.path(), &dir, PASSWORD.to_owned()).unwrap_err();
            assert!(err.contains("inside the repository"), "{err}");
        }
        assert!(
            keygen(repo.path(), &repo.path().join("missing"), PASSWORD.to_owned())
                .unwrap_err()
                .contains("create the directory first")
        );
        assert!(
            keygen(repo.path(), &repo.path().join("ignored"), "short".to_owned())
                .unwrap_err()
                .contains("at least 12")
        );
        let key = keygen(repo.path(), &repo.path().join("ignored"), PASSWORD.to_owned()).unwrap();
        assert_eq!(key.key_id.len(), 16);
        assert!(key.secret_key_file.ends_with("ignored/loreforge-release.key"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&key.secret_key_file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let secret = fs::read_to_string(&key.secret_key_file).unwrap();
        assert!(
            secret.starts_with("untrusted comment: Loreforge release key "),
            "{secret}"
        );
        assert!(SecretKey::from_box(secret.into(), Some(PASSWORD.to_owned())).is_ok());
        assert_eq!(
            PublicKey::from_file(&key.public_key_file).unwrap().to_base64(),
            key.public_key
        );
        assert!(
            keygen(repo.path(), &repo.path().join("ignored"), PASSWORD.to_owned())
                .unwrap_err()
                .contains("exists already")
        );
    }
}

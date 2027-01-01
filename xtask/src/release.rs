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
//!
//! The manifest also lists the modules the release brings (ADR-163), from `modules/release.json`
//! ([`parse_modules`]). The image a release builds for a module, and its sizes, come from a third
//! directory, in files named `<key>-<target>.json` ([`module_image_name`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Cursor, Read, Write};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use loreforge_release::keys::{KeyId, ReleaseKey, TrustRoots};
use loreforge_release::manifest::{self, Asset, Target, Variant};
use loreforge_release::modules::{self, Entry, ModuleList};
use loreforge_release::signature::{Signature, signer, trust_set};
use minisign::{KeyPair, PublicKey, SecretKey, SignatureBox};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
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

/// What the manifest and its signature must look like, and the caps an install applies: the very
/// code installs check a release with.
pub use loreforge_release::manifest::{
    FORMAT, FORMAT_VERSION, MAX_ASSET_BYTES, MAX_BINARY_BYTES, MAX_ENDORSEMENTS, MAX_MANIFEST_BYTES,
    MAX_SIGNATURE_BYTES,
};
pub use loreforge_release::signature::{ENDORSEMENT_CONTEXT, Endorsement};

/// What `SHA256SUMS.minisig`'s trusted comment starts with: never a manifest's.
pub const SUMS_COMMENT: &str = "loreforge-sha256sums";
const UNTRUSTED_COMMENT: &str = "signature from the Loreforge release key";

/// The shortest password `release-keygen` accepts.
pub const MIN_PASSWORD_CHARS: usize = 12;

/// The release targets (`version::TARGET`) and variants (`version::VARIANT`): a closed set in
/// manifest format 1.
pub const TARGETS: [&str; 2] = [Target::ALL[0].name(), Target::ALL[1].name()];
pub const VARIANTS: [&str; 2] = [Variant::ALL[0].name(), Variant::ALL[1].name()];

/// An image digest's file as `release-manifest` reads it: `x86_64-linux-gnu-base`.
pub fn image_digest_name(target: &str, variant: &str) -> String {
    format!("{target}-{variant}")
}

/// A module's image file as `release-manifest` reads it: `sourcebooks-x86_64-linux-gnu.json`.
pub fn module_image_name(key: &str, target: &str) -> String {
    format!("{key}-{target}.json")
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
// Keys and signatures, read by the code installs read them with

/// The keys a check starts from, as installs built with these `TRUSTED_KEYS` and `REVOKED_KEY_IDS`
/// have them. Stricter than an install, which leaves out a trusted key it can't read, and every key
/// when it can't read a revoked ID: either is a mistake to fix before a release.
pub fn trust_roots(trusted: &[String], revoked: &[String]) -> Result<TrustRoots> {
    let mut ids = Vec::new();
    for id in revoked {
        ids.push(KeyId::parse(id).map_err(|_| {
            format!(
                "REVOKED_KEY_IDS: `{id}` is not a key ID (16 upper-case hex digits), so installs trust no key at all"
            )
        })?);
    }
    let mut keys = Vec::new();
    for key in trusted {
        keys.push(ReleaseKey::parse(key).map_err(|err| format!("TRUSTED_KEYS: `{key}`: {err}"))?);
    }
    Ok(TrustRoots::new(keys, ids))
}

/// A signature as installs take it ([`Signature::parse`]), with a hint at the likeliest mistake.
pub fn parse_signature(text: &str) -> Result<Signature> {
    if text.contains('\r') {
        return Err("it has carriage returns (Windows line ends), which installs refuse".to_owned());
    }
    Signature::parse(text.as_bytes()).map_err(|err| err.to_string())
}

/// The ID of a key pair's public key.
fn key_id(key: &PublicKey) -> Result<String> {
    ReleaseKey::parse(&key.to_base64())
        .map(|key| key.id().to_string())
        .map_err(|err| err.to_string())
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
    let key_id = key_id(&pk)?;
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
    /// `modules/release.json`, as [`parse_modules`] gives it.
    pub modules: Vec<Value>,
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
            modules: read_modules(tree)?,
        })
    }
}

/// The modules `tree` lists: none without the file.
pub fn read_modules(tree: &Tree) -> Result<Vec<Value>> {
    match tree.read(source::MODULES)? {
        None => Ok(Vec::new()),
        Some(text) => parse_modules(&text),
    }
}

/// `modules/release.json`: a JSON array of the entries of the manifest's module list
/// ([`loreforge_release::modules`]), each as the manifest will carry it, with one difference. A
/// module whose image the release builds (`"kind": "service"`) has `targets`, the platforms it is
/// built for, in place of `images`, which [`write_manifest`] fills in. The entries are checked as
/// installs will read them, with images made up for the check.
pub fn parse_modules(text: &str) -> Result<Vec<Value>> {
    let refused = |err: String| format!("{}: {err}", source::MODULES);
    let entries: Vec<Value> =
        serde_json::from_str(text).map_err(|err| refused(format!("not a JSON array: {err}")))?;
    let filled = with_images(&entries, |_, _| Ok(modules::made_up_image())).map_err(refused)?;
    check_modules(&json!({ "modules": filled }).to_string().into_bytes()).map_err(refused)?;
    Ok(entries)
}

/// `entries` as the manifest carries them ([`modules::with_images`]), with what `image` gives for a
/// built module's key and each of its targets.
fn with_images(
    entries: &[Value],
    mut image: impl FnMut(&str, Target) -> Result<Value>,
) -> Result<Vec<Value>> {
    /// A message of the tooling's own, or what the shared code found.
    struct Problem(String);
    impl From<modules::SourceProblem> for Problem {
        fn from(problem: modules::SourceProblem) -> Self {
            Self(problem.to_string())
        }
    }
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            modules::with_images(entry, |key, target| image(key, target).map_err(Problem))
                .map_err(|Problem(problem)| format!("module {index}: {problem}"))
        })
        .collect()
}

/// Reads the module list of an unsigned manifest as installs will, and refuses what this version
/// can't check. Returns how many modules it has.
fn check_modules(manifest: &[u8]) -> Result<usize> {
    let list = ModuleList::from_unsigned(manifest).map_err(|err| err.to_string())?;
    for entry in list.entries() {
        if let Entry::Newer { key, format } = entry {
            return Err(format!(
                "module {key} has entry format {format}, which this version doesn't know"
            ));
        }
    }
    Ok(list.entries().len())
}

/// `docs/release-key-endorsements.json`: at most 16, each a public key and a prehashed signature in
/// the exact form installs read ([`ReleaseKey::parse`], [`parse_signature`]), and nothing else: an
/// install skips an endorsement it can't read, so one written otherwise would only fail on installs.
pub fn parse_endorsements(text: &str) -> Result<Vec<Endorsement>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Listed {
        public_key: String,
        signature: String,
    }
    let endorsements: Vec<Listed> = serde_json::from_str(text).map_err(|err| {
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
        ReleaseKey::parse(&endorsement.public_key)
            .map_err(|err| format!("{} entry {index}: publicKey: {err}", source::ENDORSEMENTS))?;
        parse_signature(&endorsement.signature)
            .map_err(|err| format!("{} entry {index}: signature: {err}", source::ENDORSEMENTS))?;
    }
    Ok(endorsements
        .into_iter()
        .map(|listed| Endorsement {
            public_key: listed.public_key,
            signature: listed.signature,
        })
        .collect())
}

/// What `release-manifest` is asked to make.
pub struct ManifestRequest<'a> {
    pub version: &'a Version,
    /// The binaries, named by [`artifact_name`].
    pub artifacts: &'a Path,
    /// The digest of each binary's runtime image, in files named by [`image_digest_name`].
    pub images: &'a Path,
    /// The images the release built for its modules, in files named by [`module_image_name`].
    /// Needed once it builds one.
    pub module_images: Option<&'a Path>,
    /// The text of `CHANGELOG.md`.
    pub changelog: &'a str,
    /// Where the release's files go: missing or empty.
    pub out: &'a Path,
    /// Unix milliseconds.
    pub published_at: i64,
    pub facts: &'a ReleaseFacts,
}

/// The manifest as format 1 writes it ([`manifest`]), field by field in this order.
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
    modules: Vec<Value>,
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
/// else, and so must the digest of its image and every image a module of the release needs; the
/// changelog must have the version's entry with its marker. Returns the files written.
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
    let modules = find_modules(&request.facts.modules, request.module_images)?;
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
        modules,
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
    check_modules(&bytes).map_err(|err| format!("the modules of the release: {err}"))?;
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

/// The release's modules with the images built for them, from `dir`: a file for every target of
/// every built module, and nothing else.
fn find_modules(entries: &[Value], dir: Option<&Path>) -> Result<Vec<Value>> {
    /// What the build says of an image it pushed.
    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Built {
        /// `<repository>@sha256:<hex>`.
        image: String,
        download_size: u64,
        disk_size: u64,
    }
    let mut read = BTreeSet::new();
    let modules = with_images(entries, |key, target| {
        let dir =
            dir.ok_or_else(|| format!("module {key} needs its images: give `--module-images <dir>`"))?;
        let name = module_image_name(key, target.name());
        let path = dir.join(&name);
        let text = fs::read_to_string(&path).map_err(|err| {
            format!(
                "reading {}: {err}; a release has every image its modules name",
                path.display()
            )
        })?;
        let built: Built = serde_json::from_str(&text).map_err(|err| format!("{}: {err}", path.display()))?;
        read.insert(name);
        serde_json::to_value(built).map_err(|err| err.to_string())
    })?;
    if let Some(dir) = dir {
        let entries = fs::read_dir(dir).map_err(|err| format!("reading {}: {err}", dir.display()))?;
        let mut unexpected = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| format!("reading {}: {err}", dir.display()))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !read.contains(&name) {
                unexpected.push(name);
            }
        }
        if !unexpected.is_empty() {
            unexpected.sort();
            return Err(format!(
                "{} holds more than the images of the release's modules: {}",
                dir.display(),
                unexpected.join(", ")
            ));
        }
    }
    Ok(modules)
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
        parse_signature(&text).map_err(|err| format!("signing {}: {err}", path.display()))?;
        // With the minisign crate as well, which people check a release with by hand.
        let check =
            SignatureBox::from_string(&text).map_err(|err| format!("signing {}: {err}", path.display()))?;
        minisign::verify(&public, &check, Cursor::new(bytes), true, false, false)
            .map_err(|err| format!("the signature of {} doesn't verify: {err}", path.display()))?;
        write_new(&signature_path(path), text.as_bytes())?;
    }
    Ok(Signed {
        version,
        key_id: key_id(&public)?,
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
    pub modules: usize,
}

/// What `release-verify` reads of the manifest itself: installs ignore the images' digests.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestIn {
    #[serde(default)]
    key_endorsements: Vec<Endorsement>,
    assets: Vec<AssetIn>,
}

#[derive(Deserialize)]
struct AssetIn {
    file: String,
    image: String,
}

/// Checks a release in `dir` as installs will: both signatures against `trusted` (the keys compiled
/// into the server, without `revoked` ones) and the keys they endorse in the manifest, in order;
/// the trusted comments; the manifest, with the code installs read it with; every file in
/// `SHA256SUMS`; each binary, gzipped and unpacked, against the manifest; that each names the
/// digest of its image; and the list of modules, which an update of Loreforge doesn't depend on, so
/// installs would take the release without it. Fails closed when no key is trusted.
pub fn verify(dir: &Path, trusted: &[String], revoked: &[String]) -> Result<Verified> {
    if trusted.is_empty() {
        return Err(format!(
            "no release key configured: TRUSTED_KEYS in {} is empty, so no install would accept this release. The owner creates the key with `cargo xtask release-keygen` (ADR-140).",
            source::KEYS_RS
        ));
    }
    let roots = trust_roots(trusted, revoked)?;
    if roots.is_empty() {
        return Err("no release key configured: every key in TRUSTED_KEYS is revoked".to_owned());
    }
    let manifest_path = dir.join(MANIFEST_FILE);
    let manifest_bytes = read_capped(&manifest_path, MAX_MANIFEST_BYTES as u64)?;
    let listed: ManifestIn = serde_json::from_slice(&manifest_bytes)
        .map_err(|err| format!("{MANIFEST_FILE} is not a release manifest: {err}"))?;
    if listed.key_endorsements.len() > MAX_ENDORSEMENTS {
        return Err(format!(
            "{MANIFEST_FILE} has more than {MAX_ENDORSEMENTS} endorsements"
        ));
    }
    let keys = trust_set(&roots, &listed.key_endorsements);
    let version = manifest_version(&manifest_bytes)?;
    // First the signature alone, which names the key when it isn't trusted; then the whole check
    // installs make.
    let signer = check_signature(
        &keys,
        &manifest_path,
        &manifest_bytes,
        &manifest_comment(&version),
    )?;
    let signature = read_capped(&signature_path(&manifest_path), MAX_SIGNATURE_BYTES as u64)?;
    let verified = manifest::verify(&manifest_bytes, &signature, &roots)
        .map_err(|err| format!("{MANIFEST_FILE}: installs would refuse it: {err}"))?;
    let manifest = verified.manifest();
    let modules = verified
        .modules()
        .map_err(|err| format!("{MANIFEST_FILE}: no install could use its modules: {err}"))?
        .entries()
        .len();

    let sums_path = dir.join(SUMS_FILE);
    let sums_bytes = read_capped(&sums_path, MAX_MANIFEST_BYTES as u64)?;
    check_signature(&keys, &sums_path, &sums_bytes, &sums_comment(&version))?;
    let sums = String::from_utf8(sums_bytes).map_err(|_| format!("{SUMS_FILE} is not text"))?;
    let mut summed = BTreeSet::new();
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
        summed.insert(name.to_owned());
    }
    if !summed.contains(MANIFEST_FILE) {
        return Err(format!("{SUMS_FILE} doesn't list {MANIFEST_FILE}"));
    }

    // The manifest's check has seen to it that no build and no file is listed twice.
    for asset in &manifest.assets {
        if !summed.contains(&asset.file) {
            return Err(format!("{SUMS_FILE} doesn't list {}", asset.file));
        }
        let image = listed.assets.iter().find(|entry| entry.file == asset.file);
        if !image.is_some_and(|entry| is_image_digest(&entry.image)) {
            return Err(format!("{}: `image` is not an image digest", asset.file));
        }
        check_asset(dir, asset)?;
    }
    if manifest.assets.len() != TARGETS.len() * VARIANTS.len() {
        return Err("the manifest doesn't list a binary for every target and variant".to_owned());
    }
    Ok(Verified {
        version,
        signer,
        assets: manifest.assets.len(),
        modules,
    })
}

/// Verifies the signature beside `path` over `bytes` with one of `keys`, prehashed and with the
/// trusted comment `comment`: the key ID that signed.
fn check_signature(keys: &[ReleaseKey], path: &Path, bytes: &[u8], comment: &str) -> Result<String> {
    let signature_path = signature_path(path);
    let refused = |err: String| format!("{}: {err}", signature_path.display());
    let text = read_capped(&signature_path, MAX_SIGNATURE_BYTES as u64)?;
    let text = String::from_utf8(text).map_err(|_| refused("not text".to_owned()))?;
    let signature = parse_signature(&text).map_err(refused)?;
    let signer = signer(keys, bytes, &signature).map_err(|err| refused(err.to_string()))?;
    let trusted = signature.trusted_comment();
    if trusted != comment {
        return Err(refused(format!(
            "the trusted comment is `{trusted}`, not `{comment}`"
        )));
    }
    Ok(signer.to_string())
}

fn file_sha256(path: &Path) -> Result<String> {
    let file = File::open(path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    let mut reader = Hashing::new(BufReader::new(file));
    io::copy(&mut reader, &mut io::sink()).map_err(|err| format!("reading {}: {err}", path.display()))?;
    Ok(hex(&reader.hasher.finalize()))
}

/// A binary's gzip file against its size and SHA-256, and what it unpacks to against the binary's.
fn check_asset(dir: &Path, asset: &Asset) -> Result {
    let path = dir.join(&asset.file);
    let size = fs::metadata(&path)
        .map_err(|err| format!("{}: {err}", path.display()))?
        .len();
    if size != asset.size || size > MAX_ASSET_BYTES {
        return Err(format!("{}: {size} bytes, not {}", asset.file, asset.size));
    }
    if file_sha256(&path)? != asset.sha256.to_string() {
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
    if hex(&binary.hasher.finalize()) != asset.binary_sha256.to_string() {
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

    use loreforge_release::modules::OWN_REPOSITORY;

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
            modules: Vec::new(),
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
        made_and_signed_with(&facts(), None)
    }

    fn made_and_signed_with(
        facts: &ReleaseFacts,
        module_images: Option<&Path>,
    ) -> (tempfile::TempDir, tempfile::TempDir, GeneratedKey) {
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
            module_images,
            changelog: CHANGELOG,
            out: &release,
            published_at: 1_766_534_400_000,
            facts,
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
        assert_eq!(manifest["modules"], serde_json::json!([]));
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
        assert_eq!((verified.assets, verified.modules), (4, 0));
    }

    /// `modules/release.json` with a module the release builds for both targets, and the language
    /// model server, whose image it only names.
    const MODULES: &str = r#"[
        { "format": 1, "key": "speech", "kind": "service", "version": "1.2.0",
          "targets": ["x86_64-linux-gnu", "aarch64-linux-gnu"],
          "volumes": [{ "name": "recordings", "path": "/data/recordings", "holds": "library" }],
          "gpu": true, "needs": ["ollama"] },
        { "format": 1, "key": "ollama", "kind": "modelServer", "version": "0.40.22",
          "images": [{ "target": "x86_64-linux-gnu",
                       "image": "docker.io/ollama/ollama@sha256:cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd",
                       "downloadSize": 2000000000, "diskSize": 4000000000 }],
          "volumes": [{ "name": "models", "path": "/root/.ollama", "holds": "models" }] }
    ]"#;

    /// The images of [`MODULES`]' `speech`, as the build leaves them for `release-manifest`.
    fn module_images() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (index, target) in TARGETS.iter().enumerate() {
            let built = json!({
                "image": format!("{OWN_REPOSITORY}@sha256:{}", format!("e{index}").repeat(32)),
                "downloadSize": 1_500_000_000 + index,
                "diskSize": 3_500_000_000_u64,
            });
            fs::write(
                dir.path().join(module_image_name("speech", target)),
                built.to_string(),
            )
            .unwrap();
        }
        dir
    }

    fn with_modules() -> ReleaseFacts {
        ReleaseFacts {
            modules: parse_modules(MODULES).unwrap(),
            ..facts()
        }
    }

    #[test]
    fn a_release_lists_its_modules_with_the_images_built_for_them() {
        let images = module_images();
        let (out, _keys, key) = made_and_signed_with(&with_modules(), Some(images.path()));
        let release = out.path().join("release");
        let manifest = fs::read(release.join(MANIFEST_FILE)).unwrap();
        let list = ModuleList::from_unsigned(&manifest).unwrap();
        let Some(Entry::Module(speech)) = list.get("speech") else {
            panic!("speech is listed");
        };
        assert_eq!(speech.images.len(), 2);
        let image = speech.image(Target::Aarch64LinuxGnu).unwrap();
        assert_eq!(
            image.image.to_string(),
            format!("{OWN_REPOSITORY}@sha256:{}", "e1".repeat(32))
        );
        assert_eq!(
            (image.download_size, image.disk_size),
            (1_500_000_001, 3_500_000_000)
        );
        assert!(!String::from_utf8(manifest).unwrap().contains("targets"));
        let verified = verify(&release, std::slice::from_ref(&key.public_key), &[]).unwrap();
        assert_eq!(verified.modules, 2);
    }

    #[test]
    fn a_module_needs_every_image_and_nothing_else() {
        let make = |module_images: Option<&Path>| {
            let (artifacts, images) = (artifacts(), images());
            let out = tempfile::tempdir().unwrap();
            write_manifest(&ManifestRequest {
                version: &Version::parse("0.3.0").unwrap(),
                artifacts: artifacts.path(),
                images: images.path(),
                module_images,
                changelog: CHANGELOG,
                out: out.path(),
                published_at: 0,
                facts: &with_modules(),
            })
            .map(|_| ())
        };
        let err = make(None).unwrap_err();
        assert!(err.contains("--module-images"), "{err}");
        let images = module_images();
        make(Some(images.path())).unwrap();
        let arm = images.path().join("speech-aarch64-linux-gnu.json");
        let built = fs::read_to_string(&arm).unwrap();
        for (wrong, why) in [
            ("{}".to_owned(), "missing field"),
            (built.replace("diskSize", "size"), "unknown field"),
            (
                built.replace(OWN_REPOSITORY, "ghcr.io/someone/else"),
                "not from the repository",
            ),
            (built.replace("3500000000", "0"), "a size is 0"),
        ] {
            fs::write(&arm, wrong).unwrap();
            let err = make(Some(images.path())).unwrap_err();
            assert!(err.contains(why), "{err}");
        }
        fs::remove_file(&arm).unwrap();
        let err = make(Some(images.path())).unwrap_err();
        assert!(err.contains("every image its modules name"), "{err}");
        fs::write(&arm, built).unwrap();
        fs::write(images.path().join("test-module-x86_64-linux-gnu.json"), "{}").unwrap();
        let err = make(Some(images.path())).unwrap_err();
        assert!(err.contains("test-module"), "{err}");
    }

    /// A module that the workflows leave out would only be missed once the owner has approved the
    /// release, when `release-manifest` asks for its image.
    #[test]
    fn the_release_workflow_builds_every_module_of_the_list() {
        let read = |path: &str| fs::read_to_string(crate::root().join(path)).unwrap();
        let images = read(".github/workflows/module-images.yml");
        let release = read(".github/workflows/release.yml");
        let entries: Vec<Value> = serde_json::from_str(&read("modules/release.json")).unwrap();
        for entry in entries.iter().filter(|entry| entry["kind"] == "service") {
            let key = entry["key"].as_str().unwrap();
            let jobs = images.matches(&format!("- key: {key}\n")).count();
            assert_eq!(jobs, 2, "module-images.yml builds and tries {key}");
            for target in entry["targets"].as_array().unwrap() {
                let target = target.as_str().unwrap();
                assert!(images.contains(&format!("target: {target}\n")), "{target}");
                let artifact = format!("name: module-{key}-{target}\n");
                assert!(release.contains(&artifact), "release.yml fetches {artifact}");
            }
        }
    }

    #[test]
    fn the_repositorys_modules_are_read_as_installs_will() {
        assert_eq!(parse_modules("[]").unwrap(), Vec::<Value>::new());
        for (from, to, why) in [
            (r#""key": "speech""#, r#""key": "Speech""#, "plain name"),
            (r#""targets": ["#, r#""images": ["#, "`targets` instead"),
            (r#""aarch64-linux-gnu""#, r#""riscv64-linux-gnu""#, "`targets`"),
            (
                r#""x86_64-linux-gnu", "aarch64-linux-gnu""#,
                "",
                "its `kind` needs",
            ),
            (
                r#""gpu": true"#,
                r#""privileged": true"#,
                "not the fields of entry format 1",
            ),
            (r#""needs": ["ollama"]"#, r#""needs": ["other"]"#, "`needs`"),
            (
                r#""format": 1, "key": "ollama""#,
                r#""format": 2, "key": "ollama""#,
                "entry format 2",
            ),
        ] {
            assert_eq!(MODULES.matches(from).count(), 1, "{from}");
            let err = parse_modules(&MODULES.replace(from, to)).unwrap_err();
            assert!(err.starts_with(source::MODULES) && err.contains(why), "{err}");
        }
        assert!(parse_modules("{}").unwrap_err().contains("not a JSON array"));
        assert!(parse_modules("[1]").unwrap_err().contains("not an object"));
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

    /// A manifest that is signed, and whose files match, but that installs don't take.
    #[test]
    fn verify_refuses_what_installs_refuse() {
        let (out, _keys, key) = made_and_signed_with(
            &ReleaseFacts {
                launcher_format: 0,
                ..facts()
            },
            None,
        );
        let err = verify(&out.path().join("release"), &[key.public_key], &[]).unwrap_err();
        assert!(
            err.contains("installs would refuse it") && err.contains("`requiresLauncher` is 0"),
            "{err}"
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
                module_images: None,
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
            module_images: None,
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
                module_images: None,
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

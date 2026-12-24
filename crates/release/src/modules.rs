//! The modules a release brings: the `modules` list of the signed release manifest (ADR-163).
//!
//! A module is a service of its own that a DM installs, such as Sourcebooks. The list says what it
//! is made of and nothing about how it is run: the module manager decides that, by rules of its own
//! that no entry can loosen. So an entry has no field for a port, a host folder, a privilege or a
//! network, and naming one makes the list invalid.
//!
//! ```json
//! {
//!   "format": 1, "key": "sourcebooks", "kind": "service", "version": "1.0.0",
//!   "images": [{ "target": "x86_64-linux-gnu", "image": "ghcr.io/…@sha256:…",
//!                "downloadSize": 4000000000, "diskSize": 9000000000 }],
//!   "volumes": [{ "name": "pdfs", "path": "/data/pdfs", "holds": "library" },
//!               { "name": "models", "path": "/models", "holds": "models" }],
//!   "download": { "volume": "models", "command": ["fetch-models"], "size": 5000000000 },
//!   "gpu": true, "needs": ["ollama"]
//! }
//! ```
//!
//! **Formats.** `format` and `key` keep their shape in every entry format, so a program can name a
//! module it is too old for ([`Entry::Newer`]) and still use the others. Format 1 is closed: a new
//! field, kind, target or image repository is a new entry format, never a change to this one,
//! because installs that are out there read format 1 as this file does.
//!
//! **A bad list never blocks an update.** [`crate::manifest::verify`] checks the list, but a release
//! whose list it refuses still verifies: Loreforge itself can then be updated, also to the release
//! that repairs the list. Only [`VerifiedManifest::modules`](crate::manifest::VerifiedManifest::modules)
//! gives out the list, so nobody comes to act on one that isn't signed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use semver::Version;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::manifest::{Sha256Digest, Target, parse_release_version};

/// The entry format this version reads.
pub const ENTRY_FORMAT: u64 = 1;
/// The most modules a release may list.
pub const MAX_MODULES: usize = 16;
/// The largest size an entry may state: 1 TiB, far beyond any module, and small enough to add up.
pub const MAX_SIZE_BYTES: u64 = 1 << 40;
/// Loreforge's own image repository: every module's image comes from it.
pub const OWN_REPOSITORY: &str = "ghcr.io/betterchipsai/loreforge";
/// The official Ollama image, for the language model server and nothing else.
pub const OLLAMA_REPOSITORY: &str = "docker.io/ollama/ollama";
/// Variables the module manager sets itself start with this, so no entry may name one.
pub const RESERVED_ENV_PREFIX: &str = "MODULE_";

/// The longest key or volume name.
const MAX_NAME_BYTES: usize = 32;
/// The longest path, variable name, variable value or command argument.
const MAX_TEXT_BYTES: usize = 256;
const MAX_VOLUMES: usize = 8;
const MAX_ENV: usize = 32;
const MAX_COMMAND: usize = 16;
/// Where Ollama keeps its models, the one path outside `/data` and `/models`.
const OLLAMA_PATH: &str = "/root/.ollama";

/// What names a module everywhere: lower-case letters, digits and `-`, starting with a letter and
/// not ending in `-`, at most 32 characters. It is safe in a container, network or project name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key(String);

impl Key {
    pub fn parse(text: &str) -> Option<Self> {
        is_name(text).then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What an entry is. A closed set in entry format 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// A module with a container of its own, from [`OWN_REPOSITORY`].
    Service,
    /// The language model server (Ollama), which modules share. It is installed and removed with
    /// the modules that need it, never by itself.
    ModelServer,
    /// A part of Loreforge itself, such as the Assistant: it has no container and installs only what
    /// it needs.
    Feature,
}

/// Whose data a volume holds, which decides when uninstalling deletes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Holds {
    /// The DM's own: books, recordings, what was made from them.
    Library,
    /// Downloads that can be fetched again.
    Models,
}

/// An image by digest: the exact bytes, whatever a tag says later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    repository: &'static str,
    digest: Sha256Digest,
}

impl ImageRef {
    /// `<repository>@sha256:<64 lower-case hex digits>`, from one of the two repositories.
    pub fn parse(text: &str) -> Option<Self> {
        let (repository, digest) = text.split_once("@sha256:")?;
        let repository = [OWN_REPOSITORY, OLLAMA_REPOSITORY]
            .into_iter()
            .find(|known| *known == repository)?;
        Some(Self {
            repository,
            digest: Sha256Digest::from_hex(digest)?,
        })
    }

    pub fn repository(&self) -> &'static str {
        self.repository
    }

    pub fn digest(&self) -> Sha256Digest {
        self.digest
    }
}

impl fmt::Display for ImageRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@sha256:{}", self.repository, self.digest)
    }
}

/// A module's image for one platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleImage {
    pub target: Target,
    pub image: ImageRef,
    /// What is downloaded: its compressed layers.
    pub download_size: u64,
    /// What it takes on the disk once unpacked.
    pub disk_size: u64,
}

/// A data folder of a module: a volume of its own at `path` in its container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub name: String,
    pub path: String,
    pub holds: Holds,
}

/// What a module downloads once, on install: `command`, run in the module's own image with internet
/// access and with this one volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download {
    /// The name of one of the module's volumes, which holds models.
    pub volume: String,
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub size: u64,
}

/// A module as entry format 1 describes it, validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    pub key: Key,
    pub kind: Kind,
    /// The module's own version, not Loreforge's.
    pub version: Version,
    /// At most one per target; empty for a [`Kind::Feature`].
    pub images: Vec<ModuleImage>,
    pub volumes: Vec<Volume>,
    /// Fixed settings for its container. Never a secret: the manifest is public.
    pub env: BTreeMap<String, String>,
    pub download: Option<Download>,
    /// It runs faster with a GPU, and gets one where the server has one.
    pub gpu: bool,
    /// The shared parts it needs: keys of listed [`Kind::ModelServer`]s.
    pub needs: Vec<Key>,
}

impl Module {
    /// Its image for `target`, if the release has one.
    pub fn image(&self, target: Target) -> Option<&ModuleImage> {
        self.images.iter().find(|image| image.target == target)
    }
}

/// One entry of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Module(Box<Module>),
    /// An entry in a format this version can't read: the module needs a newer program.
    Newer {
        key: Key,
        format: u64,
    },
}

impl Entry {
    pub fn key(&self) -> &Key {
        match self {
            Self::Module(module) => &module.key,
            Self::Newer { key, .. } => key,
        }
    }
}

/// A release's modules, validated: each key once, and every shared part a module needs is listed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleList {
    entries: Vec<Entry>,
}

impl ModuleList {
    /// The entries, in the release's order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.key().as_str() == key)
    }

    /// Reads the list of a manifest **nobody has authenticated**: for the release tooling, which
    /// checks a list before it signs it. Whoever acts on a list takes it from a
    /// [`VerifiedManifest`](crate::manifest::VerifiedManifest).
    pub fn from_unsigned(manifest: &[u8]) -> Result<Self, InvalidModules> {
        read(manifest)
    }
}

/// What is wrong with a list. No message quotes the list itself.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidModules {
    #[error("`modules` is not a list")]
    List,
    #[error("more than {MAX_MODULES} modules")]
    TooMany,
    #[error("module {index}: {problem}")]
    Module { index: usize, problem: ModuleProblem },
    #[error("two modules with one key")]
    DuplicateKey,
    #[error("two language model servers")]
    TwoModelServers,
    #[error("module {index}: `needs` names something that isn't a listed language model server")]
    Needs { index: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ModuleProblem {
    #[error("no `format` and `key`")]
    Head,
    #[error("`format` is 0")]
    Format,
    #[error("`key` is not a plain name")]
    Key,
    #[error("not the fields of entry format {ENTRY_FORMAT}")]
    Fields,
    #[error("`version` is not a version like 1.2.3")]
    Version,
    #[error("an image has an unknown `target`, or two have the same one")]
    ImageTarget,
    #[error("an `image` is not from the repository for this kind, by digest")]
    Image,
    #[error("a size is 0 or larger than {MAX_SIZE_BYTES}")]
    Size,
    #[error("a volume's `name` or `path` is not allowed, or is there twice")]
    Volume,
    #[error("`env` names a variable or value that is not allowed")]
    Env,
    #[error("`download` has no such models volume, or its command is not allowed")]
    Download,
    #[error("it has something its `kind` doesn't, or lacks something its `kind` needs")]
    Kind,
}

/// Why an entry of `modules/release.json` can't be turned into one a release carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SourceProblem {
    #[error("it is not an object with a `key`")]
    Entry,
    #[error("it has `images`: a release builds them, so it has `targets` instead")]
    Images,
    #[error("`targets` is not a list of release targets")]
    Targets,
}

/// An entry as `modules/release.json` writes it, made into the one a release carries. A module
/// whose image the release builds (`"kind": "service"`) names the `targets` it is built for; they
/// are replaced by `images`, what `image` gives for the module's key and each target. Any other
/// kind names its images itself and stays as it is.
pub fn with_images<E: From<SourceProblem>>(
    entry: &Value,
    mut image: impl FnMut(&str, Target) -> Result<Value, E>,
) -> Result<Value, E> {
    let mut entry = entry.as_object().ok_or(SourceProblem::Entry)?.clone();
    if entry.get("kind") != Some(&json!("service")) {
        return Ok(Value::Object(entry));
    }
    if entry.contains_key("images") {
        return Err(SourceProblem::Images.into());
    }
    let key = entry
        .get("key")
        .and_then(Value::as_str)
        .ok_or(SourceProblem::Entry)?
        .to_owned();
    let targets: Vec<Target> = entry
        .remove("targets")
        .and_then(|targets| {
            targets
                .as_array()?
                .iter()
                .map(|target| Target::from_name(target.as_str()?))
                .collect()
        })
        .ok_or(SourceProblem::Targets)?;
    let images = targets
        .into_iter()
        .map(|target| {
            let mut image = image(&key, target)?;
            image["target"] = json!(target.name());
            Ok(image)
        })
        .collect::<Result<Vec<Value>, E>>()?;
    entry.insert("images".to_owned(), Value::Array(images));
    Ok(Value::Object(entry))
}

/// An image in the form [`with_images`] takes, for an entry whose image isn't published: it passes
/// the checks and names nothing.
pub fn made_up_image() -> Value {
    json!({
        "image": format!("{OWN_REPOSITORY}@sha256:{}", "0".repeat(64)),
        "downloadSize": 1,
        "diskSize": 1,
    })
}

/// What is wrong with a module that isn't published.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UnpublishedProblem {
    #[error("not JSON")]
    Json,
    #[error("{0}")]
    Source(#[from] SourceProblem),
    #[error("{0}")]
    Module(ModuleProblem),
    #[error("its entry format is newer than this version reads")]
    Newer,
}

/// Reads one entry of `modules/release.json` whose image isn't published, for trying a module
/// before a release lists it. Every rule of a listed module holds. Its [`Module::images`] say only
/// which targets it is for: the image itself is up to the caller.
pub fn unpublished(entry: &str) -> Result<Module, UnpublishedProblem> {
    let entry: Value = serde_json::from_str(entry).map_err(|_| UnpublishedProblem::Json)?;
    let entry = with_images(&entry, |_, _| Ok::<_, UnpublishedProblem>(made_up_image()))?;
    let raw = RawValue::from_string(entry.to_string()).map_err(|_| UnpublishedProblem::Json)?;
    match read_entry(&raw).map_err(UnpublishedProblem::Module)? {
        Entry::Module(module) => Ok(*module),
        Entry::Newer { .. } => Err(UnpublishedProblem::Newer),
    }
}

/// Only the list, each entry still as it was written. Everything else in the manifest is
/// [`crate::manifest`]'s.
#[derive(Deserialize)]
struct ListOnly<'a> {
    #[serde(borrow, default)]
    modules: Vec<&'a RawValue>,
}

/// What every entry format has.
#[derive(Deserialize)]
struct Head {
    format: u64,
    key: String,
}

/// Entry format 1, as signed. Unlike the rest of the manifest it has no room for unknown fields: a
/// field this version doesn't know could be the one that matters for running the module.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireModule {
    #[serde(rename = "format")]
    _format: u64,
    #[serde(rename = "key")]
    _key: String,
    kind: Kind,
    version: String,
    #[serde(default)]
    images: Vec<WireImage>,
    #[serde(default)]
    volumes: Vec<WireVolume>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    download: Option<WireDownload>,
    #[serde(default)]
    gpu: bool,
    #[serde(default)]
    needs: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireImage {
    target: String,
    image: String,
    download_size: u64,
    disk_size: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireVolume {
    name: String,
    path: String,
    holds: Holds,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireDownload {
    volume: String,
    command: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    size: u64,
}

/// The list of a manifest: empty when it has none, as releases up to 0.2.0.
pub(crate) fn read(manifest: &[u8]) -> Result<ModuleList, InvalidModules> {
    let list: ListOnly = serde_json::from_slice(manifest).map_err(|_| InvalidModules::List)?;
    if list.modules.len() > MAX_MODULES {
        return Err(InvalidModules::TooMany);
    }
    let mut entries = Vec::with_capacity(list.modules.len());
    let mut keys = BTreeSet::new();
    for (index, raw) in list.modules.into_iter().enumerate() {
        let entry = read_entry(raw).map_err(|problem| InvalidModules::Module { index, problem })?;
        if !keys.insert(entry.key().clone()) {
            return Err(InvalidModules::DuplicateKey);
        }
        entries.push(entry);
    }
    let list = ModuleList { entries };
    check_needs(&list)?;
    Ok(list)
}

/// Every key in `needs` is a listed language model server, or an entry this version can't read:
/// then the module needs a newer program just as that entry does.
fn check_needs(list: &ModuleList) -> Result<(), InvalidModules> {
    let servers = list
        .entries
        .iter()
        .filter(|entry| matches!(entry, Entry::Module(module) if module.kind == Kind::ModelServer));
    if servers.count() > 1 {
        return Err(InvalidModules::TwoModelServers);
    }
    for (index, entry) in list.entries.iter().enumerate() {
        let Entry::Module(module) = entry else { continue };
        for need in &module.needs {
            match list.get(need.as_str()) {
                Some(Entry::Newer { .. }) => {}
                Some(Entry::Module(needed)) if needed.kind == Kind::ModelServer => {}
                _ => return Err(InvalidModules::Needs { index }),
            }
        }
    }
    Ok(())
}

fn read_entry(raw: &RawValue) -> Result<Entry, ModuleProblem> {
    let head: Head = serde_json::from_str(raw.get()).map_err(|_| ModuleProblem::Head)?;
    let key = Key::parse(&head.key).ok_or(ModuleProblem::Key)?;
    match head.format {
        0 => Err(ModuleProblem::Format),
        ENTRY_FORMAT => {
            let wire: WireModule = serde_json::from_str(raw.get()).map_err(|_| ModuleProblem::Fields)?;
            Ok(Entry::Module(Box::new(validate(key, wire)?)))
        }
        format => Ok(Entry::Newer { key, format }),
    }
}

fn validate(key: Key, wire: WireModule) -> Result<Module, ModuleProblem> {
    let version = parse_release_version(&wire.version).ok_or(ModuleProblem::Version)?;
    let images = images(wire.kind, wire.images)?;
    let volumes = volumes(wire.kind, wire.volumes)?;
    check_env(&wire.env)?;
    let download = wire
        .download
        .map(|download| validate_download(download, &volumes))
        .transpose()?;
    let mut needs = Vec::with_capacity(wire.needs.len());
    for need in &wire.needs {
        let need = Key::parse(need).ok_or(ModuleProblem::Key)?;
        if needs.contains(&need) {
            return Err(ModuleProblem::Kind);
        }
        needs.push(need);
    }
    let module = Module {
        key,
        kind: wire.kind,
        version,
        images,
        volumes,
        env: wire.env,
        download,
        gpu: wire.gpu,
        needs,
    };
    let fits = match module.kind {
        Kind::Service => !module.images.is_empty(),
        // Its models are named by whoever needs one, so it has a place for them and no download.
        Kind::ModelServer => {
            !module.images.is_empty()
                && matches!(module.volumes.as_slice(), [volume] if volume.holds == Holds::Models)
                && module.download.is_none()
                && module.needs.is_empty()
        }
        Kind::Feature => {
            module.images.is_empty()
                && module.volumes.is_empty()
                && module.env.is_empty()
                && module.download.is_none()
                && !module.gpu
                && !module.needs.is_empty()
        }
    };
    if fits {
        Ok(module)
    } else {
        Err(ModuleProblem::Kind)
    }
}

fn images(kind: Kind, wire: Vec<WireImage>) -> Result<Vec<ModuleImage>, ModuleProblem> {
    let repository = match kind {
        Kind::ModelServer => OLLAMA_REPOSITORY,
        Kind::Service | Kind::Feature => OWN_REPOSITORY,
    };
    let mut targets = BTreeSet::new();
    let mut images = Vec::with_capacity(wire.len());
    for wire in wire {
        let target = Target::from_name(&wire.target).ok_or(ModuleProblem::ImageTarget)?;
        if !targets.insert(target) {
            return Err(ModuleProblem::ImageTarget);
        }
        let image = ImageRef::parse(&wire.image)
            .filter(|image| image.repository == repository)
            .ok_or(ModuleProblem::Image)?;
        check_size(wire.download_size)?;
        check_size(wire.disk_size)?;
        images.push(ModuleImage {
            target,
            image,
            download_size: wire.download_size,
            disk_size: wire.disk_size,
        });
    }
    Ok(images)
}

fn volumes(kind: Kind, wire: Vec<WireVolume>) -> Result<Vec<Volume>, ModuleProblem> {
    if wire.len() > MAX_VOLUMES {
        return Err(ModuleProblem::Volume);
    }
    let mut volumes: Vec<Volume> = Vec::with_capacity(wire.len());
    for wire in wire {
        let taken = volumes.iter().any(|volume| {
            volume.name == wire.name
                || is_within(&volume.path, &wire.path)
                || is_within(&wire.path, &volume.path)
        });
        if taken || !is_name(&wire.name) || !is_volume_path(kind, &wire.path) {
            return Err(ModuleProblem::Volume);
        }
        volumes.push(Volume {
            name: wire.name,
            path: wire.path,
            holds: wire.holds,
        });
    }
    Ok(volumes)
}

fn validate_download(wire: WireDownload, volumes: &[Volume]) -> Result<Download, ModuleProblem> {
    let known = volumes
        .iter()
        .any(|volume| volume.name == wire.volume && volume.holds == Holds::Models);
    let command = (1..=MAX_COMMAND).contains(&wire.command.len())
        && wire.command.iter().all(|arg| !arg.is_empty() && is_plain(arg));
    if !known || !command {
        return Err(ModuleProblem::Download);
    }
    check_env(&wire.env)?;
    check_size(wire.size)?;
    Ok(Download {
        volume: wire.volume,
        command: wire.command,
        env: wire.env,
        size: wire.size,
    })
}

fn check_size(size: u64) -> Result<(), ModuleProblem> {
    if (1..=MAX_SIZE_BYTES).contains(&size) {
        Ok(())
    } else {
        Err(ModuleProblem::Size)
    }
}

/// Variables named `LIKE_THIS`, none of them the manager's own, with plain values.
fn check_env(env: &BTreeMap<String, String>) -> Result<(), ModuleProblem> {
    let named = |name: &str| {
        name.len() <= MAX_TEXT_BYTES
            && name.starts_with(|first: char| first.is_ascii_uppercase())
            && name
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
            && !name.starts_with(RESERVED_ENV_PREFIX)
    };
    if env.len() <= MAX_ENV && env.iter().all(|(name, value)| named(name) && is_plain(value)) {
        Ok(())
    } else {
        Err(ModuleProblem::Env)
    }
}

/// Printable ASCII on one line, without `$`, which Docker Compose would read as a variable.
fn is_plain(text: &str) -> bool {
    text.len() <= MAX_TEXT_BYTES
        && text
            .bytes()
            .all(|byte| (b' '..=b'~').contains(&byte) && byte != b'$')
}

fn is_name(text: &str) -> bool {
    text.len() <= MAX_NAME_BYTES
        && text.starts_with(|first: char| first.is_ascii_lowercase())
        && !text.ends_with('-')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// A place for a module's data: `/data`, `/models` or a folder below one of them, spelled the one
/// plain way. Never a system folder, where a volume could hide or replace what the image runs.
fn is_volume_path(kind: Kind, path: &str) -> bool {
    if kind == Kind::ModelServer {
        return path == OLLAMA_PATH;
    }
    let mut segments = path.split('/');
    path.len() <= MAX_TEXT_BYTES
        && segments.next() == Some("")
        && matches!(segments.next(), Some("data" | "models"))
        && segments.all(is_name)
}

/// Whether `path` is `parent` or lies below it.
fn is_within(path: &str, parent: &str) -> bool {
    path.strip_prefix(parent)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]

    use proptest::prelude::*;

    use super::*;

    fn own(seed: u8) -> String {
        format!("{OWN_REPOSITORY}@sha256:{}", format!("{seed:02x}").repeat(32))
    }

    /// Entries for what Loreforge has today: a service, the model server it shares, and a part of
    /// Loreforge that needs only that server.
    pub(crate) fn entries() -> Value {
        json!([
            {
                "format": 1,
                "key": "sourcebooks",
                "kind": "service",
                "version": "1.0.0",
                "images": [
                    { "target": "x86_64-linux-gnu", "image": own(1), "downloadSize": 4_000_000_000_u64,
                      "diskSize": 9_000_000_000_u64 },
                    { "target": "aarch64-linux-gnu", "image": own(2), "downloadSize": 4_100_000_000_u64,
                      "diskSize": 9_100_000_000_u64 },
                ],
                "volumes": [
                    { "name": "pdfs", "path": "/data/pdfs", "holds": "library" },
                    { "name": "state", "path": "/data/state", "holds": "library" },
                    { "name": "models", "path": "/models", "holds": "models" },
                ],
                "env": { "OLLAMA_BASE_URL": "http://ollama:11434" },
                "download": {
                    "volume": "models",
                    "command": ["python", "-m", "scripts.fetch_models"],
                    "env": { "ALLOW_NETWORK": "1" },
                    "size": 5_000_000_000_u64,
                },
                "gpu": true,
                "needs": ["ollama"],
            },
            {
                "format": 1,
                "key": "assistant",
                "kind": "feature",
                "version": "1.0.0",
                "needs": ["ollama"],
            },
            {
                "format": 1,
                "key": "ollama",
                "kind": "modelServer",
                "version": "0.40.22",
                "images": [
                    { "target": "x86_64-linux-gnu",
                      "image": format!("{OLLAMA_REPOSITORY}@sha256:{}", "ab".repeat(32)),
                      "downloadSize": 2_000_000_000_u64, "diskSize": 4_000_000_000_u64 },
                ],
                "volumes": [{ "name": "models", "path": "/root/.ollama", "holds": "models" }],
                "env": { "OLLAMA_FLASH_ATTENTION": "1", "OLLAMA_KV_CACHE_TYPE": "q8_0" },
                "gpu": true,
            },
        ])
    }

    fn list(entries: &Value) -> Result<ModuleList, InvalidModules> {
        read(&serde_json::to_vec(&json!({ "version": "1.2.3", "modules": entries })).unwrap())
    }

    /// [`entries`] with `change` made to entry `index`.
    fn changed(index: usize, change: impl FnOnce(&mut Value)) -> Result<ModuleList, InvalidModules> {
        let mut entries = entries();
        change(&mut entries[index]);
        list(&entries)
    }

    fn problem(index: usize, change: impl FnOnce(&mut Value)) -> ModuleProblem {
        match changed(index, change) {
            Err(InvalidModules::Module { index: at, problem }) => {
                assert_eq!(at, index);
                problem
            }
            other => panic!("expected a problem with module {index}, got {other:?}"),
        }
    }

    const SOURCEBOOKS: usize = 0;
    const ASSISTANT: usize = 1;
    const OLLAMA: usize = 2;

    #[test]
    fn a_list_reads_every_field() {
        let list = list(&entries()).unwrap();
        let keys: Vec<&str> = list.entries().iter().map(|entry| entry.key().as_str()).collect();
        assert_eq!(keys, ["sourcebooks", "assistant", "ollama"]);
        let Some(Entry::Module(module)) = list.get("sourcebooks") else {
            panic!("sourcebooks is listed");
        };
        assert_eq!(module.kind, Kind::Service);
        assert_eq!(module.version, Version::new(1, 0, 0));
        let image = module.image(Target::Aarch64LinuxGnu).unwrap();
        assert_eq!(image.image.to_string(), own(2));
        assert_eq!(image.image.repository(), OWN_REPOSITORY);
        assert_eq!(image.image.digest().as_bytes(), &[2; 32]);
        assert_eq!(
            (image.download_size, image.disk_size),
            (4_100_000_000, 9_100_000_000)
        );
        assert_eq!(module.volumes.len(), 3);
        assert_eq!(
            module.volumes[2],
            Volume {
                name: "models".to_owned(),
                path: "/models".to_owned(),
                holds: Holds::Models
            }
        );
        assert_eq!(module.env["OLLAMA_BASE_URL"], "http://ollama:11434");
        let download = module.download.as_ref().unwrap();
        assert_eq!(download.command, ["python", "-m", "scripts.fetch_models"]);
        assert_eq!(
            (download.volume.as_str(), download.size),
            ("models", 5_000_000_000)
        );
        assert!(module.gpu);
        assert_eq!(module.needs, [Key::parse("ollama").unwrap()]);

        let Some(Entry::Module(ollama)) = list.get("ollama") else {
            panic!("ollama is listed");
        };
        assert_eq!(ollama.kind, Kind::ModelServer);
        assert_eq!(ollama.image(Target::Aarch64LinuxGnu), None);
        let Some(Entry::Module(assistant)) = list.get("assistant") else {
            panic!("assistant is listed");
        };
        assert!(assistant.images.is_empty() && !assistant.gpu);
        assert_eq!(list.get("speech"), None);
    }

    #[test]
    fn a_release_without_a_list_has_no_modules() {
        assert_eq!(read(b"{}").unwrap(), ModuleList::default());
        assert_eq!(list(&json!([])).unwrap(), ModuleList::default());
        for bad in [json!({}), json!(null), json!("sourcebooks")] {
            assert_eq!(list(&bad), Err(InvalidModules::List), "{bad}");
        }
    }

    /// A module in a later entry format is named, and the others stay usable, also one that needs
    /// it.
    #[test]
    fn a_newer_entry_is_named_and_leaves_the_others_alone() {
        let list = changed(OLLAMA, |entry| {
            *entry = json!({ "format": 2, "key": "ollama", "whatever": { "comes": ["next"] } });
        })
        .unwrap();
        assert_eq!(
            list.get("ollama"),
            Some(&Entry::Newer {
                key: Key::parse("ollama").unwrap(),
                format: 2
            })
        );
        assert!(matches!(list.get("sourcebooks"), Some(Entry::Module(_))));
    }

    #[test]
    fn every_entry_has_a_format_and_a_plain_key() {
        assert_eq!(problem(ASSISTANT, |entry| *entry = json!(1)), ModuleProblem::Head);
        assert_eq!(
            problem(ASSISTANT, |entry| *entry = json!({ "key": "assistant" })),
            ModuleProblem::Head
        );
        assert_eq!(
            problem(ASSISTANT, |entry| entry["format"] = json!(0)),
            ModuleProblem::Format
        );
        for bad in [
            "",
            "A",
            "1a",
            "-a",
            "a-",
            "a_b",
            "a b",
            "a/b",
            "../a",
            "ä",
            &"a".repeat(33),
        ] {
            assert_eq!(
                problem(ASSISTANT, |entry| entry["key"] = json!(bad)),
                ModuleProblem::Key,
                "{bad:?}"
            );
        }
        // Also in a format this version can't read: the key is shown to people.
        assert_eq!(
            problem(ASSISTANT, |entry| *entry = json!({ "format": 2, "key": "<b>" })),
            ModuleProblem::Key
        );
        assert!(Key::parse(&"a".repeat(32)).is_some() && Key::parse("speech-to-text").is_some());
    }

    /// Format 1 is closed. What isn't in it, such as anything that would loosen how a module runs,
    /// makes the list invalid instead of being passed over.
    #[test]
    fn unknown_fields_and_values_are_refused() {
        for (field, value) in [
            ("ports", json!(["80:80"])),
            ("privileged", json!(true)),
            ("networkMode", json!("host")),
            ("user", json!("root")),
            ("comment", json!("harmless")),
        ] {
            assert_eq!(
                problem(SOURCEBOOKS, |entry| entry[field] = value.clone()),
                ModuleProblem::Fields,
                "{field}"
            );
        }
        for change in [
            |entry: &mut Value| entry["kind"] = json!("plugin"),
            |entry: &mut Value| entry["volumes"][0]["holds"] = json!("secrets"),
            |entry: &mut Value| entry["volumes"][0]["hostPath"] = json!("/"),
            |entry: &mut Value| entry["images"][0]["tag"] = json!("latest"),
            |entry: &mut Value| entry["download"]["network"] = json!("host"),
            |entry: &mut Value| entry["gpu"] = json!("all"),
            |entry: &mut Value| {
                entry.as_object_mut().unwrap().remove("version");
            },
        ] {
            assert_eq!(problem(SOURCEBOOKS, change), ModuleProblem::Fields);
        }
        // Given twice.
        let twice = r#"{"modules": [{"format": 1, "key": "a", "kind": "feature", "version": "1.0.0", "needs": [], "needs": []}]}"#;
        assert!(matches!(
            read(twice.as_bytes()),
            Err(InvalidModules::Module {
                problem: ModuleProblem::Fields,
                ..
            })
        ));
        assert_eq!(
            problem(SOURCEBOOKS, |entry| entry["version"] = json!("1.0")),
            ModuleProblem::Version
        );
    }

    #[test]
    fn images_come_from_the_right_repository_by_digest() {
        let digest = "ab".repeat(32);
        for bad in [
            format!("{OWN_REPOSITORY}:latest"),
            format!("{OWN_REPOSITORY}:1.0.0@sha256:{digest}"),
            format!("{OWN_REPOSITORY}@sha256:{}", "AB".repeat(32)),
            format!("{OWN_REPOSITORY}@sha256:abc"),
            format!("{OWN_REPOSITORY}-evil@sha256:{digest}"),
            format!("ghcr.io/someone/loreforge@sha256:{digest}"),
            format!("betterchipsai/loreforge@sha256:{digest}"),
            // Ollama's image is for the model server only.
            format!("{OLLAMA_REPOSITORY}@sha256:{digest}"),
        ] {
            assert_eq!(
                problem(SOURCEBOOKS, |entry| entry["images"][0]["image"] = json!(bad)),
                ModuleProblem::Image,
                "{bad}"
            );
        }
        assert_eq!(
            problem(OLLAMA, |entry| entry["images"][0]["image"] = json!(own(3))),
            ModuleProblem::Image
        );
        for bad in ["riscv64-linux-gnu", "aarch64-linux-gnu"] {
            assert_eq!(
                problem(SOURCEBOOKS, |entry| entry["images"][0]["target"] = json!(bad)),
                ModuleProblem::ImageTarget,
                "{bad}"
            );
        }
    }

    #[test]
    fn sizes_are_stated_and_bounded() {
        for bad in [0, MAX_SIZE_BYTES + 1] {
            for change in [
                |entry: &mut Value, size: u64| entry["images"][1]["downloadSize"] = json!(size),
                |entry: &mut Value, size: u64| entry["images"][1]["diskSize"] = json!(size),
                |entry: &mut Value, size: u64| entry["download"]["size"] = json!(size),
            ] {
                assert_eq!(
                    problem(SOURCEBOOKS, |entry| change(entry, bad)),
                    ModuleProblem::Size,
                    "{bad}"
                );
            }
        }
        assert!(
            changed(SOURCEBOOKS, |entry| entry["download"]["size"] =
                json!(MAX_SIZE_BYTES))
            .is_ok()
        );
    }

    #[test]
    fn volumes_stay_in_the_data_folders() {
        for bad in [
            "",
            "/",
            "data",
            "/data/",
            "/data//a",
            "/data/../etc",
            "/data/.",
            "/data/A",
            "/database",
            "/etc",
            "/app",
            "/var/run/docker.sock",
            "/proc",
            "/tmp",
            "/root/.ollama",
            // Another volume's place, or one inside or around it.
            "/data/state",
            "/data/state/index",
            "/data",
        ] {
            assert_eq!(
                problem(SOURCEBOOKS, |entry| entry["volumes"][0]["path"] = json!(bad)),
                ModuleProblem::Volume,
                "{bad:?}"
            );
        }
        for bad in ["state", "", "../a", "A"] {
            assert_eq!(
                problem(SOURCEBOOKS, |entry| entry["volumes"][0]["name"] = json!(bad)),
                ModuleProblem::Volume,
                "{bad:?}"
            );
        }
        // A name that only starts like another path is a place of its own.
        assert!(
            changed(SOURCEBOOKS, |entry| entry["volumes"][0]["path"] =
                json!("/data/states"))
            .is_ok()
        );
        assert_eq!(
            problem(OLLAMA, |entry| entry["volumes"][0]["path"] = json!("/root")),
            ModuleProblem::Volume
        );
        let many: Vec<Value> = (0..=MAX_VOLUMES)
            .map(|n| json!({ "name": format!("v{n}"), "path": format!("/data/v{n}"), "holds": "library" }))
            .collect();
        assert_eq!(
            problem(SOURCEBOOKS, |entry| entry["volumes"] = json!(many)),
            ModuleProblem::Volume
        );
    }

    #[test]
    fn variables_and_commands_are_plain() {
        for (name, value) in [
            ("lower", "1"),
            ("1A", "1"),
            ("", "1"),
            ("A-B", "1"),
            ("A=B", "1"),
            ("MODULE_TOKEN", "guessed"),
            ("A", "${RELEASE_KEY}"),
            ("A", "two\nlines"),
            ("A", "ünï"),
        ] {
            assert_eq!(
                problem(SOURCEBOOKS, |entry| entry["env"] = json!({ name: value })),
                ModuleProblem::Env,
                "{name}={value}"
            );
            assert_eq!(
                problem(SOURCEBOOKS, |entry| entry["download"]["env"] =
                    json!({ name: value })),
                ModuleProblem::Env,
                "{name}={value}"
            );
        }
        for bad in [
            json!([]),
            json!([""]),
            json!(["sh", "-c", "echo $HOME"]),
            json!(["a\nb"]),
            json!(vec!["a"; MAX_COMMAND + 1]),
            json!(["a".repeat(MAX_TEXT_BYTES + 1)]),
        ] {
            assert_eq!(
                problem(SOURCEBOOKS, |entry| entry["download"]["command"] = bad.clone()),
                ModuleProblem::Download,
                "{bad}"
            );
        }
        // Into a volume of its own that holds models, never into the DM's library.
        for bad in ["pdfs", "elsewhere"] {
            assert_eq!(
                problem(SOURCEBOOKS, |entry| entry["download"]["volume"] = json!(bad)),
                ModuleProblem::Download,
                "{bad}"
            );
        }
    }

    #[test]
    fn each_kind_has_what_it_needs_and_nothing_else() {
        let sourcebooks = entries()[SOURCEBOOKS].clone();
        assert_eq!(
            problem(SOURCEBOOKS, |entry| entry["images"] = json!([])),
            ModuleProblem::Kind
        );
        assert_eq!(
            problem(OLLAMA, |entry| entry["images"] = json!([])),
            ModuleProblem::Kind
        );
        assert_eq!(
            problem(OLLAMA, |entry| entry["volumes"] = json!([])),
            ModuleProblem::Kind
        );
        assert_eq!(
            problem(OLLAMA, |entry| entry["volumes"][0]["holds"] = json!("library")),
            ModuleProblem::Kind
        );
        assert_eq!(
            problem(OLLAMA, |entry| entry["needs"] = json!(["ollama"])),
            ModuleProblem::Kind
        );
        assert_eq!(
            problem(ASSISTANT, |entry| entry["needs"] = json!([])),
            ModuleProblem::Kind
        );
        assert_eq!(
            problem(ASSISTANT, |entry| entry["needs"] = json!(["ollama", "ollama"])),
            ModuleProblem::Kind
        );
        assert_eq!(
            problem(ASSISTANT, |entry| entry["gpu"] = json!(true)),
            ModuleProblem::Kind
        );
        assert_eq!(
            problem(ASSISTANT, |entry| entry["images"] = sourcebooks["images"].clone()),
            ModuleProblem::Kind
        );
        assert_eq!(
            problem(ASSISTANT, |entry| entry["volumes"] =
                sourcebooks["volumes"].clone()),
            ModuleProblem::Kind
        );
    }

    #[test]
    fn the_list_is_short_and_agrees_with_itself() {
        let mut twice = entries();
        twice[ASSISTANT]["key"] = json!("sourcebooks");
        assert_eq!(list(&twice), Err(InvalidModules::DuplicateKey));

        let mut servers = entries();
        let mut second = servers[OLLAMA].clone();
        second["key"] = json!("other");
        servers.as_array_mut().unwrap().push(second);
        assert_eq!(list(&servers), Err(InvalidModules::TwoModelServers));

        for bad in ["nothing", "assistant", "sourcebooks"] {
            assert_eq!(
                changed(SOURCEBOOKS, |entry| entry["needs"] = json!([bad])),
                Err(InvalidModules::Needs { index: SOURCEBOOKS }),
                "{bad}"
            );
        }

        let many = |count: usize| -> Value {
            (0..count)
                .map(|n| json!({ "format": 2, "key": format!("m{n}") }))
                .collect()
        };
        assert!(list(&many(MAX_MODULES)).is_ok());
        assert_eq!(list(&many(MAX_MODULES + 1)), Err(InvalidModules::TooMany));
    }

    #[test]
    fn a_module_that_is_not_published_follows_the_same_rules() {
        let source = json!({
            "format": 1, "key": "speech", "kind": "service", "version": "0.1.0",
            "targets": ["x86_64-linux-gnu"],
            "volumes": [{ "name": "recordings", "path": "/data/recordings", "holds": "library" }],
        });
        let module = unpublished(&source.to_string()).unwrap();
        assert_eq!(module.key.as_str(), "speech");
        assert!(module.image(Target::X86_64LinuxGnu).is_some());
        assert!(module.image(Target::Aarch64LinuxGnu).is_none());
        let refused = |field: &str, value: Value| {
            let mut entry = source.clone();
            entry[field] = value;
            unpublished(&entry.to_string()).unwrap_err()
        };
        assert_eq!(
            refused("privileged", json!(true)),
            UnpublishedProblem::Module(ModuleProblem::Fields)
        );
        assert_eq!(
            refused("images", json!([])),
            UnpublishedProblem::Source(SourceProblem::Images)
        );
        assert_eq!(
            refused("targets", json!(["riscv64"])),
            UnpublishedProblem::Source(SourceProblem::Targets)
        );
        assert_eq!(
            refused("targets", json!([])),
            UnpublishedProblem::Module(ModuleProblem::Kind)
        );
        assert_eq!(refused("format", json!(2)), UnpublishedProblem::Newer);
        assert_eq!(unpublished("[]"), Err(SourceProblem::Entry.into()));
        assert_eq!(unpublished("{"), Err(UnpublishedProblem::Json));
    }

    /// Any JSON value, a few levels deep.
    fn any_json() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            any::<u64>().prop_map(Value::from),
            "[ -~]{0,12}".prop_map(Value::from),
        ];
        leaf.prop_recursive(3, 16, 4, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
                prop::collection::btree_map("[a-zA-Z]{1,8}", inner, 0..4)
                    .prop_map(|map| Value::Object(map.into_iter().collect())),
            ]
        })
    }

    proptest! {
        /// Whatever replaces a field of an entry, reading the list ends in a list or a refusal, and
        /// an accepted service still has only images by digest from Loreforge's own repository and
        /// volumes in the data folders.
        #[test]
        fn a_replaced_field_never_gets_past_the_rules(
            index in 0_usize..3,
            field in prop::sample::select(vec![
                "format", "key", "kind", "version", "images", "volumes", "env", "download", "gpu", "needs",
            ]),
            value in any_json(),
        ) {
            let mut entries = entries();
            entries[index][field] = value;
            if let Ok(list) = list(&entries) {
                for entry in list.entries() {
                    let Entry::Module(module) = entry else { continue };
                    if module.kind != Kind::Service {
                        continue;
                    }
                    prop_assert!(!module.images.is_empty());
                    for image in &module.images {
                        prop_assert_eq!(image.image.repository(), OWN_REPOSITORY);
                    }
                    for volume in &module.volumes {
                        prop_assert!(volume.path.starts_with("/data") || volume.path.starts_with("/models"));
                    }
                }
            }
        }
    }
}

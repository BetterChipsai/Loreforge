//! `DATA_DIR/updates`: where installed updates live, how they are named, and how one is checked
//! before the launcher starts it (ADR-141).
//!
//! ```text
//! updates/launch.json                the launcher's state, format 1 (frozen: [`super::launch_state`])
//! updates/status.json                the server's own: last check, running job, last result
//! updates/<version>/                 an installed release (frozen):
//!     loreforge                        the binary
//!     release.json                     its signed release manifest
//!     release.json.minisig             the manifest's signature
//!     rollback.db                      while it is on trial: the database as the version before left it
//! updates/.staging-<version>-<rand>/ a download being checked and tested
//! updates/.preflight-<rand>/         a scratch copy of the database for the preflight
//! updates/.failed-<version>/         a release that was rolled back
//! updates/.<name>.<rand>.tmp         a state file being written
//! ```
//!
//! - **Names.** A release's directory is named by its version, a stable SemVer `x.y.z` written the
//!   one canonical way ([`ReleaseVersion`]), so a name read back always means the same version and a
//!   version never makes a path like `../x`. Everything else the updater makes starts with a dot,
//!   so it is never taken for a release.
//! - **No symbolic links.** `updates/` itself, a release's directory and every file in it are looked
//!   at with `symlink_metadata` and refused when they are links: nothing the launcher reads, runs,
//!   renames or removes is reached through one. `DATA_DIR` itself is the operator's choice.
//! - **State files** are written atomically ([`write_atomic`]): a temporary file in the same
//!   directory, synced, renamed over the old one, and the directory synced (on unix).

use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use semver::Version;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use super::github::SignedRelease;
use super::keys::TrustRoots;
use super::manifest::{self, Asset, Host, Manifest, ManifestError, Variant, VerifiedManifest};
use crate::config::DATABASE_FILE;

/// The updater's directory in `DATA_DIR`.
pub const UPDATES_DIR: &str = "updates";
/// The launcher's state in [`UPDATES_DIR`].
pub const LAUNCH_FILE: &str = "launch.json";
/// The server's update status in [`UPDATES_DIR`].
pub const STATUS_FILE: &str = "status.json";
/// The binary in a release's directory.
pub const BINARY_FILE: &str = "loreforge";
/// The signed release manifest in a release's directory.
pub const RELEASE_FILE: &str = "release.json";
/// The manifest's minisign signature in a release's directory.
pub const SIGNATURE_FILE: &str = "release.json.minisig";
/// The database snapshot in the directory of a release on trial.
pub const SNAPSHOT_FILE: &str = "rollback.db";
/// How a download's directory starts: the prefix, its version, `-` and a random part.
pub const STAGING_PREFIX: &str = ".staging-";
/// How the preflight's scratch directory starts: the prefix and a random part.
pub const PREFLIGHT_PREFIX: &str = ".preflight-";
/// A rolled-back release's directory: the prefix and its version.
pub const FAILED_PREFIX: &str = ".failed-";
/// How a state file being written ends ([`write_atomic`]); its name also starts with a dot.
pub const TEMP_SUFFIX: &str = ".tmp";
/// What SQLite appends to the database file's name for its write-ahead log and shared memory, and
/// for the rollback journal it keeps while a transaction runs outside WAL mode.
pub const WAL_SUFFIX: &str = "-wal";
pub const SHM_SUFFIX: &str = "-shm";
pub const JOURNAL_SUFFIX: &str = "-journal";
/// How every SQLite database file starts.
const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
/// The length of an SQLite database file's header.
const SQLITE_HEADER_BYTES: usize = 100;

/// The version of a release: stable SemVer `x.y.z`, with no pre-release or build metadata, written
/// the one canonical way. A directory name, so only [`ReleaseVersion::parse`] and
/// [`ReleaseVersion::from_version`] make one.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReleaseVersion(Version);

impl ReleaseVersion {
    /// `text` when it is a release version written canonically (`1.2.3`, not `01.2.3`, `v1.2.3`,
    /// `1.2.3-rc.1` or `1.2.3+build`).
    pub fn parse(text: &str) -> Option<Self> {
        manifest::parse_release_version(text).map(Self)
    }

    /// `version` when it has no pre-release or build metadata.
    pub fn from_version(version: &Version) -> Option<Self> {
        (version.pre.is_empty() && version.build.is_empty()).then(|| Self(version.clone()))
    }

    pub fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self(Version::new(major, minor, patch))
    }

    pub fn as_version(&self) -> &Version {
        &self.0
    }
}

impl fmt::Display for ReleaseVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl fmt::Debug for ReleaseVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl Serialize for ReleaseVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ReleaseVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom("not a release version like 1.2.3"))
    }
}

/// What a name in [`UPDATES_DIR`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    LaunchFile,
    StatusFile,
    /// A release's directory.
    Installed(ReleaseVersion),
    /// A download being checked and tested.
    Staging(ReleaseVersion),
    /// The preflight's scratch directory.
    Preflight,
    /// A rolled-back release.
    Failed(ReleaseVersion),
    /// A state file being written, or left behind by a crash.
    Temp,
    /// Anything else: never touched.
    Unknown,
}

impl Entry {
    pub fn classify(name: &OsStr) -> Self {
        let Some(name) = name.to_str() else {
            return Self::Unknown;
        };
        if name == LAUNCH_FILE {
            return Self::LaunchFile;
        }
        if name == STATUS_FILE {
            return Self::StatusFile;
        }
        if let Some(version) = ReleaseVersion::parse(name) {
            return Self::Installed(version);
        }
        if let Some(rest) = name.strip_prefix(STAGING_PREFIX) {
            return match rest.split_once('-') {
                Some((version, random)) if is_random(random) => {
                    ReleaseVersion::parse(version).map_or(Self::Unknown, Self::Staging)
                }
                _ => Self::Unknown,
            };
        }
        if let Some(random) = name.strip_prefix(PREFLIGHT_PREFIX) {
            return if is_random(random) {
                Self::Preflight
            } else {
                Self::Unknown
            };
        }
        if let Some(version) = name.strip_prefix(FAILED_PREFIX) {
            return ReleaseVersion::parse(version).map_or(Self::Unknown, Self::Failed);
        }
        if name.starts_with('.') && name.len() > 1 + TEMP_SUFFIX.len() && name.ends_with(TEMP_SUFFIX) {
            return Self::Temp;
        }
        Self::Unknown
    }
}

/// The random part of a dot-name: ASCII letters and digits, as `tempfile` makes them.
fn is_random(text: &str) -> bool {
    !text.is_empty() && text.len() <= 64 && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// The start of a download's directory name, which `tempfile` completes with a random part.
pub fn staging_prefix(version: &ReleaseVersion) -> String {
    format!("{STAGING_PREFIX}{version}-")
}

/// The name a rolled-back release's directory is set aside as.
pub fn failed_name(version: &ReleaseVersion) -> String {
    format!("{FAILED_PREFIX}{version}")
}

/// The paths of one data directory's update files.
#[derive(Debug, Clone)]
pub struct Layout {
    data_dir: PathBuf,
}

impl Layout {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn updates(&self) -> PathBuf {
        self.data_dir.join(UPDATES_DIR)
    }

    pub fn launch_file(&self) -> PathBuf {
        self.updates().join(LAUNCH_FILE)
    }

    pub fn status_file(&self) -> PathBuf {
        self.updates().join(STATUS_FILE)
    }

    pub fn version_dir(&self, version: &ReleaseVersion) -> PathBuf {
        self.updates().join(version.to_string())
    }

    pub fn binary(&self, version: &ReleaseVersion) -> PathBuf {
        self.version_dir(version).join(BINARY_FILE)
    }

    pub fn release(&self, version: &ReleaseVersion) -> PathBuf {
        self.version_dir(version).join(RELEASE_FILE)
    }

    pub fn signature(&self, version: &ReleaseVersion) -> PathBuf {
        self.version_dir(version).join(SIGNATURE_FILE)
    }

    pub fn snapshot(&self, version: &ReleaseVersion) -> PathBuf {
        self.version_dir(version).join(SNAPSHOT_FILE)
    }

    pub fn failed_dir(&self, version: &ReleaseVersion) -> PathBuf {
        self.updates().join(failed_name(version))
    }

    /// `DATA_DIR/loreforge.db`.
    pub fn database(&self) -> PathBuf {
        self.data_dir.join(DATABASE_FILE)
    }

    /// `DATA_DIR/loreforge.db-wal`, the database's write-ahead log (the database runs in WAL mode).
    pub fn database_wal(&self) -> PathBuf {
        self.data_dir.join(format!("{DATABASE_FILE}{WAL_SUFFIX}"))
    }

    /// `DATA_DIR/loreforge.db-shm`, the write-ahead log's shared memory.
    pub fn database_shm(&self) -> PathBuf {
        self.data_dir.join(format!("{DATABASE_FILE}{SHM_SUFFIX}"))
    }

    /// `DATA_DIR/loreforge.db-journal`, a rollback journal: only a version that ran the database
    /// outside WAL mode leaves one.
    pub fn database_journal(&self) -> PathBuf {
        self.data_dir.join(format!("{DATABASE_FILE}{JOURNAL_SUFFIX}"))
    }

    /// `DATA_DIR/.loreforge.db.restoring`: a snapshot copied beside the database, when a rollback
    /// can't rename it there across file systems.
    pub fn database_restoring(&self) -> PathBuf {
        self.data_dir.join(format!(".{DATABASE_FILE}.restoring"))
    }
}

/// What a version-named entry of [`UPDATES_DIR`] is, without following links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Directory,
    Symlink,
    Other,
}

/// A version-named entry of [`UPDATES_DIR`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub version: ReleaseVersion,
    pub kind: Kind,
    /// Its [`SNAPSHOT_FILE`], when it is a directory.
    pub snapshot: Snapshot,
}

/// What a release's directory holds as its [`SNAPSHOT_FILE`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Snapshot {
    /// No regular file of that name.
    Absent,
    /// A whole SQLite database, as far as its header and length tell ([`snapshot_problem`]).
    Sound,
    /// A regular file that is no whole SQLite database: renamed over `loreforge.db`, it would
    /// replace the database with one SQLite can't read, or with part of one. Says why.
    Broken(String),
}

impl Snapshot {
    /// There is a snapshot file, sound or not.
    pub fn is_present(&self) -> bool {
        !matches!(self, Self::Absent)
    }
}

/// What [`SNAPSHOT_FILE`] at `path` is. Reads at most its header.
pub fn check_snapshot(path: &Path) -> io::Result<Snapshot> {
    let file = match open_regular(path) {
        Ok(file) => file,
        Err(OpenProblem::Missing | OpenProblem::NotAFile) => return Ok(Snapshot::Absent),
        Err(OpenProblem::Io(err)) => return Err(err),
    };
    let length = file.metadata()?.len();
    let mut header = Vec::with_capacity(SQLITE_HEADER_BYTES);
    file.take(SQLITE_HEADER_BYTES as u64).read_to_end(&mut header)?;
    Ok(snapshot_problem(&header, length).map_or(Snapshot::Sound, Snapshot::Broken))
}

/// Why a file of `length` bytes that starts with `header` is no whole SQLite database, if it isn't
/// one: the magic string, a page size that is a power of two from 512 to 65536, a page count the
/// header vouches for (its change counter equals its version-valid-for number) and that isn't 0,
/// and at least that many pages in the file. A snapshot is a fresh `VACUUM INTO`, so all of these
/// hold for one that was written completely.
pub fn snapshot_problem(header: &[u8], length: u64) -> Option<String> {
    let u32_at = |at: usize| u32::from_be_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]]);
    if header.len() < SQLITE_HEADER_BYTES || header[..SQLITE_MAGIC.len()] != SQLITE_MAGIC[..] {
        return Some("it is not an SQLite database".to_owned());
    }
    let page_size = match u16::from_be_bytes([header[16], header[17]]) {
        1 => 65_536,
        size => u64::from(size),
    };
    if !page_size.is_power_of_two() || !(512..=65_536).contains(&page_size) {
        return Some("its header has no valid page size".to_owned());
    }
    let pages = u64::from(u32_at(28));
    if u32_at(24) != u32_at(92) || pages == 0 {
        return Some("its header doesn't say how many pages it has".to_owned());
    }
    let expected = pages * page_size;
    if length < expected {
        return Some(format!(
            "it has {length} bytes, fewer than the {expected} its header counts"
        ));
    }
    None
}

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error("it is not a directory (a symbolic link or a file)")]
    NotADirectory,
    #[error("it can't be read: {0}")]
    Io(#[from] io::Error),
}

/// The version-named entries of [`UPDATES_DIR`], oldest first, or `None` when there is no such
/// directory. A link or file in its place is [`ScanError::NotADirectory`].
pub fn scan(layout: &Layout) -> Result<Option<Vec<Found>>, ScanError> {
    let updates = layout.updates();
    match fs::symlink_metadata(&updates) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
        Ok(meta) if !meta.file_type().is_dir() => return Err(ScanError::NotADirectory),
        Ok(_) => {}
    }
    let mut found = Vec::new();
    for entry in fs::read_dir(&updates)? {
        let entry = entry?;
        let Entry::Installed(version) = Entry::classify(&entry.file_name()) else {
            continue;
        };
        // `DirEntry::file_type` doesn't follow links.
        let file_type = entry.file_type()?;
        let kind = if file_type.is_symlink() {
            Kind::Symlink
        } else if file_type.is_dir() {
            Kind::Directory
        } else {
            Kind::Other
        };
        let snapshot = if kind == Kind::Directory {
            check_snapshot(&layout.snapshot(&version))?
        } else {
            Snapshot::Absent
        };
        found.push(Found {
            version,
            kind,
            snapshot,
        });
    }
    found.sort_by(|a, b| a.version.cmp(&b.version));
    Ok(Some(found))
}

/// Why an installed release can't be started.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DirProblem {
    #[error("it is not installed")]
    Missing,
    #[error("it is not a directory (a symbolic link or a file)")]
    NotADirectory,
    #[error("its {0} is missing")]
    FileMissing(&'static str),
    #[error("its {0} is not a regular file")]
    NotAFile(&'static str),
    #[error("its {file} can't be read: {error}")]
    Read { file: &'static str, error: String },
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("its release manifest is another version's")]
    OtherVersion,
    #[error("it needs launcher format {required}, and this image's launcher has format {launcher}")]
    LauncherTooOld { required: u32, launcher: u32 },
    #[error("it is built for another runtime image")]
    Runtime,
    #[error("its release has no binary for this platform and variant")]
    NoAsset,
    #[error("its binary doesn't have the size its release manifest lists")]
    BinarySize,
    #[error("its binary doesn't match the SHA-256 its release manifest lists")]
    BinaryHash,
    /// The binary is the one the manifest lists for another variant: installed under an image of
    /// that variant, which was then switched (to enable Sourcebooks, say).
    #[error(
        "its binary is the {installed} variant's, and this image is {image}: run a {image} image \
         of its version or newer, or a {installed} image again"
    )]
    OtherVariant { installed: Variant, image: Variant },
    /// Not newer than the image binary: the launcher never starts it, so it isn't checked.
    #[error("it is not newer than the image's version, so it is never started")]
    NotChecked,
}

impl DirProblem {
    /// Whether the release is known not to verify, rather than couldn't be read just now: only a
    /// read error may pass.
    pub fn is_lasting(&self) -> bool {
        !matches!(self, Self::Read { .. })
    }

    /// Whether the problem lies with the image that checked the release rather than with the
    /// release's own files: its binary is the other variant's, the image's launcher or runtime is
    /// another, it lists no binary for the image's platform and variant, or the image's keys or
    /// manifest format don't reach it. Another image starts it as it is, so nothing that runs
    /// under this one removes it.
    pub fn depends_on_image(&self) -> bool {
        matches!(
            self,
            Self::OtherVariant { .. }
                | Self::LauncherTooOld { .. }
                | Self::Runtime
                | Self::NoAsset
                | Self::Manifest(
                    ManifestError::NoReleaseKey
                        | ManifestError::UntrustedKey
                        | ManifestError::UnsupportedFormat { .. }
                )
        )
    }
}

/// Checks the release installed for `version`, as the launcher must before it starts it:
/// 1. the directory is a directory, not a link;
/// 2. `release.json` verifies with `release.json.minisig` and `roots` ([`manifest::verify`]), both
///    regular files read up to their caps;
/// 3. the manifest's version is the directory's;
/// 4. this launcher can start it: `requiresLauncher` is at most `host.launcher_format`, and its
///    runtime is `host.runtime`;
/// 5. it lists a binary for `host`'s target and variant;
/// 6. `loreforge` is a regular file of that binary's size and SHA-256, hashed while read and never
///    read past that size.
pub fn verify_installed(
    layout: &Layout,
    version: &ReleaseVersion,
    roots: &TrustRoots,
    host: &Host,
) -> Result<VerifiedManifest, DirProblem> {
    verify_release(layout, version, roots, host).map(|(verified, _)| verified)
}

/// [`verify_installed`], keeping the binary open as it was hashed: what the launcher execs, so the
/// bytes it runs are the bytes it checked ([`VerifiedBinary`]).
pub fn verify_release(
    layout: &Layout,
    version: &ReleaseVersion,
    roots: &TrustRoots,
    host: &Host,
) -> Result<(VerifiedManifest, VerifiedBinary), DirProblem> {
    verify_dir(&layout.version_dir(version), version, roots, host)
}

/// [`verify_installed`] for a release not installed yet, in `dir`: the install checks its
/// download this way before it renames it into place, so it commits only what the launcher will
/// start.
pub fn verify_staged(
    dir: &Path,
    version: &ReleaseVersion,
    roots: &TrustRoots,
    host: &Host,
) -> Result<VerifiedManifest, DirProblem> {
    verify_dir(dir, version, roots, host).map(|(verified, _)| verified)
}

fn verify_dir(
    dir: &Path,
    version: &ReleaseVersion,
    roots: &TrustRoots,
    host: &Host,
) -> Result<(VerifiedManifest, VerifiedBinary), DirProblem> {
    match fs::symlink_metadata(dir) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(DirProblem::Missing),
        Err(err) => {
            return Err(DirProblem::Read {
                file: "directory",
                error: err.to_string(),
            });
        }
        Ok(meta) if !meta.file_type().is_dir() => return Err(DirProblem::NotADirectory),
        Ok(_) => {}
    }
    let (release, signature) = signed_files(dir)?;
    let verified = manifest::verify(&release, &signature, roots)?;
    let release = verified.manifest();
    if release.version != *version.as_version() {
        return Err(DirProblem::OtherVersion);
    }
    if release.requires_launcher > host.launcher_format {
        return Err(DirProblem::LauncherTooOld {
            required: release.requires_launcher,
            launcher: host.launcher_format,
        });
    }
    if release.runtime != host.runtime {
        return Err(DirProblem::Runtime);
    }
    let asset = host
        .target
        .and_then(|target| release.asset(target, host.variant))
        .ok_or(DirProblem::NoAsset)?;
    let binary = match check_binary(&dir.join(BINARY_FILE), asset) {
        Err(problem @ (DirProblem::BinarySize | DirProblem::BinaryHash)) => {
            return Err(other_variant(dir, release, host).unwrap_or(problem));
        }
        checked => checked?,
    };
    Ok((verified, binary))
}

/// A release's signed manifest and its signature as they lie in its directory `dir`, not verified.
fn signed_files(dir: &Path) -> Result<(Vec<u8>, Vec<u8>), DirProblem> {
    let release = read_capped(
        &dir.join(RELEASE_FILE),
        RELEASE_FILE,
        manifest::MAX_MANIFEST_BYTES,
    )?;
    let signature = read_capped(
        &dir.join(SIGNATURE_FILE),
        SIGNATURE_FILE,
        manifest::MAX_SIGNATURE_BYTES,
    )?;
    Ok((release, signature))
}

/// The signed manifest of the installed release `version` and its signature, for its module list
/// (ADR-163): `None` when that version isn't installed here. Its binary isn't looked at.
pub fn signed_release(
    layout: &Layout,
    version: &ReleaseVersion,
    roots: &TrustRoots,
) -> Result<Option<SignedRelease>, DirProblem> {
    let dir = layout.version_dir(version);
    if !is_real_dir(&dir).map_err(|err| DirProblem::Read {
        file: "directory",
        error: err.to_string(),
    })? {
        return Ok(None);
    }
    let (release, signature) = signed_files(&dir)?;
    let release = SignedRelease::verify(release, signature, roots)?;
    if release.manifest().version != *version.as_version() {
        return Err(DirProblem::OtherVersion);
    }
    Ok(Some(release))
}

/// [`DirProblem::OtherVariant`] when the binary that didn't match is the one `release` lists for
/// another variant of `host`'s target: hashed once more, only when the check failed.
fn other_variant(dir: &Path, release: &Manifest, host: &Host) -> Option<DirProblem> {
    let target = host.target?;
    Variant::ALL
        .into_iter()
        .filter(|variant| *variant != host.variant)
        .find(|variant| {
            release
                .asset(target, *variant)
                .is_some_and(|asset| check_binary(&dir.join(BINARY_FILE), asset).is_ok())
        })
        .map(|installed| DirProblem::OtherVariant {
            installed,
            image: host.variant,
        })
}

/// A release's binary, open as it was verified. The launcher execs this open file, not the path,
/// once [`VerifiedBinary::unchanged`] says it is still what was hashed: a file renamed over the
/// path since is never run, and one written in place shows in its times.
#[derive(Debug)]
pub struct VerifiedBinary {
    file: File,
    stamp: Stamp,
    script: bool,
}

impl VerifiedBinary {
    /// The open file.
    pub fn file(&self) -> &File {
        &self.file
    }

    /// It starts with `#!`: a script, whose interpreter opens it again by its name (only tests
    /// install scripts; a release is a binary).
    pub fn is_script(&self) -> bool {
        self.script
    }

    /// It is still the file hashed, unchanged: the same file, length, and modification and change
    /// times (a write changes the change time, which no user can set).
    pub fn unchanged(&self) -> io::Result<bool> {
        Ok(Stamp::of(&self.file.metadata()?) == self.stamp)
    }

    /// `path` names this very file (not a link), unchanged: for when the open file itself can't be
    /// executed.
    pub fn is_at(&self, path: &Path) -> io::Result<bool> {
        let named = fs::symlink_metadata(path)?;
        Ok(named.file_type().is_file() && Stamp::of(&named) == self.stamp && self.unchanged()?)
    }
}

/// What identifies a file and its last change.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    len: u64,
    #[cfg(unix)]
    file: (u64, u64),
    #[cfg(unix)]
    changed: (i64, i64, i64, i64),
    #[cfg(not(unix))]
    modified: Option<std::time::SystemTime>,
}

impl Stamp {
    fn of(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                len: meta.len(),
                file: (meta.dev(), meta.ino()),
                changed: (meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec()),
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                len: meta.len(),
                modified: meta.modified().ok(),
            }
        }
    }
}

/// The binary has exactly the asset's `binarySize` bytes and its `binarySha256`; it stays open.
fn check_binary(path: &Path, asset: &Asset) -> Result<VerifiedBinary, DirProblem> {
    let read_error = |err: io::Error| DirProblem::Read {
        file: BINARY_FILE,
        error: err.to_string(),
    };
    let mut file = open_regular(path).map_err(|problem| problem.into_dir_problem(BINARY_FILE))?;
    let meta = file.metadata().map_err(read_error)?;
    if meta.len() != asset.binary_size {
        return Err(DirProblem::BinarySize);
    }
    let stamp = Stamp::of(&meta);
    // One byte past the size is enough to see that the file grew since.
    let mut reader = (&mut file).take(asset.binary_size.saturating_add(1));
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut total: u64 = 0;
    let mut start = Vec::with_capacity(2);
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                hasher.update(&buffer[..read]);
                let wanted = 2_usize.saturating_sub(start.len()).min(read);
                start.extend_from_slice(&buffer[..wanted]);
                total += read as u64;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(read_error(err)),
        }
    }
    if total != asset.binary_size {
        return Err(DirProblem::BinarySize);
    }
    let digest: [u8; 32] = hasher.finalize().into();
    if digest != *asset.binary_sha256.as_bytes() {
        return Err(DirProblem::BinaryHash);
    }
    Ok(VerifiedBinary {
        file,
        stamp,
        script: start == b"#!",
    })
}

/// Why [`open_regular`] didn't open a file.
#[derive(Debug)]
pub(crate) enum OpenProblem {
    Missing,
    /// A link, a directory or anything else that isn't a regular file.
    NotAFile,
    Io(io::Error),
}

impl OpenProblem {
    fn into_dir_problem(self, file: &'static str) -> DirProblem {
        match self {
            Self::Missing => DirProblem::FileMissing(file),
            Self::NotAFile => DirProblem::NotAFile(file),
            Self::Io(err) => DirProblem::Read {
                file,
                error: err.to_string(),
            },
        }
    }
}

/// Opens `path` for reading when it is a regular file and not a link. On unix the opened file must
/// also be the one looked at, so a link swapped in between isn't followed either.
pub(crate) fn open_regular(path: &Path) -> Result<File, OpenProblem> {
    let looked = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(OpenProblem::Missing),
        Err(err) => return Err(OpenProblem::Io(err)),
    };
    if !looked.file_type().is_file() {
        return Err(OpenProblem::NotAFile);
    }
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(OpenProblem::Missing),
        Err(err) => return Err(OpenProblem::Io(err)),
    };
    let opened = file.metadata().map_err(OpenProblem::Io)?;
    if !opened.file_type().is_file() || !same_file(&looked, &opened) {
        return Err(OpenProblem::NotAFile);
    }
    Ok(file)
}

#[cfg(unix)]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(_: &fs::Metadata, _: &fs::Metadata) -> bool {
    true
}

/// Reads a regular file, at most `cap + 1` bytes: one more than allowed is enough for the caller to
/// refuse it as too large.
fn read_capped(path: &Path, file: &'static str, cap: usize) -> Result<Vec<u8>, DirProblem> {
    let opened = open_regular(path).map_err(|problem| problem.into_dir_problem(file))?;
    read_up_to(opened, cap).map_err(|err| DirProblem::Read {
        file,
        error: err.to_string(),
    })
}

/// At most `cap + 1` bytes of `file`.
pub(crate) fn read_up_to(file: File, cap: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(cap as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// True when `path` is a directory, not a link.
pub(crate) fn is_real_dir(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.file_type().is_dir()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Replaces `dir/name` with `bytes` atomically: a temporary `.<name>.<random>.tmp` in `dir` is
/// written and synced, renamed over `name`, and `dir` is synced, so after a crash the file holds
/// either the old bytes or the new ones. The temporary file is readable by the owner only.
pub fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut temp = tempfile::Builder::new()
        .prefix(&format!(".{name}."))
        .suffix(TEMP_SUFFIX)
        .tempfile_in(dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join(name)).map_err(|err| err.error)?;
    sync_dir(dir)
}

/// Makes the entries of `dir` (created, renamed or removed files) durable. Only unix can sync a
/// directory; elsewhere this does nothing (NTFS journals renames itself), and the launcher, which
/// relies on it, runs only on unix.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(dir)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::ffi::OsString;

    use serde_json::json;

    use super::*;
    use crate::update::test_support::{
        Signer, binary_for, host, install, install_manifest, release, sqlite_bytes,
    };

    fn v(text: &str) -> ReleaseVersion {
        ReleaseVersion::parse(text).unwrap()
    }

    #[test]
    fn release_versions_are_stable_semver_written_canonically() {
        for good in ["0.1.0", "1.2.3", "10.20.30", "0.0.0"] {
            let version = ReleaseVersion::parse(good).unwrap();
            assert_eq!(version.to_string(), good);
            assert_eq!(format!("{version:?}"), good);
        }
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "v1.2.3",
            "01.2.3",
            "1.02.3",
            "1.2.3-rc.1",
            "1.2.3+build",
            " 1.2.3",
            "1.2.3 ",
            "../x",
            "..",
            ".",
            "1.2.3/..",
            "99999999999999999999.0.0",
        ] {
            assert_eq!(ReleaseVersion::parse(bad), None, "{bad:?}");
        }
        assert!(v("0.10.0") > v("0.9.0"));
        assert_eq!(
            ReleaseVersion::from_version(&Version::parse("1.2.3-rc.1").unwrap()),
            None
        );
        assert_eq!(
            ReleaseVersion::from_version(&Version::parse("1.2.3").unwrap()),
            Some(v("1.2.3"))
        );
        assert_eq!(ReleaseVersion::new(1, 2, 3), v("1.2.3"));
    }

    #[test]
    fn release_versions_serialize_as_strings_and_refuse_anything_else() {
        assert_eq!(serde_json::to_value(v("1.2.3")).unwrap(), json!("1.2.3"));
        assert_eq!(
            serde_json::from_value::<ReleaseVersion>(json!("1.2.3")).unwrap(),
            v("1.2.3")
        );
        for bad in [json!("../1.2.3"), json!("1.2"), json!(1), json!(null)] {
            assert!(
                serde_json::from_value::<ReleaseVersion>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn names_in_the_updates_directory_are_classified() {
        let classify = |name: &str| Entry::classify(OsStr::new(name));
        assert_eq!(classify("launch.json"), Entry::LaunchFile);
        assert_eq!(classify("status.json"), Entry::StatusFile);
        assert_eq!(classify("1.2.3"), Entry::Installed(v("1.2.3")));
        assert_eq!(classify(".staging-1.2.3-Ab3xYz"), Entry::Staging(v("1.2.3")));
        assert_eq!(classify(".preflight-Ab3xYz"), Entry::Preflight);
        assert_eq!(classify(".failed-1.2.3"), Entry::Failed(v("1.2.3")));
        assert_eq!(classify(".launch.json.Ab3xYz.tmp"), Entry::Temp);
        for unknown in [
            "01.2.3",
            "1.2.3-rc.1",
            "v1.2.3",
            "loreforge",
            ".staging-1.2.3",
            ".staging-1.2.3-",
            ".staging-01.2.3-abc",
            ".staging-1.2.3-a/b",
            ".staging-1.2.3-a.b",
            ".preflight-",
            ".preflight-a-b",
            ".failed-",
            ".failed-1.2",
            ".failed-1.2.3-x",
            ".tmp",
            "x.tmp",
            "rollback.db",
        ] {
            assert_eq!(classify(unknown), Entry::Unknown, "{unknown:?}");
        }
        // The names the updater makes read back as what they are.
        let staging = format!("{}Ab3xYz", staging_prefix(&v("0.4.0")));
        assert_eq!(classify(&staging), Entry::Staging(v("0.4.0")));
        assert_eq!(classify(&failed_name(&v("0.4.0"))), Entry::Failed(v("0.4.0")));
    }

    #[cfg(unix)]
    #[test]
    fn names_that_are_not_unicode_are_unknown() {
        use std::os::unix::ffi::OsStringExt;
        let name = OsString::from_vec(vec![b'1', b'.', 0xff, b'.', b'3']);
        assert_eq!(Entry::classify(&name), Entry::Unknown);
    }

    #[test]
    fn the_layout_names_every_path() {
        let layout = Layout::new("/data");
        let version = v("0.4.0");
        let path = |p: PathBuf| p.to_string_lossy().replace('\\', "/");
        assert_eq!(path(layout.updates()), "/data/updates");
        assert_eq!(path(layout.launch_file()), "/data/updates/launch.json");
        assert_eq!(path(layout.status_file()), "/data/updates/status.json");
        assert_eq!(path(layout.version_dir(&version)), "/data/updates/0.4.0");
        assert_eq!(path(layout.binary(&version)), "/data/updates/0.4.0/loreforge");
        assert_eq!(path(layout.release(&version)), "/data/updates/0.4.0/release.json");
        assert_eq!(
            path(layout.signature(&version)),
            "/data/updates/0.4.0/release.json.minisig"
        );
        assert_eq!(path(layout.snapshot(&version)), "/data/updates/0.4.0/rollback.db");
        assert_eq!(path(layout.failed_dir(&version)), "/data/updates/.failed-0.4.0");
        assert_eq!(path(layout.database()), "/data/loreforge.db");
        assert_eq!(path(layout.database_wal()), "/data/loreforge.db-wal");
        assert_eq!(path(layout.database_shm()), "/data/loreforge.db-shm");
        assert_eq!(path(layout.database_journal()), "/data/loreforge.db-journal");
        assert_eq!(layout.data_dir(), Path::new("/data"));
    }

    #[test]
    fn writing_atomically_replaces_the_file_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        write_atomic(dir.path(), "launch.json", b"one").unwrap();
        write_atomic(dir.path(), "launch.json", b"two").unwrap();
        assert_eq!(fs::read(dir.path().join("launch.json")).unwrap(), b"two");
        let names: Vec<OsString> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [OsString::from("launch.json")]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join("launch.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "only the owner may read it");
        }
        sync_dir(dir.path()).unwrap();
    }

    #[test]
    fn a_missing_updates_directory_scans_as_none_and_versions_come_oldest_first() {
        let data = tempfile::tempdir().unwrap();
        let layout = Layout::new(data.path());
        assert!(scan(&layout).unwrap().is_none());

        fs::create_dir(layout.updates()).unwrap();
        for name in ["0.10.0", "0.9.0", ".failed-0.8.0", ".staging-0.11.0-abc", "junk"] {
            fs::create_dir(layout.updates().join(name)).unwrap();
        }
        fs::write(layout.updates().join("0.12.0"), b"a file").unwrap();
        fs::write(layout.snapshot(&v("0.9.0")), sqlite_bytes("snapshot")).unwrap();
        // A directory where the snapshot should be is no snapshot.
        fs::create_dir(layout.snapshot(&v("0.10.0"))).unwrap();
        fs::create_dir(layout.updates().join("0.11.0")).unwrap();
        fs::write(layout.snapshot(&v("0.11.0")), b"").unwrap();
        let found = scan(&layout).unwrap().unwrap();
        assert_eq!(
            found,
            [
                Found {
                    version: v("0.9.0"),
                    kind: Kind::Directory,
                    snapshot: Snapshot::Sound
                },
                Found {
                    version: v("0.10.0"),
                    kind: Kind::Directory,
                    snapshot: Snapshot::Absent
                },
                Found {
                    version: v("0.11.0"),
                    kind: Kind::Directory,
                    snapshot: Snapshot::Broken("it is not an SQLite database".to_owned())
                },
                Found {
                    version: v("0.12.0"),
                    kind: Kind::Other,
                    snapshot: Snapshot::Absent
                },
            ]
        );
    }

    #[test]
    fn a_snapshot_is_sound_only_as_a_whole_sqlite_database() {
        let sound = sqlite_bytes("the database before 0.4.0");
        assert_eq!(snapshot_problem(&sound[..100], sound.len() as u64), None);
        // Longer is fine: SQLite reads only the pages its header counts.
        assert_eq!(snapshot_problem(&sound[..100], sound.len() as u64 + 512), None);

        let problem = |header: &[u8], length: usize| snapshot_problem(header, length as u64).unwrap();
        assert_eq!(problem(&[], 0), "it is not an SQLite database");
        assert_eq!(problem(&sound[..99], 99), "it is not an SQLite database");
        assert_eq!(problem(&[0; 100], 512), "it is not an SQLite database");
        assert_eq!(
            problem(&sound[..100], sound.len() - 1),
            format!(
                "it has {} bytes, fewer than the {} its header counts",
                sound.len() - 1,
                sound.len()
            )
        );
        assert_eq!(
            problem(&sound[..100], 100),
            format!(
                "it has 100 bytes, fewer than the {} its header counts",
                sound.len()
            )
        );
        let with = |at: usize, bytes: &[u8]| {
            let mut header = sound[..100].to_vec();
            header[at..at + bytes.len()].copy_from_slice(bytes);
            header
        };
        for size in [0_u16, 256, 1000, 768] {
            assert_eq!(
                problem(&with(16, &size.to_be_bytes()), 1 << 20),
                "its header has no valid page size",
                "{size}"
            );
        }
        // 1 stands for 65536.
        let big = with(16, &1_u16.to_be_bytes());
        assert_eq!(snapshot_problem(&big, 65_536), None);
        assert_eq!(
            problem(&with(92, &7_u32.to_be_bytes()), 1 << 20),
            "its header doesn't say how many pages it has"
        );
        assert_eq!(
            problem(&with(28, &0_u32.to_be_bytes()), 1 << 20),
            "its header doesn't say how many pages it has"
        );

        // As read from a file: only a regular file counts, and only its header is read.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SNAPSHOT_FILE);
        assert_eq!(check_snapshot(&path).unwrap(), Snapshot::Absent);
        fs::write(&path, &sound).unwrap();
        assert_eq!(check_snapshot(&path).unwrap(), Snapshot::Sound);
        fs::write(&path, &sound[..sound.len() / 2]).unwrap();
        assert!(matches!(check_snapshot(&path).unwrap(), Snapshot::Broken(_)));
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert_eq!(check_snapshot(&path).unwrap(), Snapshot::Absent);
    }

    #[test]
    fn an_updates_file_is_not_a_directory() {
        let data = tempfile::tempdir().unwrap();
        let layout = Layout::new(data.path());
        fs::write(layout.updates(), b"").unwrap();
        assert!(matches!(scan(&layout), Err(ScanError::NotADirectory)));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_refused_at_every_level() {
        use std::os::unix::fs::symlink;

        let signer = Signer::new();
        let image = host("0.1.0");
        let elsewhere = tempfile::tempdir().unwrap();

        // `updates` itself.
        let data = tempfile::tempdir().unwrap();
        let layout = Layout::new(data.path());
        symlink(elsewhere.path(), layout.updates()).unwrap();
        assert!(matches!(scan(&layout), Err(ScanError::NotADirectory)));

        // A release's directory.
        let data = tempfile::tempdir().unwrap();
        let layout = Layout::new(data.path());
        let real = Layout::new(elsewhere.path());
        fs::create_dir(real.updates()).unwrap();
        install(&real, &signer, "0.4.0", b"binary");
        fs::write(real.snapshot(&v("0.4.0")), b"snapshot").unwrap();
        fs::create_dir(layout.updates()).unwrap();
        symlink(real.version_dir(&v("0.4.0")), layout.version_dir(&v("0.4.0"))).unwrap();
        assert_eq!(
            scan(&layout).unwrap().unwrap(),
            [Found {
                version: v("0.4.0"),
                kind: Kind::Symlink,
                snapshot: Snapshot::Absent
            }]
        );
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image),
            Err(DirProblem::NotADirectory)
        );
        // The real one verifies.
        verify_installed(&real, &v("0.4.0"), &signer.roots(), &image).unwrap();

        // Each file in it, and the snapshot.
        for file in [BINARY_FILE, RELEASE_FILE, SIGNATURE_FILE, SNAPSHOT_FILE] {
            let data = tempfile::tempdir().unwrap();
            let layout = Layout::new(data.path());
            fs::create_dir(layout.updates()).unwrap();
            install(&layout, &signer, "0.4.0", b"binary");
            fs::write(layout.snapshot(&v("0.4.0")), sqlite_bytes("snapshot")).unwrap();
            let path = layout.version_dir(&v("0.4.0")).join(file);
            let target = elsewhere.path().join(format!("target-{file}"));
            fs::rename(&path, &target).unwrap();
            symlink(&target, &path).unwrap();
            let found = scan(&layout).unwrap().unwrap();
            assert_eq!(found[0].snapshot.is_present(), file != SNAPSHOT_FILE, "{file}");
            let result = verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image);
            if file == SNAPSHOT_FILE {
                result.unwrap();
            } else {
                assert_eq!(result, Err(DirProblem::NotAFile(file)), "{file}");
            }
        }
    }

    /// A data directory with `updates/` and the release `version` installed.
    fn installed(signer: &Signer, version: &str, binary: &[u8]) -> (tempfile::TempDir, Layout) {
        let data = tempfile::tempdir().unwrap();
        let layout = Layout::new(data.path());
        fs::create_dir(layout.updates()).unwrap();
        install(&layout, signer, version, binary);
        (data, layout)
    }

    #[test]
    fn an_installed_release_verifies() {
        let signer = Signer::new();
        let (_data, layout) = installed(&signer, "0.4.0", b"the new binary");
        let verified = verify_installed(&layout, &v("0.4.0"), &signer.roots(), &host("0.1.0")).unwrap();
        assert_eq!(verified.manifest().version, Version::new(0, 4, 0));
    }

    #[test]
    fn the_verified_binary_stays_open_and_tells_when_it_changed() {
        let signer = Signer::new();
        let (_data, layout) = installed(&signer, "0.4.0", b"the new binary");
        let path = layout.binary(&v("0.4.0"));
        let verify = || {
            verify_release(&layout, &v("0.4.0"), &signer.roots(), &host("0.1.0"))
                .unwrap()
                .1
        };

        let binary = verify();
        assert!(!binary.is_script());
        assert!(binary.unchanged().unwrap());
        assert!(binary.is_at(&path).unwrap());
        // Another file renamed over the path: the open file is still the one verified.
        let other = layout.version_dir(&v("0.4.0")).join("other");
        fs::write(&other, b"the old binary").unwrap();
        fs::rename(&other, &path).unwrap();
        assert!(!binary.is_at(&path).unwrap());
        let mut opened = String::new();
        let mut file = binary.file();
        std::io::Seek::rewind(&mut file).unwrap();
        file.read_to_string(&mut opened).unwrap();
        assert_eq!(opened, "the new binary");

        // Written in place after it was verified.
        let (_data, layout) = installed(&signer, "0.4.0", b"the new binary");
        let binary = verify_release(&layout, &v("0.4.0"), &signer.roots(), &host("0.1.0"))
            .unwrap()
            .1;
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::OpenOptions::new()
            .write(true)
            .open(layout.binary(&v("0.4.0")))
            .unwrap()
            .write_all(b"THE")
            .unwrap();
        assert!(!binary.unchanged().unwrap());

        let (_data, layout) = installed(&signer, "0.4.0", b"#!/bin/sh\nexit 0\n");
        let binary = verify_release(&layout, &v("0.4.0"), &signer.roots(), &host("0.1.0"))
            .unwrap()
            .1;
        assert!(binary.is_script());
    }

    #[test]
    fn a_missing_directory_or_file_does_not_verify() {
        let signer = Signer::new();
        let image = host("0.1.0");
        let (_data, layout) = installed(&signer, "0.4.0", b"binary");
        assert_eq!(
            verify_installed(&layout, &v("0.5.0"), &signer.roots(), &image),
            Err(DirProblem::Missing)
        );
        for file in [BINARY_FILE, RELEASE_FILE, SIGNATURE_FILE] {
            let (_data, layout) = installed(&signer, "0.4.0", b"binary");
            fs::remove_file(layout.version_dir(&v("0.4.0")).join(file)).unwrap();
            assert_eq!(
                verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image),
                Err(DirProblem::FileMissing(file)),
                "{file}"
            );
        }
        let (_data, layout) = installed(&signer, "0.4.0", b"binary");
        fs::remove_file(layout.binary(&v("0.4.0"))).unwrap();
        fs::create_dir(layout.binary(&v("0.4.0"))).unwrap();
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image),
            Err(DirProblem::NotAFile(BINARY_FILE))
        );
    }

    #[test]
    fn a_release_signed_by_another_key_or_with_no_key_does_not_verify() {
        let (signer, stranger) = (Signer::new(), Signer::new());
        let image = host("0.1.0");
        let (_data, layout) = installed(&stranger, "0.4.0", b"binary");
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image),
            Err(DirProblem::Manifest(ManifestError::UntrustedKey))
        );
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &TrustRoots::new([], []), &image),
            Err(DirProblem::Manifest(ManifestError::NoReleaseKey))
        );
        // A changed manifest.
        let (_data, layout) = installed(&signer, "0.4.0", b"binary");
        let path = layout.release(&v("0.4.0"));
        let changed = fs::read_to_string(&path).unwrap().replace("Notes", "notes");
        fs::write(&path, changed).unwrap();
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image),
            Err(DirProblem::Manifest(ManifestError::BadSignature))
        );
        // An oversized manifest is refused by its cap, after reading only one byte past it.
        let (_data, layout) = installed(&signer, "0.4.0", b"binary");
        fs::write(
            layout.release(&v("0.4.0")),
            vec![b' '; manifest::MAX_MANIFEST_BYTES * 4],
        )
        .unwrap();
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image),
            Err(DirProblem::Manifest(ManifestError::ManifestTooLarge))
        );
    }

    #[test]
    fn a_release_of_another_version_does_not_verify_in_this_directory() {
        let signer = Signer::new();
        let (_data, layout) = installed(&signer, "0.4.0", b"binary");
        fs::rename(layout.version_dir(&v("0.4.0")), layout.version_dir(&v("0.5.0"))).unwrap();
        assert_eq!(
            verify_installed(&layout, &v("0.5.0"), &signer.roots(), &host("0.1.0")),
            Err(DirProblem::OtherVersion)
        );
    }

    #[test]
    fn a_release_this_launcher_cannot_start_does_not_verify() {
        let signer = Signer::new();
        let image = host("0.1.0");
        let binary = b"binary";

        let mut needs_newer = release("0.4.0", binary);
        needs_newer["requiresLauncher"] = json!(2);
        let (_data, layout) = installed(&signer, "0.3.0", binary);
        install_manifest(&layout, &signer, "0.4.0", &needs_newer, binary);
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image),
            Err(DirProblem::LauncherTooOld {
                required: 2,
                launcher: 1
            })
        );

        let mut other_runtime = release("0.4.0", binary);
        other_runtime["runtime"] = json!("debian-forky");
        install_manifest(&layout, &signer, "0.4.0", &other_runtime, binary);
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image),
            Err(DirProblem::Runtime)
        );

        // No asset for this host: another target, the other variant, or no release target at all.
        install_manifest(&layout, &signer, "0.4.0", &release("0.4.0", binary), binary);
        verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image).unwrap();
        let mut elsewhere = image.clone();
        elsewhere.target = None;
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &elsewhere),
            Err(DirProblem::NoAsset)
        );
        let mut rag = image.clone();
        rag.variant = manifest::Variant::Rag;
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &rag),
            Err(DirProblem::NoAsset)
        );
    }

    #[test]
    fn a_binary_of_another_size_or_hash_does_not_verify() {
        let signer = Signer::new();
        let image = host("0.1.0");
        let binary = b"the new binary";
        let (_data, layout) = installed(&signer, "0.4.0", binary);
        let path = layout.binary(&v("0.4.0"));

        fs::write(&path, b"the new binarY").unwrap();
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image),
            Err(DirProblem::BinaryHash)
        );
        fs::write(&path, b"the new binary!").unwrap();
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image),
            Err(DirProblem::BinarySize)
        );
        fs::write(&path, b"short").unwrap();
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image),
            Err(DirProblem::BinarySize)
        );
        fs::write(&path, binary).unwrap();
        verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image).unwrap();
        assert_eq!(binary_for(&layout, "0.4.0"), binary);
    }

    #[test]
    fn a_binary_of_the_other_variant_says_so() {
        let signer = Signer::new();
        let image = host("0.1.0");
        let (base, rag) = (&b"the base binary"[..], &b"the Sourcebooks binary"[..]);
        let mut manifest = release("0.4.0", base);
        manifest["assets"].as_array_mut().unwrap().push(json!({
            "target": "x86_64-linux-gnu",
            "variant": "rag",
            "file": "loreforge-0.4.0-x86_64-linux-gnu-rag.gz",
            "size": rag.len(),
            "sha256": "33".repeat(32),
            "binarySize": rag.len(),
            "binarySha256": crate::update::test_support::sha256_hex(rag),
        }));
        let data = tempfile::tempdir().unwrap();
        let layout = Layout::new(data.path());
        // Installed under a Sourcebooks image, started by a base one.
        install_manifest(&layout, &signer, "0.4.0", &manifest, rag);
        let problem = verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image).unwrap_err();
        assert_eq!(
            problem,
            DirProblem::OtherVariant {
                installed: Variant::Rag,
                image: Variant::Base
            }
        );
        assert_eq!(
            problem.to_string(),
            "its binary is the rag variant's, and this image is base: run a base image of its \
             version or newer, or a rag image again"
        );
        assert!(problem.is_lasting());
        // And the other way round.
        let mut rag_image = image.clone();
        rag_image.variant = Variant::Rag;
        install_manifest(&layout, &signer, "0.4.0", &manifest, base);
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &rag_image),
            Err(DirProblem::OtherVariant {
                installed: Variant::Base,
                image: Variant::Rag
            })
        );
        verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image).unwrap();
        // A binary that is neither is just that.
        fs::write(layout.binary(&v("0.4.0")), b"the base binarY").unwrap();
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &rag_image),
            Err(DirProblem::BinarySize)
        );
        assert_eq!(
            verify_installed(&layout, &v("0.4.0"), &signer.roots(), &image),
            Err(DirProblem::BinaryHash)
        );
    }

    #[test]
    fn opening_only_regular_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, b"12345").unwrap();
        let opened = open_regular(&file).unwrap();
        assert_eq!(read_up_to(opened, 3).unwrap(), b"1234");
        assert!(matches!(
            open_regular(&dir.path().join("missing")),
            Err(OpenProblem::Missing)
        ));
        assert!(matches!(open_regular(dir.path()), Err(OpenProblem::NotAFile)));
        assert!(is_real_dir(dir.path()).unwrap());
        assert!(!is_real_dir(&file).unwrap());
        assert!(!is_real_dir(&dir.path().join("missing")).unwrap());
    }
}

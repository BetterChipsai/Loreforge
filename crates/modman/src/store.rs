//! What the manager remembers (ADR-163), on a volume that only it mounts (`MODMAN_STATE_DIR`):
//!
//! - `release.json`: the last signed release file Loreforge handed over and the manager accepted,
//!   with its signature. Its list says which modules may be installed. It is verified again every
//!   time it is read, so a changed file on the volume lists nothing.
//! - `trials/<key>.json`: a module that isn't published, which whoever runs the server is trying.
//!   Only the command line writes these ([`Store::try_module`]); no request can.
//!
//! What is installed isn't here: Docker says that.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use loreforge_release::keys::TrustRoots;
use loreforge_release::manifest::{
    MAX_MANIFEST_BYTES, MAX_SIGNATURE_BYTES, ManifestError, parse_release_version, verify,
};
use loreforge_release::modules::{
    InvalidModules, Key, Kind, Module, ModuleList, UnpublishedProblem, unpublished,
};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const RELEASE_FILE: &str = "release.json";
const TRIALS_DIR: &str = "trials";
/// The most bytes of a file read back: both texts of a release, escaped as JSON strings.
const MAX_FILE_BYTES: u64 = 4 * (MAX_MANIFEST_BYTES + MAX_SIGNATURE_BYTES) as u64;

/// A signed release file, as Loreforge hands it over and as it is kept: the manifest's exact text
/// and its minisign signature.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedFile {
    pub manifest: String,
    pub signature: String,
}

/// An accepted release: the one whose modules can be installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub version: Version,
    /// Unix milliseconds.
    pub published_at: i64,
    pub modules: ModuleList,
}

/// Why a release file isn't accepted. The one accepted before stays.
#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error("{0}")]
    Signature(ManifestError),
    #[error("the release's list of modules can't be used: {0}")]
    Modules(InvalidModules),
    #[error("this release is older than {accepted}, which the manager has already accepted")]
    Older { accepted: Version },
    #[error("the release file could not be kept: {0}")]
    Storage(io::Error),
}

/// A module that isn't published, or the model server modules share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trial {
    pub module: Module,
    /// The image on this server it runs. A module's service always has one. The model server may
    /// run the published image its entry names instead, and a part of Loreforge itself has none.
    pub image: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrialFile {
    /// The entry as `modules/release.json` writes it.
    entry: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum TrialError {
    #[error("the entry can't be used: {0}")]
    Entry(#[from] UnpublishedProblem),
    #[error("{0:?} isn't the name of an image on this server, such as speech-to-text:try1")]
    Image(String),
    #[error("name the image on this server it runs, with --image")]
    NoImage,
    #[error("it is a part of Loreforge itself and runs no image")]
    NeedsNoImage,
    #[error("could not keep the module: {0}")]
    Storage(#[from] io::Error),
    #[error("{key}: {problem}")]
    InList { key: String, problem: Box<TrialError> },
    #[error("the list has no module {0}")]
    NotInList(String),
}

pub struct Store {
    dir: PathBuf,
    roots: TrustRoots,
    /// One release file is checked against the accepted one and written at a time.
    writing: Mutex<()>,
}

impl Store {
    pub fn new(dir: PathBuf, roots: TrustRoots) -> Self {
        Self {
            dir,
            roots,
            writing: Mutex::new(()),
        }
    }

    fn release_file(&self) -> PathBuf {
        self.dir.join(RELEASE_FILE)
    }

    fn trial_file(&self, key: &Key) -> PathBuf {
        self.dir.join(TRIALS_DIR).join(format!("{key}.json"))
    }

    fn stored(&self) -> Option<SignedFile> {
        read_json(&self.release_file())
    }

    /// The accepted release, verified now. `None` before the first one, and when the kept file no
    /// longer verifies: its key was revoked, or someone changed it.
    pub fn accepted(&self) -> Option<Accepted> {
        let file = self.stored()?;
        match self.check(&file) {
            Ok(accepted) => Some(accepted),
            Err(err) => {
                tracing::warn!(error = %err, "the kept release file can't be used any more");
                None
            }
        }
    }

    fn check(&self, file: &SignedFile) -> Result<Accepted, Refused> {
        let verified = verify(file.manifest.as_bytes(), file.signature.as_bytes(), &self.roots)
            .map_err(Refused::Signature)?;
        let modules = verified
            .modules()
            .map_err(|err| Refused::Modules(err.clone()))?
            .clone();
        let manifest = verified.manifest();
        Ok(Accepted {
            version: manifest.version.clone(),
            published_at: manifest.published_at,
            modules,
        })
    }

    /// Accepts `file` as the release whose modules can be installed: signed by a release key, with
    /// a list this manager can use, and not older than the one accepted last. Without that last
    /// rule, whoever takes over Loreforge could bring back a module version with a known hole.
    pub fn accept(&self, file: &SignedFile) -> Result<Accepted, Refused> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let accepted = self.check(file)?;
        if let Some((version, published_at)) = self.floor()
            && (&accepted.version, accepted.published_at) < (&version, published_at)
        {
            return Err(Refused::Older { accepted: version });
        }
        write_json(&self.release_file(), file).map_err(Refused::Storage)?;
        Ok(accepted)
    }

    /// The version and time below which a release is too old. Read from the kept file even when it
    /// no longer verifies: it did when it was kept.
    fn floor(&self) -> Option<(Version, i64)> {
        let manifest: Value = serde_json::from_str(&self.stored()?.manifest).ok()?;
        Some((
            parse_release_version(manifest["version"].as_str()?)?,
            manifest["publishedAt"].as_i64()?,
        ))
    }

    /// Forgets the accepted release, so an older one can be accepted again. For the command line
    /// only. Returns whether there was one.
    pub fn forget(&self) -> io::Result<bool> {
        remove(&self.release_file())
    }

    /// Keeps `entry` (as `modules/release.json` writes one) as the definition of its module, which
    /// runs `image`, an image on this server. It wins over a listed module with the same key. For
    /// the command line only.
    pub fn try_module(&self, entry: &str, image: Option<&str>) -> Result<Trial, TrialError> {
        let trial = trial(entry, image.map(str::to_owned))?;
        let file = TrialFile {
            entry: serde_json::from_str(entry).map_err(|_| UnpublishedProblem::Json)?,
            image: trial.image.clone(),
        };
        write_json(&self.trial_file(&trial.module.key), &file)?;
        Ok(trial)
    }

    /// [`Self::try_module`] for every module of `list`, the whole of `modules/release.json`, with the
    /// images in `images` by module. Nothing is kept unless all of it can be.
    pub fn try_list(
        &self,
        list: &[Value],
        mut images: BTreeMap<String, String>,
    ) -> Result<Vec<Trial>, TrialError> {
        let mut entries = Vec::with_capacity(list.len());
        for entry in list {
            let key = entry["key"].as_str().unwrap_or_default().to_owned();
            let (text, image) = (entry.to_string(), images.remove(&key));
            trial(&text, image.clone()).map_err(|problem| TrialError::InList {
                key,
                problem: Box::new(problem),
            })?;
            entries.push((text, image));
        }
        if let Some((key, _)) = images.pop_first() {
            return Err(TrialError::NotInList(key));
        }
        entries
            .iter()
            .map(|(text, image)| self.try_module(text, image.as_deref()))
            .collect()
    }

    /// Ends a trial. What it installed stays until it is uninstalled. Returns whether there was one.
    pub fn end_trial(&self, key: &Key) -> io::Result<bool> {
        remove(&self.trial_file(key))
    }

    /// The modules being tried, by key.
    pub fn trials(&self) -> Vec<Trial> {
        let Ok(files) = fs::read_dir(self.dir.join(TRIALS_DIR)) else {
            return Vec::new();
        };
        let mut trials: Vec<Trial> = files.filter_map(|file| read_trial(&file.ok()?.path())).collect();
        trials.sort_by(|a, b| a.module.key.cmp(&b.module.key));
        trials
    }
}

fn read_trial(path: &Path) -> Option<Trial> {
    let file: TrialFile = read_json(path)?;
    trial(&file.entry.to_string(), file.image)
        .inspect_err(
            |err| tracing::warn!(path = %path.display(), error = %err, "a module being tried can't be read any more"),
        )
        .ok()
}

fn trial(entry: &str, image: Option<String>) -> Result<Trial, TrialError> {
    let module = unpublished(entry)?;
    match (module.kind, &image) {
        (_, Some(image)) if !is_local_image(image) => Err(TrialError::Image(image.clone())),
        (Kind::Feature, Some(_)) => Err(TrialError::NeedsNoImage),
        (Kind::Service, None) => Err(TrialError::NoImage),
        _ => Ok(Trial { module, image }),
    }
}

/// `name:tag` as `docker build --tag` takes it. A digest is refused: nothing is pulled for a trial.
fn is_local_image(image: &str) -> bool {
    let Some((name, tag)) = image.rsplit_once(':') else {
        return false;
    };
    let plain = |text: &str, extra: &[u8]| {
        text.starts_with(|first: char| first.is_ascii_alphanumeric())
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
    };
    image.len() <= 200 && plain(name, b"._-/") && plain(tag, b"._-") && !name.contains("..")
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let size = fs::metadata(path).ok()?.len();
    if size > MAX_FILE_BYTES {
        tracing::warn!(path = %path.display(), size, "a kept file is too large to be one");
        return None;
    }
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes)
        .inspect_err(|err| tracing::warn!(path = %path.display(), error = %err, "a kept file can't be read"))
        .ok()
}

/// Writes through a file beside it, so a reader sees the old text or the new one.
fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let partial = path.with_extension("partial");
    let mut file = File::create(&partial)?;
    file.write_all(&serde_json::to_vec(value)?)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&partial, path)
}

fn remove(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::signer::Signer;

    fn module(key: &str, version: &str) -> Value {
        json!({
            "format": 1, "key": key, "kind": "service", "version": version,
            "images": [{
                "target": "x86_64-linux-gnu",
                "image": format!("ghcr.io/betterchipsai/loreforge@sha256:{}", "ab".repeat(32)),
                "downloadSize": 1, "diskSize": 1,
            }],
        })
    }

    fn store(signer: &Signer) -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("a directory");
        let store = Store::new(dir.path().join("state"), signer.roots());
        (dir, store)
    }

    #[test]
    fn an_accepted_release_is_kept_and_checked_again() {
        let owner = Signer::new();
        let (_dir, store) = store(&owner);
        assert_eq!(store.accepted(), None);
        let file = owner.release("1.0.0", &json!([module("speech", "1.0.0")]));
        let accepted = store.accept(&file).expect("accepted");
        assert_eq!(accepted.version, Version::new(1, 0, 0));
        assert_eq!(store.accepted(), Some(accepted));
        // The same file again is fine: Loreforge hands it over at every start.
        store.accept(&file).expect("accepted again");

        // A change on the volume makes it list nothing.
        let text = fs::read_to_string(store.release_file()).expect("kept");
        let changed = text.replace("speech", "speecj");
        assert_ne!(changed, text);
        fs::write(store.release_file(), changed).expect("written");
        assert_eq!(store.accepted(), None);
    }

    #[test]
    fn fake_and_changed_files_are_refused() {
        let owner = Signer::new();
        let (_dir, store) = store(&owner);
        let good = owner.release("1.0.0", &json!([module("speech", "1.0.0")]));
        store.accept(&good).expect("accepted");
        let before = store.accepted();

        let fake = Signer::new().release("2.0.0", &json!([]));
        assert!(matches!(
            store.accept(&fake),
            Err(Refused::Signature(ManifestError::UntrustedKey))
        ));
        let newer = owner.release("2.0.0", &json!([module("speech", "2.0.0")]));
        let changed = SignedFile {
            manifest: newer.manifest.replace(&"ab".repeat(32), &"ac".repeat(32)),
            signature: newer.signature.clone(),
        };
        assert_ne!(changed.manifest, newer.manifest);
        assert!(matches!(
            store.accept(&changed),
            Err(Refused::Signature(ManifestError::BadSignature))
        ));
        let swapped = SignedFile {
            manifest: newer.manifest,
            signature: good.signature,
        };
        assert!(matches!(store.accept(&swapped), Err(Refused::Signature(_))));
        // Signed, with a list that breaks the rules.
        let mut privileged = module("speech", "2.0.0");
        privileged["privileged"] = json!(true);
        assert!(matches!(
            store.accept(&owner.release("2.0.0", &json!([privileged]))),
            Err(Refused::Modules(_))
        ));
        assert_eq!(store.accepted(), before);
    }

    #[test]
    fn older_releases_are_refused_until_the_accepted_one_is_forgotten() {
        let owner = Signer::new();
        let (_dir, store) = store(&owner);
        let old = owner.release("1.9.0", &json!([]));
        store
            .accept(&owner.release("1.10.0", &json!([])))
            .expect("accepted");
        assert!(matches!(
            store.accept(&old),
            Err(Refused::Older { accepted }) if accepted == Version::new(1, 10, 0)
        ));
        // The same version signed earlier: an older file too.
        assert!(matches!(
            store.accept(&owner.release_at("1.10.0", 1_766_534_399_999, &json!([]))),
            Err(Refused::Older { .. })
        ));
        assert!(store.forget().expect("removed"));
        assert!(!store.forget().expect("nothing left"));
        store.accept(&old).expect("accepted now");
    }

    /// A key that a later manager no longer trusts: its release lists nothing, and still keeps
    /// older ones out.
    #[test]
    fn a_revoked_key_takes_its_modules_with_it() {
        let (old, new) = (Signer::new(), Signer::new());
        let (dir, store) = store(&old);
        store
            .accept(&old.release("2.0.0", &json!([module("speech", "1.0.0")])))
            .expect("accepted");
        let later = Store::new(
            dir.path().join("state"),
            TrustRoots::new([old.key(), new.key()], [old.key().id()]),
        );
        assert_eq!(later.accepted(), None);
        assert!(matches!(
            later.accept(&new.release("1.0.0", &json!([]))),
            Err(Refused::Older { .. })
        ));
        later.accept(&new.release("2.0.1", &json!([]))).expect("accepted");
    }

    /// The keys the manager is built with accept the release that is out there: 0.2.0's own file.
    #[test]
    fn the_real_release_is_accepted_and_a_changed_one_is_not() {
        let dir = tempfile::tempdir().expect("a directory");
        let store = Store::new(dir.path().to_owned(), TrustRoots::embedded());
        let real = SignedFile {
            manifest: include_str!("../tests/release-0.2.0/loreforge-release.json").to_owned(),
            signature: include_str!("../tests/release-0.2.0/loreforge-release.json.minisig").to_owned(),
        };
        let accepted = store.accept(&real).expect("accepted");
        assert_eq!(accepted.version, Version::new(0, 2, 0));
        assert!(accepted.modules.entries().is_empty());
        let changed = SignedFile {
            manifest: real.manifest.replacen("0.2.0", "9.2.0", 1),
            signature: real.signature,
        };
        assert!(matches!(store.accept(&changed), Err(Refused::Signature(_))));
    }

    #[test]
    fn trials_come_and_go() {
        let owner = Signer::new();
        let (_dir, store) = store(&owner);
        assert!(store.trials().is_empty());
        let entry = json!({
            "format": 1, "key": "speech", "kind": "service", "version": "0.1.0",
            "targets": ["x86_64-linux-gnu"],
        });
        let trial = store
            .try_module(&entry.to_string(), Some("speech:try1"))
            .expect("kept");
        assert_eq!(trial.image.as_deref(), Some("speech:try1"));
        assert_eq!(store.trials().as_slice(), std::slice::from_ref(&trial));
        store
            .try_module(&entry.to_string(), Some("speech:try2"))
            .expect("replaced");
        assert_eq!(store.trials()[0].image.as_deref(), Some("speech:try2"));
        assert!(store.end_trial(&trial.module.key).expect("removed"));
        assert!(!store.end_trial(&trial.module.key).expect("nothing left"));
        assert!(store.trials().is_empty());

        for bad in [
            "",
            "speech",
            "speech:",
            ":try",
            "-v:try",
            "speech:try@sha256:ab",
            "a b:try",
            "../x:try",
            "--privileged:x",
        ] {
            assert!(
                matches!(
                    store.try_module(&entry.to_string(), Some(bad)),
                    Err(TrialError::Image(_))
                ),
                "{bad:?}"
            );
        }
        let mut wrong = entry;
        wrong["ports"] = json!(["80:80"]);
        assert!(matches!(
            store.try_module(&wrong.to_string(), Some("speech:try1")),
            Err(TrialError::Entry(_))
        ));
        assert!(store.trials().is_empty());
    }

    #[test]
    fn a_trial_has_an_image_where_its_kind_runs_one() {
        let owner = Signer::new();
        let (_dir, store) = store(&owner);
        let service = json!({
            "format": 1, "key": "speech", "kind": "service", "version": "0.1.0",
            "targets": ["x86_64-linux-gnu"],
        })
        .to_string();
        assert!(matches!(
            store.try_module(&service, None),
            Err(TrialError::NoImage)
        ));
        let feature = json!({
            "format": 1, "key": "assistant", "kind": "feature", "version": "1.0.0", "needs": ["ollama"],
        })
        .to_string();
        assert!(matches!(
            store.try_module(&feature, Some("assistant:try")),
            Err(TrialError::NeedsNoImage)
        ));
        assert_eq!(store.try_module(&feature, None).expect("kept").image, None);
        // The model server runs the image its entry names, or one built here.
        let server = json!({
            "format": 1, "key": "ollama", "kind": "modelServer", "version": "0.40.22",
            "images": [{
                "target": "x86_64-linux-gnu",
                "image": format!("docker.io/ollama/ollama@sha256:{}", "cd".repeat(32)),
                "downloadSize": 1, "diskSize": 1,
            }],
            "volumes": [{ "name": "models", "path": "/root/.ollama", "holds": "models" }],
        })
        .to_string();
        assert_eq!(store.try_module(&server, None).expect("kept").image, None);
        let own = store
            .try_module(&server, Some("ollama-fake:try"))
            .expect("replaced");
        assert_eq!(own.image.as_deref(), Some("ollama-fake:try"));
        assert_eq!(store.trials().len(), 2);
    }

    #[test]
    fn the_whole_list_is_tried_at_once_or_not_at_all() {
        let owner = Signer::new();
        let (_dir, store) = store(&owner);
        let list: Vec<Value> =
            serde_json::from_str(include_str!("../../../modules/release.json")).expect("the list");
        let images = |images: &[(&str, &str)]| {
            images
                .iter()
                .map(|(key, image)| ((*key).to_owned(), (*image).to_owned()))
                .collect::<BTreeMap<_, _>>()
        };
        let refused = |given: &[(&str, &str)]| {
            store
                .try_list(&list, images(given))
                .expect_err("refused")
                .to_string()
        };
        assert!(refused(&[]).starts_with("sourcebooks: name the image"));
        let good = ("sourcebooks", "sourcebooks:try");
        let speech = ("speech-to-text", "speech-to-text:try");
        assert!(refused(&[good]).starts_with("speech-to-text: name the image"));
        assert!(refused(&[("sourcebooks", "ghcr.io/x@sha256:12")]).starts_with("sourcebooks: "));
        assert!(refused(&[good, speech, ("assistant", "assistant:try")]).starts_with("assistant: "));
        assert_eq!(
            refused(&[good, speech, ("speech", "speech:try")]),
            "the list has no module speech"
        );
        assert_eq!(store.trials(), []);
        let kept = store.try_list(&list, images(&[good, speech])).expect("kept");
        assert_eq!(kept.len(), list.len());
        assert_eq!(store.trials().len(), list.len());
    }
}

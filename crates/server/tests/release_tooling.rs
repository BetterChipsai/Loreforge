//! The release tooling (`xtask`, ADR-142) and the server agree: a release made by
//! `release-manifest` and signed by `release-sign` with a throwaway key verifies with
//! `update::manifest::verify` and installs on every host it was built for, a key endorsement means
//! the same to both, and the constants the tooling reads from the sources are the ones this server
//! compiles. What a manifest must look like is one piece of code for both (`loreforge_release`,
//! ADR-163).

#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::Read;
use std::path::Path;

use loreforge_release::modules::{Entry, OWN_REPOSITORY};
use loreforge_server::update::keys::{ReleaseKey, TrustRoots};
use loreforge_server::update::manifest::{
    self, Blocked, Host, ManifestError, Target, Variant, VerifiedManifest,
};
use loreforge_server::version;
use semver::Version;
use sha2::{Digest, Sha256};
use xtask::release::{self, GeneratedKey, ManifestRequest, ReleaseFacts};
use xtask::source::Tree;

const PASSWORD: &str = "a throwaway password for a throwaway key";
const VERSION: &str = "9.9.9";

/// What a test release is made of: its directory, the key that signed it (and the directory the
/// key is in), and the binaries it was made from.
struct Release {
    out: tempfile::TempDir,
    _keys: tempfile::TempDir,
    key: GeneratedKey,
    artifacts: tempfile::TempDir,
}

impl Release {
    /// A release of [`VERSION`] made from four small binaries and `changelog`, with the facts of
    /// this repository, then signed with a new key.
    fn make(changelog: &str) -> Self {
        let facts = ReleaseFacts::read(&Tree::working(&xtask::root())).unwrap();
        Self::make_with(&Version::parse(VERSION).unwrap(), changelog, &facts)
    }

    /// A release of `version` made from four small binaries, `changelog` and `facts`, then signed
    /// with a new key.
    fn make_with(version: &Version, changelog: &str, facts: &ReleaseFacts) -> Self {
        let keys = tempfile::tempdir().unwrap();
        let key = new_key(&keys);
        Self::signed_with(version, changelog, facts, keys, key)
    }

    fn signed_with(
        version: &Version,
        changelog: &str,
        facts: &ReleaseFacts,
        keys: tempfile::TempDir,
        key: GeneratedKey,
    ) -> Self {
        Self::signed_with_modules(version, changelog, facts, None, keys, key)
    }

    fn signed_with_modules(
        version: &Version,
        changelog: &str,
        facts: &ReleaseFacts,
        module_images: Option<&Path>,
        keys: tempfile::TempDir,
        key: GeneratedKey,
    ) -> Self {
        let artifacts = tempfile::tempdir().unwrap();
        for target in release::TARGETS {
            for variant in release::VARIANTS {
                let binary = format!("a {variant} binary for {target}\n").repeat(100);
                fs::write(
                    artifacts.path().join(release::artifact_name(target, variant)),
                    binary,
                )
                .unwrap();
            }
        }
        // Installs ignore the images' digests the manifest lists beside the binaries.
        let images = tempfile::tempdir().unwrap();
        for target in release::TARGETS {
            for variant in release::VARIANTS {
                fs::write(
                    images.path().join(release::image_digest_name(target, variant)),
                    format!("sha256:{}\n", "ab".repeat(32)),
                )
                .unwrap();
            }
        }
        let out = tempfile::tempdir().unwrap();
        release::write_manifest(&ManifestRequest {
            version,
            artifacts: artifacts.path(),
            images: images.path(),
            module_images,
            changelog,
            out: out.path(),
            published_at: 1_766_534_400_000,
            facts,
        })
        .unwrap();
        release::sign(out.path(), &key.secret_key_file, PASSWORD.to_owned()).unwrap();
        Self {
            out,
            _keys: keys,
            key,
            artifacts,
        }
    }

    fn file(&self, name: &str) -> Vec<u8> {
        fs::read(self.out.path().join(name)).unwrap()
    }

    fn roots(&self) -> TrustRoots {
        TrustRoots::new([ReleaseKey::parse(&self.key.public_key).unwrap()], [])
    }

    /// The manifest, verified as an install verifies it.
    fn verified(&self) -> VerifiedManifest {
        manifest::verify(
            &self.file(release::MANIFEST_FILE),
            &self.file("loreforge-release.json.minisig"),
            &self.roots(),
        )
        .unwrap()
    }
}

/// A throwaway key in `dir`.
fn new_key(dir: &tempfile::TempDir) -> GeneratedKey {
    release::keygen(&xtask::root(), dir.path(), PASSWORD.to_owned()).unwrap()
}

/// An install of an older version on `target`, built as `variant`, with this server's runtime,
/// launcher and Sourcebooks contract.
fn host(target: Target, variant: Variant) -> Host {
    Host {
        current: Version::parse("0.1.0").unwrap(),
        target: Some(target),
        variant,
        runtime: version::RUNTIME.to_owned(),
        launcher_format: version::LAUNCHER_FORMAT,
        sourcebooks_contract: (variant == Variant::Rag).then_some(sourcebooks_contract()),
    }
}

#[cfg(feature = "rag")]
fn sourcebooks_contract() -> u32 {
    loreforge_server::rag::CONTRACT_VERSION
}

/// Without the module the constant isn't compiled; the tooling's value stands in, and the build
/// with every feature checks it.
#[cfg(not(feature = "rag"))]
fn sourcebooks_contract() -> u32 {
    ReleaseFacts::read(&Tree::working(&xtask::root()))
        .unwrap()
        .sourcebooks_contract
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

const IN_APP: &str = "# Changelog\n\n## [Unreleased]\n\n## [9.9.9] - 2026-12-24\n\nUpdate: in-app\n\n### Added\n- A **new** thing ([ADR-142](docs/DECISIONS.md)).\n";

#[test]
fn the_tooling_reads_what_the_server_compiles() {
    let facts = ReleaseFacts::read(&Tree::working(&xtask::root())).unwrap();
    assert_eq!(facts.runtime, version::RUNTIME);
    assert_eq!(facts.launcher_format, version::LAUNCHER_FORMAT);
    #[cfg(feature = "rag")]
    assert_eq!(
        facts.sourcebooks_contract,
        loreforge_server::rag::CONTRACT_VERSION
    );
    // The keys it verifies with are the ones compiled in.
    let (trusted, revoked) = xtask::source::release_keys(&Tree::working(&xtask::root())).unwrap();
    assert_eq!(trusted, loreforge_server::update::keys::TRUSTED_KEYS);
    assert_eq!(revoked, loreforge_server::update::keys::REVOKED_KEY_IDS);
    // The runtime stage it compares between releases is the text the server pins.
    let dockerfile = fs::read_to_string(xtask::root().join("Dockerfile"))
        .unwrap()
        .replace("\r\n", "\n");
    let stage = xtask::source::runtime_stage(&dockerfile).unwrap();
    assert_eq!(sha256_hex(stage.as_bytes()), version::RUNTIME_STAGE_SHA256);
}

/// Every release entry of the committed `CHANGELOG.md` (none before the first release) makes
/// notes and an `imageRequired` that installs accept.
#[test]
fn the_committed_changelog_makes_releases_installs_accept() {
    let root = xtask::root();
    let changelog = fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
    let facts = ReleaseFacts::read(&Tree::working(&root)).unwrap();
    let log = xtask::changelog::parse(&changelog).unwrap();
    for entry in &log.entries {
        let Some(version) = &entry.version else {
            continue;
        };
        let release = Release::make_with(version, &changelog, &facts);
        let verified = release.verified();
        assert_eq!(verified.manifest().notes, entry.notes(), "{version}");
        let update = entry.update.as_ref().unwrap();
        assert_eq!(
            verified.manifest().image_required.base.as_deref(),
            update.base.image_required(),
            "{version}"
        );
        assert_eq!(
            verified.manifest().image_required.rag.as_deref(),
            update.rag.image_required(),
            "{version}"
        );
    }
}

#[test]
fn an_endorsed_key_signs_for_the_tooling_and_the_server_alike() {
    let old_dir = tempfile::tempdir().unwrap();
    let old = new_key(&old_dir);
    let new_dir = tempfile::tempdir().unwrap();
    let new = new_key(&new_dir);
    let secret = minisign::SecretKey::from_box(
        fs::read_to_string(&old.secret_key_file).unwrap().into(),
        Some(PASSWORD.to_owned()),
    )
    .unwrap();
    let message = format!("{}{}", release::ENDORSEMENT_CONTEXT, new.public_key);
    let signature = minisign::sign(
        None,
        &secret,
        std::io::Cursor::new(message),
        Some("endorsement"),
        None,
    )
    .unwrap()
    .into_string();
    let installs_on_the_old_key = TrustRoots::new([ReleaseKey::parse(&old.public_key).unwrap()], []);
    let old_keys = [old.public_key.clone()];

    for (signature, accepted) in [
        (signature.clone(), true),
        // Windows line ends: installs skip the endorsement, and the tooling refuses to carry it.
        (signature.replace('\n', "\r\n"), false),
        // A blank line after it: the same.
        (format!("{signature}\n"), false),
    ] {
        let endorsements = format!(
            "[{{\"publicKey\": \"{}\", \"signature\": {}}}]",
            new.public_key,
            serde_json::to_string(&signature).unwrap()
        );
        let parsed = release::parse_endorsements(&endorsements);
        assert_eq!(parsed.is_ok(), accepted, "{signature:?}");
        let facts = ReleaseFacts {
            endorsements: serde_json::from_str(&endorsements).unwrap(),
            ..ReleaseFacts::read(&Tree::working(&xtask::root())).unwrap()
        };
        let made = Release::signed_with(
            &Version::parse(VERSION).unwrap(),
            IN_APP,
            &facts,
            tempfile::tempdir().unwrap(),
            new.clone(),
        );
        let server = manifest::verify(
            &made.file(release::MANIFEST_FILE),
            &made.file("loreforge-release.json.minisig"),
            &installs_on_the_old_key,
        );
        let tooling = release::verify(made.out.path(), &old_keys, &[]);
        assert_eq!(server.is_ok(), accepted, "{signature:?}: {server:?}");
        assert_eq!(tooling.is_ok(), accepted, "{signature:?}: {tooling:?}");
        if accepted {
            assert_eq!(server.unwrap().signer().to_string(), new.key_id);
        }
    }
}

/// The module list (ADR-163) travels under the same signature, and doesn't change whether Loreforge
/// itself can be updated to the release.
#[test]
fn a_release_with_modules_verifies_and_installs() {
    let images = tempfile::tempdir().unwrap();
    for target in release::TARGETS {
        fs::write(
            images.path().join(release::module_image_name("speech", target)),
            format!(
                r#"{{"image": "{OWN_REPOSITORY}@sha256:{}", "downloadSize": 1500, "diskSize": 3500}}"#,
                "cd".repeat(32)
            ),
        )
        .unwrap();
    }
    let facts = ReleaseFacts {
        modules: release::parse_modules(
            r#"[{ "format": 1, "key": "speech", "kind": "service", "version": "1.0.0",
                  "targets": ["x86_64-linux-gnu", "aarch64-linux-gnu"], "gpu": true }]"#,
        )
        .unwrap(),
        ..ReleaseFacts::read(&Tree::working(&xtask::root())).unwrap()
    };
    let keys = tempfile::tempdir().unwrap();
    let key = new_key(&keys);
    let made = Release::signed_with_modules(
        &Version::parse(VERSION).unwrap(),
        IN_APP,
        &facts,
        Some(images.path()),
        keys,
        key,
    );
    let verified = made.verified();
    let list = verified.modules().unwrap();
    assert!(matches!(list.get("speech"), Some(Entry::Module(module)) if module.gpu));
    manifest::installability(&verified, &host(Target::X86_64LinuxGnu, Variant::Base)).unwrap();

    // An entry changed after signing.
    let manifest = String::from_utf8(made.file(release::MANIFEST_FILE)).unwrap();
    let changed = manifest.replacen(&"cd".repeat(32), &"ce".repeat(32), 1);
    assert_ne!(changed, manifest);
    let signature = made.file("loreforge-release.json.minisig");
    assert_eq!(
        manifest::verify(changed.as_bytes(), &signature, &made.roots()),
        Err(ManifestError::BadSignature)
    );
}

#[test]
fn a_release_made_and_signed_by_the_tooling_verifies_and_installs() {
    let release = Release::make(IN_APP);
    let verified = release.verified();
    let manifest = verified.manifest();
    assert_eq!(manifest.version, Version::parse(VERSION).unwrap());
    assert_eq!(manifest.tag, "v9.9.9");
    assert_eq!(manifest.notes, "Added\n- A new thing (ADR-142).");
    assert_eq!(manifest.runtime, version::RUNTIME);
    assert_eq!(manifest.requires_launcher, version::LAUNCHER_FORMAT);
    assert_eq!(manifest.image_required.base, None);
    assert_eq!(manifest.image_required.rag, None);
    assert_eq!(manifest.assets.len(), 4);
    assert_eq!(verified.signer().to_string(), release.key.key_id);

    for target in Target::ALL {
        for variant in Variant::ALL {
            let asset = manifest::installability(&verified, &host(target, variant)).unwrap();
            assert_eq!((asset.target, asset.variant), (target, variant));
            assert_eq!(
                asset.file,
                release::asset_name(&manifest.version, target.name(), variant.name())
            );
            // The gzip file is the one listed, and unpacks to the binary it was made from.
            let gz = release.file(&asset.file);
            assert_eq!(gz.len() as u64, asset.size);
            assert_eq!(sha256_hex(&gz), asset.sha256.to_string());
            let mut binary = Vec::new();
            flate2::read::GzDecoder::new(gz.as_slice())
                .read_to_end(&mut binary)
                .unwrap();
            let original = fs::read(
                release
                    .artifacts
                    .path()
                    .join(release::artifact_name(target.name(), variant.name())),
            )
            .unwrap();
            assert_eq!(binary, original);
            assert_eq!(binary.len() as u64, asset.binary_size);
            assert_eq!(sha256_hex(&binary), asset.binary_sha256.to_string());
        }
    }
    // This very build too, where releases are built.
    if let Some(target) = version::TARGET.and_then(Target::from_name) {
        let variant = Variant::from_name(version::VARIANT).unwrap();
        manifest::installability(&verified, &host(target, variant)).unwrap();
    }
    // Not over itself.
    let mut current = host(Target::X86_64LinuxGnu, Variant::Base);
    current.current = Version::parse(VERSION).unwrap();
    assert_eq!(
        manifest::installability(&verified, &current),
        Err(Blocked::NotNewer)
    );

    // The tooling's own check agrees, and the server refuses it without the key.
    release::verify(
        release.out.path(),
        std::slice::from_ref(&release.key.public_key),
        &[],
    )
    .unwrap();
    let empty = TrustRoots::new([], []);
    assert_eq!(
        manifest::verify(
            &release.file(release::MANIFEST_FILE),
            &release.file("loreforge-release.json.minisig"),
            &empty
        ),
        Err(ManifestError::NoReleaseKey)
    );
}

#[test]
fn the_checksums_signature_never_passes_for_the_manifest_s() {
    let release = Release::make(IN_APP);
    let sums_signature = release.file("SHA256SUMS.minisig");
    // Over other bytes, so it fails; and its trusted comment names no release either.
    assert!(
        manifest::verify(
            &release.file(release::MANIFEST_FILE),
            &sums_signature,
            &release.roots()
        )
        .is_err()
    );
    assert!(
        String::from_utf8(sums_signature)
            .unwrap()
            .contains("trusted comment: loreforge-sha256sums 9.9.9\n")
    );
    // Signed with the manifest's comment by the same key, SHA256SUMS still isn't a manifest.
    assert!(
        manifest::verify(
            &release.file(release::SUMS_FILE),
            &release.file("loreforge-release.json.minisig"),
            &release.roots()
        )
        .is_err()
    );
}

#[test]
fn an_image_marker_blocks_only_the_build_it_names() {
    let release = Release::make(
        "# Changelog\n\n## [9.9.9]\n\nUpdate: image (rag): The Sourcebooks service changed. Rebuild it.\n\n- Changes.\n",
    );
    let verified = release.verified();
    assert_eq!(
        verified.manifest().image_required.rag.as_deref(),
        Some("The Sourcebooks service changed. Rebuild it.")
    );
    manifest::installability(&verified, &host(Target::Aarch64LinuxGnu, Variant::Base)).unwrap();
    assert_eq!(
        manifest::installability(&verified, &host(Target::Aarch64LinuxGnu, Variant::Rag)),
        Err(Blocked::ImageRequired(
            "The Sourcebooks service changed. Rebuild it.".to_owned()
        ))
    );

    let both = Release::make("## [9.9.9]\n\nUpdate: image: The runtime image changed.\n\n- Changes.\n");
    let verified = both.verified();
    for variant in Variant::ALL {
        assert_eq!(
            manifest::installability(&verified, &host(Target::X86_64LinuxGnu, variant)),
            Err(Blocked::ImageRequired("The runtime image changed.".to_owned()))
        );
    }
}

#[test]
fn the_files_are_named_as_installs_fetch_them() {
    let release = Release::make(IN_APP);
    let path = release.out.path();
    assert!(Path::new(&path.join(release::MANIFEST_FILE)).is_file());
    // GitHub serves the manifest and its signature by these names (`update::github`).
    assert_eq!(release::MANIFEST_FILE, "loreforge-release.json");
    assert!(path.join("loreforge-release.json.minisig").is_file());
}

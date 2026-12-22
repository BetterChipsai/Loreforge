//! Whether a signed release can be installed here (ADR-140): [`installability`] compares a verified
//! release manifest with the binary that runs ([`Host`]).
//!
//! The manifest itself, and the check of its signature, live in the shared crate `loreforge_release`
//! (ADR-163), which this module passes on.

use std::cmp::Ordering;

use semver::Version;

use super::launcher::{ENV_LAUNCHED, ENV_LAUNCHER_FORMAT, is_launched};
use crate::version;

pub use loreforge_release::manifest::{
    Asset, AssetProblem, FORMAT, FORMAT_VERSION, ImageRequired, Invalid, MAX_ASSET_BYTES, MAX_BINARY_BYTES,
    MAX_ENDORSEMENTS, MAX_IMAGE_REASON_BYTES, MAX_MANIFEST_BYTES, MAX_NOTES_BYTES, MAX_SIGNATURE_BYTES,
    Manifest, ManifestError, Sha256Digest, TRUSTED_COMMENT_PREFIX, Target, Variant, VerifiedManifest,
    parse_release_version, verify,
};
pub use loreforge_release::signature::ENDORSEMENT_CONTEXT;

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
    shown_installability(release.manifest(), host)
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::{Value, json};

    use super::*;
    use crate::update::test_support::Signer;

    /// A manifest of `version` with all four binaries.
    fn manifest(version: &str) -> Value {
        let assets: Vec<Value> = Target::ALL
            .into_iter()
            .flat_map(|target| Variant::ALL.map(|variant| (target, variant)))
            .map(|(target, variant)| {
                json!({
                    "target": target.name(),
                    "variant": variant.name(),
                    "file": format!("loreforge-{version}-{target}-{variant}.gz"),
                    "size": 12_345_678,
                    "sha256": "00".repeat(32),
                    "binarySize": 31_234_567,
                    "binarySha256": "11".repeat(32),
                })
            })
            .collect();
        json!({
            "format": "loreforge-release",
            "formatVersion": 1,
            "version": version,
            "tag": format!("v{version}"),
            "publishedAt": 1_764_400_000_000_i64,
            "notes": "Notes.",
            "runtime": "debian-trixie",
            "requiresLauncher": 1,
            "sourcebooksContract": 1,
            "imageRequired": { "base": null, "rag": null },
            "assets": assets,
        })
    }

    /// `manifest`, signed with a throwaway key and verified with it.
    fn signed(manifest: &Value) -> VerifiedManifest {
        let owner = Signer::new();
        let bytes = serde_json::to_vec(manifest).unwrap();
        let comment = format!("loreforge-release {}", manifest["version"].as_str().unwrap());
        verify(&bytes, &owner.sign(&bytes, &comment), &owner.roots()).unwrap()
    }

    /// A release remembered from an earlier check is judged as it was when it was verified.
    #[test]
    fn a_remembered_release_is_judged_like_the_verified_one() {
        let mut release = manifest("1.2.3");
        release["imageRequired"]["rag"] = json!("The Sourcebooks service changed.");
        let verified = signed(&release);
        let read = Manifest::from_stored(verified.manifest().to_stored()).unwrap();
        let x86 = Some(Target::X86_64LinuxGnu);
        assert_eq!(
            shown_installability(&read, &host("1.2.2", x86, Variant::Base)),
            installability(&verified, &host("1.2.2", x86, Variant::Base)),
        );
        assert!(shown_installability(&read, &host("1.2.2", x86, Variant::Base)).is_ok());
        assert_eq!(
            shown_installability(&read, &host("1.2.2", x86, Variant::Rag)),
            Err(Blocked::ImageRequired(
                "The Sourcebooks service changed.".to_owned()
            ))
        );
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
        let verified = signed(&manifest("1.2.3"));
        for target in Target::ALL {
            for variant in Variant::ALL {
                let asset = installability(&verified, &host("1.2.2", Some(target), variant)).unwrap();
                assert_eq!((asset.target, asset.variant), (target, variant));
            }
        }
        let mut base_only = manifest("1.2.3");
        base_only["assets"] = json!([base_only["assets"][0].clone()]);
        let verified = signed(&base_only);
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
        let x86 = Some(Target::X86_64LinuxGnu);
        let release = |version: &str| signed(&manifest(version));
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
        let x86 = Some(Target::X86_64LinuxGnu);
        let blocked = |change: &dyn Fn(&mut Value), host: &Host| {
            let mut release = manifest("1.2.3");
            change(&mut release);
            installability(&signed(&release), host).err()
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
}

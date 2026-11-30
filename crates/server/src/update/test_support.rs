//! Test helpers: a throwaway release key, and releases installed into a data directory as the
//! install job leaves them.

#![allow(clippy::unwrap_used)]

use std::fs;

use semver::Version;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::keys::{ReleaseKey, TrustRoots};
use super::layout::{Layout, ReleaseVersion};
use super::manifest::{Host, Target, Variant};

/// A throwaway minisign key pair standing in for the owner's release key.
pub(crate) struct Signer {
    pair: minisign::KeyPair,
}

impl Signer {
    pub(crate) fn new() -> Self {
        Self {
            pair: minisign::KeyPair::generate_unencrypted_keypair().unwrap(),
        }
    }

    /// Trust roots holding only this key.
    pub(crate) fn roots(&self) -> TrustRoots {
        TrustRoots::new([ReleaseKey::parse(&self.pair.pk.to_base64()).unwrap()], [])
    }

    /// A prehashed signature of `data`, as `minisign -S -t <comment>` makes it.
    pub(crate) fn sign(&self, data: &[u8], trusted_comment: &str) -> Vec<u8> {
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
}

/// The image binary the tests launch from: version `image`, an x86-64 Linux base build in the
/// image's runtime with launcher format 1, whatever platform the tests run on.
pub(crate) fn host(image: &str) -> Host {
    Host {
        current: Version::parse(image).unwrap(),
        target: Some(Target::X86_64LinuxGnu),
        variant: Variant::Base,
        runtime: "debian-trixie".to_owned(),
        launcher_format: 1,
        sourcebooks_contract: None,
    }
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A release manifest of `version` whose x86-64 base binary is `binary` (as [`host`] needs), with
/// an ARM64 base binary beside it.
pub(crate) fn release(version: &str, binary: &[u8]) -> Value {
    let size = binary.len() as u64;
    json!({
        "format": "loreforge-release",
        "formatVersion": 1,
        "product": "Loreforge",
        "version": version,
        "tag": format!("v{version}"),
        "publishedAt": 1_764_400_000_000_i64,
        "notes": "Notes for the release.",
        "runtime": "debian-trixie",
        "requiresLauncher": 1,
        "sourcebooksContract": 1,
        "imageRequired": { "base": null, "rag": null },
        "assets": [
            {
                "target": "x86_64-linux-gnu",
                "variant": "base",
                "file": format!("loreforge-{version}-x86_64-linux-gnu.gz"),
                "size": size,
                "sha256": "00".repeat(32),
                "binarySize": size,
                "binarySha256": sha256_hex(binary),
            },
            {
                "target": "aarch64-linux-gnu",
                "variant": "base",
                "file": format!("loreforge-{version}-aarch64-linux-gnu.gz"),
                "size": 1,
                "sha256": "11".repeat(32),
                "binarySize": 1,
                "binarySha256": "22".repeat(32),
            },
        ],
        "keyEndorsements": [],
    })
}

/// Installs the release `version` with `binary` into `layout`'s `updates/`, signed by `signer`.
pub(crate) fn install(layout: &Layout, signer: &Signer, version: &str, binary: &[u8]) {
    install_manifest(layout, signer, version, &release(version, binary), binary);
}

/// Installs `manifest`, signed by `signer`, and `binary` into the directory of `version`.
pub(crate) fn install_manifest(
    layout: &Layout,
    signer: &Signer,
    version: &str,
    manifest: &Value,
    binary: &[u8],
) {
    let version = ReleaseVersion::parse(version).unwrap();
    fs::create_dir_all(layout.version_dir(&version)).unwrap();
    let bytes = serde_json::to_vec_pretty(manifest).unwrap();
    let comment = format!(
        "loreforge-release {}",
        manifest["version"].as_str().unwrap_or_default()
    );
    fs::write(layout.release(&version), &bytes).unwrap();
    fs::write(layout.signature(&version), signer.sign(&bytes, &comment)).unwrap();
    fs::write(layout.binary(&version), binary).unwrap();
}

/// The bytes of a database file as SQLite writes one, its header vouching for its pages, with
/// `marker` in its first page after the header, so a test can tell databases apart. Only its
/// header and length are real: enough for [`super::layout::check_snapshot`].
pub(crate) fn sqlite_bytes(marker: &str) -> Vec<u8> {
    const PAGE: usize = 512;
    let pages = (100 + marker.len()).div_ceil(PAGE);
    let mut bytes = vec![0_u8; pages * PAGE];
    bytes[..16].copy_from_slice(b"SQLite format 3\0");
    bytes[16..18].copy_from_slice(&u16::try_from(PAGE).unwrap().to_be_bytes());
    let count = u32::try_from(pages).unwrap().to_be_bytes();
    bytes[24..28].copy_from_slice(&1_u32.to_be_bytes());
    bytes[28..32].copy_from_slice(&count);
    bytes[92..96].copy_from_slice(&1_u32.to_be_bytes());
    bytes[100..100 + marker.len()].copy_from_slice(marker.as_bytes());
    bytes
}

/// The marker [`sqlite_bytes`] wrote into `bytes`, or the bytes as they are when they aren't such a
/// file.
pub(crate) fn marker_of(bytes: &[u8]) -> String {
    let text = if bytes.starts_with(b"SQLite format 3\0") && bytes.len() > 100 {
        &bytes[100..]
    } else {
        bytes
    };
    String::from_utf8_lossy(text).trim_end_matches('\0').to_owned()
}

/// The binary installed for `version`.
pub(crate) fn binary_for(layout: &Layout, version: &str) -> Vec<u8> {
    fs::read(layout.binary(&ReleaseVersion::parse(version).unwrap())).unwrap()
}

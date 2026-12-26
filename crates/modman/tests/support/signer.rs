//! A throwaway release key and the releases it signs, for the unit tests and `tests/docker.rs`,
//! which both include this file.

use loreforge_release::keys::{ReleaseKey, TrustRoots};
use serde_json::{Value, json};

use super::store::SignedFile;

pub struct Signer(minisign::KeyPair);

impl Signer {
    pub fn new() -> Self {
        Self(minisign::KeyPair::generate_unencrypted_keypair().expect("a key pair"))
    }

    pub fn key(&self) -> ReleaseKey {
        ReleaseKey::parse(&self.0.pk.to_base64()).expect("a release key")
    }

    pub fn roots(&self) -> TrustRoots {
        TrustRoots::new([self.key()], [])
    }

    /// A release of `version` with `modules`, signed.
    pub fn release(&self, version: &str, modules: &Value) -> SignedFile {
        self.release_at(version, 1_766_534_400_000, modules)
    }

    pub fn release_at(&self, version: &str, published_at: i64, modules: &Value) -> SignedFile {
        let manifest = json!({
            "format": "loreforge-release",
            "formatVersion": 1,
            "product": "Loreforge",
            "version": version,
            "tag": format!("v{version}"),
            "publishedAt": published_at,
            "notes": "Notes.",
            "runtime": "debian-trixie.1",
            "requiresLauncher": 1,
            "sourcebooksContract": 2,
            "imageRequired": { "base": null, "rag": null },
            "assets": [],
            "modules": modules,
            "keyEndorsements": [],
        })
        .to_string();
        let signature = minisign::sign(
            None,
            &self.0.sk,
            manifest.as_bytes(),
            Some(&format!("loreforge-release {version}")),
            None,
        )
        .expect("signed")
        .into_string();
        SignedFile { manifest, signature }
    }
}

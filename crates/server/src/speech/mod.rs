//! Speech to text (ADR-164): Loreforge's side of the module that turns the recordings of a session
//! into a transcript. Browsers never reach the service: a DM's recordings come here, are passed on
//! as they arrive, and the lines the service hands back are stored in Loreforge.
//!
//! - [`client`]: what Loreforge asks the service (`modules/speech-to-text/contract/README.md`).
//! - [`work`]: the background work: it has recordings transcribed, fetches their lines, and deletes
//!   the sound when its time is up.
//!
//! The module manager installs the service, as any listed module (ADR-163). Transcripts stay
//! readable without it.

use std::sync::Arc;

use loreforge_domain::transcripts::ModuleFacts;

use crate::app::AppState;
use crate::repo::modules;

pub mod client;
pub mod reply;
pub mod work;

pub use client::Speech;

/// The module's key at the manager, in the `modules` table and in `modules/release.json`.
pub const KEY: &str = "speech-to-text";

/// The version of the service contract Loreforge speaks: "Service contract v1" in the contract's
/// README. An answer with another version is not used.
pub const CONTRACT_VERSION: u32 = 1;
pub const CONTRACT_HEADER: &str = "x-speech-contract";

/// What a DM is told of the module. It asks the service only while the module is installed.
pub async fn facts(state: &AppState) -> Result<ModuleFacts, sqlx::Error> {
    let installed = installed(state).await?;
    let status = match installed {
        true => state.speech.status().await.ok(),
        false => None,
    };
    Ok(ModuleFacts {
        installed,
        reachable: status.is_some(),
        ready: status.as_ref().is_some_and(|status| status.ready),
        gpu: status
            .as_ref()
            .and_then(|status| status.device.as_deref())
            .map(|device| device == "gpu"),
        max_upload_bytes: status.map_or(client::MAX_UPLOAD_BYTES, |status| status.max_upload_bytes),
    })
}

/// Whether the module is installed. Read it for every use: the row changes by itself when an
/// install or uninstall ends.
pub async fn installed(state: &AppState) -> Result<bool, sqlx::Error> {
    Ok(state.speech.is_development() || modules::get_state(&state.db.reader, KEY).await? == "installed")
}

/// Marks a recording as on its way for as long as it lives, so that the tidying doesn't take it for
/// one Loreforge no longer knows.
#[derive(Debug)]
pub struct OnItsWay {
    speech: Speech,
    id: uuid::Uuid,
}

impl OnItsWay {
    pub fn new(speech: &Speech, id: uuid::Uuid) -> Arc<Self> {
        speech.on_its_way().insert(id);
        Arc::new(Self {
            speech: speech.clone(),
            id,
        })
    }
}

impl Drop for OnItsWay {
    fn drop(&mut self) {
        self.speech.on_its_way().remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_contract_version_is_the_contract_readme_s() {
        let readme = include_str!("../../../../modules/speech-to-text/contract/README.md");
        let heading = readme.lines().next().unwrap_or_default();
        assert!(
            heading.starts_with(&format!("# Service contract v{} ", super::CONTRACT_VERSION)),
            "{heading}"
        );
    }

    #[test]
    fn the_key_is_the_one_in_the_module_list() {
        let list: serde_json::Value =
            serde_json::from_str(include_str!("../../../../modules/release.json")).expect("the list");
        let keys: Vec<_> = list
            .as_array()
            .or_else(|| list["modules"].as_array())
            .expect("modules")
            .iter()
            .filter_map(|module| module["key"].as_str())
            .collect();
        assert!(keys.contains(&super::KEY), "{keys:?}");
    }
}

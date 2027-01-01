//! Deleting the models a change of model leaves on the module manager's model server (ADR-161),
//! so a DM who tries several models doesn't fill the disk.
//!
//! It runs after a DM picks a model and after an install of either module ends, in the
//! background, one at a time. It deletes only when all of these hold:
//!
//! - The models are on the module manager's model server, whichever module it was installed for.
//!   Never a server the host named with `OLLAMA_URL`, and never one on another computer: Loreforge
//!   didn't download their models.
//! - No install or uninstall is running.
//! - The model both modules ask for (the DM's pick, or the host's `ASSISTANT_MODEL`) is downloaded
//!   there: the old one goes only once the new one is there.
//! - The model is one Loreforge may have downloaded: from the list, or a former one. A model the
//!   host pulled by hand stays.
//! - Sourcebooks doesn't use it. Sourcebooks asks for the Assistant's model, so nothing more stays,
//!   except while its service is from before that (ADR-161): the model it reports stays then, and
//!   while it doesn't answer, every model it may ask for stays.

use std::collections::BTreeSet;

use loreforge_domain::local_models::{self, FORMER_TAGS};
use tokio::sync::Mutex;

use super::module::{self, waiting};
use super::ollama;
use crate::app::AppState;
use crate::module_manager::listed::{self, Listed};
use crate::repo::modules;

/// One cleanup at a time.
static GATE: Mutex<()> = Mutex::const_new(());

/// Starts a cleanup in the background.
pub fn start(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        run(&state).await;
    });
}

/// Deletes the models a change left behind, and returns their names.
pub async fn run(state: &AppState) -> Vec<String> {
    let _one_at_a_time = GATE.lock().await;
    match doomed(state).await {
        Ok(Some((url, names))) => {
            let mut deleted = Vec::new();
            for name in names {
                if ollama::delete_model(&url, &name).await {
                    tracing::info!(model = %name, "deleted a model the Assistant no longer uses");
                    deleted.push(name);
                } else {
                    tracing::warn!(model = %name, "could not delete a model the Assistant no longer uses");
                }
            }
            deleted
        }
        Ok(None) => Vec::new(),
        Err(err) => {
            tracing::warn!(?err, "reading the Assistant's model failed; nothing was deleted");
            Vec::new()
        }
    }
}

/// The model server and the models on it to delete; `None` when nothing may be deleted now.
async fn doomed(state: &AppState) -> Result<Option<(url::Url, Vec<String>)>, sqlx::Error> {
    for installed in listed::known(state) {
        if waiting(
            modules::find_state(&state.db.reader, installed.key())
                .await?
                .as_deref(),
        ) {
            return Ok(None);
        }
    }
    let inputs = module::load_inputs(state).await?;
    if !inputs.managed {
        return Ok(None);
    }
    let Some(status) = server_status(state).await else {
        return Ok(None);
    };
    if !status.model_server_present() {
        return Ok(None);
    }
    let model = inputs.tuning_now().model;
    let url = inputs.managed_url.clone();
    let Some(listed) = ollama::list_models(&url).await else {
        return Ok(None);
    };
    if !listed.iter().any(|name| ollama::same_model(name, &model)) {
        return Ok(None);
    }
    let shared = status.shares_model_server_with("sourcebooks");
    let Some(mut keep) = sourcebooks_keeps(state, &model, shared).await else {
        return Ok(None);
    };
    keep.insert(model);
    let names = listed
        .into_iter()
        .filter(|name| local_models::known_tag(name))
        .filter(|name| !keep.iter().any(|kept| ollama::same_model(kept, name)))
        .collect();
    Ok(Some((url, names)))
}

/// The module manager's answer about its model server; `None` when it can't be asked.
async fn server_status(state: &AppState) -> Option<crate::module_manager::Status> {
    state.installer()?.status(Listed::ASSISTANT).await.ok()
}

/// The models Sourcebooks may ask the manager's model server for besides `in_use`: none when it
/// doesn't use that server (`shared` is false), `None` when that can't be told.
async fn sourcebooks_keeps(state: &AppState, in_use: &str, shared: bool) -> Option<BTreeSet<String>> {
    if !shared {
        return Some(BTreeSet::new());
    }
    #[cfg(feature = "rag")]
    {
        // A current service answers with `in_use`; one from before ADR-161 names its own.
        let asked = crate::rag::client::RagModel {
            name: in_use.to_owned(),
            think: None,
        };
        let rag = state.rag.status(Some(&asked)).await;
        if rag.reachable
            && let Some(model) = rag.llm.model
        {
            return Some(BTreeSet::from([model]));
        }
    }
    #[cfg(not(feature = "rag"))]
    let _ = (state, in_use);
    // Sourcebooks is there, but its model can't be read: keep every model it may ask for.
    Some(
        std::iter::once(local_models::default_model().tag)
            .chain(FORMER_TAGS.iter().copied())
            .map(str::to_owned)
            .collect(),
    )
}

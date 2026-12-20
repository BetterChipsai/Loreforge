//! Deleting the models a change of model leaves on the module manager's model server (ADR-161),
//! so a DM who tries several models doesn't fill the disk.
//!
//! It runs after a DM picks a model and after an install of the Assistant's model server ends, in
//! the background, one at a time. It deletes only when all of these hold:
//!
//! - The Assistant uses the module manager's model server: never a server the host named with
//!   `OLLAMA_URL`, and never one on another computer (Loreforge didn't download its models).
//! - No install or uninstall is running.
//! - The model the Assistant asks for is downloaded: the old one goes only once the new one is
//!   there.
//! - The model is one Loreforge may have downloaded: from the list, or a former one. A model the
//!   host pulled by hand stays.
//! - Sourcebooks doesn't use it. While Sourcebooks shares the server, the model its service reports
//!   stays; when the service doesn't answer, every model it may ask for stays.

use std::collections::BTreeSet;

use loreforge_domain::local_models::{self, FORMER_TAGS};
use tokio::sync::Mutex;

use super::ActiveSource;
use super::module::{self, waiting};
use super::ollama;
use crate::app::AppState;
use crate::module_manager::Managed;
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
    for managed in Managed::ALL {
        if waiting(
            modules::find_state(&state.db.reader, managed.row())
                .await?
                .as_deref(),
        ) {
            return Ok(None);
        }
    }
    let inputs = module::load_inputs(state).await?;
    let Some((ActiveSource::LocalManaged, settings)) = inputs.local() else {
        return Ok(None);
    };
    let Some(listed) = ollama::list_models(&settings.url).await else {
        return Ok(None);
    };
    if !listed
        .iter()
        .any(|name| ollama::same_model(name, &settings.model))
    {
        return Ok(None);
    }
    let Some(mut keep) = sourcebooks_keeps(state).await else {
        return Ok(None);
    };
    keep.insert(settings.model.clone());
    let names = listed
        .into_iter()
        .filter(|name| local_models::known_tag(name))
        .filter(|name| !keep.iter().any(|kept| ollama::same_model(kept, name)))
        .collect();
    Ok(Some((settings.url, names)))
}

/// The models Sourcebooks may ask the shared server for: none when it doesn't share it, `None`
/// when the module manager can't say.
async fn sourcebooks_keeps(state: &AppState) -> Option<BTreeSet<String>> {
    let status = state.installer()?.status(Managed::Assistant).await.ok()?;
    if !status.shares_model_server_with("sourcebooks") {
        return Some(BTreeSet::new());
    }
    #[cfg(feature = "rag")]
    {
        let rag = state.rag.status().await;
        if rag.reachable
            && let Some(model) = rag.llm.model
        {
            return Some(BTreeSet::from([model]));
        }
    }
    // Sourcebooks is there, but its model can't be read: keep every model it may ask for.
    Some(
        std::iter::once(local_models::default_model().tag)
            .chain(FORMER_TAGS.iter().copied())
            .map(str::to_owned)
            .collect(),
    )
}

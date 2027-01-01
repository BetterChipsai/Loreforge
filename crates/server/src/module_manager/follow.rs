//! Settling the rows: the follower that asks the manager until a job has ended (see the module's
//! docs), and the settling of one row from one answer.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::listed::{self, Listed, hand_over_installed};
use super::{INSTALLING, Installer, Status, UNINSTALLING, removal_worked, settled, waiting};
use crate::app::AppState;
use crate::repo::modules;

/// How often the follower asks while a job runs, and at most while the manager doesn't answer.
pub(super) const FOLLOW_EVERY: Duration = Duration::from_secs(2);
const FOLLOW_BACKOFF_MAX: Duration = Duration::from_secs(60);

/// Sets the module's row to what the manager's `status` says, if it waits for a job that has
/// ended. Returns whether it still waits. A module that is on but that the manager no longer has is
/// switched off: installing it again is what helps. For the Assistant, which also runs on other
/// models, that stays the chat's choice: it learns whether the manager has the model server set up
/// and picks its model again.
pub async fn settle(state: &AppState, module: Listed, status: &Status) -> Result<bool, sqlx::Error> {
    let row = modules::find_state(&state.db.reader, module.key()).await?;
    let mut waits = waiting(row.as_deref());
    let mut removed = false;
    let mut installed_now = false;
    if let Some(row) = row.as_deref()
        && waits
    {
        let keep_on = module == Listed::ASSISTANT && {
            let inputs = crate::chat::module::load_inputs(state).await?;
            inputs.on_before_job && inputs.cloud_on().is_some()
        };
        let was_on = state.installer().is_none_or(|installer| installer.was_on(module));
        if let Some(next) = settled(row, status, was_on, keep_on) {
            if change(state, module, row, next).await? {
                tracing::info!(module = module.key(), from = %row, to = next, "the module manager's job ended");
                removed = row == UNINSTALLING && removal_worked(status);
                installed_now = row == INSTALLING && status.runs();
            }
            waits = false;
        }
    } else if row.as_deref() == Some("installed")
        && module != Listed::ASSISTANT
        && !module.is_by_hand(state)
        && status.is_gone()
        && change(state, module, "installed", "not_installed").await?
    {
        tracing::warn!(
            module = module.key(),
            "the module is no longer installed, so it is off: install it again under Admin → Modules"
        );
    }
    if module == Listed::ASSISTANT {
        // A removal that worked leaves nothing, whatever a stale answer shows.
        let installed = status.runs() && !removed;
        if state.chat.managed_installed() != installed {
            state.chat.set_managed_installed(installed);
        }
        // Always, not only on a change: another caller (the follower) may have made the change
        // and still be waiting for its turn, and an answer must not outrun the chat's choice.
        // It is one read; the refresh gate orders the callers.
        crate::chat::module::refresh(state).await;
    }
    // While a job runs the manager only looks; without one it has joined the network.
    if let Some(installer) = state.installer()
        && !status.job_running()
    {
        installer.note_joined(module);
    }
    if installed_now && module.uses_language_model() {
        // A download that ended may have replaced a model, for either module: the old one goes
        // (ADR-161).
        crate::chat::cleanup::start(state);
    }
    Ok(waits)
}

/// Sets the module's row to `to`, unless a DM changed it from `from` meanwhile.
async fn change(state: &AppState, module: Listed, from: &str, to: &str) -> Result<bool, sqlx::Error> {
    let mut tx = state.db.write().await?;
    if modules::find_state(&mut *tx, module.key()).await?.as_deref() != Some(from) {
        return Ok(false);
    }
    modules::set_state(&mut tx, module.key(), to, crate::clock::now_ms()).await?;
    tx.commit().await?;
    Ok(true)
}

/// Whether a module's row waits for the manager, or the manager still has to be asked once since
/// the start: about every module that is on, so it puts this server on the module's network, and
/// so the chat knows whether the Assistant's model server is set up. One the host set up by hand
/// needs no word of the manager's.
async fn wanted(state: &AppState, module: Listed) -> Result<bool, sqlx::Error> {
    let row = modules::find_state(&state.db.reader, module.key()).await?;
    Ok(waiting(row.as_deref())
        || (row.as_deref() == Some("installed")
            && !module.is_by_hand(state)
            && state
                .installer()
                .is_some_and(|installer| !installer.has_joined(module))))
}

async fn wanted_any(state: &AppState) -> Result<bool, sqlx::Error> {
    if state
        .installer()
        .is_some_and(|installer| installer.list_due.load(Ordering::Acquire))
    {
        return Ok(true);
    }
    for module in listed::known(state) {
        if wanted(state, module).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What one look at the manager found.
#[derive(Debug, Default)]
struct Pass {
    /// A module's row still waits for a job.
    job_waits: bool,
    /// The manager didn't answer for a module whose row waits for a job.
    job_failure: Option<String>,
    /// Only something no job waits for went unanswered: the question about a module that is on, or
    /// the handover of the module list.
    probe_failed: bool,
}

/// One look at the manager for every module that needs it.
async fn follow_once(state: &AppState, installer: &Installer) -> Result<Pass, String> {
    let mut pass = Pass::default();
    if installer.list_due.load(Ordering::Acquire) {
        if hand_over_installed(state, installer).await {
            installer.list_due.store(false, Ordering::Release);
        } else {
            pass.probe_failed = true;
        }
    }
    for module in listed::known(state) {
        if !wanted(state, module).await.map_err(|err| err.to_string())? {
            continue;
        }
        // Whether a job is what the row waits for, or only a passive question.
        let job = waiting(
            modules::find_state(&state.db.reader, module.key())
                .await
                .map_err(|err| err.to_string())?
                .as_deref(),
        );
        // Asking and settling are one turn (see `Installer::turn`).
        let turn = installer.turn().await;
        let outcome = match installer.status(module).await {
            Ok(status) => settle(state, module, &status)
                .await
                .map_err(|err| err.to_string()),
            Err(err) => Err(err.to_string()),
        };
        drop(turn);
        match outcome {
            Ok(waits) => pass.job_waits |= waits,
            Err(err) if job => {
                // The row still waits: keep it followed, and back off.
                pass.job_waits = true;
                pass.job_failure = Some(err);
            }
            Err(err) => {
                pass.probe_failed = true;
                if !installer.probe_logged.swap(true, Ordering::AcqRel) {
                    tracing::debug!(module = module.key(), error = %err, "the module manager doesn't answer yet");
                }
            }
        }
    }
    Ok(pass)
}

/// Starts following the manager's jobs until the rows are settled, unless a follower runs already.
/// Called when a job starts, at startup, and whenever a DM sees a job running. At startup it also
/// asks once about each module that is on, and hands the running version's module list over.
pub fn follow(state: &AppState) {
    let Some(installer) = state.installer() else {
        return;
    };
    if installer.following.swap(true, Ordering::AcqRel) {
        // A follower runs, maybe in a long pause: have it look now.
        installer.wake.notify_one();
        return;
    }
    let following = Arc::clone(&installer.following);
    let state = state.clone();
    tokio::spawn(async move {
        // Clears the flag however the task ends.
        struct Running(Arc<AtomicBool>);
        impl Drop for Running {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let running = Running(following);
        // Whether to stop: a job that started while this one was finishing found the flag set and
        // left its following to this one.
        let stop = async || {
            running.0.store(false, Ordering::Release);
            !(wanted_any(&state).await.unwrap_or(false) && !running.0.swap(true, Ordering::AcqRel))
        };
        // The pause after failed job lookups, and the one after an unanswered passive probe.
        let mut backoff = None::<Duration>;
        let mut probe_backoff = None::<Duration>;
        loop {
            let Some(installer) = state.installer() else {
                return;
            };
            let every = installer.follow_every();
            let pass = match wanted_any(&state).await {
                Ok(false) => Ok(Pass::default()),
                Ok(true) => follow_once(&state, installer).await,
                Err(err) => Err(err.to_string()),
            };
            let pause = match pass {
                Ok(Pass {
                    job_failure: Some(err),
                    ..
                })
                | Err(err) => {
                    let next = backoff.map_or(every, |last| (last * 2).min(FOLLOW_BACKOFF_MAX));
                    tracing::warn!(error = %err, "can't follow the module manager's job yet");
                    backoff = Some(next);
                    next
                }
                Ok(pass) if pass.job_waits => {
                    backoff = None;
                    probe_backoff = None;
                    every
                }
                Ok(pass) if pass.probe_failed => {
                    // Nothing waits for a job, and the manager doesn't answer: ask less and less
                    // often (a job started meanwhile wakes this follower).
                    backoff = None;
                    let next = probe_backoff.map_or(every, |last| (last * 2).min(FOLLOW_BACKOFF_MAX));
                    probe_backoff = Some(next);
                    next
                }
                Ok(_) => {
                    backoff = None;
                    probe_backoff = None;
                    if stop().await {
                        return;
                    }
                    every
                }
            };
            tokio::select! {
                () = state.shutdown.cancelled() => return,
                () = installer.wake.notified() => {}
                () = tokio::time::sleep(pause) => {}
            }
        }
    });
}

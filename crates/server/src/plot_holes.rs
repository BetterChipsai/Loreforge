//! The Plothole finder (ADR-162): a background check a DM starts from the Assistant page.
//!
//! A check reads each focus page (the pages changed since the universe's last finished check, or
//! all of them) with the pages connected to it, as the DM who started it sees them, rendered by
//! the same Lore Markdown renderer agents read. It asks the Assistant's model once per focus page,
//! with no chat and no tool loop: the model answers through one tool whose arguments are the plot
//! holes (`loreforge_domain::plot_holes`). Each page's answer is stored as soon as it comes, so a
//! DM sees the list grow and keeps what was found if the check stops.
//!
//! One check runs at a time on the server. Each page waits for a model slot like a chat turn, so
//! people chatting are served between two pages. A check is running only while this server holds
//! it ([`PlotHoles`]); a row a stopped server left reads as interrupted.

use std::sync::{Arc, Mutex, PoisonError};

use futures_util::StreamExt;
use loreforge_domain::accounts::Role;
use loreforge_domain::pages::page_markdown;
use loreforge_domain::plot_holes::{
    CheckReason, CheckStatus, FindingKey, FindingPage, KEEP_CHECKS, MAX_NEIGHBORS, MAX_PAGES_PER_CHECK,
    NewFinding, PlotHoleScope, ReadPages, SYSTEM_PROMPT, pages_json, parse_findings, parse_text_answer,
    repeats, report_tool, user_prompt,
};
use loreforge_domain::suggestions::SuggestionLanguage;
use loreforge_domain::viewer::Viewer;
use serde_json::Value;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::AuthSession;
use crate::chat::provider::{ModelError, ModelEvent, ModelMessage, ModelRequest, ModelTool, Rejection};
use crate::chat::{Active, prompt_chars};
use crate::http::ApiError;
use crate::repo::plot_holes::{self as repo, NewCheck, NewFindingRow};
use crate::repo::users;
use crate::services::accounts::begin_dm_write;
use crate::services::content::{load_universe, page_view};

/// The model failing on this many pages in a row ends the check: something is wrong with it.
const MAX_FAILURES_IN_A_ROW: u32 = 3;
/// A prompt within this share of the context (1/16) may have been cut at its start by the model
/// server (as in the chat).
const CONTEXT_MARGIN_DIVISOR: usize = 16;

/// The check running on this server, if any. Cheap to clone; every clone shares the slot.
#[derive(Clone, Default)]
pub struct PlotHoles {
    running: Arc<Mutex<Option<Running>>>,
}

struct Running {
    id: Uuid,
    cancel: CancellationToken,
}

impl std::fmt::Debug for PlotHoles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlotHoles")
            .field("running", &self.running())
            .finish()
    }
}

impl PlotHoles {
    /// The check this server runs now.
    pub fn running(&self) -> Option<Uuid> {
        self.slot().as_ref().map(|running| running.id)
    }

    /// Takes the one slot for `id`; `None` while another check holds it.
    fn claim(&self, id: Uuid) -> Option<CancellationToken> {
        let mut slot = self.slot();
        if slot.is_some() {
            return None;
        }
        let cancel = CancellationToken::new();
        *slot = Some(Running {
            id,
            cancel: cancel.clone(),
        });
        Some(cancel)
    }

    /// Asks the running check `id` to stop; `false` when it isn't the one running.
    pub fn stop(&self, id: Uuid) -> bool {
        match self.slot().as_ref() {
            Some(running) if running.id == id => {
                running.cancel.cancel();
                true
            }
            _ => false,
        }
    }

    fn release(&self, id: Uuid) {
        let mut slot = self.slot();
        if slot.as_ref().is_some_and(|running| running.id == id) {
            *slot = None;
        }
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What a DM asks for.
#[derive(Debug, Clone, Copy)]
pub struct Start {
    pub universe: Uuid,
    pub scope: PlotHoleScope,
    pub language: SuggestionLanguage,
}

/// Starts a check and returns its id once it is stored; the pages are read in the background.
/// 409 `plot_holes_running` while one runs, 404 for an unknown universe, 422
/// `plot_holes_nothing_to_check` when no page is to be read, 503 `plot_holes_unavailable` without
/// the Assistant.
pub async fn start(state: &AppState, auth: &AuthSession, start: Start) -> Result<Uuid, ApiError> {
    if !state.chat.available() {
        return Err(ApiError::plot_holes_unavailable());
    }
    let id = Uuid::now_v7();
    let cancel = state
        .plot_holes
        .claim(id)
        .ok_or_else(ApiError::plot_holes_running)?;
    match store_start(state, auth, id, start).await {
        Ok(focus) => {
            let dm = Viewer::new(auth.user_id, Role::Dm);
            let job_state = state.clone();
            state.chat.spawn_tracked(async move {
                run(job_state, id, start, dm, focus, cancel).await;
            });
            tracing::info!(user = %auth.user_id, check = %id, "plot hole check started");
            Ok(id)
        }
        Err(err) => {
            state.plot_holes.release(id);
            Err(err)
        }
    }
}

/// Stores the new check under the write lock and returns its focus pages.
async fn store_start(
    state: &AppState,
    auth: &AuthSession,
    id: Uuid,
    start: Start,
) -> Result<Vec<Uuid>, ApiError> {
    let mut tx = begin_dm_write(state, auth).await?;
    load_universe(&mut tx, &auth.viewer(), start.universe)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let since = match start.scope {
        PlotHoleScope::Changed => repo::last_done(&mut *tx, start.universe).await?,
        PlotHoleScope::All => None,
    };
    let mut pages = repo::changed_pages(&mut *tx, start.universe, since).await?;
    if pages.is_empty() {
        return Err(ApiError::plot_holes_nothing_to_check());
    }
    let left_out = pages.len().saturating_sub(MAX_PAGES_PER_CHECK);
    pages.truncate(MAX_PAGES_PER_CHECK);
    let now = state.clock.now_ms();
    repo::insert_check(
        &mut tx,
        &NewCheck {
            id,
            universe: start.universe,
            started_by: auth.user_id,
            scope: start.scope,
            since,
            pages_total: u32::try_from(pages.len()).unwrap_or(u32::MAX),
            pages_left_out: u32::try_from(left_out).unwrap_or(u32::MAX),
            now,
        },
    )
    .await?;
    repo::prune_checks(&mut tx, KEEP_CHECKS as i64).await?;
    tx.commit().await?;
    Ok(pages)
}

/// How a check ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Done,
    Stopped,
    Interrupted,
    Failed(CheckReason),
}

async fn run(
    state: AppState,
    id: Uuid,
    start: Start,
    dm: Viewer,
    focus: Vec<Uuid>,
    cancel: CancellationToken,
) {
    let end = match read_pages(&state, id, start, &dm, &focus, &cancel).await {
        Ok(end) => end,
        Err(err) => {
            tracing::warn!(check = %id, error = ?err, "a plot hole check failed");
            End::Failed(CheckReason::ModelFailed)
        }
    };
    let (status, reason) = match end {
        End::Done => (CheckStatus::Done, None),
        End::Stopped => (CheckStatus::Stopped, None),
        End::Interrupted => (CheckStatus::Interrupted, None),
        End::Failed(reason) => (CheckStatus::Failed, Some(reason)),
    };
    let stored = async {
        let mut tx = state.db.write().await?;
        repo::finish(&mut tx, id, status, reason, state.clock.now_ms()).await?;
        tx.commit().await
    }
    .await;
    if let Err(err) = stored {
        tracing::warn!(check = %id, error = %err, "a plot hole check's end could not be stored");
    }
    state.plot_holes.release(id);
    tracing::info!(check = %id, status = status.as_str(), "plot hole check ended");
}

/// What became of one page.
enum PageOutcome {
    /// The page's plot holes (maybe none).
    Read(Vec<NewFinding>),
    /// The page is gone (trashed since the check started): nothing to read.
    Gone,
    /// The model gave nothing usable for it.
    Failed,
}

/// Why the pages stopped being read before the last one.
enum Halt {
    Cancelled,
    Shutdown,
    Reason(CheckReason),
}

async fn read_pages(
    state: &AppState,
    id: Uuid,
    start: Start,
    dm: &Viewer,
    focus: &[Uuid],
    cancel: &CancellationToken,
) -> Result<End, ApiError> {
    // Reports made earlier in this check, and those a DM dismissed before: never stored twice.
    let mut known: Vec<FindingKey> = repo::dismissed_keys(&state.db.reader, start.universe).await?;
    let mut seq: i64 = 0;
    let (mut done, mut failed, mut in_a_row) = (0_u32, 0_u32, 0_u32);
    for &page in focus {
        if cancel.is_cancelled() {
            return Ok(End::Stopped);
        }
        if state.shutdown.is_cancelled() {
            return Ok(End::Interrupted);
        }
        // Whoever started it must still be an active DM: the pages are read as a DM sees them.
        if !still_dm(state, dm.user_id).await? {
            return Ok(End::Stopped);
        }
        let outcome = match read_page(state, start, dm, page, cancel).await {
            Ok(outcome) => outcome,
            Err(Halt::Cancelled) => return Ok(End::Stopped),
            Err(Halt::Shutdown) => return Ok(End::Interrupted),
            Err(Halt::Reason(reason)) => return Ok(End::Failed(reason)),
        };
        let mut tx = state.db.write().await?;
        match outcome {
            PageOutcome::Read(findings) => {
                in_a_row = 0;
                for finding in findings {
                    if repeats(&finding, &known) {
                        continue;
                    }
                    let pages = pages_json(&finding.pages);
                    let stored = repo::insert_finding(
                        &mut tx,
                        &NewFindingRow {
                            id: Uuid::now_v7(),
                            check: id,
                            seq,
                            kind: finding.kind,
                            title: &finding.title,
                            detail: &finding.detail,
                            pages: &pages,
                        },
                    )
                    .await?;
                    if !stored {
                        // The check was deleted, or closed by a newer server start.
                        return Ok(End::Stopped);
                    }
                    seq += 1;
                    known.push(FindingKey::of(&finding));
                }
            }
            PageOutcome::Gone => in_a_row = 0,
            PageOutcome::Failed => {
                failed += 1;
                in_a_row += 1;
            }
        }
        done += 1;
        repo::set_progress(&mut tx, id, done, failed).await?;
        tx.commit().await?;
        if in_a_row >= MAX_FAILURES_IN_A_ROW {
            return Ok(End::Failed(CheckReason::ModelFailed));
        }
    }
    Ok(End::Done)
}

async fn still_dm(state: &AppState, user: Uuid) -> Result<bool, ApiError> {
    Ok(users::find(&state.db.reader, user)
        .await?
        .is_some_and(|row| row.active && row.role == Role::Dm.as_str()))
}

/// The focus page and the pages connected to it, as the DM sees them now.
struct Bundle {
    read: ReadPages,
    focus: String,
    neighbors: Vec<String>,
}

async fn bundle(
    state: &AppState,
    universe: Uuid,
    dm: &Viewer,
    page: Uuid,
) -> Result<Option<Bundle>, ApiError> {
    let mut tx = state.db.reader.begin().await?;
    let focus = match page_view(&mut tx, dm, page).await {
        Ok(view) => view,
        Err(err) if err.code() == "not_found" => return Ok(None),
        Err(err) => return Err(err),
    };
    // A DM's view names the players a secret block is for: the model needs them to judge who
    // knows what.
    let names = users::display_names(&mut *tx).await?;
    let lookup = |id: Uuid| names.get(&id).cloned();
    let ids = repo::neighbors(&mut *tx, page, universe, MAX_NEIGHBORS as i64).await?;
    let mut others = Vec::new();
    let mut neighbors = Vec::new();
    for id in ids {
        match page_view(&mut tx, dm, id).await {
            Ok(view) => {
                others.push(FindingPage {
                    id,
                    title: view.get().title.clone(),
                });
                neighbors.push(page_markdown(&view, &lookup, None));
            }
            Err(err) if err.code() == "not_found" => {}
            Err(err) => return Err(err),
        }
    }
    Ok(Some(Bundle {
        read: ReadPages {
            focus: FindingPage {
                id: page,
                title: focus.get().title.clone(),
            },
            others,
        },
        focus: page_markdown(&focus, &lookup, None),
        neighbors,
    }))
}

async fn read_page(
    state: &AppState,
    start: Start,
    dm: &Viewer,
    page: Uuid,
    cancel: &CancellationToken,
) -> Result<PageOutcome, Halt> {
    let bundle = match bundle(state, start.universe, dm, page).await {
        Ok(Some(bundle)) => bundle,
        Ok(None) => return Ok(PageOutcome::Gone),
        Err(err) => {
            tracing::warn!(error = ?err, "a page could not be read for a plot hole check");
            return Ok(PageOutcome::Failed);
        }
    };
    // One read: a refresh between here and the model call never mixes two models.
    let active = state.chat.active();
    if !active.available {
        return Err(Halt::Reason(CheckReason::AssistantOff));
    }
    let (name, description, parameters) = report_tool();
    let tool = ModelTool {
        name: name.to_owned(),
        description: description.to_owned(),
        parameters,
    };
    let num_ctx = active.limits.num_ctx as usize;
    let fixed = SYSTEM_PROMPT.chars().count() + description.len() + tool.parameters.to_string().len();
    let budget = prompt_chars(num_ctx).saturating_sub(fixed);
    let request = ModelRequest {
        system: SYSTEM_PROMPT.to_owned(),
        messages: vec![ModelMessage::User(user_prompt(
            &bundle.focus,
            &bundle.neighbors,
            start.language,
            budget,
        ))],
        tools: vec![tool],
    };
    let answer = ask(state, &active, request, cancel).await?;
    let findings = answer
        .and_then(|answer| parse_findings(&answer, &bundle.read))
        .map_or(PageOutcome::Failed, PageOutcome::Read);
    Ok(findings)
}

/// Asks the model and returns the arguments of its answer (the tool's, or the JSON in its text):
/// `None` when it failed or gave nothing usable.
async fn ask(
    state: &AppState,
    active: &Active,
    request: ModelRequest,
    cancel: &CancellationToken,
) -> Result<Option<Value>, Halt> {
    // The chat's slots: one model serves both, first come first served, so a chat waiting for the
    // model gets it between two pages.
    let slots = Arc::clone(&active.slots);
    let _permit = tokio::select! {
        () = cancel.cancelled() => return Err(Halt::Cancelled),
        () = state.shutdown.cancelled() => return Err(Halt::Shutdown),
        permit = slots.acquire_owned() => match permit {
            Ok(permit) => permit,
            Err(_) => return Err(Halt::Reason(CheckReason::AssistantOff)),
        },
    };
    // The switch may have gone off while the page waited.
    if !state.chat.available() {
        return Err(Halt::Reason(CheckReason::AssistantOff));
    }
    let num_ctx = active.limits.num_ctx as usize;
    let deadline = Instant::now() + active.limits.turn_budget;
    let provider = Arc::clone(&active.provider);
    let collect = async {
        let mut stream = provider.stream(request).await?;
        let mut text = String::new();
        let mut answer: Option<Value> = None;
        while let Some(item) = stream.next().await {
            match item? {
                ModelEvent::Text(delta) => text.push_str(&delta),
                ModelEvent::ToolCall(call) => {
                    if call.name == loreforge_domain::plot_holes::REPORT_TOOL && answer.is_none() {
                        answer = Some(call.arguments);
                    }
                }
                ModelEvent::Done { usage } => {
                    if let Some(usage) = usage
                        && usage.prompt_tokens as usize >= num_ctx - num_ctx / CONTEXT_MARGIN_DIVISOR
                    {
                        tracing::warn!(
                            provider = provider.kind(),
                            prompt_tokens = usage.prompt_tokens,
                            num_ctx,
                            "a plot hole prompt filled the model's context"
                        );
                        return Ok(None);
                    }
                    return Ok(answer.or_else(|| parse_text_answer(&text)));
                }
            }
        }
        Err(ModelError::Truncated)
    };
    let result = tokio::select! {
        () = cancel.cancelled() => return Err(Halt::Cancelled),
        () = state.shutdown.cancelled() => return Err(Halt::Shutdown),
        result = tokio::time::timeout_at(deadline, collect) => result,
    };
    match result {
        Ok(Ok(answer)) => {
            if answer.is_none() {
                tracing::warn!(
                    provider = provider.kind(),
                    "the plot hole model gave no usable answer"
                );
            }
            Ok(answer)
        }
        Ok(Err(ModelError::Rejected(Rejection::Budget))) => Err(Halt::Reason(CheckReason::CloudLimit)),
        Ok(Err(err)) => {
            tracing::warn!(provider = provider.kind(), error = ?err, "the plot hole model failed");
            Ok(None)
        }
        Err(_) => {
            tracing::warn!(
                provider = provider.kind(),
                "the plot hole model took too long on a page"
            );
            Ok(None)
        }
    }
}

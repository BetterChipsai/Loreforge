//! DM suggestions (ADR-156): one call to the Assistant's language model, without a chat and without
//! a tool loop. The model is offered a single tool whose arguments are the answer; a model that
//! writes text instead is read leniently (`loreforge_domain::suggestions::parse_text_answer`).
//!
//! What the model reads is built here from projections only: the page and the player's own
//! characters as that player sees them, rendered by the same Lore Markdown renderer agents read.
//! The passage and the approach come from the DM, who is the only one who reads the answer.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use loreforge_domain::accounts::Role;
use loreforge_domain::pages::{page_markdown, page_markdown_in_order};
use loreforge_domain::suggestions::{
    Ask, DcStepView, PromptInput, SuggestionLanguage, answer_tool, system_prompt, user_prompt,
};
use loreforge_domain::viewer::Viewer;
use serde_json::Value;
use tokio::time::Instant;
use uuid::Uuid;

use crate::app::AppState;
use crate::chat::prompt_chars;
use crate::chat::provider::{ModelEvent, ModelMessage, ModelRequest, ModelTool};
use crate::http::ApiError;
use crate::repo::users;
use crate::services::content::page_view;
use crate::services::home::home_view;

/// How long a suggestion waits for the model, behind chat turns and other suggestions.
pub const QUEUE_WAIT: Duration = Duration::from_secs(60);
/// The longest a suggestion may take once it holds the model, whatever the chat's budget: the
/// chat's default turn budget, because the model thinks before it answers (ADR-159).
pub const MAX_BUDGET: Duration = Duration::from_secs(300);
/// A prompt within this share of the context (1/16) may have been cut at its start by the model
/// server (as in the chat).
const CONTEXT_MARGIN_DIVISOR: usize = 16;
/// The player's characters the model reads, at most.
const MAX_CHARACTERS: usize = 2;
/// The parts of a character page that say who the character is and what they know and can do, most
/// telling first: a long sheet is cut from the end to fit the prompt. Quick facts hold the
/// languages, the species, the occupation and the level; Possessions the skills, stats and spells;
/// Personality the savvies and ineptitudes; Appearance the special abilities and equipment.
const CHARACTER_SECTIONS: [&str; 7] = [
    "quickFacts",
    "possessions",
    "Overview",
    "mindHistory",
    "personality",
    "social",
    "appearance",
];

/// What the model is told about the player and the page.
pub struct Context {
    pub page_title: String,
    pub player_name: String,
    /// The page as the player sees it, or `None` when they can't see it.
    pub known_page: Option<String>,
    pub characters: Vec<String>,
}

/// An active player's id, or the 422 a request naming anyone else gets.
pub async fn require_player(state: &AppState, player: Uuid) -> Result<Viewer, ApiError> {
    if users::is_active_player(&state.db.reader, player).await? {
        Ok(Viewer::new(player, Role::Player))
    } else {
        Err(ApiError::invalid_field(
            "unknown_player",
            "Choose an active player.",
            "playerId",
        ))
    }
}

/// Whether `player` can see the page now.
pub async fn player_sees(state: &AppState, player: &Viewer, page: Uuid) -> Result<bool, ApiError> {
    let mut tx = state.db.reader.begin().await?;
    match page_view(&mut tx, player, page).await {
        Ok(_) => Ok(true),
        Err(err) if err.code() == "not_found" => Ok(false),
        Err(err) => Err(err),
    }
}

/// The page as the DM sees it (404 when missing or trashed) and what the player sees of it and of
/// their own characters.
pub async fn context(
    state: &AppState,
    dm: &Viewer,
    player: &Viewer,
    page: Uuid,
) -> Result<Context, ApiError> {
    let mut tx = state.db.reader.begin().await?;
    let page_title = page_view(&mut tx, dm, page).await?.get().title.clone();
    let player_name = users::display_names_of(&mut *tx, &[player.user_id])
        .await?
        .remove(&player.user_id)
        .unwrap_or_default();
    // The player's own view: no audience names, nothing they can't see (INV-2).
    let no_names = |_: Uuid| None;
    let known_page = match page_view(&mut tx, player, page).await {
        Ok(view) => Some(page_markdown(&view, &no_names, None)),
        Err(err) if err.code() == "not_found" => None,
        Err(err) => return Err(err),
    };
    let home = home_view(&mut tx, player).await?;
    let ids: Vec<Uuid> = home
        .get()
        .feed
        .iter()
        .flat_map(|feed| &feed.your_characters)
        .map(|character| character.id)
        .take(MAX_CHARACTERS)
        .collect();
    let mut characters = Vec::new();
    for id in ids {
        match page_view(&mut tx, player, id).await {
            Ok(view) => characters.push(page_markdown_in_order(&view, &no_names, &CHARACTER_SECTIONS)),
            Err(err) if err.code() == "not_found" => {}
            Err(err) => return Err(err),
        }
    }
    Ok(Context {
        page_title,
        player_name,
        known_page,
        characters,
    })
}

/// Asks the model and returns the arguments of its answer (the tool's, or what its text meant).
/// `steps` are the DC steps the DM was shown for a rolled check (knowledge only; may be empty).
pub async fn ask(
    state: &AppState,
    ask: Ask,
    language: SuggestionLanguage,
    selection: &str,
    approach: &str,
    steps: &[DcStepView],
    context: &Context,
) -> Result<Value, ApiError> {
    // One read: a refresh between here and the model call never mixes two models.
    let active = state.chat.active();
    if !active.has_model() {
        return Err(ApiError::suggestions_unavailable());
    }
    let limits = active.limits;
    let system = system_prompt(ask);
    let (name, description, parameters) = answer_tool(ask);
    let tool = ModelTool {
        name: name.to_owned(),
        description: description.to_owned(),
        parameters,
    };
    let num_ctx = limits.num_ctx as usize;
    let fixed = system.chars().count() + description.len() + tool.parameters.to_string().len();
    let budget = prompt_chars(num_ctx).saturating_sub(fixed);
    let user = user_prompt(
        &PromptInput {
            ask,
            language,
            player_name: &context.player_name,
            page_title: &context.page_title,
            selection,
            approach,
            known_page: context.known_page.as_deref(),
            characters: &context.characters,
            steps,
        },
        budget,
    );
    let request = ModelRequest {
        system,
        messages: vec![ModelMessage::User(user)],
        tools: vec![tool],
    };

    // The same slots as the chat: one GPU serves both, first come first served.
    let slots = Arc::clone(&active.slots);
    let _permit = tokio::select! {
        () = state.shutdown.cancelled() => return Err(ApiError::suggestions_unavailable()),
        permit = tokio::time::timeout(QUEUE_WAIT, slots.acquire_owned()) => match permit {
            Ok(Ok(permit)) => permit,
            Ok(Err(_)) => return Err(ApiError::internal("the model slots are closed")),
            Err(_) => return Err(ApiError::busy()),
        },
    };
    let deadline = Instant::now() + limits.turn_budget.min(MAX_BUDGET);
    let provider = Arc::clone(&active.provider);
    let collect = async {
        let mut stream = provider.stream(request).await.map_err(|err| {
            tracing::warn!(provider = provider.kind(), error = ?err, "the suggestion model failed");
            ApiError::suggestion_failed()
        })?;
        let mut text = String::new();
        let mut answer: Option<Value> = None;
        while let Some(item) = stream.next().await {
            match item {
                Ok(ModelEvent::Text(delta)) => text.push_str(&delta),
                Ok(ModelEvent::ToolCall(call)) => {
                    if call.name == name && answer.is_none() {
                        answer = Some(call.arguments);
                    }
                }
                Ok(ModelEvent::Done { usage }) => {
                    if let Some(usage) = usage
                        && usage.prompt_tokens as usize >= num_ctx - num_ctx / CONTEXT_MARGIN_DIVISOR
                    {
                        tracing::warn!(
                            provider = provider.kind(),
                            prompt_tokens = usage.prompt_tokens,
                            num_ctx,
                            "the suggestion prompt filled the model's context"
                        );
                        return Err(ApiError::suggestion_failed());
                    }
                    return Ok((answer, text));
                }
                Err(err) => {
                    tracing::warn!(provider = provider.kind(), error = ?err, "the suggestion model failed");
                    return Err(ApiError::suggestion_failed());
                }
            }
        }
        tracing::warn!(
            provider = provider.kind(),
            "the suggestion model's stream ended without done"
        );
        Err(ApiError::suggestion_failed())
    };
    let (answer, text) = tokio::select! {
        () = state.shutdown.cancelled() => return Err(ApiError::suggestions_unavailable()),
        result = tokio::time::timeout_at(deadline, collect) => match result {
            Ok(result) => result?,
            Err(_) => return Err(ApiError::suggestion_timeout()),
        },
    };
    match answer.or_else(|| loreforge_domain::suggestions::parse_text_answer(ask, &text)) {
        Some(answer) => Ok(answer),
        None => {
            tracing::warn!(
                provider = provider.kind(),
                "the suggestion model gave no usable answer"
            );
            Err(ApiError::suggestion_failed())
        }
    }
}

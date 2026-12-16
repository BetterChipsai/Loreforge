//! DM suggestions (ADR-156): from a passage the DM highlights, the checks that fit a player's attempt
//! to learn it, or what a roll earns; and the reveal of the edited text to that one player.
//!
//! DM only, in the DM's own view: every operation here is a POST or a PUT, which view-as refuses,
//! and the module's GET is the DM's own switch. While the module is off, the suggestion endpoints
//! answer 404 as if they did not exist.

use axum::extract::State;
use loreforge_domain::pages::PageView;
use loreforge_domain::richtext::Doc;
use loreforge_domain::suggestions::{
    Ask, CheckSuggestionsView, KnowledgeSuggestionView, Skill, SuggestionLanguage, SuggestionsGrant,
    SuggestionsModuleView, authorize_suggestions, insert_knowledge, knowledge_block, parse_approach,
    parse_checks, parse_knowledge, parse_knowledge_input, parse_label, parse_roll, parse_selection,
    parse_steps, project_suggestion,
};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::{AuthSession, RequireDm};
use crate::http::{ApiError, ApiJson, Reply};
use crate::repo::modules;
use crate::services::accounts::begin_dm_write;
use crate::services::actor::WriteActor;
use crate::services::content::{load_page, page_view, rich_text_error};
use crate::services::pages::{self as services, PagePatch};
use crate::suggestions::{self, Context};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(get_suggestions_module, set_suggestions_module))
        .routes(api_routes!(suggest_checks))
        .routes(api_routes!(suggest_knowledge))
        .routes(api_routes!(reveal_knowledge))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetSuggestionsModuleRequest {
    pub enabled: bool,
}

/// What the player wants to learn and how they try.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SuggestChecksRequest {
    /// The page the passage is on.
    pub page_id: Uuid,
    /// The player who wants to learn it.
    pub player_id: Uuid,
    /// The highlighted passage, 1 to 4000 characters.
    pub selection: String,
    /// How the player tries to find out, at most 1000 characters.
    #[serde(default)]
    pub approach: Option<String>,
    /// The language to write in (the DM's).
    #[serde(default)]
    pub language: SuggestionLanguage,
}

/// The same, with the roll the player made.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SuggestKnowledgeRequest {
    pub page_id: Uuid,
    pub player_id: Uuid,
    pub selection: String,
    #[serde(default)]
    pub approach: Option<String>,
    #[serde(default)]
    pub language: SuggestionLanguage,
    /// The skill or ability rolled.
    pub skill: Skill,
    /// The roll's total, -10 to 60.
    pub roll: i64,
    /// The DC steps the DM was shown for this skill, when the roll follows suggested checks for the
    /// same passage, player and approach: they decide what the total earns. At most 4, each a DC
    /// from 1 to 40 with 1 to 1200 characters of text.
    #[serde(default)]
    pub steps: Option<Vec<DcStepRequest>>,
}

/// One DC step as the checks suggestion gave it.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DcStepRequest {
    pub dc: i64,
    /// What the player learns on reaching this DC.
    pub learns: String,
}

/// The text to reveal, as the DM edited it.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevealKnowledgeRequest {
    pub page_id: Uuid,
    /// The one player who sees it.
    pub player_id: Uuid,
    /// The text, 1 to 4000 characters. A blank line starts a new paragraph.
    pub text: String,
    /// A caption only DMs see, at most 100 characters.
    #[serde(default)]
    pub label: Option<String>,
    /// The highlighted passage: the block goes right after the block it ends in, or at the end of
    /// the page's text when it isn't found there.
    #[serde(default)]
    pub selection: Option<String>,
    /// The index of the top-level block the passage ends in, as the client saw it; used only when
    /// that block holds the passage.
    #[serde(default)]
    pub block_index: Option<u32>,
}

fn grant(auth: &AuthSession) -> Result<SuggestionsGrant, ApiError> {
    authorize_suggestions(&auth.viewer()).map_err(|_| ApiError::forbidden())
}

/// 404 while the module is off, as if it did not exist.
async fn require_enabled(state: &AppState) -> Result<(), ApiError> {
    if modules::suggestions_enabled(&state.db.reader).await? {
        Ok(())
    } else {
        Err(ApiError::not_found())
    }
}

fn module_view(state: &AppState, grant: &SuggestionsGrant, enabled: bool) -> Reply<SuggestionsModuleView> {
    Reply::ok(project_suggestion(
        grant,
        SuggestionsModuleView {
            enabled,
            model_available: state.chat.model_available(),
        },
    ))
}

/// Whether DM suggestions are switched on, and whether a language model is set up (DM only).
#[utoipa::path(
    get, path = "/admin/modules/dm-suggestions", tag = "suggestions", operation_id = "getSuggestionsModule",
    security(("session" = [])),
    responses(
        (status = 200, description = "The switch.", body = SuggestionsModuleView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use suggestions.", body = ErrorEnvelope),
    ),
)]
pub async fn get_suggestions_module(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<SuggestionsModuleView>, ApiError> {
    let grant = grant(&auth)?;
    let enabled = modules::suggestions_enabled(&state.db.reader).await?;
    Ok(module_view(&state, &grant, enabled))
}

/// Switches DM suggestions on or off (DM only).
#[utoipa::path(
    put, path = "/admin/modules/dm-suggestions", tag = "suggestions", operation_id = "setSuggestionsModule",
    security(("session" = [])),
    request_body = SetSuggestionsModuleRequest,
    responses(
        (status = 200, description = "The switch.", body = SuggestionsModuleView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use suggestions.", body = ErrorEnvelope),
    ),
)]
pub async fn set_suggestions_module(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<SetSuggestionsModuleRequest>,
) -> Result<Reply<SuggestionsModuleView>, ApiError> {
    let grant = grant(&auth)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    modules::set_suggestions(&mut tx, request.enabled, state.clock.now_ms()).await?;
    tx.commit().await?;
    tracing::info!(user = %auth.user_id, enabled = request.enabled, "DM suggestions switched");
    Ok(module_view(&state, &grant, request.enabled))
}

/// Everything both suggestions start with: the switch, the rate limit, the inputs and the context.
async fn prepare(
    state: &AppState,
    auth: &AuthSession,
    page_id: Uuid,
    player_id: Uuid,
    selection: &str,
    approach: Option<&str>,
) -> Result<(SuggestionsGrant, String, String, Context), ApiError> {
    let grant = grant(auth)?;
    require_enabled(state).await?;
    let selection = parse_selection(selection)?;
    let approach = parse_approach(approach)?;
    if !state.chat.model_available() {
        return Err(ApiError::suggestions_unavailable());
    }
    // The chat's quota: both spend the same model.
    state.limits.check_chat(auth.user_id)?;
    let player = suggestions::require_player(state, player_id).await?;
    let context = suggestions::context(state, &auth.viewer(), &player, page_id).await?;
    Ok((grant, selection, approach, context))
}

/// Suggests the checks that fit a player's attempt to learn a passage, each with DC steps (DM only).
#[utoipa::path(
    post, path = "/suggestions/checks", tag = "suggestions", operation_id = "suggestChecks",
    security(("session" = [])),
    request_body = SuggestChecksRequest,
    responses(
        (status = 200, description = "The checks, best first.", body = CheckSuggestionsView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use suggestions.", body = ErrorEnvelope),
        (status = 404, description = "No such page, or the module is off.", body = ErrorEnvelope),
        (status = 422, description = "The passage, the approach or the player is invalid.", body = ErrorEnvelope),
        (status = 429, description = "Too many requests, or the model is busy.", body = ErrorEnvelope),
        (status = 502, description = "The model failed or gave nothing usable.", body = ErrorEnvelope),
        (status = 503, description = "No language model is set up.", body = ErrorEnvelope),
        (status = 504, description = "The model took too long.", body = ErrorEnvelope),
    ),
)]
pub async fn suggest_checks(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<SuggestChecksRequest>,
) -> Result<Reply<CheckSuggestionsView>, ApiError> {
    let (grant, selection, approach, context) = prepare(
        &state,
        &auth,
        request.page_id,
        request.player_id,
        &request.selection,
        request.approach.as_deref(),
    )
    .await?;
    let answer = suggestions::ask(
        &state,
        Ask::Checks,
        request.language,
        &selection,
        &approach,
        &[],
        &context,
    )
    .await?;
    let checks = parse_checks(&answer).ok_or_else(|| {
        tracing::warn!("the suggestion model's checks were unusable");
        ApiError::suggestion_failed()
    })?;
    Ok(Reply::ok(project_suggestion(
        &grant,
        CheckSuggestionsView {
            checks,
            player_can_see_page: context.known_page.is_some(),
        },
    )))
}

/// Suggests what a player learns from a roll, for the DM to edit and reveal (DM only).
#[utoipa::path(
    post, path = "/suggestions/knowledge", tag = "suggestions", operation_id = "suggestKnowledge",
    security(("session" = [])),
    request_body = SuggestKnowledgeRequest,
    responses(
        (status = 200, description = "The suggested text.", body = KnowledgeSuggestionView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use suggestions.", body = ErrorEnvelope),
        (status = 404, description = "No such page, or the module is off.", body = ErrorEnvelope),
        (status = 422, description = "The passage, the approach, the roll or the player is invalid.", body = ErrorEnvelope),
        (status = 429, description = "Too many requests, or the model is busy.", body = ErrorEnvelope),
        (status = 502, description = "The model failed or gave nothing usable.", body = ErrorEnvelope),
        (status = 503, description = "No language model is set up.", body = ErrorEnvelope),
        (status = 504, description = "The model took too long.", body = ErrorEnvelope),
    ),
)]
pub async fn suggest_knowledge(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<SuggestKnowledgeRequest>,
) -> Result<Reply<KnowledgeSuggestionView>, ApiError> {
    let roll = parse_roll(request.roll)?;
    let steps = parse_steps(
        request
            .steps
            .iter()
            .flatten()
            .map(|step| (step.dc, step.learns.as_str())),
    )?;
    let (grant, selection, approach, context) = prepare(
        &state,
        &auth,
        request.page_id,
        request.player_id,
        &request.selection,
        request.approach.as_deref(),
    )
    .await?;
    let ask = Ask::Knowledge {
        skill: request.skill,
        roll,
    };
    let answer = suggestions::ask(
        &state,
        ask,
        request.language,
        &selection,
        &approach,
        &steps,
        &context,
    )
    .await?;
    let (text, note) = parse_knowledge(&answer).ok_or_else(|| {
        tracing::warn!("the suggestion model's knowledge was unusable");
        ApiError::suggestion_failed()
    })?;
    Ok(Reply::ok(project_suggestion(
        &grant,
        KnowledgeSuggestionView {
            text,
            note,
            player_can_see_page: context.known_page.is_some(),
        },
    )))
}

/// Reveals a text to one player: a secret block only they (and DMs) see, right after the passage it
/// came from. The player must already see the page (DM only).
#[utoipa::path(
    post, path = "/suggestions/reveal", tag = "suggestions", operation_id = "revealKnowledge",
    security(("session" = [])),
    request_body = RevealKnowledgeRequest,
    responses(
        (status = 200, description = "The page with the new block.", body = PageView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use suggestions.", body = ErrorEnvelope),
        (status = 404, description = "No such page, or the module is off.", body = ErrorEnvelope),
        (status = 409, description = "The player can't see the page.", body = ErrorEnvelope),
        (status = 422, description = "The text, the label or the player is invalid, or the page's text would grow too large.", body = ErrorEnvelope),
    ),
)]
pub async fn reveal_knowledge(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<RevealKnowledgeRequest>,
) -> Result<Reply<PageView>, ApiError> {
    grant(&auth)?;
    require_enabled(&state).await?;
    let text = parse_knowledge_input(&request.text)?;
    let label = parse_label(request.label.as_deref())?;
    let player = suggestions::require_player(&state, request.player_id).await?;
    let viewer = auth.viewer();

    let mut tx = begin_dm_write(&state, &auth).await?;
    // The module, the player and what they see, again under the write lock.
    if !modules::suggestions_enabled(&mut *tx).await? {
        return Err(ApiError::not_found());
    }
    if !crate::repo::users::is_active_player(&mut *tx, player.user_id).await? {
        return Err(ApiError::invalid_field(
            "unknown_player",
            "Choose an active player.",
            "playerId",
        ));
    }
    let page = load_page(&mut tx, &viewer, request.page_id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    match page_view(&mut tx, &player, request.page_id).await {
        Ok(_) => {}
        Err(err) if err.code() == "not_found" => return Err(ApiError::suggestion_page_hidden()),
        Err(err) => return Err(err),
    }
    let block = knowledge_block(Uuid::now_v7(), player.user_id, label, &text);
    let body: Doc = insert_knowledge(
        &page.body,
        block,
        request.selection.as_deref(),
        request.block_index.map(|index| index as usize),
    )
    .map_err(|err| rich_text_error(&err, "text"))?;
    services::update_page(
        &mut tx,
        &WriteActor::session(&auth),
        state.clock.now_ms(),
        request.page_id,
        page.version,
        PagePatch {
            body: Some(body),
            ..PagePatch::default()
        },
    )
    .await?;
    let view = page_view(&mut tx, &viewer, request.page_id).await?;
    tx.commit().await?;
    state.derive.wake();
    tracing::info!(user = %auth.user_id, page = %request.page_id, "knowledge revealed to a player");
    Ok(Reply::ok(view))
}

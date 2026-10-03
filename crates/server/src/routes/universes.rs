//! Universes (SPEC §3): top-level containers with their own audience and an optional home page.
//! A hidden universe answers exactly like a missing one (INV-4).

use axum::extract::{Query, State};
use loreforge_domain::audience::Audience;
use loreforge_domain::pages::{
    ListCandidate, ListFilter, PageKind, PageListItemView, TreeNodeView, parse_summary, parse_universe_name,
    project_page_list, project_tree,
};
use loreforge_domain::policy::authorize_content_write;
use loreforge_domain::universes::{UniverseView, project_universe, project_universes};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::RequireDm;
use crate::clock::now_ms;
use crate::http::json::double_option;
use crate::http::{ApiError, ApiJson, ApiPath, CurrentViewer, NoContent, Reply};
use crate::repo::audience::ViewerKey;
use crate::repo::universes::{self, NewUniverse, UniverseUpdate};
use crate::repo::{pages, tags};
use crate::services::accounts::begin_dm_write;
use crate::services::content::{load_page, load_tree, load_universe, validate_audience};
use crate::services::derive;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(list_universes, create_universe))
        .routes(api_routes!(get_universe, update_universe, delete_universe))
        .routes(api_routes!(get_page_tree))
        .routes(api_routes!(list_pages))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateUniverseRequest {
    pub name: String,
    pub summary: Option<String>,
    /// Defaults to DM-only (ADR-022): publishing is explicit.
    pub audience: Option<Audience>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateUniverseRequest {
    pub name: Option<String>,
    /// `null` removes the summary.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<String>, nullable)]
    pub summary: Option<Option<String>>,
    pub audience: Option<Audience>,
    /// A page of this universe, or `null` for none.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Uuid>, nullable)]
    pub home_page_id: Option<Option<Uuid>>,
}

fn forbidden(_: loreforge_domain::accounts::NotPermitted) -> ApiError {
    ApiError::forbidden()
}

/// The universes the viewer can see.
#[utoipa::path(
    get, path = "/universes", tag = "universes", operation_id = "listUniverses",
    security(("session" = [])),
    responses((status = 200, description = "Universes, by name.", body = Vec<UniverseView>)),
)]
pub async fn list_universes(
    State(state): State<AppState>,
    current: CurrentViewer,
) -> Result<Reply<Vec<UniverseView>>, ApiError> {
    let rows = universes::list_visible(&state.db.reader, &ViewerKey::of(&current.viewer)).await?;
    let records = rows
        .into_iter()
        .map(universes::UniverseRow::into_record)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Reply::ok(project_universes(&current.viewer, &records)))
}

/// One universe.
#[utoipa::path(
    get, path = "/universes/{id}", tag = "universes", operation_id = "getUniverse",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Universe id")),
    responses(
        (status = 200, description = "The universe.", body = UniverseView),
        (status = 404, description = "No such universe, or the viewer can't see it.", body = ErrorEnvelope),
    ),
)]
pub async fn get_universe(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<UniverseView>, ApiError> {
    let mut conn = state.db.reader.acquire().await?;
    let (universe, home) = load_universe(&mut conn, &current.viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    project_universe(&current.viewer, &universe, home.as_ref())
        .map(Reply::ok)
        .ok_or_else(ApiError::not_found)
}

/// The navigation tree of a universe: every page the viewer can see, each under its nearest
/// visible ancestor.
#[utoipa::path(
    get, path = "/universes/{id}/tree", tag = "universes", operation_id = "getPageTree",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Universe id")),
    responses(
        (status = 200, description = "Visible pages, by title.", body = Vec<TreeNodeView>),
        (status = 404, description = "No such universe, or the viewer can't see it.", body = ErrorEnvelope),
    ),
)]
pub async fn get_page_tree(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<Vec<TreeNodeView>>, ApiError> {
    let mut tx = state.db.reader.begin().await?;
    let (universe, _) = load_universe(&mut tx, &current.viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let tree = load_tree(&mut tx, &current.viewer, &universe).await?;
    project_tree(&current.viewer, &universe, &tree)
        .map(Reply::ok)
        .ok_or_else(ApiError::not_found)
}

#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct ListPagesQuery {
    /// Only pages of this kind.
    #[param(inline)]
    pub kind: Option<PageKind>,
    /// Only pages whose type (characters, regions, sites) is this option key or free value, as the
    /// viewer may see it.
    #[serde(rename = "type")]
    #[param(rename = "type")]
    pub type_: Option<String>,
    /// Only pages whose status (characters, sites) is this option key or free value, as the viewer
    /// may see it.
    pub status: Option<String>,
    /// Only pages with this tag (among the tags the viewer may see).
    pub tag: Option<String>,
}

/// A universe's pages the viewer can see, with their visible quick facts: e.g. characters with
/// filters, sessions by number (SPEC §10). Filters match only what the viewer may see.
#[utoipa::path(
    get, path = "/universes/{id}/pages", tag = "universes", operation_id = "listPages",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Universe id"), ListPagesQuery),
    responses(
        (status = 200, description = "Matching pages: session logs by number, the rest by title.", body = Vec<PageListItemView>),
        (status = 404, description = "No such universe, or the viewer can't see it.", body = ErrorEnvelope),
        (status = 422, description = "The list parameters are not valid.", body = ErrorEnvelope),
    ),
)]
pub async fn list_pages(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath(id): ApiPath<Uuid>,
    query: Result<Query<ListPagesQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Reply<Vec<PageListItemView>>, ApiError> {
    let Query(query) = query.map_err(|_| {
        ApiError::new(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_query",
            "The list parameters are not valid.",
        )
    })?;
    let viewer = current.viewer;
    let mut tx = state.db.reader.begin().await?;
    let (universe, _) = load_universe(&mut tx, &viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let rows = pages::list_visible(
        &mut *tx,
        &ViewerKey::of(&viewer),
        id,
        query.kind.map(PageKind::as_str),
    )
    .await?;
    let mut tags = tags::for_universe(&mut *tx, id).await?;
    let candidates = rows
        .into_iter()
        .map(|row| {
            let node = row.node()?;
            Ok(ListCandidate {
                sheet: pages::load_sheet(node.kind, row.sheet.as_deref())?,
                tags: tags.remove(&node.id).unwrap_or_default(),
                node,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let filter = ListFilter {
        kind: query.kind,
        type_: query.type_,
        status: query.status,
        tag: query.tag,
    };
    project_page_list(&viewer, &universe, &candidates, &filter)
        .map(Reply::ok)
        .ok_or_else(ApiError::not_found)
}

/// Creates a universe. It starts DM-only unless an audience is given.
#[utoipa::path(
    post, path = "/universes", tag = "universes", operation_id = "createUniverse",
    security(("session" = [])),
    request_body = CreateUniverseRequest,
    responses(
        (status = 201, description = "The new universe.", body = UniverseView),
        (status = 403, description = "Only DMs create universes.", body = ErrorEnvelope),
    ),
)]
pub async fn create_universe(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<CreateUniverseRequest>,
) -> Result<Reply<UniverseView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let name = parse_universe_name(&request.name)?;
    let summary = parse_summary(request.summary.as_deref())?;
    let audience = request.audience.unwrap_or_default();

    let id = Uuid::now_v7();
    let mut tx = begin_dm_write(&state, &auth).await?;
    validate_audience(&mut tx, &audience).await?;
    universes::insert(
        &mut tx,
        &NewUniverse {
            id,
            name: &name,
            summary: summary.as_deref(),
            audience: &audience,
            created_by: auth.user_id,
            now: now_ms(),
        },
    )
    .await?;
    let (universe, home) = load_universe(&mut tx, &viewer, id)
        .await?
        .ok_or_else(|| ApiError::internal("universe vanished after insert"))?;
    tx.commit().await?;
    project_universe(&viewer, &universe, home.as_ref())
        .map(Reply::created)
        .ok_or_else(ApiError::not_found)
}

/// Renames a universe, changes its audience or sets its home page.
#[utoipa::path(
    patch, path = "/universes/{id}", tag = "universes", operation_id = "updateUniverse",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Universe id")),
    request_body = UpdateUniverseRequest,
    responses(
        (status = 200, description = "The updated universe.", body = UniverseView),
        (status = 403, description = "Only DMs change universes.", body = ErrorEnvelope),
        (status = 404, description = "No such universe.", body = ErrorEnvelope),
    ),
)]
pub async fn update_universe(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdateUniverseRequest>,
) -> Result<Reply<UniverseView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let name = request.name.as_deref().map(parse_universe_name).transpose()?;
    let summary = request
        .summary
        .map(|summary| parse_summary(summary.as_deref()))
        .transpose()?;

    let mut tx = begin_dm_write(&state, &auth).await?;
    let (universe, _) = load_universe(&mut tx, &viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    // Only a changed audience is checked: a listed player promoted later mustn't block a rename.
    let audience = match request.audience {
        Some(audience) => {
            validate_audience(&mut tx, &audience).await?;
            audience
        }
        None => universe.audience.clone(),
    };
    let home_page_id = match request.home_page_id {
        None => universe.home_page_id,
        Some(None) => None,
        Some(Some(page_id)) => {
            let page = load_page(&mut tx, &viewer, page_id).await?;
            if page.is_none_or(|page| page.universe_id != id) {
                return Err(ApiError::invalid_field(
                    "invalid_home_page",
                    "The home page must be a page of this universe.",
                    "homePageId",
                ));
            }
            Some(page_id)
        }
    };
    let name = name.unwrap_or_else(|| universe.name.clone());
    let summary = summary.unwrap_or_else(|| universe.summary.clone());
    universes::update(
        &mut tx,
        id,
        &UniverseUpdate {
            name: &name,
            summary: summary.as_deref(),
            audience: &audience,
            home_page_id,
            now: now_ms(),
        },
    )
    .await?;
    // Who may see its pages may have changed: narrowing applies now, the rest is queued (ADR-117).
    derive::universe_audience_changed(&mut tx, id, &universe.audience, &audience, state.clock.now_ms())
        .await?;
    let (universe, home) = load_universe(&mut tx, &viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    tx.commit().await?;
    state.derive.wake();
    project_universe(&viewer, &universe, home.as_ref())
        .map(Reply::ok)
        .ok_or_else(ApiError::not_found)
}

/// Deletes an empty universe (no pages, not even in the trash).
#[utoipa::path(
    delete, path = "/universes/{id}", tag = "universes", operation_id = "deleteUniverse",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Universe id")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 403, description = "Only DMs delete universes.", body = ErrorEnvelope),
        (status = 404, description = "No such universe.", body = ErrorEnvelope),
        (status = 409, description = "The universe still has pages or maps.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_universe(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    authorize_content_write(&auth.viewer()).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    if universes::content_count(&mut *tx, id).await? > 0 {
        return Err(ApiError::conflict(
            "universe_not_empty",
            "Move or delete this universe's pages and maps (and empty the pages from the trash) first.",
        ));
    }
    if !universes::delete(&mut tx, id).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    Ok(NoContent::new())
}

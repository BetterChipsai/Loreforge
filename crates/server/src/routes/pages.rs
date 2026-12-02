//! Pages (SPEC §5.1): create, read, update with optimistic concurrency, trash and restore,
//! revisions. Reads answer hidden, trashed and missing pages with the same 404 (INV-4).

use axum::extract::State;
use loreforge_domain::audience::Audience;
use loreforge_domain::pages::{
    PageImage, PageKind, PageView, RevisionDetailView, RevisionSummaryView, Title, TrashedPageView,
    UniverseLinkView, parse_summary, project_revision, project_revisions, project_trash,
};
use loreforge_domain::policy::authorize_content_write;
use loreforge_domain::richtext::Doc;
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use serde_json::Value;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::RequireDm;
use crate::clock::datetime;
use crate::http::json::double_option;
use crate::http::{ApiError, ApiJson, ApiPath, CurrentViewer, NoContent, Reply};
use crate::repo::pages;
use crate::repo::{revisions, users};
use crate::services::accounts::begin_dm_write;
use crate::services::actor::WriteActor;
use crate::services::content::{
    TRASH_RETENTION_MS, load_page, page_view, parse_sheet, relations_at, snapshot_of, validate_body,
};
use crate::services::derive;
use crate::services::pages as services;
use crate::services::pages::{NewPage, PagePatch, SheetInput};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(create_page))
        .routes(api_routes!(get_page, update_page, trash_page))
        .routes(api_routes!(list_revisions))
        .routes(api_routes!(get_revision))
        .routes(api_routes!(restore_revision))
        .routes(api_routes!(list_trash))
        .routes(api_routes!(restore_page))
        .routes(api_routes!(purge_page))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreatePageRequest {
    pub universe_id: Uuid,
    pub title: String,
    /// Defaults to a generic article.
    pub kind: Option<PageKind>,
    pub parent_id: Option<Uuid>,
    pub summary: Option<String>,
    /// The page's image: a portrait or cover (SPEC §5.1).
    pub image: Option<PageImageInput>,
    /// TipTap JSON (SPEC §5.2); defaults to an empty document.
    #[schema(value_type = Option<loreforge_domain::richtext::Doc>)]
    pub body: Option<Value>,
    /// Defaults to DM-only (INV-6): publishing is explicit.
    pub audience: Option<Audience>,
    pub tags: Option<Vec<String>>,
    /// The kind's sheet (SPEC §6); defaults to an empty one. Generic articles have none.
    #[schema(value_type = Option<loreforge_domain::kinds::Sheet>)]
    pub sheet: Option<Value>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdatePageRequest {
    /// The version this change is based on (409 `version_conflict` if the page moved on).
    pub version: i64,
    pub title: Option<String>,
    /// `null` removes the summary.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<String>, nullable)]
    pub summary: Option<Option<String>>,
    /// The page's image: a portrait or cover (SPEC §5.1). `null` removes it.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<PageImageInput>, nullable)]
    pub image: Option<Option<PageImageInput>>,
    #[schema(value_type = Option<loreforge_domain::richtext::Doc>)]
    pub body: Option<Value>,
    pub tags: Option<Vec<String>>,
    /// `null` moves the page to the top level.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Uuid>, nullable)]
    pub parent_id: Option<Option<Uuid>>,
    pub audience: Option<Audience>,
    /// The whole sheet, replacing the stored one (the page view's `sheet` can be sent back as is).
    #[schema(value_type = Option<loreforge_domain::kinds::Sheet>)]
    pub sheet: Option<Value>,
}

/// An uploaded image to use as a page's image, with what a screen reader reads in its place.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageImageInput {
    pub asset_id: Uuid,
    /// At most 500 characters on one line. Absent or blank: the page's title stands in.
    pub alt: Option<String>,
}

impl PageImageInput {
    fn parse(self) -> Result<PageImage, ApiError> {
        Ok(PageImage::parse(self.asset_id, self.alt.as_deref())?)
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestoreRevisionRequest {
    pub version: i64,
    /// Set after the DM confirmed that restoring may show hidden content to players.
    #[serde(default)]
    pub confirm_widening: bool,
}

fn forbidden(_: loreforge_domain::accounts::NotPermitted) -> ApiError {
    ApiError::forbidden()
}

/// Creates a page. It starts DM-only unless an audience is given (INV-6).
#[utoipa::path(
    post, path = "/pages", tag = "pages", operation_id = "createPage",
    security(("session" = [])),
    request_body = CreatePageRequest,
    responses(
        (status = 201, description = "The new page.", body = PageView),
        (status = 403, description = "Only DMs create pages.", body = ErrorEnvelope),
    ),
)]
pub async fn create_page(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<CreatePageRequest>,
) -> Result<Reply<PageView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let title = Title::parse(&request.title)?;
    let summary = parse_summary(request.summary.as_deref())?;
    let image = request.image.map(PageImageInput::parse).transpose()?;
    let body = request
        .body
        .as_ref()
        .map(validate_body)
        .transpose()?
        .unwrap_or_default();
    let kind = request.kind.unwrap_or(PageKind::Generic);
    let audience = request.audience.unwrap_or_default();
    let sheet = parse_sheet(kind, request.sheet)?;

    let mut tx = begin_dm_write(&state, &auth).await?;
    let now = state.clock.now_ms();
    let id = services::create_page(
        &mut tx,
        &WriteActor::session(&auth),
        now,
        NewPage {
            universe_id: request.universe_id,
            kind,
            title,
            summary,
            image,
            parent_id: request.parent_id,
            body,
            audience,
            tags: request.tags,
            sheet,
        },
    )
    .await?;
    let view = page_view(&mut tx, &viewer, id).await?;
    tx.commit().await?;
    Ok(Reply::created(view))
}

/// A page as the viewer may see it.
#[utoipa::path(
    get, path = "/pages/{id}", tag = "pages", operation_id = "getPage",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Page id")),
    responses(
        (status = 200, description = "The page.", body = PageView),
        (status = 404, description = "No such page, or the viewer can't see it.", body = ErrorEnvelope),
    ),
)]
pub async fn get_page(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<PageView>, ApiError> {
    let mut tx = state.db.reader.begin().await?;
    Ok(Reply::ok(page_view(&mut tx, &current.viewer, id).await?))
}

/// Changes a page. Send the `version` the change is based on; a stale one gets 409.
#[utoipa::path(
    patch, path = "/pages/{id}", tag = "pages", operation_id = "updatePage",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Page id")),
    request_body = UpdatePageRequest,
    responses(
        (status = 200, description = "The updated page.", body = PageView),
        (status = 403, description = "Only DMs change pages.", body = ErrorEnvelope),
        (status = 404, description = "No such page (or it is in the trash).", body = ErrorEnvelope),
        (status = 409, description = "The page changed since `version`.", body = ErrorEnvelope),
    ),
)]
pub async fn update_page(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdatePageRequest>,
) -> Result<Reply<PageView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let title = request.title.as_deref().map(Title::parse).transpose()?;
    let summary = request
        .summary
        .map(|summary| parse_summary(summary.as_deref()))
        .transpose()?;
    let image = request
        .image
        .map(|image| image.map(PageImageInput::parse).transpose())
        .transpose()?;
    let body: Option<Doc> = request.body.as_ref().map(validate_body).transpose()?;

    let mut tx = begin_dm_write(&state, &auth).await?;
    services::update_page(
        &mut tx,
        &WriteActor::session(&auth),
        state.clock.now_ms(),
        id,
        request.version,
        PagePatch {
            title,
            summary,
            image,
            body,
            tags: request.tags,
            parent_id: request.parent_id,
            audience: request.audience,
            sheet: request.sheet.map(SheetInput::Raw),
        },
    )
    .await?;
    let view = page_view(&mut tx, &viewer, id).await?;
    tx.commit().await?;
    state.derive.wake();
    Ok(Reply::ok(view))
}

/// Moves a page to the trash. It is hidden from everyone until restored, and purged after 30 days.
#[utoipa::path(
    delete, path = "/pages/{id}", tag = "pages", operation_id = "trashPage",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Page id")),
    responses(
        (status = 204, description = "In the trash."),
        (status = 403, description = "Only DMs delete pages.", body = ErrorEnvelope),
        (status = 404, description = "No such page (or it is already in the trash).", body = ErrorEnvelope),
    ),
)]
pub async fn trash_page(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    authorize_content_write(&auth.viewer()).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    services::trash_page(&mut tx, &WriteActor::session(&auth), state.clock.now_ms(), id).await?;
    tx.commit().await?;
    state.derive.wake();
    Ok(NoContent::new())
}

/// The pages in the trash, most recently deleted first.
#[utoipa::path(
    get, path = "/trash", tag = "pages", operation_id = "listTrash",
    security(("session" = [])),
    responses(
        (status = 200, description = "Trashed pages.", body = Vec<TrashedPageView>),
        (status = 403, description = "Only DMs see the trash.", body = ErrorEnvelope),
    ),
)]
pub async fn list_trash(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<Vec<TrashedPageView>>, ApiError> {
    let mut tx = state.db.reader.begin().await?;
    let rows = pages::list_trash(&mut *tx).await?;
    let names = users::display_names(&mut *tx).await?;
    let items = rows
        .into_iter()
        .map(|row| {
            Ok(TrashedPageView {
                id: row.id,
                title: row.title,
                kind: PageKind::parse(&row.kind).ok_or_else(|| ApiError::internal("unknown page kind"))?,
                universe: UniverseLinkView {
                    id: row.universe_id,
                    name: row.universe_name,
                },
                deleted_at: datetime(row.deleted_at),
                purge_at: datetime(row.deleted_at + TRASH_RETENTION_MS),
                deleted_by: row.deleted_by.and_then(|id| names.get(&id).cloned()),
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    project_trash(&auth.viewer(), items)
        .map(Reply::ok)
        .map_err(forbidden)
}

/// Takes a page out of the trash; its mentions, backlinks and place in the tree come back.
#[utoipa::path(
    post, path = "/trash/{id}/restore", tag = "pages", operation_id = "restorePage",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Page id")),
    responses(
        (status = 200, description = "The restored page.", body = PageView),
        (status = 403, description = "Only DMs restore pages.", body = ErrorEnvelope),
        (status = 404, description = "No such page in the trash.", body = ErrorEnvelope),
    ),
)]
pub async fn restore_page(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<PageView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    services::restore_page(&mut tx, &WriteActor::session(&auth), state.clock.now_ms(), id).await?;
    let view = page_view(&mut tx, &viewer, id).await?;
    tx.commit().await?;
    state.derive.wake();
    Ok(Reply::ok(view))
}

/// Deletes a trashed page for good, with its revisions.
#[utoipa::path(
    delete, path = "/trash/{id}", tag = "pages", operation_id = "purgePage",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Page id")),
    responses(
        (status = 204, description = "Deleted for good."),
        (status = 403, description = "Only DMs purge pages.", body = ErrorEnvelope),
        (status = 404, description = "No such page in the trash.", body = ErrorEnvelope),
    ),
)]
pub async fn purge_page(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    authorize_content_write(&auth.viewer()).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    // Only trashed pages are purged; for any other id nothing is committed.
    derive::before_purge(&mut tx, id, state.clock.now_ms()).await?;
    if !pages::purge(&mut tx, id).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    state.derive.wake();
    Ok(NoContent::new())
}

/// A page's revisions, newest first (DM only).
#[utoipa::path(
    get, path = "/pages/{id}/revisions", tag = "pages", operation_id = "listRevisions",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Page id")),
    responses(
        (status = 200, description = "Revisions.", body = Vec<RevisionSummaryView>),
        (status = 403, description = "Only DMs see revisions.", body = ErrorEnvelope),
        (status = 404, description = "No such page.", body = ErrorEnvelope),
    ),
)]
pub async fn list_revisions(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<Vec<RevisionSummaryView>>, ApiError> {
    let viewer = auth.viewer();
    let mut tx = state.db.reader.begin().await?;
    load_page(&mut tx, &viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let records = revisions::list(&mut *tx, id)
        .await?
        .into_iter()
        .map(revisions::RevisionRow::into_record)
        .collect::<Result<Vec<_>, _>>()?;
    project_revisions(&viewer, &records)
        .map(Reply::ok)
        .map_err(forbidden)
}

/// One revision, with what restoring it would change (DM only).
#[utoipa::path(
    get, path = "/pages/{id}/revisions/{revisionId}", tag = "pages", operation_id = "getRevision",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "Page id"),
        ("revisionId" = Uuid, Path, description = "Revision id"),
    ),
    responses(
        (status = 200, description = "The revision.", body = RevisionDetailView),
        (status = 403, description = "Only DMs see revisions.", body = ErrorEnvelope),
        (status = 404, description = "No such page or revision.", body = ErrorEnvelope),
    ),
)]
pub async fn get_revision(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath((id, revision_id)): ApiPath<(Uuid, Uuid)>,
) -> Result<Reply<RevisionDetailView>, ApiError> {
    let viewer = auth.viewer();
    let mut tx = state.db.reader.begin().await?;
    let page = load_page(&mut tx, &viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let revision = revisions::find(&mut *tx, id, revision_id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()?;
    let relations = relations_at(&mut tx, id).await?;
    project_revision(&viewer, &revision, &snapshot_of(&page), &relations)
        .map(Reply::ok)
        .map_err(forbidden)
}

/// Restores a revision's title, summary, body, sheet and tags (ADR-025). If that would show hidden
/// content to any player (a relation the sheet gates included), the DM must confirm
/// (`confirmWidening`), or the answer is 409.
#[utoipa::path(
    post, path = "/pages/{id}/revisions/{revisionId}/restore", tag = "pages", operation_id = "restoreRevision",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "Page id"),
        ("revisionId" = Uuid, Path, description = "Revision id"),
    ),
    request_body = RestoreRevisionRequest,
    responses(
        (status = 200, description = "The page with the revision's content.", body = PageView),
        (status = 403, description = "Only DMs restore revisions.", body = ErrorEnvelope),
        (status = 404, description = "No such page or revision.", body = ErrorEnvelope),
        (status = 409, description = "The page changed since `version`, or the restore needs confirmation.", body = ErrorEnvelope),
    ),
)]
pub async fn restore_revision(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath((id, revision_id)): ApiPath<(Uuid, Uuid)>,
    ApiJson(request): ApiJson<RestoreRevisionRequest>,
) -> Result<Reply<PageView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    services::restore_revision(
        &mut tx,
        &WriteActor::session(&auth),
        state.clock.now_ms(),
        id,
        revision_id,
        request.version,
        request.confirm_widening,
    )
    .await?;
    let view = page_view(&mut tx, &viewer, id).await?;
    tx.commit().await?;
    state.derive.wake();
    Ok(Reply::ok(view))
}

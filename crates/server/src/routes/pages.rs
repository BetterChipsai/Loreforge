//! Pages (SPEC §5.1): create, read, update with optimistic concurrency, trash and restore,
//! revisions. Reads answer hidden, trashed and missing pages with the same 404 (INV-4).

use axum::extract::State;
use loreforge_domain::audience::Audience;
use loreforge_domain::pages::{
    PageImage, PageKind, PageView, RevisionDetailView, RevisionSummaryView, Title, TrashedPageView,
    UniverseLinkView, parse_summary, project_revision, project_revisions, project_trash, restore_widens,
    restore_widens_relations, slugify,
};
use loreforge_domain::policy::authorize_content_write;
use loreforge_domain::richtext::Doc;
use loreforge_domain::sheets::RelationGate;
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use serde_json::Value;
use sqlx::SqliteConnection;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::{AuthSession, RequireDm};
use crate::clock::datetime;
use crate::http::json::double_option;
use crate::http::{ApiError, ApiJson, ApiPath, CurrentViewer, NoContent, Reply};
use crate::repo::pages::{self, PageWrite};
use crate::repo::{revisions, tags, users};
use crate::services::accounts::begin_dm_write;
use crate::services::actor::WriteActor;
use crate::services::content::{
    TRASH_RETENTION_MS, check_assets, check_maps, check_new_players, check_parent, load_page, load_universe,
    page_view, parse_sheet, record_revision, refresh_refs, relations_at, resolve_tags, snapshot_of,
    validate_audience, validate_body, validate_body_audiences,
};
use crate::services::derive;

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

fn version_conflict() -> ApiError {
    ApiError::conflict(
        "version_conflict",
        "Someone else changed this page. Reload it, or overwrite their changes.",
    )
}

/// Every image a body uses, hidden or not.
fn body_images(body: &Doc) -> std::collections::BTreeSet<Uuid> {
    body.images().into_iter().map(|image| image.asset_id).collect()
}

fn forbidden(_: loreforge_domain::accounts::NotPermitted) -> ApiError {
    ApiError::forbidden()
}

/// What decides who sees a page's relations from the other end: its audience and the gates its
/// sheet puts on them (ADR-023). When it changes, the related pages are derived again at once.
fn reach(page: &loreforge_domain::pages::PageRecord) -> (Audience, Option<Vec<RelationGate>>) {
    (
        page.audience.clone(),
        page.sheet
            .as_ref()
            .map(loreforge_domain::kinds::Sheet::relation_gates),
    )
}

/// How a page is saved.
struct Save<'a> {
    /// The page's [`reach`] before the changes.
    before: (Audience, Option<Vec<RelationGate>>),
    /// The version the change is based on.
    expected: i64,
    tag_names: Option<&'a [String]>,
    force_revision: bool,
    now: i64,
}

/// Everything around one DM write: the stored page, merged changes, the write and its side effects
/// (references, revisions, and every viewer's derived state, ADR-117).
async fn save(
    tx: &mut SqliteConnection,
    auth: &AuthSession,
    page: &mut loreforge_domain::pages::PageRecord,
    write: Save<'_>,
) -> Result<(), ApiError> {
    let Save {
        before,
        expected,
        tag_names,
        force_revision,
        now,
    } = write;
    page.version = expected + 1;
    let written = pages::update(
        &mut *tx,
        &PageWrite {
            id: page.id,
            universe_id: page.universe_id,
            kind: page.kind,
            title: &page.title,
            slug: &page.slug,
            summary: page.summary.as_deref(),
            image: page.image.as_ref(),
            parent_id: page.parent_id,
            audience: &page.audience,
            body: &page.body,
            sheet: page.sheet.as_ref(),
            version: page.version,
            by: auth.user_id,
            now,
        },
        expected,
    )
    .await?;
    if !written {
        return Err(version_conflict());
    }
    if let Some(names) = tag_names {
        let ids = resolve_tags(&mut *tx, names, now).await?;
        tags::set_for_page(&mut *tx, page.id, &ids).await?;
        page.tags = tags::for_page(&mut *tx, page.id).await?;
    }
    record_revision(&mut *tx, page, &WriteActor::session(auth), now, force_revision).await?;
    refresh_refs(&mut *tx, page).await?;
    derive::page_written(&mut *tx, page.id, now, reach(page) != before).await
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
    let (universe, _) = load_universe(&mut tx, &viewer, request.universe_id)
        .await?
        .ok_or_else(|| {
            ApiError::invalid_field("invalid_universe", "Choose an existing universe.", "universeId")
        })?;
    validate_audience(&mut tx, &audience).await?;
    validate_body_audiences(&mut tx, &body).await?;
    check_assets(
        &mut tx,
        image.iter().map(|image| image.asset_id).collect(),
        "image",
    )
    .await?;
    check_assets(&mut tx, body_images(&body), "body").await?;
    if let Some(sheet) = &sheet {
        check_assets(&mut tx, sheet.images(), "sheet").await?;
        check_maps(&mut tx, sheet.maps()).await?;
        check_new_players(
            &mut tx,
            &std::collections::BTreeSet::new(),
            &sheet.player_ids(),
            "sheet",
        )
        .await?;
    }
    if let Some(parent) = request.parent_id {
        check_parent(&mut tx, &viewer, &universe, None, kind, parent).await?;
    }
    let id = Uuid::now_v7();
    let now = state.clock.now_ms();
    let slug = slugify(title.as_str());
    pages::insert(
        &mut tx,
        &PageWrite {
            id,
            universe_id: universe.id,
            kind,
            title: title.as_str(),
            slug: &slug,
            summary: summary.as_deref(),
            image: image.as_ref(),
            parent_id: request.parent_id,
            audience: &audience,
            body: &body,
            sheet: sheet.as_ref(),
            version: 1,
            by: auth.user_id,
            now,
        },
    )
    .await?;
    if let Some(names) = &request.tags {
        let ids = resolve_tags(&mut tx, names, now).await?;
        tags::set_for_page(&mut tx, id, &ids).await?;
    }
    let page = load_page(&mut tx, &viewer, id)
        .await?
        .ok_or_else(|| ApiError::internal("page vanished after insert"))?;
    record_revision(&mut tx, &page, &WriteActor::session(&auth), now, true).await?;
    refresh_refs(&mut tx, &page).await?;
    // A new page has no relations and nothing mentions it yet.
    derive::page_written(&mut tx, id, now, false).await?;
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
    let mut page = load_page(&mut tx, &viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    if page.version != request.version {
        return Err(version_conflict());
    }
    let before = reach(&page);
    if let Some(title) = title {
        page.slug = slugify(title.as_str());
        page.title = title.into_string();
    }
    if let Some(summary) = summary {
        page.summary = summary;
    }
    if let Some(image) = image {
        check_assets(
            &mut tx,
            image.iter().map(|image| image.asset_id).collect(),
            "image",
        )
        .await?;
        page.image = image;
    }
    if let Some(body) = body {
        validate_body_audiences(&mut tx, &body).await?;
        check_assets(&mut tx, body_images(&body), "body").await?;
        page.body = body;
    }
    if let Some(audience) = request.audience {
        validate_audience(&mut tx, &audience).await?;
        page.audience = audience;
    }
    if let Some(value) = request.sheet {
        let sheet = parse_sheet(page.kind, Some(value))?;
        let before = page
            .sheet
            .as_ref()
            .map(|sheet| sheet.player_ids())
            .unwrap_or_default();
        let after = sheet.as_ref().map(|sheet| sheet.player_ids()).unwrap_or_default();
        check_new_players(&mut tx, &before, &after, "sheet").await?;
        if let Some(sheet) = &sheet {
            check_assets(&mut tx, sheet.images(), "sheet").await?;
            // Only maps the save adds: a map deleted since must not block saving the rest.
            let stored = page
                .sheet
                .as_ref()
                .map(loreforge_domain::kinds::Sheet::maps)
                .unwrap_or_default();
            check_maps(&mut tx, sheet.maps().difference(&stored).copied().collect()).await?;
        }
        page.sheet = sheet;
    }
    if let Some(parent) = request.parent_id {
        if let Some(parent) = parent {
            let (universe, _) = load_universe(&mut tx, &viewer, page.universe_id)
                .await?
                .ok_or_else(ApiError::not_found)?;
            check_parent(&mut tx, &viewer, &universe, Some(page.id), page.kind, parent).await?;
        }
        page.parent_id = parent;
    }
    save(
        &mut tx,
        &auth,
        &mut page,
        Save {
            before,
            expected: request.version,
            tag_names: request.tags.as_deref(),
            force_revision: false,
            now: state.clock.now_ms(),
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
    let now = state.clock.now_ms();
    if !pages::trash(&mut tx, id, auth.user_id, now).await? {
        return Err(ApiError::not_found());
    }
    // Hidden from everyone now: its rows go, and so do its relations on the pages around it.
    derive::page_written(&mut tx, id, now, true).await?;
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
    let now = state.clock.now_ms();
    if !pages::restore(&mut tx, id, auth.user_id, now).await? {
        return Err(ApiError::not_found());
    }
    derive::page_written(&mut tx, id, now, true).await?;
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
    let mut page = load_page(&mut tx, &viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let revision = revisions::find(&mut *tx, id, revision_id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()?;
    if page.version != request.version {
        return Err(version_conflict());
    }
    let snapshot = revision.snapshot;
    let before = reach(&page);
    if !request.confirm_widening {
        let current = snapshot_of(&page);
        // Content, and the relations the sheet's sections and conditions gate (ADR-023).
        let widens = restore_widens(&current, &snapshot)
            || restore_widens_relations(id, &current, &snapshot, &relations_at(&mut tx, id).await?);
        if widens {
            return Err(ApiError::conflict(
                "restore_widens",
                "Restoring this revision would show hidden content to players. Confirm to restore anyway.",
            ));
        }
    }
    page.slug = slugify(&snapshot.title);
    page.title = snapshot.title;
    page.summary = snapshot.summary;
    page.image = snapshot.image;
    page.body = snapshot.body;
    // A kind never changes, so a snapshot's sheet always fits; an M3 snapshot has none.
    if let Some(sheet) = snapshot.sheet.map(|stored| stored.0)
        && sheet.kind() == page.kind
    {
        page.sheet = Some(sheet);
    }
    save(
        &mut tx,
        &auth,
        &mut page,
        Save {
            before,
            expected: request.version,
            tag_names: Some(&snapshot.tags),
            force_revision: true,
            now: state.clock.now_ms(),
        },
    )
    .await?;
    let view = page_view(&mut tx, &viewer, id).await?;
    tx.commit().await?;
    state.derive.wake();
    Ok(Reply::ok(view))
}

//! Relations (SPEC §5.3): DMs create, change and delete them one row at a time. Everyone reads
//! them through the page view, which shows each viewer only the relations they may see.
//!
//! Relation writes never change either page's `version`, revisions or `updatedAt`, so an open
//! page editor stays valid while the DM edits relations (ADR-075).

use std::collections::BTreeSet;

use axum::extract::State;
use loreforge_domain::audience::Audience;
use loreforge_domain::dates::InWorldDate;
use loreforge_domain::fields::SectionFields;
use loreforge_domain::policy::authorize_content_write;
use loreforge_domain::relations::{
    RelationCandidate, RelationContent, RelationError, RelationInputError, RelationKind, RelationNotes,
    RelationView, check_endpoints, project_relation_reply, same_relation,
};
use loreforge_domain::viewer::Viewer;
use loreforge_domain::views::ErrorEnvelope;
use loreforge_domain::visibility::Projected;
use serde::Deserialize;
use sqlx::SqliteConnection;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::{AuthSession, RequireDm};
use crate::clock::now_ms;
use crate::http::json::double_option;
use crate::http::{ApiError, ApiJson, ApiPath, NoContent, Reply};
use crate::repo::relations::{self, RelationWrite};
use crate::services::accounts::begin_dm_write;
use crate::services::content::{check_new_players, load_page, validate_audience};
use crate::services::derive;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(create_relation))
        .routes(api_routes!(update_relation, delete_relation))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateRelationRequest {
    /// Read from here with the kind's forward label ("parent of").
    pub source_page_id: Uuid,
    pub target_page_id: Uuid,
    pub kind: RelationKind,
    /// Custom relations: the label read from the source.
    pub custom_label: Option<String>,
    /// Custom relations: the label read from the target.
    pub custom_inverse: Option<String>,
    /// Free text such as "older brother".
    pub descriptor: Option<String>,
    /// The source's attitude toward the target, −3…+3.
    pub attitude_forward: Option<i8>,
    /// The target's attitude toward the source, −3…+3.
    pub attitude_backward: Option<i8>,
    pub since: Option<InWorldDate>,
    pub until: Option<InWorldDate>,
    pub notes: Option<RelationNotes>,
    /// Defaults to DM-only (INV-6): publishing is explicit.
    pub audience: Option<Audience>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateRelationRequest {
    /// The version this change is based on (409 `version_conflict` if it moved on).
    pub version: i64,
    /// A new kind for the relation. Its two pages stay.
    pub kind: Option<RelationKind>,
    /// Which of the relation's two pages reads it forward (its source); the other becomes the
    /// target. Absent keeps the stored direction.
    pub source_page_id: Option<Uuid>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<String>, nullable)]
    pub custom_label: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<String>, nullable)]
    pub custom_inverse: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<String>, nullable)]
    pub descriptor: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<i8>, nullable)]
    pub attitude_forward: Option<Option<i8>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<i8>, nullable)]
    pub attitude_backward: Option<Option<i8>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<InWorldDate>, nullable)]
    pub since: Option<Option<InWorldDate>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<InWorldDate>, nullable)]
    pub until: Option<Option<InWorldDate>>,
    /// All six notes, replacing the stored ones.
    pub notes: Option<RelationNotes>,
    pub audience: Option<Audience>,
}

fn forbidden(_: loreforge_domain::accounts::NotPermitted) -> ApiError {
    ApiError::forbidden()
}

fn relation_error(err: RelationError) -> ApiError {
    ApiError::invalid_field(err.code(), err.message(), err.field())
}

fn content_error(err: RelationInputError) -> ApiError {
    ApiError::invalid_field(err.error.code(), err.error.message(), err.field)
}

/// A relation by id, as long as both ends are out of the trash. One with a trashed end doesn't
/// exist for anyone, DMs included, until the page comes back (SPEC §5.1): it answers 404 like a
/// missing one, and can't be changed or deleted meanwhile.
async fn find_live(conn: &mut SqliteConnection, id: Uuid) -> Result<RelationCandidate, ApiError> {
    relations::find(&mut *conn, id)
        .await?
        .map(relations::RelationRow::into_candidate)
        .transpose()?
        .filter(|candidate| candidate.effective().is_some())
        .ok_or_else(ApiError::not_found)
}

fn version_conflict() -> ApiError {
    ApiError::conflict(
        "version_conflict",
        "Someone else changed this relation. Reload it, or overwrite their changes.",
    )
}

/// Player ids named in a relation's audience and notes.
fn player_ids(audience: &Audience, notes: &RelationNotes) -> BTreeSet<Uuid> {
    let mut ids: BTreeSet<Uuid> = audience.player_ids().cloned().unwrap_or_default();
    for slot in SectionFields::slots(notes) {
        for audience in slot.audiences() {
            if let Some(players) = audience.player_ids() {
                ids.extend(players.iter().copied());
            }
        }
    }
    ids
}

/// Checks that `kind` fits from `source` to `target` (SPEC §5.3): the pages' kinds and subtypes,
/// no second copy of the relation, and the kind's limit at each end. `except` is the id of a stored
/// relation being changed into this one, which doesn't count as its own copy.
async fn check_shape(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    kind: RelationKind,
    (source, target): (Uuid, Uuid),
    except: Option<Uuid>,
) -> Result<(), ApiError> {
    let missing = |field: &'static str| {
        ApiError::invalid_field(
            "invalid_relation_page",
            "Choose pages that exist and aren't in the trash.",
            field,
        )
    };
    let source = load_page(&mut *conn, viewer, source)
        .await?
        .ok_or_else(|| missing("sourcePageId"))?;
    let target = load_page(&mut *conn, viewer, target)
        .await?
        .ok_or_else(|| missing("targetPageId"))?;
    let target_is_deity = target.sheet.as_ref().is_some_and(|sheet| sheet.is_deity());
    check_endpoints(
        kind,
        (source.id, source.kind),
        (target.id, target.kind),
        target_is_deity,
    )
    .map_err(relation_error)?;
    let existing = relations::between(&mut *conn, kind, source.id, target.id).await?;
    if existing
        .into_iter()
        .any(|(id, pair)| except != Some(id) && same_relation(kind, pair, (source.id, target.id)))
    {
        return Err(relation_error(RelationError::Duplicate));
    }
    let meta = kind.meta();
    for (page, as_source, max) in [
        (source.id, true, meta.source_max),
        (target.id, false, meta.target_max),
    ] {
        // A changed relation never counts here itself: it had another kind, or the other end.
        if let Some(max) = max
            && relations::count_at(&mut *conn, page, kind, as_source).await? >= i64::from(max)
        {
            return Err(relation_error(RelationError::Cardinality));
        }
    }
    Ok(())
}

/// The written relation, as the DM sees it from its source.
async fn reply(
    conn: &mut SqliteConnection,
    auth: &AuthSession,
    id: Uuid,
) -> Result<Projected<RelationView>, ApiError> {
    let candidate = relations::find(&mut *conn, id)
        .await?
        .ok_or_else(|| ApiError::internal("relation vanished after write"))?
        .into_candidate()?;
    project_relation_reply(&auth.viewer(), candidate.record.source, &candidate)
        .ok_or_else(|| ApiError::internal("a DM can't see a relation between visible pages"))
}

/// Creates a relation between two pages outside the trash. It starts DM-only unless an audience
/// is given (INV-6).
#[utoipa::path(
    post, path = "/relations", tag = "relations", operation_id = "createRelation",
    security(("session" = [])),
    request_body = CreateRelationRequest,
    responses(
        (status = 201, description = "The new relation, from its source's side.", body = RelationView),
        (status = 403, description = "Only DMs create relations.", body = ErrorEnvelope),
        (status = 422, description = "The pages, kind or content don't fit.", body = ErrorEnvelope),
    ),
)]
pub async fn create_relation(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<CreateRelationRequest>,
) -> Result<Reply<RelationView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let kind = request.kind;
    let content = RelationContent {
        custom_label: request.custom_label,
        custom_inverse: request.custom_inverse,
        descriptor: request.descriptor,
        attitude_forward: request.attitude_forward,
        attitude_backward: request.attitude_backward,
        since: request.since,
        until: request.until,
        notes: request.notes.unwrap_or_default(),
    }
    .validate(kind)
    .map_err(content_error)?;
    let audience = request.audience.unwrap_or_default().normalized();

    let mut tx = begin_dm_write(&state, &auth).await?;
    let (source, target) = (request.source_page_id, request.target_page_id);
    check_shape(&mut tx, &viewer, kind, (source, target), None).await?;
    validate_audience(&mut tx, &audience).await?;
    check_new_players(
        &mut tx,
        &BTreeSet::new(),
        &player_ids(&Audience::Dm, &content.notes),
        "notes",
    )
    .await?;

    let id = Uuid::now_v7();
    relations::insert(
        &mut tx,
        &RelationWrite {
            id,
            source,
            target,
            kind,
            content: &content,
            audience: &audience,
            version: 1,
            by: auth.user_id,
            now: now_ms(),
        },
    )
    .await?;
    // Both pages show it: their derived state follows in this transaction (ADR-117).
    derive::refresh_pages(&mut tx, &[source, target], state.clock.now_ms()).await?;
    let view = reply(&mut tx, &auth, id).await?;
    tx.commit().await?;
    Ok(Reply::created(view))
}

/// Changes a relation's kind, direction, content or audience. Its two pages stay; to link other
/// pages, delete it and create another. A new kind or direction is checked like a new relation.
#[utoipa::path(
    patch, path = "/relations/{id}", tag = "relations", operation_id = "updateRelation",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Relation id")),
    request_body = UpdateRelationRequest,
    responses(
        (status = 200, description = "The relation, from its source's side.", body = RelationView),
        (status = 403, description = "Only DMs change relations.", body = ErrorEnvelope),
        (status = 404, description = "No such relation (or one of its pages is in the trash).", body = ErrorEnvelope),
        (status = 409, description = "The relation changed since `version`.", body = ErrorEnvelope),
        (status = 422, description = "The kind, direction or content doesn't fit.", body = ErrorEnvelope),
    ),
)]
pub async fn update_relation(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdateRelationRequest>,
) -> Result<Reply<RelationView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let stored = find_live(&mut tx, id).await?.record;
    if stored.version != request.version {
        return Err(version_conflict());
    }
    let kind = request.kind.unwrap_or(stored.kind);
    let (source, target) = match request.source_page_id {
        None => (stored.source, stored.target),
        Some(page) if page == stored.source => (stored.source, stored.target),
        Some(page) if page == stored.target => (stored.target, stored.source),
        Some(_) => {
            return Err(ApiError::invalid_field(
                "invalid_relation_page",
                "A relation keeps its two pages. To link other pages, create another relation.",
                "sourcePageId",
            ));
        }
    };
    if kind != stored.kind || source != stored.source {
        // What doesn't fit is the new kind or direction, whichever end it shows at.
        check_shape(&mut tx, &viewer, kind, (source, target), Some(stored.id))
            .await
            .map_err(|err| {
                err.at_field(if kind == stored.kind {
                    "sourcePageId"
                } else {
                    "kind"
                })
            })?;
    }
    let before = player_ids(&stored.audience, &stored.content.notes);
    let mut content = stored.content.clone();
    if source != stored.source {
        // Turned around: what each page says of the other stays with that page.
        std::mem::swap(&mut content.attitude_forward, &mut content.attitude_backward);
        std::mem::swap(&mut content.custom_label, &mut content.custom_inverse);
    }
    if kind != stored.kind && kind != RelationKind::Custom {
        // Only custom relations carry labels of their own.
        content.custom_label = None;
        content.custom_inverse = None;
    }
    if let Some(value) = request.custom_label {
        content.custom_label = value;
    }
    if let Some(value) = request.custom_inverse {
        content.custom_inverse = value;
    }
    if let Some(value) = request.descriptor {
        content.descriptor = value;
    }
    if let Some(value) = request.attitude_forward {
        content.attitude_forward = value;
    }
    if let Some(value) = request.attitude_backward {
        content.attitude_backward = value;
    }
    if let Some(value) = request.since {
        content.since = value;
    }
    if let Some(value) = request.until {
        content.until = value;
    }
    if let Some(notes) = request.notes {
        content.notes = notes;
    }
    let content = content.validate(kind).map_err(content_error)?;
    let audience = request
        .audience
        .map_or(stored.audience.clone(), Audience::normalized);
    if audience != stored.audience {
        validate_audience(&mut tx, &audience).await?;
    }
    // The audience was checked whole above, so any new id left unchecked came in the notes.
    check_new_players(&mut tx, &before, &player_ids(&audience, &content.notes), "notes").await?;
    let written = relations::update(
        &mut tx,
        &RelationWrite {
            id,
            source,
            target,
            kind,
            content: &content,
            audience: &audience,
            version: stored.version + 1,
            by: auth.user_id,
            now: now_ms(),
        },
        request.version,
    )
    .await?;
    if !written {
        return Err(version_conflict());
    }
    derive::refresh_pages(&mut tx, &[source, target], state.clock.now_ms()).await?;
    let view = reply(&mut tx, &auth, id).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

/// Deletes a relation (from both pages at once).
#[utoipa::path(
    delete, path = "/relations/{id}", tag = "relations", operation_id = "deleteRelation",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Relation id")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 403, description = "Only DMs delete relations.", body = ErrorEnvelope),
        (status = 404, description = "No such relation (or one of its pages is in the trash).", body = ErrorEnvelope),
    ),
)]
pub async fn delete_relation(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    authorize_content_write(&auth.viewer()).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let stored = find_live(&mut tx, id).await?.record;
    if !relations::delete(&mut tx, id).await? {
        return Err(ApiError::not_found());
    }
    derive::refresh_pages(&mut tx, &[stored.source, stored.target], state.clock.now_ms()).await?;
    tx.commit().await?;
    Ok(NoContent::new())
}

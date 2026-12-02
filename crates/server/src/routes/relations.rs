//! Relations (SPEC §5.3): DMs create, change and delete them one row at a time. Everyone reads
//! them through the page view, which shows each viewer only the relations they may see.
//!
//! Relation writes never change either page's `version`, revisions or `updatedAt`, so an open
//! page editor stays valid while the DM edits relations (ADR-075).

use axum::extract::State;
use loreforge_domain::audience::Audience;
use loreforge_domain::dates::InWorldDate;
use loreforge_domain::policy::authorize_content_write;
use loreforge_domain::relations::{RelationContent, RelationKind, RelationNotes, RelationView};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::RequireDm;
use crate::clock::now_ms;
use crate::http::json::double_option;
use crate::http::{ApiError, ApiJson, ApiPath, NoContent, Reply};
use crate::services::accounts::begin_dm_write;
use crate::services::actor::WriteActor;
use crate::services::relations as services;
use crate::services::relations::{NewRelation, RelationPatch};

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
    let content = RelationContent {
        custom_label: request.custom_label,
        custom_inverse: request.custom_inverse,
        descriptor: request.descriptor,
        attitude_forward: request.attitude_forward,
        attitude_backward: request.attitude_backward,
        since: request.since,
        until: request.until,
        notes: request.notes.unwrap_or_default(),
    };
    let mut tx = begin_dm_write(&state, &auth).await?;
    let id = services::create_relation(
        &mut tx,
        &WriteActor::session(&auth),
        now_ms(),
        state.clock.now_ms(),
        NewRelation {
            source: request.source_page_id,
            target: request.target_page_id,
            kind: request.kind,
            content,
            audience: request.audience.unwrap_or_default(),
        },
    )
    .await?;
    let view = services::relation_view(&mut tx, &viewer, id).await?;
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
    services::update_relation(
        &mut tx,
        &WriteActor::session(&auth),
        now_ms(),
        state.clock.now_ms(),
        id,
        request.version,
        RelationPatch {
            kind: request.kind,
            source: request.source_page_id,
            custom_label: request.custom_label,
            custom_inverse: request.custom_inverse,
            descriptor: request.descriptor,
            attitude_forward: request.attitude_forward,
            attitude_backward: request.attitude_backward,
            since: request.since,
            until: request.until,
            notes: request.notes,
            audience: request.audience,
        },
    )
    .await?;
    let view = services::relation_view(&mut tx, &viewer, id).await?;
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
    services::delete_relation(&mut tx, &WriteActor::session(&auth), state.clock.now_ms(), id).await?;
    tx.commit().await?;
    Ok(NoContent::new())
}

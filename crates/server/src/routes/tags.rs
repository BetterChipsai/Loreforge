//! Tag management (SPEC §5.1). Tags are DM organization unless marked player-visible.

use axum::extract::State;
use loreforge_domain::pages::{TagAdminView, TagName, project_tag, project_tags};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::RequireDm;
use crate::http::{ApiError, ApiJson, ApiPath, Reply};
use crate::repo::tags;
use crate::services::accounts::begin_dm_write;
use crate::services::derive;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(list_tags))
        .routes(api_routes!(update_tag))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateTagRequest {
    pub name: Option<String>,
    /// Whether players see this tag on the pages they can see.
    pub player_visible: Option<bool>,
}

fn forbidden(_: loreforge_domain::accounts::NotPermitted) -> ApiError {
    ApiError::forbidden()
}

/// Every tag with how many pages use it (DM only).
#[utoipa::path(
    get, path = "/tags", tag = "tags", operation_id = "listTags",
    security(("session" = [])),
    responses(
        (status = 200, description = "Tags, by name.", body = Vec<TagAdminView>),
        (status = 403, description = "Only DMs manage tags.", body = ErrorEnvelope),
    ),
)]
pub async fn list_tags(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<Vec<TagAdminView>>, ApiError> {
    let rows = tags::list_with_usage(&state.db.reader).await?;
    let views = rows
        .into_iter()
        .map(|row| TagAdminView {
            id: row.id,
            name: row.name,
            player_visible: row.player_visible,
            pages: row.pages,
        })
        .collect();
    project_tags(&auth.viewer(), views)
        .map(Reply::ok)
        .map_err(forbidden)
}

/// Renames a tag or changes whether players see it.
#[utoipa::path(
    patch, path = "/tags/{id}", tag = "tags", operation_id = "updateTag",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Tag id")),
    request_body = UpdateTagRequest,
    responses(
        (status = 200, description = "The updated tag.", body = TagAdminView),
        (status = 403, description = "Only DMs manage tags.", body = ErrorEnvelope),
        (status = 404, description = "No such tag.", body = ErrorEnvelope),
        (status = 409, description = "Another tag has that name.", body = ErrorEnvelope),
    ),
)]
pub async fn update_tag(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdateTagRequest>,
) -> Result<Reply<TagAdminView>, ApiError> {
    let name = request.name.as_deref().map(TagName::parse).transpose()?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let tag = tags::find(&mut *tx, id).await?.ok_or_else(ApiError::not_found)?;
    let name = match name {
        Some(name) => name,
        None => TagName::parse(&tag.name)?,
    };
    if tags::name_taken(&mut *tx, &name, id).await? {
        return Err(ApiError::conflict(
            "tag_exists",
            "Another tag already has that name.",
        ));
    }
    let player_visible = request.player_visible.unwrap_or(tag.player_visible);
    tags::update(&mut tx, id, &name, player_visible).await?;
    if name.as_str() != tag.name || player_visible != tag.player_visible {
        derive::tag_changed(&mut tx, id, state.clock.now_ms()).await?;
    }
    let usage = tags::list_with_usage(&mut *tx)
        .await?
        .into_iter()
        .find(|row| row.id == id)
        .ok_or_else(ApiError::not_found)?;
    tx.commit().await?;
    state.derive.wake();
    project_tag(
        &auth.viewer(),
        TagAdminView {
            id: usage.id,
            name: usage.name,
            player_visible: usage.player_visible,
            pages: usage.pages,
        },
    )
    .map(Reply::ok)
    .map_err(forbidden)
}

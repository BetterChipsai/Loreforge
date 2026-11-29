//! Maps (SPEC §8): DMs build maps from an uploaded image, floors and overlays, pin groups, pins
//! and areas (ADR-134); everyone reads them through the map view, which shows each viewer only
//! what they may see.
//!
//! Every DM write answers with the whole map as the DM sees it, so the editor keeps one copy.
//! Image files are fetched like assets: a hidden image and a missing one take the same path to the
//! same 404, and the disk is read only after the check (INV-4).

use std::collections::BTreeSet;

use axum::extract::{DefaultBodyLimit, Request, State};
use loreforge_domain::audience::Audience;
use loreforge_domain::maps::{
    AreaRecord, AreaShape, ImageStatus, LayerKind, LayerRecord, MapFile, MapImageRecord, MapPartCreated,
    MapRecord, MapScale, MapSummaryView, MapView, MapViewport, PendingImageView, PinColor, PinGroupRecord,
    PinIcon, PinLink, PinRecord, check_position, created_in, grant_map_file, parse_area_shape,
    parse_base_label, parse_name, parse_opacity, parse_pin_label, parse_scale, parse_view,
    project_pending_image,
};
use loreforge_domain::pages::{PageKind, Title};
use loreforge_domain::policy::authorize_content_write;
use loreforge_domain::richtext::{Doc, Profile, validate};
use loreforge_domain::viewer::Viewer;
use loreforge_domain::views::ErrorEnvelope;
use loreforge_domain::visibility::Projected;
use serde::Deserialize;
use serde_json::Value;
use sqlx::SqliteConnection;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::{AuthSession, RequireDm};
use crate::clock::now_ms;
use crate::http::json::double_option;
use crate::http::{ApiError, ApiJson, ApiPath, AssetFile, CurrentViewer, NoContent, Reply};
use crate::maps::MAP_LIMITS;
use crate::repo::audience::ViewerKey;
use crate::repo::maps::{self as repo, ImageWrite, MapWrite};
use crate::routes::assets::{receive, upload_form};
use crate::services::accounts::begin_dm_write;
use crate::services::content::{check_players, load_page, load_universe, rich_text_error, validate_audience};
use crate::services::derive;
use crate::services::maps::{map_list, map_view};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(list_maps))
        .routes(api_routes!(create_map))
        .routes(api_routes!(get_map, update_map, delete_map))
        .routes(api_routes!(create_layer))
        .routes(api_routes!(order_layers))
        .routes(api_routes!(update_layer, delete_layer))
        .routes(api_routes!(create_pin_group))
        .routes(api_routes!(order_pin_groups))
        .routes(api_routes!(update_pin_group, delete_pin_group))
        .routes(api_routes!(create_pin, update_pins))
        .routes(api_routes!(update_pin, delete_pin))
        .routes(api_routes!(create_area, update_areas))
        .routes(api_routes!(update_area, delete_area))
        .routes(api_routes!(get_map_thumb))
        .routes(api_routes!(get_map_image))
        .routes(api_routes!(get_map_tile))
        .merge(
            OpenApiRouter::new()
                .routes(api_routes!(upload_map_image))
                .routes(api_routes!(upload_layer_image))
                // Uploads cap their body themselves (MAX_MAP_UPLOAD_MB and room for the form).
                .layer(DefaultBodyLimit::disable()),
        )
}

fn forbidden(_: loreforge_domain::accounts::NotPermitted) -> ApiError {
    ApiError::forbidden()
}

/// The DM's view of the map after a write.
async fn reply(
    conn: &mut SqliteConnection,
    state: &AppState,
    viewer: &Viewer,
    map: Uuid,
) -> Result<Projected<MapView>, ApiError> {
    map_view(conn, &state.map_jobs, viewer, map).await
}

/// A map for a DM write: any map, or 404.
async fn find_map(conn: &mut SqliteConnection, id: Uuid) -> Result<MapRecord, ApiError> {
    repo::find(&mut *conn, id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()
}

/// The ready base image of a map, whose pixels pins, areas and the default view are given in.
async fn base_image(conn: &mut SqliteConnection, map: Uuid) -> Result<Option<MapImageRecord>, ApiError> {
    let dm = ViewerKey {
        is_dm: true,
        player: String::new(),
    };
    Ok(repo::images(&mut *conn, &dm, map)
        .await?
        .into_iter()
        .map(repo::ImageRow::into_record)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .find(|image| image.layer.is_none() && image.status == ImageStatus::Ready))
}

/// The map has no ready base image yet; `field` is the request field that needs one.
fn no_image(field: &'static str) -> ApiError {
    ApiError::invalid_field(
        "map_has_no_image",
        "Upload the map’s image and wait until it is ready before placing pins or drawing areas.",
        field,
    )
}

/// A rich-text description under `profile`: validated, its secret blocks naming only players,
/// blank read as none.
async fn description(
    conn: &mut SqliteConnection,
    value: &Value,
    profile: Profile,
) -> Result<Option<Doc>, ApiError> {
    let doc = validate(value, profile).map_err(|err| rich_text_error(&err, "description"))?;
    for secret in doc.secret_blocks() {
        check_players(&mut *conn, &secret.audience, "description").await?;
    }
    Ok((!doc.is_blank()).then_some(doc))
}

/// The page a map depicts: an existing region or site outside the trash.
async fn check_depicts(conn: &mut SqliteConnection, viewer: &Viewer, page: Uuid) -> Result<(), ApiError> {
    let found = load_page(&mut *conn, viewer, page).await?;
    if found.is_some_and(|page| matches!(page.kind, PageKind::Region | PageKind::Site)) {
        Ok(())
    } else {
        Err(ApiError::invalid_field(
            "invalid_depicts",
            "A map can depict a region or a site.",
            "depictsPageId",
        ))
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateMapRequest {
    pub universe_id: Uuid,
    pub title: String,
    /// TipTap JSON without images (ADR-110).
    #[schema(value_type = Option<Doc>)]
    pub description: Option<Value>,
    /// What the legend calls the base image when the map has floors.
    pub base_label: Option<String>,
    /// Defaults to DM-only (INV-6): publishing is explicit.
    pub audience: Option<Audience>,
    /// A region or site the map shows.
    pub depicts_page_id: Option<Uuid>,
    pub scale: Option<MapScale>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateMapRequest {
    pub title: Option<String>,
    /// `null` removes the description.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Doc>, nullable)]
    pub description: Option<Option<Value>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<String>, nullable)]
    pub base_label: Option<Option<String>>,
    pub audience: Option<Audience>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Uuid>, nullable)]
    pub depicts_page_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<MapScale>, nullable)]
    pub scale: Option<Option<MapScale>>,
    /// In base-image pixels; needs the map's image. `null`: open fitted to the screen.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<MapViewport>, nullable)]
    pub default_view: Option<Option<MapViewport>>,
}

/// The maps of a universe the viewer can see, by title.
#[utoipa::path(
    get, path = "/universes/{id}/maps", tag = "maps", operation_id = "listMaps",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Universe id")),
    responses(
        (status = 200, description = "The maps.", body = Vec<MapSummaryView>),
        (status = 404, description = "No such universe, or the viewer can't see it.", body = ErrorEnvelope),
    ),
)]
pub async fn list_maps(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<Vec<MapSummaryView>>, ApiError> {
    let mut tx = state.db.reader.begin().await?;
    Ok(Reply::ok(map_list(&mut tx, &current.viewer, id).await?))
}

/// Creates a map. It is DM-only until published (INV-6); upload its image next.
#[utoipa::path(
    post, path = "/maps", tag = "maps", operation_id = "createMap",
    security(("session" = [])),
    request_body = CreateMapRequest,
    responses(
        (status = 201, description = "The new map.", body = MapView),
        (status = 403, description = "Only DMs create maps.", body = ErrorEnvelope),
    ),
)]
pub async fn create_map(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<CreateMapRequest>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let title = Title::parse(&request.title)?;
    let base_label = parse_base_label(request.base_label.as_deref())?;
    let scale = request.scale.map(parse_scale).transpose()?;
    let audience = request.audience.unwrap_or_default();

    let mut tx = begin_dm_write(&state, &auth).await?;
    let (universe, _) = load_universe(&mut tx, &viewer, request.universe_id)
        .await?
        .ok_or_else(|| {
            ApiError::invalid_field("invalid_universe", "Choose an existing universe.", "universeId")
        })?;
    let description = match &request.description {
        Some(value) => description(&mut tx, value, Profile::MapDescription).await?,
        None => None,
    };
    validate_audience(&mut tx, &audience).await?;
    if let Some(page) = request.depicts_page_id {
        check_depicts(&mut tx, &viewer, page).await?;
    }
    let now = now_ms();
    let record = MapRecord {
        id: Uuid::now_v7(),
        universe_id: universe.id,
        title: title.into_string(),
        description,
        base_label,
        audience,
        depicts: request.depicts_page_id,
        scale,
        default_view: None,
        created_at: crate::clock::datetime(now),
        updated_at: crate::clock::datetime(now),
    };
    repo::insert_map(
        &mut tx,
        &MapWrite {
            record: &record,
            by: auth.user_id,
            now,
        },
    )
    .await?;
    let view = reply(&mut tx, &state, &viewer, record.id).await?;
    tx.commit().await?;
    Ok(Reply::created(view))
}

/// A map as the viewer may see it, with the layers, groups and pins they may see.
#[utoipa::path(
    get, path = "/maps/{id}", tag = "maps", operation_id = "getMap",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map id")),
    responses(
        (status = 200, description = "The map.", body = MapView),
        (status = 404, description = "No such map, or the viewer can't see it.", body = ErrorEnvelope),
    ),
)]
pub async fn get_map(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<MapView>, ApiError> {
    let mut tx = state.db.reader.begin().await?;
    Ok(Reply::ok(
        map_view(&mut tx, &state.map_jobs, &current.viewer, id).await?,
    ))
}

/// Changes a map; send only what changes. Reveal is an audience change like any other.
#[utoipa::path(
    patch, path = "/maps/{id}", tag = "maps", operation_id = "updateMap",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map id")),
    request_body = UpdateMapRequest,
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such map.", body = ErrorEnvelope),
    ),
)]
pub async fn update_map(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdateMapRequest>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let title = request.title.as_deref().map(Title::parse).transpose()?;
    let base_label = request
        .base_label
        .map(|label| parse_base_label(label.as_deref()))
        .transpose()?;
    let scale = request
        .scale
        .map(|scale| scale.map(parse_scale).transpose())
        .transpose()?;

    let mut tx = begin_dm_write(&state, &auth).await?;
    let mut map = find_map(&mut tx, id).await?;
    let audience_before = map.audience.clone();
    if let Some(title) = title {
        map.title = title.into_string();
    }
    if let Some(value) = request.description {
        map.description = match value {
            Some(value) => description(&mut tx, &value, Profile::MapDescription).await?,
            None => None,
        };
    }
    if let Some(base_label) = base_label {
        map.base_label = base_label;
    }
    if let Some(audience) = request.audience {
        validate_audience(&mut tx, &audience).await?;
        map.audience = audience;
    }
    if let Some(depicts) = request.depicts_page_id {
        if let Some(page) = depicts {
            check_depicts(&mut tx, &viewer, page).await?;
        }
        map.depicts = depicts;
    }
    if let Some(scale) = scale {
        map.scale = scale;
    }
    if let Some(view) = request.default_view {
        map.default_view = match view {
            Some(view) => {
                let image = base_image(&mut tx, id).await?.ok_or_else(|| {
                    ApiError::invalid_field(
                        "invalid_view",
                        "The default view must point at the map.",
                        "defaultView",
                    )
                })?;
                Some(parse_view(view, image.width, image.height)?)
            }
            None => None,
        };
    }
    repo::update_map(
        &mut tx,
        &MapWrite {
            record: &map,
            by: auth.user_id,
            now: now_ms(),
        },
    )
    .await?;
    // Who sees the map fields naming it changed with it (ADR-122).
    if map.audience != audience_before {
        derive::map_changed(&mut tx, id, state.clock.now_ms()).await?;
    }
    let view = reply(&mut tx, &state, &viewer, id).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

/// Deletes a map with its layers, groups, pins, areas and images. Pins and areas on other maps that
/// led here lose their link; map fields naming it read as empty.
#[utoipa::path(
    delete, path = "/maps/{id}", tag = "maps", operation_id = "deleteMap",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map id")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 403, description = "Only DMs delete maps.", body = ErrorEnvelope),
        (status = 404, description = "No such map.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_map(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    authorize_content_write(&auth.viewer()).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let images = repo::delete_map(&mut tx, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    // Map fields naming it now read as empty (ADR-122).
    derive::map_changed(&mut tx, id, state.clock.now_ms()).await?;
    tx.commit().await?;
    for image in images {
        state.map_jobs.cancel(image);
        state.map_store.remove(image).await;
    }
    Ok(NoContent::new())
}

/// The upload form.
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct UploadMapImageForm {
    /// One PNG, JPEG, WebP or GIF image of at most `MAX_MAP_UPLOAD_MB`, 32768 px on a side and 110
    /// megapixels. SVG is refused.
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
}

/// Receives a map or layer image, checks its header and queues it for processing.
async fn accept_upload(
    state: &AppState,
    auth: &AuthSession,
    request: Request,
    map: Uuid,
    layer: Option<Uuid>,
) -> Result<Reply<PendingImageView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    // The owner first, so an upload to nothing is refused before its bytes are read.
    owner_exists(&mut *state.db.reader.acquire().await?, map, layer).await?;
    let limit = state.config.max_map_upload_bytes;
    let mut multipart = upload_form(state, request, limit).await?;
    let (spool, _) = receive(&mut multipart, limit, &state.map_store.spool_dir()).await?;
    // One header at a time: a JPEG's is read with the whole file. Not under the image semaphore,
    // which a running build holds, so a new upload can supersede (and stop) that build.
    let permit = state
        .image_headers
        .clone()
        .acquire_owned()
        .await
        .map_err(ApiError::internal)?;
    let (spool, width, height) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let header = crate::assets::header(spool.path(), &MAP_LIMITS);
        header.map(|header| (spool, header.width, header.height))
    })
    .await
    .map_err(ApiError::internal)??;

    let id = Uuid::now_v7();
    let source = state.map_store.source(id);
    spool
        .persist(&source)
        .map_err(|err| ApiError::internal(err.error))?;
    let recorded = async {
        let mut tx = begin_dm_write(state, auth).await?;
        owner_exists(&mut tx, map, layer).await?;
        let now = now_ms();
        // Earlier uploads that never became ready are superseded; the worker clears their files
        // when it reaches them, or stops building them.
        let superseded = repo::insert_image(
            &mut tx,
            &ImageWrite {
                id,
                map,
                layer,
                width,
                height,
                by: auth.user_id,
                now,
            },
        )
        .await?;
        repo::touch_map(&mut tx, map, auth.user_id, now).await?;
        let row = repo::find_image(&mut *tx, id)
            .await?
            .ok_or_else(|| ApiError::internal("map image vanished after insert"))?;
        tx.commit().await?;
        Ok::<_, ApiError>((row, superseded))
    }
    .await;
    let (row, superseded) = match recorded {
        Ok(recorded) => recorded,
        Err(err) => {
            state.map_store.remove(id).await;
            return Err(err);
        }
    };
    for earlier in superseded {
        state.map_jobs.cancel(earlier);
    }
    state.map_jobs.enqueue(id);
    let image = row.into_record()?;
    project_pending_image(&viewer, &image, &state.map_jobs.progress())
        .map(Reply::accepted)
        .map_err(forbidden)
}

async fn owner_exists(conn: &mut SqliteConnection, map: Uuid, layer: Option<Uuid>) -> Result<(), ApiError> {
    repo::find(&mut *conn, map)
        .await?
        .ok_or_else(ApiError::not_found)?;
    if let Some(layer) = layer {
        let row = repo::find_layer(&mut *conn, layer)
            .await?
            .ok_or_else(ApiError::not_found)?;
        if row.map_id != map {
            return Err(ApiError::not_found());
        }
    }
    Ok(())
}

/// Uploads or replaces a map's image. It is processed in the background (tiled when larger than
/// 4096 px); the map keeps its current image until the new one is ready, and pins keep their
/// relative positions.
#[utoipa::path(
    put, path = "/maps/{id}/image", tag = "maps", operation_id = "uploadMapImage",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map id")),
    request_body(content = UploadMapImageForm, content_type = "multipart/form-data"),
    responses(
        (status = 202, description = "Accepted; processing has started.", body = PendingImageView),
        (status = 400, description = "No file in the `file` field.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs upload map images.", body = ErrorEnvelope),
        (status = 404, description = "No such map.", body = ErrorEnvelope),
        (status = 413, description = "The file is larger than `MAX_MAP_UPLOAD_MB`.", body = ErrorEnvelope),
        (status = 422, description = "Not a PNG, JPEG, WebP or GIF image, or one too large.", body = ErrorEnvelope),
    ),
)]
pub async fn upload_map_image(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    request: Request,
) -> Result<Reply<PendingImageView>, ApiError> {
    accept_upload(&state, &auth, request, id, None).await
}

/// Uploads or replaces a floor's or overlay's image (stretched to the base image's bounds).
#[utoipa::path(
    put, path = "/map-layers/{id}/image", tag = "maps", operation_id = "uploadLayerImage",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Layer id")),
    request_body(content = UploadMapImageForm, content_type = "multipart/form-data"),
    responses(
        (status = 202, description = "Accepted; processing has started.", body = PendingImageView),
        (status = 400, description = "No file in the `file` field.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs upload map images.", body = ErrorEnvelope),
        (status = 404, description = "No such layer.", body = ErrorEnvelope),
        (status = 413, description = "The file is larger than `MAX_MAP_UPLOAD_MB`.", body = ErrorEnvelope),
        (status = 422, description = "Not a PNG, JPEG, WebP or GIF image, or one too large.", body = ErrorEnvelope),
    ),
)]
pub async fn upload_layer_image(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    request: Request,
) -> Result<Reply<PendingImageView>, ApiError> {
    let map = repo::find_layer(&state.db.reader, id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .map_id;
    accept_upload(&state, &auth, request, map, Some(id)).await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateLayerRequest {
    pub kind: LayerKind,
    pub name: String,
    /// Defaults to DM-only (INV-6).
    pub audience: Option<Audience>,
    /// Overlays: shown when the map opens. Floors: opens on this floor. Defaults to off.
    pub default_on: Option<bool>,
    /// Overlays, 0–1; defaults to 1.
    pub opacity: Option<f64>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateLayerRequest {
    pub name: Option<String>,
    pub audience: Option<Audience>,
    pub default_on: Option<bool>,
    pub opacity: Option<f64>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrderRequest {
    /// Every layer (or group) of the map, in the new order.
    pub ids: Vec<Uuid>,
}

/// Adds a floor or an overlay; upload its image next.
#[utoipa::path(
    post, path = "/maps/{id}/layers", tag = "maps", operation_id = "createLayer",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map id")),
    request_body = CreateLayerRequest,
    responses(
        (status = 201, description = "The new part and the changed map.", body = MapPartCreated),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such map.", body = ErrorEnvelope),
    ),
)]
pub async fn create_layer(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<CreateLayerRequest>,
) -> Result<Reply<MapPartCreated>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let name = parse_name(&request.name)?;
    let opacity = parse_opacity(request.opacity.unwrap_or(1.0))?;
    let audience = request.audience.unwrap_or_default();
    let mut tx = begin_dm_write(&state, &auth).await?;
    find_map(&mut tx, id).await?;
    validate_audience(&mut tx, &audience).await?;
    let now = now_ms();
    let layer = Uuid::now_v7();
    repo::insert_layer(
        &mut tx,
        &LayerRecord {
            id: layer,
            map: id,
            kind: request.kind,
            name,
            audience,
            default_on: request.default_on.unwrap_or(false),
            opacity,
        },
        now,
    )
    .await?;
    repo::touch_map(&mut tx, id, auth.user_id, now).await?;
    let view = reply(&mut tx, &state, &viewer, id).await?;
    tx.commit().await?;
    Ok(Reply::created(created_in(view, layer)))
}

/// Puts a map's layers in a new order (send every one of them).
#[utoipa::path(
    put, path = "/maps/{id}/layers/order", tag = "maps", operation_id = "orderLayers",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map id")),
    request_body = OrderRequest,
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such map.", body = ErrorEnvelope),
    ),
)]
pub async fn order_layers(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<OrderRequest>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    find_map(&mut tx, id).await?;
    let dm = ViewerKey::of(&viewer);
    let stored: BTreeSet<Uuid> = repo::layers(&mut *tx, &dm, id)
        .await?
        .into_iter()
        .map(|layer| layer.id)
        .collect();
    check_order(&stored, &request.ids)?;
    repo::order_layers(&mut tx, id, &request.ids).await?;
    repo::touch_map(&mut tx, id, auth.user_id, now_ms()).await?;
    let view = reply(&mut tx, &state, &viewer, id).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

fn check_order(stored: &BTreeSet<Uuid>, sent: &[Uuid]) -> Result<(), ApiError> {
    let unique: BTreeSet<Uuid> = sent.iter().copied().collect();
    if unique.len() == sent.len() && unique == *stored {
        Ok(())
    } else {
        Err(ApiError::invalid_field(
            "invalid_order",
            "Send every item of the map exactly once.",
            "ids",
        ))
    }
}

async fn find_layer(conn: &mut SqliteConnection, id: Uuid) -> Result<LayerRecord, ApiError> {
    repo::find_layer(&mut *conn, id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()
}

/// Changes a floor or overlay. Reveal is an audience change like any other.
#[utoipa::path(
    patch, path = "/map-layers/{id}", tag = "maps", operation_id = "updateLayer",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Layer id")),
    request_body = UpdateLayerRequest,
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such layer.", body = ErrorEnvelope),
    ),
)]
pub async fn update_layer(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdateLayerRequest>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let name = request.name.as_deref().map(parse_name).transpose()?;
    let opacity = request.opacity.map(parse_opacity).transpose()?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let mut layer = find_layer(&mut tx, id).await?;
    if let Some(name) = name {
        layer.name = name;
    }
    if let Some(audience) = request.audience {
        validate_audience(&mut tx, &audience).await?;
        layer.audience = audience;
    }
    if let Some(default_on) = request.default_on {
        layer.default_on = default_on;
    }
    if let Some(opacity) = opacity {
        layer.opacity = opacity;
    }
    repo::update_layer(&mut tx, &layer).await?;
    repo::touch_map(&mut tx, layer.map, auth.user_id, now_ms()).await?;
    let view = reply(&mut tx, &state, &viewer, layer.map).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

/// Deletes a floor or overlay with its image. A floor's pins and areas go with it.
#[utoipa::path(
    delete, path = "/map-layers/{id}", tag = "maps", operation_id = "deleteLayer",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Layer id")),
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such layer.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_layer(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let layer = find_layer(&mut tx, id).await?;
    let images = repo::delete_layer(&mut tx, id).await?;
    repo::touch_map(&mut tx, layer.map, auth.user_id, now_ms()).await?;
    let view = reply(&mut tx, &state, &viewer, layer.map).await?;
    tx.commit().await?;
    for image in images {
        state.map_jobs.cancel(image);
        state.map_store.remove(image).await;
    }
    Ok(Reply::ok(view))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreatePinGroupRequest {
    pub name: String,
    /// Defaults to ink.
    pub color: Option<PinColor>,
    /// Defaults to a map pin.
    pub icon: Option<PinIcon>,
    /// Defaults to DM-only (INV-6).
    pub audience: Option<Audience>,
    /// Shown when the map opens; defaults to on.
    pub default_on: Option<bool>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdatePinGroupRequest {
    pub name: Option<String>,
    pub color: Option<PinColor>,
    pub icon: Option<PinIcon>,
    pub audience: Option<Audience>,
    pub default_on: Option<bool>,
}

/// Adds a pin group (a legend toggle).
#[utoipa::path(
    post, path = "/maps/{id}/groups", tag = "maps", operation_id = "createPinGroup",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map id")),
    request_body = CreatePinGroupRequest,
    responses(
        (status = 201, description = "The new part and the changed map.", body = MapPartCreated),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such map.", body = ErrorEnvelope),
    ),
)]
pub async fn create_pin_group(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<CreatePinGroupRequest>,
) -> Result<Reply<MapPartCreated>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let name = parse_name(&request.name)?;
    let audience = request.audience.unwrap_or_default();
    let mut tx = begin_dm_write(&state, &auth).await?;
    find_map(&mut tx, id).await?;
    validate_audience(&mut tx, &audience).await?;
    let now = now_ms();
    let group = Uuid::now_v7();
    repo::insert_group(
        &mut tx,
        &PinGroupRecord {
            id: group,
            map: id,
            name,
            color: request.color.unwrap_or(PinColor::Ink),
            icon: request.icon.unwrap_or(PinIcon::MapPin),
            audience,
            default_on: request.default_on.unwrap_or(true),
        },
        now,
    )
    .await?;
    repo::touch_map(&mut tx, id, auth.user_id, now).await?;
    let view = reply(&mut tx, &state, &viewer, id).await?;
    tx.commit().await?;
    Ok(Reply::created(created_in(view, group)))
}

/// Puts a map's pin groups in a new order (send every one of them).
#[utoipa::path(
    put, path = "/maps/{id}/groups/order", tag = "maps", operation_id = "orderPinGroups",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map id")),
    request_body = OrderRequest,
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such map.", body = ErrorEnvelope),
    ),
)]
pub async fn order_pin_groups(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<OrderRequest>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    find_map(&mut tx, id).await?;
    let dm = ViewerKey::of(&viewer);
    let stored: BTreeSet<Uuid> = repo::groups(&mut *tx, &dm, id)
        .await?
        .into_iter()
        .map(|group| group.id)
        .collect();
    check_order(&stored, &request.ids)?;
    repo::order_groups(&mut tx, id, &request.ids).await?;
    repo::touch_map(&mut tx, id, auth.user_id, now_ms()).await?;
    let view = reply(&mut tx, &state, &viewer, id).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

async fn find_group(conn: &mut SqliteConnection, id: Uuid) -> Result<PinGroupRecord, ApiError> {
    repo::find_group(&mut *conn, id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()
}

/// Changes a pin group. Reveal is an audience change like any other.
#[utoipa::path(
    patch, path = "/pin-groups/{id}", tag = "maps", operation_id = "updatePinGroup",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Pin group id")),
    request_body = UpdatePinGroupRequest,
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such pin group.", body = ErrorEnvelope),
    ),
)]
pub async fn update_pin_group(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdatePinGroupRequest>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let name = request.name.as_deref().map(parse_name).transpose()?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let mut group = find_group(&mut tx, id).await?;
    if let Some(name) = name {
        group.name = name;
    }
    if let Some(color) = request.color {
        group.color = color;
    }
    if let Some(icon) = request.icon {
        group.icon = icon;
    }
    if let Some(audience) = request.audience {
        validate_audience(&mut tx, &audience).await?;
        group.audience = audience;
    }
    if let Some(default_on) = request.default_on {
        group.default_on = default_on;
    }
    repo::update_group(&mut tx, &group).await?;
    repo::touch_map(&mut tx, group.map, auth.user_id, now_ms()).await?;
    let view = reply(&mut tx, &state, &viewer, group.map).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

/// Deletes a pin group. Its pins and areas stay, ungrouped, with their audiences narrowed by the
/// group's, so deleting a group never shows a pin or an area to anyone new (INV-3).
#[utoipa::path(
    delete, path = "/pin-groups/{id}", tag = "maps", operation_id = "deletePinGroup",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Pin group id")),
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such pin group.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_pin_group(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let group = find_group(&mut tx, id).await?;
    let now = now_ms();
    for row in repo::all_pins(&mut *tx, group.map).await? {
        let mut pin = row.into_record()?;
        if pin.group == Some(id) {
            pin.audience = pin.audience.intersect(&group.audience);
            pin.group = None;
            repo::update_pin(&mut tx, &pin, now).await?;
        }
    }
    for row in repo::all_areas(&mut *tx, group.map).await? {
        let mut area = row.into_record()?;
        if area.group == Some(id) {
            area.audience = area.audience.intersect(&group.audience);
            area.group = None;
            repo::update_area(&mut tx, &area, now).await?;
        }
    }
    repo::delete_group(&mut tx, id).await?;
    repo::touch_map(&mut tx, group.map, auth.user_id, now).await?;
    let view = reply(&mut tx, &state, &viewer, group.map).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreatePinRequest {
    /// Base-image pixels, origin top-left.
    pub x: f64,
    pub y: f64,
    pub label: String,
    /// Defaults to on.
    pub show_label: Option<bool>,
    /// Absent: the group's, or the default.
    pub icon: Option<PinIcon>,
    pub color: Option<PinColor>,
    /// TipTap JSON: paragraphs, emphasis, links and page mentions (SPEC §8).
    #[schema(value_type = Option<Doc>)]
    pub description: Option<Value>,
    pub link: Option<PinLink>,
    /// A floor of this map; absent: the base image.
    pub floor_id: Option<Uuid>,
    pub group_id: Option<Uuid>,
    /// Defaults to DM-only (INV-6).
    pub audience: Option<Audience>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdatePinRequest {
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub label: Option<String>,
    pub show_label: Option<bool>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<PinIcon>, nullable)]
    pub icon: Option<Option<PinIcon>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<PinColor>, nullable)]
    pub color: Option<Option<PinColor>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Doc>, nullable)]
    pub description: Option<Option<Value>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<PinLink>, nullable)]
    pub link: Option<Option<PinLink>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Uuid>, nullable)]
    pub floor_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Uuid>, nullable)]
    pub group_id: Option<Option<Uuid>>,
    pub audience: Option<Audience>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdatePinsRequest {
    /// Pins of this map (1–1000).
    pub pin_ids: Vec<Uuid>,
    /// Moves every pin into this group; `null` ungroups them.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Uuid>, nullable)]
    pub group_id: Option<Option<Uuid>>,
    /// Sets every pin's audience (bulk reveal).
    pub audience: Option<Audience>,
}

/// Checks a map part's references against its map: a floor of the map, a group of the map, and a
/// link to an existing page outside the trash or another existing map. `link` is passed only where
/// a request sets or changes it, so an unchanged link to a page in the trash stays (ADR-112). The
/// part's audience is checked only where a request sets it (ADR-074), so a stored one naming a
/// player promoted since doesn't block edits.
async fn check_refs(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    map: Uuid,
    floor: Option<Uuid>,
    group: Option<Uuid>,
    link: Option<PinLink>,
) -> Result<(), ApiError> {
    if let Some(floor) = floor {
        let layer = repo::find_layer(&mut *conn, floor).await?;
        if !layer.is_some_and(|layer| layer.map_id == map && layer.kind == LayerKind::Floor.key()) {
            return Err(ApiError::invalid_field(
                "invalid_floor",
                "Choose a floor of this map.",
                "floorId",
            ));
        }
    }
    if let Some(group) = group {
        let found = repo::find_group(&mut *conn, group).await?;
        if !found.is_some_and(|group| group.map_id == map) {
            return Err(ApiError::invalid_field(
                "invalid_group",
                "Choose a group of this map.",
                "groupId",
            ));
        }
    }
    let link_ok = match link {
        None => true,
        Some(PinLink::Page(page)) => load_page(&mut *conn, viewer, page).await?.is_some(),
        Some(PinLink::Map(other)) => other != map && repo::find(&mut *conn, other).await?.is_some(),
    };
    if !link_ok {
        return Err(ApiError::invalid_field(
            "invalid_link",
            "Link it to an existing page, or to another map.",
            "link",
        ));
    }
    Ok(())
}

fn position(image: Option<&MapImageRecord>, x: f64, y: f64) -> Result<(), ApiError> {
    let image = image.ok_or_else(|| no_image("x"))?;
    Ok(check_position(x, y, image.width, image.height)?)
}

/// Adds a pin. The map needs its image first, since pins sit on its pixels.
#[utoipa::path(
    post, path = "/maps/{id}/pins", tag = "maps", operation_id = "createPin",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map id")),
    request_body = CreatePinRequest,
    responses(
        (status = 201, description = "The new part and the changed map.", body = MapPartCreated),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such map.", body = ErrorEnvelope),
    ),
)]
pub async fn create_pin(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<CreatePinRequest>,
) -> Result<Reply<MapPartCreated>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let label = parse_pin_label(&request.label)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    find_map(&mut tx, id).await?;
    let image = base_image(&mut tx, id).await?;
    position(image.as_ref(), request.x, request.y)?;
    let description = match &request.description {
        Some(value) => description(&mut tx, value, Profile::PinDescription).await?,
        None => None,
    };
    let pin = PinRecord {
        id: Uuid::now_v7(),
        map: id,
        x: request.x,
        y: request.y,
        label,
        show_label: request.show_label.unwrap_or(true),
        icon: request.icon,
        color: request.color,
        description,
        link: request.link,
        floor: request.floor_id,
        group: request.group_id,
        audience: request.audience.unwrap_or_default(),
    };
    check_refs(&mut tx, &viewer, pin.map, pin.floor, pin.group, pin.link).await?;
    validate_audience(&mut tx, &pin.audience).await?;
    let now = now_ms();
    repo::insert_pin(&mut tx, &pin, now).await?;
    repo::touch_map(&mut tx, id, auth.user_id, now).await?;
    let view = reply(&mut tx, &state, &viewer, id).await?;
    tx.commit().await?;
    Ok(Reply::created(created_in(view, pin.id)))
}

/// Changes many pins of a map at once: their group, their audience (bulk reveal), or both.
#[utoipa::path(
    patch, path = "/maps/{id}/pins", tag = "maps", operation_id = "updatePins",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map id")),
    request_body = UpdatePinsRequest,
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such map, or a pin that isn't on it.", body = ErrorEnvelope),
    ),
)]
pub async fn update_pins(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdatePinsRequest>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let wanted: BTreeSet<Uuid> = request.pin_ids.iter().copied().collect();
    if wanted.is_empty() || wanted.len() > 1000 {
        return Err(ApiError::invalid_field(
            "invalid_pin_selection",
            "Select between 1 and 1000 pins of this map.",
            "pinIds",
        ));
    }
    let mut tx = begin_dm_write(&state, &auth).await?;
    find_map(&mut tx, id).await?;
    if let Some(audience) = &request.audience {
        validate_audience(&mut tx, audience).await?;
    }
    let mut found = 0;
    let now = now_ms();
    for row in repo::all_pins(&mut *tx, id).await? {
        if !wanted.contains(&row.id) {
            continue;
        }
        found += 1;
        let mut pin = row.into_record()?;
        if let Some(group) = request.group_id {
            pin.group = group;
        }
        if let Some(audience) = &request.audience {
            pin.audience = audience.clone();
        }
        // Links don't change here, so one to a page in the trash now stays (ADR-112).
        check_refs(&mut tx, &viewer, pin.map, pin.floor, pin.group, None).await?;
        repo::update_pin(&mut tx, &pin, now).await?;
    }
    if found != wanted.len() {
        return Err(ApiError::not_found());
    }
    repo::touch_map(&mut tx, id, auth.user_id, now).await?;
    let view = reply(&mut tx, &state, &viewer, id).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

async fn find_pin(conn: &mut SqliteConnection, id: Uuid) -> Result<PinRecord, ApiError> {
    repo::find_pin(&mut *conn, id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()
}

/// Changes a pin; send only what changes (dragging sends `x` and `y`). Reveal is an audience
/// change like any other.
#[utoipa::path(
    patch, path = "/pins/{id}", tag = "maps", operation_id = "updatePin",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Pin id")),
    request_body = UpdatePinRequest,
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such pin.", body = ErrorEnvelope),
    ),
)]
pub async fn update_pin(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdatePinRequest>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let label = request.label.as_deref().map(parse_pin_label).transpose()?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let mut pin = find_pin(&mut tx, id).await?;
    if request.x.is_some() || request.y.is_some() {
        pin.x = request.x.unwrap_or(pin.x);
        pin.y = request.y.unwrap_or(pin.y);
        let image = base_image(&mut tx, pin.map).await?;
        position(image.as_ref(), pin.x, pin.y)?;
    }
    if let Some(label) = label {
        pin.label = label;
    }
    if let Some(show_label) = request.show_label {
        pin.show_label = show_label;
    }
    if let Some(icon) = request.icon {
        pin.icon = icon;
    }
    if let Some(color) = request.color {
        pin.color = color;
    }
    if let Some(value) = request.description {
        pin.description = match value {
            Some(value) => description(&mut tx, &value, Profile::PinDescription).await?,
            None => None,
        };
    }
    // An unchanged link stays even if its target is in the trash now: a restore brings it back.
    let link_changed = request.link.is_some_and(|link| link != pin.link);
    if let Some(link) = request.link {
        pin.link = link;
    }
    if let Some(floor) = request.floor_id {
        pin.floor = floor;
    }
    if let Some(group) = request.group_id {
        pin.group = group;
    }
    if let Some(audience) = request.audience {
        validate_audience(&mut tx, &audience).await?;
        pin.audience = audience;
    }
    let link = if link_changed { pin.link } else { None };
    check_refs(&mut tx, &viewer, pin.map, pin.floor, pin.group, link).await?;
    let now = now_ms();
    repo::update_pin(&mut tx, &pin, now).await?;
    repo::touch_map(&mut tx, pin.map, auth.user_id, now).await?;
    let view = reply(&mut tx, &state, &viewer, pin.map).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

/// Deletes a pin.
#[utoipa::path(
    delete, path = "/pins/{id}", tag = "maps", operation_id = "deletePin",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Pin id")),
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such pin.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_pin(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let pin = find_pin(&mut tx, id).await?;
    repo::delete_pin(&mut tx, id).await?;
    repo::touch_map(&mut tx, pin.map, auth.user_id, now_ms()).await?;
    let view = reply(&mut tx, &state, &viewer, pin.map).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateAreaRequest {
    /// Base-image pixels, origin top-left; the whole shape lies on the base image.
    pub shape: AreaShape,
    pub label: String,
    /// Defaults to on.
    pub show_label: Option<bool>,
    /// Absent: the group's, or the default.
    pub color: Option<PinColor>,
    /// TipTap JSON: paragraphs, emphasis, links and page mentions (SPEC §8).
    #[schema(value_type = Option<Doc>)]
    pub description: Option<Value>,
    pub link: Option<PinLink>,
    /// A floor of this map; absent: the base image.
    pub floor_id: Option<Uuid>,
    pub group_id: Option<Uuid>,
    /// Defaults to DM-only (INV-6).
    pub audience: Option<Audience>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateAreaRequest {
    /// Replaces the whole shape; its kind may change.
    pub shape: Option<AreaShape>,
    pub label: Option<String>,
    pub show_label: Option<bool>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<PinColor>, nullable)]
    pub color: Option<Option<PinColor>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Doc>, nullable)]
    pub description: Option<Option<Value>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<PinLink>, nullable)]
    pub link: Option<Option<PinLink>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Uuid>, nullable)]
    pub floor_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Uuid>, nullable)]
    pub group_id: Option<Option<Uuid>>,
    pub audience: Option<Audience>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateAreasRequest {
    /// Areas of this map (1–1000).
    pub area_ids: Vec<Uuid>,
    /// Moves every area into this group; `null` ungroups them.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<Uuid>, nullable)]
    pub group_id: Option<Option<Uuid>>,
    /// Sets every area's audience (bulk reveal).
    pub audience: Option<Audience>,
}

/// An area's shape on the map's ready base image (ADR-134).
fn shape_on(image: Option<&MapImageRecord>, shape: AreaShape) -> Result<AreaShape, ApiError> {
    let image = image.ok_or_else(|| no_image("shape"))?;
    Ok(parse_area_shape(shape, image.width, image.height)?)
}

/// Adds an area: a polygon, a rectangle or a circle (ADR-134). The map needs its image first,
/// since areas lie on its pixels.
#[utoipa::path(
    post, path = "/maps/{id}/areas", tag = "maps", operation_id = "createArea",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map id")),
    request_body = CreateAreaRequest,
    responses(
        (status = 201, description = "The new part and the changed map.", body = MapPartCreated),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such map.", body = ErrorEnvelope),
    ),
)]
pub async fn create_area(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<CreateAreaRequest>,
) -> Result<Reply<MapPartCreated>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let label = parse_pin_label(&request.label)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    find_map(&mut tx, id).await?;
    let image = base_image(&mut tx, id).await?;
    let shape = shape_on(image.as_ref(), request.shape)?;
    let description = match &request.description {
        Some(value) => description(&mut tx, value, Profile::PinDescription).await?,
        None => None,
    };
    let area = AreaRecord {
        id: Uuid::now_v7(),
        map: id,
        shape,
        label,
        show_label: request.show_label.unwrap_or(true),
        color: request.color,
        description,
        link: request.link,
        floor: request.floor_id,
        group: request.group_id,
        audience: request.audience.unwrap_or_default(),
    };
    check_refs(&mut tx, &viewer, area.map, area.floor, area.group, area.link).await?;
    validate_audience(&mut tx, &area.audience).await?;
    let now = now_ms();
    repo::insert_area(&mut tx, &area, now).await?;
    repo::touch_map(&mut tx, id, auth.user_id, now).await?;
    let view = reply(&mut tx, &state, &viewer, id).await?;
    tx.commit().await?;
    Ok(Reply::created(created_in(view, area.id)))
}

/// Changes many areas of a map at once: their group, their audience (bulk reveal), or both.
#[utoipa::path(
    patch, path = "/maps/{id}/areas", tag = "maps", operation_id = "updateAreas",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map id")),
    request_body = UpdateAreasRequest,
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such map, or an area that isn't on it.", body = ErrorEnvelope),
    ),
)]
pub async fn update_areas(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdateAreasRequest>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let wanted: BTreeSet<Uuid> = request.area_ids.iter().copied().collect();
    if wanted.is_empty() || wanted.len() > 1000 {
        return Err(ApiError::invalid_field(
            "invalid_area_selection",
            "Select between 1 and 1000 areas of this map.",
            "areaIds",
        ));
    }
    let mut tx = begin_dm_write(&state, &auth).await?;
    find_map(&mut tx, id).await?;
    if let Some(audience) = &request.audience {
        validate_audience(&mut tx, audience).await?;
    }
    let mut found = 0;
    let now = now_ms();
    for row in repo::all_areas(&mut *tx, id).await? {
        if !wanted.contains(&row.id) {
            continue;
        }
        found += 1;
        let mut area = row.into_record()?;
        if let Some(group) = request.group_id {
            area.group = group;
        }
        if let Some(audience) = &request.audience {
            area.audience = audience.clone();
        }
        // Links don't change here, so one to a page in the trash now stays (ADR-112).
        check_refs(&mut tx, &viewer, area.map, area.floor, area.group, None).await?;
        repo::update_area(&mut tx, &area, now).await?;
    }
    if found != wanted.len() {
        return Err(ApiError::not_found());
    }
    repo::touch_map(&mut tx, id, auth.user_id, now).await?;
    let view = reply(&mut tx, &state, &viewer, id).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

async fn find_area(conn: &mut SqliteConnection, id: Uuid) -> Result<AreaRecord, ApiError> {
    repo::find_area(&mut *conn, id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()
}

/// Changes an area; send only what changes. A shape replaces the whole shape, and its kind may
/// change. Reveal is an audience change like any other.
#[utoipa::path(
    patch, path = "/areas/{id}", tag = "maps", operation_id = "updateArea",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Area id")),
    request_body = UpdateAreaRequest,
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such area.", body = ErrorEnvelope),
    ),
)]
pub async fn update_area(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdateAreaRequest>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let label = request.label.as_deref().map(parse_pin_label).transpose()?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let mut area = find_area(&mut tx, id).await?;
    if let Some(shape) = request.shape {
        let image = base_image(&mut tx, area.map).await?;
        area.shape = shape_on(image.as_ref(), shape)?;
    }
    if let Some(label) = label {
        area.label = label;
    }
    if let Some(show_label) = request.show_label {
        area.show_label = show_label;
    }
    if let Some(color) = request.color {
        area.color = color;
    }
    if let Some(value) = request.description {
        area.description = match value {
            Some(value) => description(&mut tx, &value, Profile::PinDescription).await?,
            None => None,
        };
    }
    // An unchanged link stays even if its target is in the trash now: a restore brings it back.
    let link_changed = request.link.is_some_and(|link| link != area.link);
    if let Some(link) = request.link {
        area.link = link;
    }
    if let Some(floor) = request.floor_id {
        area.floor = floor;
    }
    if let Some(group) = request.group_id {
        area.group = group;
    }
    if let Some(audience) = request.audience {
        validate_audience(&mut tx, &audience).await?;
        area.audience = audience;
    }
    let link = if link_changed { area.link } else { None };
    check_refs(&mut tx, &viewer, area.map, area.floor, area.group, link).await?;
    let now = now_ms();
    repo::update_area(&mut tx, &area, now).await?;
    repo::touch_map(&mut tx, area.map, auth.user_id, now).await?;
    let view = reply(&mut tx, &state, &viewer, area.map).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

/// Deletes an area.
#[utoipa::path(
    delete, path = "/areas/{id}", tag = "maps", operation_id = "deleteArea",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Area id")),
    responses(
        (status = 200, description = "The changed map.", body = MapView),
        (status = 403, description = "Only DMs change maps.", body = ErrorEnvelope),
        (status = 404, description = "No such area.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_area(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<MapView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let area = find_area(&mut tx, id).await?;
    repo::delete_area(&mut tx, id).await?;
    repo::touch_map(&mut tx, area.map, auth.user_id, now_ms()).await?;
    let view = reply(&mut tx, &state, &viewer, area.map).await?;
    tx.commit().await?;
    Ok(Reply::ok(view))
}

/// The bytes of a map image file.
#[derive(ToSchema)]
#[schema(value_type = String, format = Binary)]
#[allow(dead_code)]
pub struct MapImageFile(Vec<u8>);

/// Serves one file of a map or layer image: the access check first, with the whole predicate in
/// one query, then the disk (INV-4).
async fn serve(state: &AppState, viewer: &Viewer, id: Uuid, file: MapFile) -> Result<AssetFile, ApiError> {
    let row = repo::image_access(&state.db.reader, &ViewerKey::of(viewer), id).await?;
    let Some(row) = row else {
        return Err(ApiError::not_found());
    };
    let access = row.into_access()?;
    let grant = grant_map_file(
        viewer,
        &access.image,
        &access.universe,
        &access.map,
        access.layer.as_ref(),
        file,
    )
    .ok_or_else(ApiError::not_found)?;
    let bytes = state.map_store.read(&grant).await.map_err(ApiError::internal)?;
    Ok(AssetFile::new(&grant, bytes))
}

/// A map or layer image's thumbnail (at most 320 px).
#[utoipa::path(
    get, path = "/map-images/{id}/thumb", tag = "maps", operation_id = "getMapThumb",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map image id")),
    responses(
        (status = 200, description = "The thumbnail (JPEG, or PNG when it has transparency).", content(
            (MapImageFile = "image/jpeg"),
            (MapImageFile = "image/png"),
        )),
        (status = 404, description = "No such image, or none the viewer can see.", body = ErrorEnvelope),
    ),
)]
pub async fn get_map_thumb(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<AssetFile, ApiError> {
    serve(&state, &current.viewer, id, MapFile::Thumb).await
}

/// A map or layer image of up to 4096 px, whole (larger ones are tiled).
#[utoipa::path(
    get, path = "/map-images/{id}/image", tag = "maps", operation_id = "getMapImage",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Map image id")),
    responses(
        (status = 200, description = "The image (JPEG, or PNG when it has transparency).", content(
            (MapImageFile = "image/jpeg"),
            (MapImageFile = "image/png"),
        )),
        (status = 404, description = "No such image, one that is tiled, or none the viewer can see.", body = ErrorEnvelope),
    ),
)]
pub async fn get_map_image(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<AssetFile, ApiError> {
    serve(&state, &current.viewer, id, MapFile::Image).await
}

/// One 256 px tile of a large map or layer image.
#[utoipa::path(
    get, path = "/map-images/{id}/tiles/{z}/{x}/{y}", tag = "maps", operation_id = "getMapTile",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "Map image id"),
        ("z" = u8, Path, description = "Zoom, from 0 to the image's native zoom"),
        ("x" = u32, Path, description = "Column"),
        ("y" = u32, Path, description = "Row"),
    ),
    responses(
        (status = 200, description = "The tile (JPEG, or PNG at the padded edges and for transparent images).", content(
            (MapImageFile = "image/jpeg"),
            (MapImageFile = "image/png"),
        )),
        (status = 404, description = "No such tile, or none the viewer can see.", body = ErrorEnvelope),
    ),
)]
pub async fn get_map_tile(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath((id, zoom, x, y)): ApiPath<(Uuid, u8, u32, u32)>,
) -> Result<AssetFile, ApiError> {
    serve(&state, &current.viewer, id, MapFile::Tile { zoom, x, y }).await
}

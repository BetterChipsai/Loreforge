//! Assets (SPEC §9): DMs upload images and browse them; everyone fetches the files of the images
//! they can see. A file request is checked like a page: a hidden asset and a missing one take the
//! same path to the same 404, and the disk is read only after the check (INV-4).

use axum::body::Body;
use axum::extract::multipart::MultipartError;
use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, Request, State};
use axum::http::StatusCode;
use http_body_util::Limited;
use loreforge_domain::assets::{AssetView, clean_filename, grant_access, project_asset, project_assets};
use loreforge_domain::policy::authorize_content_write;
use loreforge_domain::views::ErrorEnvelope;
use tempfile::NamedTempFile;
use tokio::io::AsyncWriteExt;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::assets::{self, Variant};
use crate::auth::RequireDm;
use crate::clock::now_ms;
use crate::http::{ApiError, ApiPath, AssetFile, CurrentViewer, Reply};
use crate::repo::assets::{self as repo, AssetWrite};
use crate::repo::audience::ViewerKey;
use crate::services::accounts::begin_dm_write;

/// Room for the rest of an upload form besides the file: boundaries and part headers.
const FORM_OVERHEAD: u64 = 64 * 1024;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(upload_asset, list_assets))
        // Uploads cap their body themselves (MAX_UPLOAD_MB and room for the form), not at the
        // JSON limit.
        .layer(DefaultBodyLimit::disable())
        .routes(api_routes!(get_asset_file))
}

/// The upload form.
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct UploadAssetForm {
    /// One PNG, JPEG, WebP or GIF image of at most `MAX_UPLOAD_MB`. SVG is refused.
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
}

/// The bytes of an image file.
#[derive(ToSchema)]
#[schema(value_type = String, format = Binary)]
#[allow(dead_code)]
pub struct ImageFile(Vec<u8>);

fn forbidden(_: loreforge_domain::accounts::NotPermitted) -> ApiError {
    ApiError::forbidden()
}

pub(crate) fn invalid_upload() -> ApiError {
    ApiError::bad_request("invalid_upload", "Send one image in the form field `file`.")
}

pub(crate) fn too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "upload_too_large",
        "That file is larger than this server accepts. Save a smaller copy and upload that.",
    )
}

/// Reads an upload form whose body as a whole stops a little above `limit`, so a preamble or part
/// headers that never end can't pile up in memory, outside any field.
pub(crate) async fn upload_form(
    state: &AppState,
    request: Request,
    limit: u64,
) -> Result<Multipart, ApiError> {
    let cap = usize::try_from(limit + FORM_OVERHEAD).unwrap_or(usize::MAX);
    let request = request.map(|body| Body::new(Limited::new(body, cap)));
    Multipart::from_request(request, state)
        .await
        .map_err(|_| invalid_upload())
}

/// Streams the `file` field to a spool file in `dir`, stopping at `limit` bytes. Returns it with
/// the name the browser gave the file. Every field's bytes count against the limit, other fields'
/// too; the body as a whole stops a little above it ([`upload_form`]).
pub(crate) async fn receive(
    multipart: &mut Multipart,
    limit: u64,
    dir: &std::path::Path,
) -> Result<(NamedTempFile, String), ApiError> {
    let mut received: u64 = 0;
    let read_error = |err: MultipartError| {
        if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
            too_large()
        } else {
            invalid_upload()
        }
    };
    while let Some(mut field) = multipart.next_field().await.map_err(read_error)? {
        if field.name() != Some("file") {
            while let Some(chunk) = field.chunk().await.map_err(read_error)? {
                received += chunk.len() as u64;
                if received > limit {
                    return Err(too_large());
                }
            }
            continue;
        }
        let filename = field.file_name().unwrap_or_default().to_owned();
        tokio::fs::create_dir_all(dir).await.map_err(ApiError::internal)?;
        let spool = NamedTempFile::new_in(dir).map_err(ApiError::internal)?;
        let mut file = tokio::fs::File::from_std(spool.reopen().map_err(ApiError::internal)?);
        let mut size: u64 = 0;
        while let Some(chunk) = field.chunk().await.map_err(read_error)? {
            size += chunk.len() as u64;
            received += chunk.len() as u64;
            if received > limit {
                return Err(too_large());
            }
            file.write_all(&chunk).await.map_err(ApiError::internal)?;
        }
        file.flush().await.map_err(ApiError::internal)?;
        if size == 0 {
            return Err(invalid_upload());
        }
        return Ok((spool, filename));
    }
    Err(invalid_upload())
}

/// Uploads an image. It is checked, turned upright, reduced to a display size and a thumbnail,
/// and re-encoded without its metadata; the original is not kept. A new image is used nowhere, so
/// only DMs can fetch it until a page uses it.
#[utoipa::path(
    post, path = "/assets", tag = "assets", operation_id = "uploadAsset",
    security(("session" = [])),
    request_body(content = UploadAssetForm, content_type = "multipart/form-data"),
    responses(
        (status = 201, description = "The stored image.", body = AssetView),
        (status = 400, description = "No file in the `file` field.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs upload images.", body = ErrorEnvelope),
        (status = 413, description = "The file is larger than `MAX_UPLOAD_MB`.", body = ErrorEnvelope),
        (status = 422, description = "Not a PNG, JPEG, WebP or GIF image, a damaged one, or one too large to process.", body = ErrorEnvelope),
    ),
)]
pub async fn upload_asset(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    request: Request,
) -> Result<Reply<AssetView>, ApiError> {
    let viewer = auth.viewer();
    authorize_content_write(&viewer).map_err(forbidden)?;
    let limit = state.config.max_upload_bytes;
    let mut multipart = upload_form(&state, request, limit).await?;
    let (spool, filename) = receive(&mut multipart, limit, &state.assets.spool_dir()).await?;

    let permit = state
        .images
        .clone()
        .acquire_owned()
        .await
        .map_err(ApiError::internal)?;
    let derived = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let derived = assets::derive(spool.path());
        drop(spool);
        derived
    })
    .await
    .map_err(ApiError::internal)??;

    let id = Uuid::now_v7();
    state
        .assets
        .write(id, &derived)
        .await
        .map_err(ApiError::internal)?;
    let filename = clean_filename(&filename);
    let stored = async {
        let mut tx = begin_dm_write(&state, &auth).await?;
        repo::insert(
            &mut tx,
            &AssetWrite {
                id,
                filename: &filename,
                format: derived.format,
                width: derived.display.width,
                height: derived.display.height,
                by: auth.user_id,
                now: now_ms(),
            },
        )
        .await?;
        let row = repo::find(&mut *tx, id)
            .await?
            .ok_or_else(|| ApiError::internal("asset vanished after insert"))?;
        tx.commit().await?;
        Ok::<_, ApiError>(row)
    }
    .await;
    let row = match stored {
        Ok(row) => row,
        Err(err) => {
            state.assets.remove(id).await;
            return Err(err);
        }
    };
    project_asset(&viewer, &row.into_record()?)
        .map(Reply::created)
        .map_err(forbidden)
}

/// Every uploaded image, newest first (DM only).
#[utoipa::path(
    get, path = "/assets", tag = "assets", operation_id = "listAssets",
    security(("session" = [])),
    responses(
        (status = 200, description = "The images.", body = Vec<AssetView>),
        (status = 403, description = "Only DMs see the image library.", body = ErrorEnvelope),
    ),
)]
pub async fn list_assets(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<Vec<AssetView>>, ApiError> {
    let mut tx = state.db.reader.begin().await?;
    let records = repo::list(&mut *tx)
        .await?
        .into_iter()
        .map(repo::AssetRow::into_record)
        .collect::<Result<Vec<_>, _>>()?;
    project_assets(&auth.viewer(), &records)
        .map(Reply::ok)
        .map_err(forbidden)
}

/// One file of an image. Players get it only while a page they can see uses the image where they
/// can see it; otherwise, as for a missing image, 404.
#[utoipa::path(
    get, path = "/assets/{id}/{variant}", tag = "assets", operation_id = "getAssetFile",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "Asset id"),
        ("variant" = Variant, Path, description = "Which size"),
    ),
    responses(
        (status = 200, description = "The image (JPEG, or PNG when it has transparency).", content(
            (ImageFile = "image/jpeg"),
            (ImageFile = "image/png"),
        )),
        (status = 404, description = "No such image, or none the viewer can see.", body = ErrorEnvelope),
    ),
)]
pub async fn get_asset_file(
    State(state): State<AppState>,
    current: CurrentViewer,
    ApiPath((id, variant)): ApiPath<(Uuid, Variant)>,
) -> Result<AssetFile, ApiError> {
    let viewer = &current.viewer;
    let mut tx = state.db.reader.begin().await?;
    // Both lookups run whether or not the asset exists, so a hidden asset and a missing one take
    // the same path.
    let row = repo::find(&mut *tx, id).await?;
    let uses = repo::visible_uses(&mut *tx, &ViewerKey::of(viewer), id)
        .await?
        .into_iter()
        .map(repo::UseRow::into_use)
        .collect::<Result<Vec<_>, _>>()?;
    drop(tx);
    let Some(row) = row else {
        return Err(ApiError::not_found());
    };
    let asset = row.into_record()?;
    let grant = grant_access(viewer, &asset, &uses).ok_or_else(|| {
        if !uses.is_empty() {
            // The SQL filter admitted a use but the domain refused it: fail closed.
            tracing::error!(asset = %id, "visibility check disagrees with the SQL filter");
        }
        ApiError::not_found()
    })?;
    let bytes = state
        .assets
        .read(&grant, variant)
        .await
        .map_err(ApiError::internal)?;
    Ok(AssetFile::new(&grant, bytes))
}

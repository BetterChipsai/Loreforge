//! The OpenAPI 3.1 document (SPEC §2), served at `/api/v1/openapi.json` and used to generate the
//! TypeScript client.

use loreforge_domain::brand::brand;
use utoipa::OpenApi;
use utoipa::openapi::{License, OpenApi as OpenApiDocument};

#[derive(OpenApi)]
#[openapi(
    info(description = "REST/JSON API of a self-hosted campaign wiki."),
    tags((name = "system", description = "Health and metadata.")),
)]
pub struct ApiDoc;

/// The complete document, as served by the running server.
pub fn document() -> OpenApiDocument {
    let (_, document) = crate::routes::api().split_for_parts();
    finalize(document)
}

pub(crate) fn finalize(mut document: OpenApiDocument) -> OpenApiDocument {
    document.info.title = format!("{} API", brand().product_name);
    document.info.version = env!("CARGO_PKG_VERSION").to_owned();
    document.info.license = Some(License::new("AGPL-3.0-or-later"));
    document
}

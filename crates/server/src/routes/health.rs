use axum::extract::State;
use loreforge_domain::brand::brand;
use loreforge_domain::views::{ErrorEnvelope, HealthStatus, HealthView};
use loreforge_domain::visibility::Projected;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::http::{ApiError, Reply};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(api_routes!(get_health))
}

/// Reports whether the server and its database are up. Used by the container health check.
#[utoipa::path(
    get,
    path = "/health",
    tag = "system",
    operation_id = "getHealth",
    responses(
        (status = 200, description = "The server and its database are up.", body = HealthView),
        (status = 503, description = "The database is not reachable.", body = ErrorEnvelope),
    ),
)]
pub async fn get_health(State(state): State<AppState>) -> Result<Reply<HealthView>, ApiError> {
    state.db.ping().await.map_err(ApiError::unavailable)?;
    Ok(Reply::ok(Projected::non_content(HealthView {
        status: HealthStatus::Ok,
        product: brand().product_name.as_str(),
        version: env!("CARGO_PKG_VERSION"),
    })))
}

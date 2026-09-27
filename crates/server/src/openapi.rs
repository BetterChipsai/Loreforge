//! The OpenAPI 3.1 document (SPEC §2), served at `/api/v1/openapi.json` and used to generate the
//! TypeScript client.

use loreforge_domain::brand::brand;
use utoipa::OpenApi;
use utoipa::openapi::path::Operation;
use utoipa::openapi::schema::Schema;
use utoipa::openapi::security::{ApiKey, ApiKeyValue, SecurityScheme};
use utoipa::openapi::{ContentBuilder, License, OpenApi as OpenApiDocument, Ref, RefOr, ResponseBuilder};

use crate::http::error::ERROR_CODES;

/// Name of the security scheme that session-protected operations declare with
/// `security(("session" = []))`.
pub const SESSION_SCHEME: &str = "session";

#[derive(OpenApi)]
#[openapi(
    info(description = "REST/JSON API of a self-hosted campaign wiki."),
    tags(
        (name = "system", description = "Health and metadata."),
        (name = "auth", description = "First-run setup, sign-in, sessions and password-reset links."),
        (name = "account", description = "The signed-in user's own account."),
        (name = "users", description = "Account management for DMs."),
        (name = "invites", description = "Player invites."),
    ),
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
        .components
        .get_or_insert_with(Default::default)
        .add_security_scheme(
            SESSION_SCHEME,
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::with_description(
                "lf_session",
                "The session cookie set at sign-in (named `__Host-lf_session` when PUBLIC_URL is https).",
            ))),
        );

    publish_error_codes(&mut document);
    for item in document.paths.paths.values_mut() {
        for (operation, safe) in [
            (item.get.as_mut(), true),
            (item.head.as_mut(), true),
            (item.post.as_mut(), false),
            (item.put.as_mut(), false),
            (item.patch.as_mut(), false),
            (item.delete.as_mut(), false),
        ] {
            if let Some(operation) = operation {
                add_shared_responses(operation, safe);
            }
        }
    }
    document
}

/// Lists every error code on `ErrorBody.code`, so generated clients know the full set.
fn publish_error_codes(document: &mut OpenApiDocument) {
    let body = document
        .components
        .as_mut()
        .and_then(|components| components.schemas.get_mut("ErrorBody"));
    if let Some(RefOr::T(Schema::Object(body))) = body
        && let Some(RefOr::T(Schema::Object(code))) = body.properties.get_mut("code")
    {
        code.enum_values = Some(ERROR_CODES.iter().map(|code| (*code).into()).collect());
    }
}

/// Documents the errors every operation of a kind can return, whatever its handler does: the
/// session check, the CSRF check (ADR-030) and request-body parsing (`ApiJson`).
fn add_shared_responses(operation: &mut Operation, safe: bool) {
    let needs_session = operation
        .security
        .as_ref()
        .is_some_and(|requirements| !requirements.is_empty());
    if needs_session {
        ensure(
            operation,
            "401",
            "Not signed in, or the session has ended.",
            false,
        );
    }
    if !safe {
        // A 403 that the handler documents (e.g. "only DMs") gets the second cause appended.
        ensure(
            operation,
            "403",
            "Also returned when the request did not come from this site (its Origin doesn't match PUBLIC_URL).",
            true,
        );
    }
    if operation.request_body.is_some() {
        ensure(operation, "400", "The request body is not valid JSON.", false);
        ensure(operation, "413", "The request body is too large.", false);
        ensure(operation, "415", "The request body is not JSON.", false);
        ensure(
            operation,
            "422",
            "A field is missing, has the wrong type, or is invalid.",
            false,
        );
    }
}

/// Adds the error response if the operation doesn't document it yet; with `append`, an existing
/// description is extended instead of left alone.
fn ensure(operation: &mut Operation, status: &str, description: &str, append: bool) {
    let responses = &mut operation.responses.responses;
    match responses.get_mut(status) {
        Some(RefOr::T(existing)) => {
            if append && !existing.description.contains(description) {
                existing.description = format!("{} {description}", existing.description);
            }
        }
        Some(RefOr::Ref(_)) => {}
        None => {
            let description = description
                .strip_prefix("Also returned when the request")
                .map_or_else(|| description.to_owned(), |rest| format!("The request{rest}"));
            let response = ResponseBuilder::new()
                .description(description)
                .content(
                    "application/json",
                    ContentBuilder::new()
                        .schema(Some(Ref::from_schema_name("ErrorEnvelope")))
                        .build(),
                )
                .build();
            responses.insert(status.to_owned(), RefOr::T(response));
        }
    }
}

//! The OpenAPI 3.1 document (SPEC §2), served at `/api/v1/openapi.json` and used to generate the
//! TypeScript client.

use loreforge_domain::brand::brand;
use utoipa::OpenApi;
use utoipa::openapi::Required;
use utoipa::openapi::path::{Operation, ParameterBuilder, ParameterIn};
use utoipa::openapi::schema::Schema;
use utoipa::openapi::schema::{KnownFormat, ObjectBuilder, SchemaFormat, Type};
use utoipa::openapi::security::{ApiKey, ApiKeyValue, SecurityScheme};
use utoipa::openapi::{ContentBuilder, License, OpenApi as OpenApiDocument, Ref, RefOr, ResponseBuilder};

use crate::http::error::ERROR_CODES;

/// Name of the security scheme that session-protected operations declare with
/// `security(("session" = []))`.
pub const SESSION_SCHEME: &str = "session";

#[derive(OpenApi)]
#[openapi(
    info(description = "REST/JSON API of a self-hosted campaign wiki."),
    // Path-parameter enums aren't collected from the routes; register them here.
    components(schemas(crate::assets::Variant, loreforge_domain::chat::ChatEventView)),
    tags(
        (name = "system", description = "Health and metadata."),
        (name = "auth", description = "First-run setup, sign-in, sessions and password-reset links."),
        (name = "account", description = "The signed-in user's own account."),
        (name = "users", description = "Account management for DMs."),
        (name = "invites", description = "Player invites."),
        (name = "universes", description = "Universes and their navigation trees."),
        (name = "pages", description = "Pages, revisions and the trash."),
        (name = "search", description = "Search over the pages the viewer can see."),
        (name = "home", description = "The home screen: a player's feed or the DM's dashboard."),
        (name = "tags", description = "Tag management for DMs."),
        (name = "assets", description = "Uploaded images and their files."),
        (name = "maps", description = "Maps, their floors, overlays, pin groups, pins and areas, and their image files."),
        (name = "chat", description = "The built-in assistant chat: conversations, and the answer as a server-sent event stream."),
        (name = "assistant", description = "The Assistant module: its switch, the local model server and the cloud model (ADR-155)."),
        (name = "modules", description = "The modules that come with the releases: their check, install, update and uninstall (ADR-163)."),
        (name = "agents", description = "AI agent tokens and the agent-access switch."),
        (name = "suggestions", description = "DM suggestions: checks and knowledge from a highlighted passage, and its reveal to one player (ADR-156)."),
        (name = "plotHoles", description = "The Plothole finder: checks of a universe's pages for plot holes, run in the background, and what they found (ADR-162)."),
        (name = "recorder", description = "The Discord recorder: its bot, and the recordings it made, one file per person (ADR-165)."),
        (name = "oauth", description = "The consent screen of OAuth connections for /mcp (ADR-151)."),
        (name = "admin", description = "Instance settings, backups, the full export and updates, for DMs."),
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
    // The build's own version, not `version::current()`: the document describes the API compiled
    // into this binary, and `cargo xtask openapi` must write the same file whatever the
    // environment (a development build may report another version, see `version::current`).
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
                add_view_as_header(operation);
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
/// session check, the CSRF check (ADR-030) and JSON request-body parsing (`ApiJson`).
fn add_shared_responses(operation: &mut Operation, safe: bool) {
    let needs_session = operation
        .security
        .as_ref()
        .is_some_and(|requirements| !requirements.is_empty());
    if needs_session {
        ensure(operation, "401", "Not signed in, or the session has ended.", None);
    }
    // Other bodies (the multipart upload) don't go through `ApiJson`: their handlers document
    // their own errors.
    let json_body = operation
        .request_body
        .as_ref()
        .is_some_and(|body| body.content.contains_key("application/json"));
    if json_body {
        ensure(operation, "400", "The request body is not valid JSON.", None);
        ensure(operation, "413", "The request body is too large.", None);
        ensure(operation, "415", "The request body is not JSON.", None);
        ensure(
            operation,
            "422",
            "A field is missing, has the wrong type, or is invalid.",
            None,
        );
    }
    // Any API request may carry `X-View-As` (SPEC §4).
    const VIEW_AS: &str = "`X-View-As` was sent by someone who isn't a DM, or doesn't name an active player.";
    ensure(operation, "400", VIEW_AS, Some(VIEW_AS));
    if !safe {
        // A 403 the handler documents (e.g. "only DMs") gets these causes appended.
        const REFUSED: &str = "The request did not come from this site (its Origin doesn't match PUBLIC_URL), \
                               or a DM viewing as a player tried to change something (view-as is read-only).";
        ensure(operation, "403", REFUSED, Some(REFUSED));
    }
}

/// Every API request may carry `X-View-As` (SPEC §4): a DM then sees exactly what that player
/// sees, read-only.
fn add_view_as_header(operation: &mut Operation) {
    let parameter = ParameterBuilder::new()
        .name("X-View-As")
        .parameter_in(ParameterIn::Header)
        .required(Required::False)
        .description(Some(
            "DMs only: the id of an active player to view the wiki as. Requests become read-only, except for the DM's own assistant chat (conversations, messages, stop and delete).",
        ))
        .schema(Some(
            ObjectBuilder::new()
                .schema_type(Type::String)
                .format(Some(SchemaFormat::KnownFormat(KnownFormat::Uuid))),
        ))
        .build();
    operation.parameters.get_or_insert_with(Vec::new).push(parameter);
}

/// Adds the error response with `fresh` as its description when the operation doesn't document
/// it yet; otherwise appends `appended` (if given) to the existing description.
fn ensure(operation: &mut Operation, status: &str, fresh: &str, appended: Option<&str>) {
    let responses = &mut operation.responses.responses;
    match responses.get_mut(status) {
        Some(RefOr::T(existing)) => {
            if let Some(appended) = appended
                && !existing.description.contains(appended)
            {
                existing.description = format!("{} Also: {appended}", existing.description);
            }
        }
        Some(RefOr::Ref(_)) => {}
        None => {
            let response = ResponseBuilder::new()
                .description(fresh)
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

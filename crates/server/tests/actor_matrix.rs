//! The actor matrix (SPEC §11): every operation in the OpenAPI document is classified by who may
//! call it and exercised as anonymous, player and DM. Adding an operation without classifying it
//! here fails the build, so the matrix grows with the API.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{Actor, World, body_json};
use loreforge_server::openapi;
use serde_json::json;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Callable without a session (health, setup, sign-in, token-holder endpoints).
    Public,
    /// Any signed-in account.
    Authenticated,
    /// DMs only; players get 403 before any lookup.
    Dm,
}

const OPERATIONS: &[(&str, Access)] = &[
    ("getHealth", Access::Public),
    ("getSetupStatus", Access::Public),
    ("completeSetup", Access::Public),
    ("login", Access::Public),
    ("logout", Access::Public),
    ("inspectPasswordReset", Access::Public),
    ("completePasswordReset", Access::Public),
    ("recoverWithKey", Access::Public),
    ("inspectInvite", Access::Public),
    ("acceptInvite", Access::Public),
    ("logoutEverywhere", Access::Authenticated),
    ("getMe", Access::Authenticated),
    ("updateAccount", Access::Authenticated),
    ("changePassword", Access::Authenticated),
    // A DM's own recovery key (ADR-157): players get 403, like every DM-only route.
    ("getRecoveryKeyStatus", Access::Dm),
    ("createRecoveryKey", Access::Dm),
    ("listAgentTokens", Access::Authenticated),
    ("createAgentToken", Access::Authenticated),
    ("revokeAgentToken", Access::Authenticated),
    ("previewOAuthConsent", Access::Authenticated),
    ("decideOAuthConsent", Access::Authenticated),
    ("getChatStatus", Access::Authenticated),
    ("listConversations", Access::Authenticated),
    ("createConversation", Access::Authenticated),
    ("getConversation", Access::Authenticated),
    ("deleteConversation", Access::Authenticated),
    ("sendMessage", Access::Authenticated),
    ("stopTurn", Access::Authenticated),
    // A click on a card runs a change as the DM (ADR-150): DMs only, own view only.
    ("confirmChatAction", Access::Dm),
    ("declineChatAction", Access::Dm),
    // The Assistant module (ADR-155): DMs only, own view only.
    ("getAssistantModule", Access::Dm),
    // Installing modules, the Assistant's model server included (ADR-163): DMs only, own view only.
    ("listModules", Access::Dm),
    ("getModuleInstaller", Access::Dm),
    ("checkModule", Access::Dm),
    ("installModule", Access::Dm),
    ("updateModule", Access::Dm),
    ("uninstallModule", Access::Dm),
    ("setAssistantModule", Access::Dm),
    ("setAssistantLocal", Access::Dm),
    ("setAssistantCloud", Access::Dm),
    ("deleteAssistantCloudKey", Access::Dm),
    ("testAssistantCloud", Access::Dm),
    ("getAgentAccess", Access::Dm),
    ("setAgentAccess", Access::Dm),
    ("revokeAnyAgentToken", Access::Dm),
    ("getSuggestionsModule", Access::Dm),
    ("setSuggestionsModule", Access::Dm),
    ("suggestChecks", Access::Dm),
    ("suggestKnowledge", Access::Dm),
    ("revealKnowledge", Access::Dm),
    // The Plothole finder (ADR-162): DMs only, own view only.
    ("getPlotHoles", Access::Dm),
    ("startPlotHoleCheck", Access::Dm),
    ("getPlotHoleCheck", Access::Dm),
    ("deletePlotHoleCheck", Access::Dm),
    ("stopPlotHoleCheck", Access::Dm),
    ("updatePlotHole", Access::Dm),
    ("getRecorderModule", Access::Dm),
    ("setRecorderModule", Access::Dm),
    ("deleteRecorderToken", Access::Dm),
    ("inviteRecorder", Access::Dm),
    ("leaveRecorderServer", Access::Dm),
    ("listRecordings", Access::Dm),
    ("stopRecording", Access::Dm),
    ("deleteRecording", Access::Dm),
    ("playRecordingTrack", Access::Dm),
    ("downloadRecording", Access::Dm),
    // Transcripts of sessions (ADR-164): DMs only, own view only.
    ("getTranscripts", Access::Dm),
    ("createTranscript", Access::Dm),
    ("getTranscript", Access::Dm),
    ("updateTranscript", Access::Dm),
    ("deleteTranscript", Access::Dm),
    ("addTranscriptRecording", Access::Dm),
    ("updateTranscriptRecording", Access::Dm),
    ("deleteTranscriptRecording", Access::Dm),
    ("transcribeTranscriptRecording", Access::Dm),
    ("playTranscriptRecording", Access::Dm),
    ("updateTranscriptLine", Access::Dm),
    ("deleteTranscriptLine", Access::Dm),
    ("listUsers", Access::Dm),
    ("updateUser", Access::Dm),
    ("deactivateUser", Access::Dm),
    ("reactivateUser", Access::Dm),
    ("promoteUser", Access::Dm),
    ("demoteUser", Access::Dm),
    ("createPasswordResetLink", Access::Dm),
    ("listInvites", Access::Dm),
    ("createInvite", Access::Dm),
    ("revokeInvite", Access::Dm),
    ("listUniverses", Access::Authenticated),
    ("getUniverse", Access::Authenticated),
    ("getPageTree", Access::Authenticated),
    ("getPage", Access::Authenticated),
    ("searchPages", Access::Authenticated),
    ("getHome", Access::Authenticated),
    ("markFeedRead", Access::Authenticated),
    ("createUniverse", Access::Dm),
    ("updateUniverse", Access::Dm),
    ("deleteUniverse", Access::Dm),
    ("createPage", Access::Dm),
    ("updatePage", Access::Dm),
    ("trashPage", Access::Dm),
    ("listRevisions", Access::Dm),
    ("getRevision", Access::Dm),
    ("restoreRevision", Access::Dm),
    ("listTrash", Access::Dm),
    ("restorePage", Access::Dm),
    ("purgePage", Access::Dm),
    ("listTags", Access::Dm),
    ("updateTag", Access::Dm),
    ("listPages", Access::Authenticated),
    ("createRelation", Access::Dm),
    ("updateRelation", Access::Dm),
    ("deleteRelation", Access::Dm),
    ("uploadAsset", Access::Dm),
    ("listAssets", Access::Dm),
    ("getAssetFile", Access::Authenticated),
    ("listMaps", Access::Authenticated),
    ("getMap", Access::Authenticated),
    ("getMapThumb", Access::Authenticated),
    ("getMapImage", Access::Authenticated),
    ("getMapTile", Access::Authenticated),
    ("createMap", Access::Dm),
    ("updateMap", Access::Dm),
    ("deleteMap", Access::Dm),
    ("uploadMapImage", Access::Dm),
    ("createLayer", Access::Dm),
    ("orderLayers", Access::Dm),
    ("updateLayer", Access::Dm),
    ("deleteLayer", Access::Dm),
    ("uploadLayerImage", Access::Dm),
    ("createPinGroup", Access::Dm),
    ("orderPinGroups", Access::Dm),
    ("updatePinGroup", Access::Dm),
    ("deletePinGroup", Access::Dm),
    ("createPin", Access::Dm),
    ("updatePins", Access::Dm),
    ("updatePin", Access::Dm),
    ("deletePin", Access::Dm),
    ("createArea", Access::Dm),
    ("updateAreas", Access::Dm),
    ("updateArea", Access::Dm),
    ("deleteArea", Access::Dm),
    ("getInstance", Access::Dm),
    ("downloadBackup", Access::Dm),
    ("downloadExport", Access::Dm),
    ("getUpdateStatus", Access::Dm),
    ("checkForUpdates", Access::Dm),
    ("installUpdate", Access::Dm),
];

/// The only writes a DM may make while viewing as a player: their own assistant chat (ADR-149).
/// They change chat rows of the DM's account, never wiki content. A new chat route is not in this
/// list until someone decides it belongs here.
const VIEW_AS_WRITES: &[&str] = &[
    "createConversation",
    "sendMessage",
    "deleteConversation",
    "stopTurn",
];

/// The Sourcebooks module's operations (feature `rag`): all DM only.
#[cfg(feature = "rag")]
const RAG_OPERATIONS: &[(&str, Access)] = &[
    ("getRagModule", Access::Dm),
    ("setRagModule", Access::Dm),
    ("getRagStatus", Access::Dm),
    ("lookupRag", Access::Dm),
    ("getRagEntity", Access::Dm),
    ("getRagEntitySource", Access::Dm),
    ("downloadRagFoundryEntity", Access::Dm),
    ("getRagBookPage", Access::Dm),
    ("downloadRagFoundryLibrary", Access::Dm),
    ("sendRagMessage", Access::Dm),
    ("deleteRagConversation", Access::Dm),
    ("checkRagUpload", Access::Dm),
    ("uploadRagBook", Access::Dm),
    ("listRagJobs", Access::Dm),
    ("getRagJob", Access::Dm),
];
#[cfg(not(feature = "rag"))]
const RAG_OPERATIONS: &[(&str, Access)] = &[];

#[derive(Debug, Clone)]
struct Operation {
    id: String,
    method: Method,
    path: String,
    access: Access,
    /// Whether the document declares the session security scheme.
    needs_session: bool,
    /// Whether the document declares a JSON request body.
    request_body: bool,
    /// Status codes the document lists for this operation.
    documented: BTreeSet<u16>,
}

impl Operation {
    fn uri(&self, id: Uuid) -> String {
        self.path
            .replace("{id}", &id.to_string())
            .replace("{revisionId}", &id.to_string())
            .replace("{actionId}", &id.to_string())
            .replace("{variant}", "display")
            .replace("{key}", "speech")
            .replace("{track}", "1")
            .replace("{server}", "1")
            .replace("{z}", "0")
            .replace("{x}", "0")
            .replace("{y}", "0")
    }

    fn has_body(&self) -> bool {
        matches!(self.method, Method::POST | Method::PATCH | Method::PUT)
    }

    /// Every status the matrix observes must be in the OpenAPI document.
    fn assert_documented(&self, status: StatusCode) {
        assert!(
            self.documented.contains(&status.as_u16()),
            "{} ({} {}) returned {status}, which its OpenAPI entry doesn't list",
            self.id,
            self.method,
            self.path
        );
    }
}

fn operations() -> Vec<Operation> {
    let document = serde_json::to_value(openapi::document()).unwrap();
    let mut found = Vec::new();
    for (path, item) in document["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            let Ok(method) = method.to_uppercase().parse::<Method>() else {
                continue;
            };
            let id = operation["operationId"].as_str().unwrap().to_owned();
            let access = OPERATIONS
                .iter()
                .chain(RAG_OPERATIONS)
                .find(|(name, _)| *name == id)
                .map(|(_, access)| *access);
            let Some(access) = access else {
                panic!("operation {id} ({method} {path}) is not classified in tests/actor_matrix.rs");
            };
            let needs_session = operation["security"]
                .as_array()
                .is_some_and(|requirements| !requirements.is_empty());
            let documented = operation["responses"]
                .as_object()
                .unwrap()
                .keys()
                .map(|status| status.parse().unwrap())
                .collect();
            let request_body = operation["requestBody"].is_object();
            found.push(Operation {
                id,
                method,
                path: path.clone(),
                access,
                needs_session,
                request_body,
                documented,
            });
        }
    }
    found
}

async fn call(
    world: &World,
    operation: &Operation,
    actor: Option<&Actor>,
    target: Uuid,
) -> axum::http::Response<Body> {
    let body = operation.has_body().then(|| json!({}));
    world
        .app
        .call(
            operation.method.clone(),
            &operation.uri(target),
            actor.map(|actor| actor.cookie.as_str()),
            body,
        )
        .await
}

#[test]
fn every_operation_is_classified_exactly_once() {
    let documented: BTreeSet<String> = operations().into_iter().map(|op| op.id).collect();
    let classified: BTreeSet<String> = OPERATIONS
        .iter()
        .chain(RAG_OPERATIONS)
        .map(|(id, _)| (*id).to_owned())
        .collect();
    assert_eq!(
        documented, classified,
        "OPERATIONS must list exactly the documented operations"
    );
}

#[test]
fn the_document_marks_exactly_the_protected_operations() {
    for operation in operations() {
        assert_eq!(
            operation.needs_session,
            operation.access != Access::Public,
            "{}: declare `security((\"session\" = []))` exactly on operations that need a session",
            operation.id
        );
    }
}

#[tokio::test]
async fn anonymous_callers_are_rejected_from_protected_operations() {
    let world = World::new().await;
    for operation in operations().iter().filter(|op| op.access != Access::Public) {
        let response = call(&world, operation, None, world.b.id).await;
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "{} {}",
            operation.method,
            operation.path
        );
        operation.assert_documented(response.status());
        assert_eq!(
            body_json(response).await["error"]["code"],
            "unauthenticated",
            "{}",
            operation.id
        );
    }
}

#[tokio::test]
async fn deactivated_accounts_are_signed_out_of_every_protected_operation() {
    let world = World::new().await;
    world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/deactivate", world.b.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    for operation in operations().iter().filter(|op| op.access != Access::Public) {
        let response = call(&world, operation, Some(&world.b), world.a.id).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{}", operation.id);
        assert_eq!(body_json(response).await["error"]["code"], "unauthenticated");
    }
}

#[tokio::test]
async fn players_are_rejected_from_dm_operations_without_side_effects() {
    let world = World::new().await;
    let before = world.app.snapshot().await;
    for operation in operations().iter().filter(|op| op.access == Access::Dm) {
        for player in [&world.a, &world.b] {
            // The same answer for an existing target, the player themself, and an unknown id.
            for target in [world.b.id, world.a.id, world.dm.id, Uuid::now_v7()] {
                let response = call(&world, operation, Some(player), target).await;
                assert_eq!(
                    response.status(),
                    StatusCode::FORBIDDEN,
                    "{} {}",
                    operation.method,
                    operation.path
                );
                operation.assert_documented(response.status());
                assert_eq!(
                    body_json(response).await["error"]["code"],
                    "forbidden",
                    "{}",
                    operation.id
                );
            }
        }
    }
    assert_eq!(
        before,
        world.app.snapshot().await,
        "a rejected request changed data"
    );
}

#[tokio::test]
async fn unsafe_methods_need_a_same_origin_header_for_every_actor() {
    let world = World::new().await;
    let before = world.app.snapshot().await;
    for operation in operations().iter().filter(|op| op.method != Method::GET) {
        for actor in [None, Some(&world.a), Some(&world.dm)] {
            let mut request = Request::builder()
                .method(operation.method.clone())
                .uri(operation.uri(world.b.id))
                .header("content-type", "application/json");
            if let Some(actor) = actor {
                request = request.header("cookie", &actor.cookie);
            }
            let response = world.app.send(request.body(Body::from("{}")).unwrap()).await;
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{} {}",
                operation.method,
                operation.path
            );
            operation.assert_documented(response.status());
            assert_eq!(body_json(response).await["error"]["code"], "csrf_rejected");
        }
    }
    assert_eq!(
        before,
        world.app.snapshot().await,
        "a rejected request changed data"
    );
}

#[tokio::test]
async fn malformed_bodies_get_documented_errors() {
    let world = World::new().await;
    for operation in operations().iter().filter(|op| op.request_body) {
        let response = world
            .app
            .send(
                Request::builder()
                    .method(operation.method.clone())
                    .uri(operation.uri(world.b.id))
                    .header("origin", common::ORIGIN)
                    .header("cookie", &world.dm.cookie)
                    .header("content-type", "application/json")
                    .body(Body::from("{not json"))
                    .unwrap(),
            )
            .await;
        operation.assert_documented(response.status());
    }
}

#[tokio::test]
async fn only_dms_may_view_as_a_player() {
    let world = World::new().await;
    let before = world.app.snapshot().await;
    for operation in operations() {
        for actor in [None, Some(&world.a)] {
            let body = operation.has_body().then(|| json!({}));
            let response = world
                .app
                .call_viewing_as(
                    operation.method.clone(),
                    &operation.uri(world.b.id),
                    actor.map(|actor| actor.cookie.as_str()),
                    &world.b.id.to_string(),
                    body,
                )
                .await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{}", operation.id);
            operation.assert_documented(response.status());
            assert_eq!(body_json(response).await["error"]["code"], "view_as_not_allowed");
        }
    }
    assert_eq!(
        before,
        world.app.snapshot().await,
        "a rejected request changed data"
    );
}

#[tokio::test]
async fn viewing_as_a_player_is_read_only() {
    let world = World::new().await;
    let before = world.app.snapshot().await;
    for operation in operations()
        .iter()
        .filter(|op| op.method != Method::GET && !VIEW_AS_WRITES.contains(&op.id.as_str()))
    {
        let body = operation.has_body().then(|| json!({}));
        let response = world
            .app
            .call_viewing_as(
                operation.method.clone(),
                &operation.uri(world.b.id),
                Some(&world.dm.cookie),
                &world.a.id.to_string(),
                body,
            )
            .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{}", operation.id);
        operation.assert_documented(response.status());
        assert_eq!(body_json(response).await["error"]["code"], "view_as_read_only");
    }
    assert_eq!(
        before,
        world.app.snapshot().await,
        "a rejected request changed data"
    );
}

#[test]
fn the_view_as_exemption_matches_the_operations_listed_for_it() {
    // Derived from the OpenAPI document: for every non-GET operation, whether the middleware's
    // allow-list lets it through is exactly whether the operation is in VIEW_AS_WRITES.
    let id = Uuid::now_v7();
    let mut allowed = BTreeSet::new();
    for operation in operations().iter().filter(|op| op.method != Method::GET) {
        let path = operation.uri(id);
        if loreforge_server::http::view_as::writes_only_own_chat(&operation.method, &path) {
            allowed.insert(operation.id.clone());
        }
    }
    let expected: BTreeSet<String> = VIEW_AS_WRITES.iter().map(|id| (*id).to_owned()).collect();
    assert_eq!(allowed, expected);
}

#[tokio::test]
async fn the_chat_writes_work_while_viewing_as_a_player_and_nothing_else_changes() {
    let world = World::new().await;
    let before = world.app.snapshot().await;
    for operation in operations()
        .iter()
        .filter(|op| VIEW_AS_WRITES.contains(&op.id.as_str()))
    {
        let body = operation.has_body().then(|| json!({}));
        let response = world
            .app
            .call_viewing_as(
                operation.method.clone(),
                &operation.uri(Uuid::now_v7()),
                Some(&world.dm.cookie),
                &world.a.id.to_string(),
                body,
            )
            .await;
        // Not refused for being read-only (here the assistant is not set up, or the id is unknown).
        assert_ne!(response.status(), StatusCode::FORBIDDEN, "{}", operation.id);
        operation.assert_documented(response.status());
    }
    assert_eq!(before, world.app.snapshot().await);
}

#[tokio::test]
async fn view_as_needs_an_active_player() {
    let world = World::new().await;
    world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/deactivate", world.b.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    for target in [
        world.dm.id.to_string(),
        world.b.id.to_string(),
        Uuid::now_v7().to_string(),
        "not-an-id".to_owned(),
    ] {
        let response = world
            .app
            .call_viewing_as(
                Method::GET,
                "/api/v1/universes",
                Some(&world.dm.cookie),
                &target,
                None,
            )
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{target}");
        assert_eq!(body_json(response).await["error"]["code"], "view_as_invalid");
    }
}

#[tokio::test]
async fn dm_only_reads_refuse_a_dm_viewing_as_a_player() {
    let world = World::new().await;
    for operation in operations()
        .iter()
        .filter(|op| op.access == Access::Dm && op.method == Method::GET)
    {
        let response = world
            .app
            .call_viewing_as(
                Method::GET,
                &operation.uri(world.b.id),
                Some(&world.dm.cookie),
                &world.a.id.to_string(),
                None,
            )
            .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{}", operation.id);
        assert_eq!(body_json(response).await["error"]["code"], "forbidden");
    }
}

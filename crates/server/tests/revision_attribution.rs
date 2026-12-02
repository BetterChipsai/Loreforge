//! Revisions made by an AI agent (ADR-146): the token that wrote them is recorded by name, the
//! DM's own autosaves never merge into an agent's revision (or the other way round), and the
//! attribution survives the token and is exported.

#![allow(clippy::unwrap_used)]

mod common;

use common::{World, body_json, doc, everyone, paragraph};
use loreforge_server::clock::now_ms;
use loreforge_server::services::actor::{TokenRef, WriteActor};
use loreforge_server::services::content::{load_page, record_revision};
use serde_json::Value;
use uuid::Uuid;

fn agent(world: &World, name: &str, id: Uuid) -> WriteActor {
    WriteActor {
        user_id: world.dm.id,
        via: Some(TokenRef {
            id,
            name: name.to_owned(),
        }),
        can_widen: false,
    }
}

fn person(world: &World) -> WriteActor {
    WriteActor {
        user_id: world.dm.id,
        via: None,
        can_widen: true,
    }
}

/// Saves `summary` on the page through `actor`, as the services do after a write.
async fn save_as(world: &World, page: Uuid, summary: &str, actor: &WriteActor) {
    let mut tx = world.app.db.write().await.unwrap();
    let mut record = load_page(&mut tx, &actor.viewer(), page).await.unwrap().unwrap();
    record.summary = Some(summary.to_owned());
    record_revision(&mut tx, &record, actor, now_ms(), false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn revisions(world: &World, page: Uuid) -> Vec<Value> {
    let response = world
        .app
        .get_as(&format!("/api/v1/pages/{page}/revisions"), &world.dm.cookie)
        .await;
    body_json(response).await.as_array().unwrap().clone()
}

async fn world_with_page() -> (World, Uuid) {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let page = world
        .page(universe, "Tower", everyone(), doc(vec![paragraph("stone")]), None)
        .await;
    (world, page)
}

#[tokio::test]
async fn an_agent_edit_is_its_own_revision_and_names_its_token() {
    let (world, page) = world_with_page().await;
    let token = Uuid::now_v7();
    // The DM's own autosave, then the agent, then the DM again: three revisions.
    save_as(&world, page, "mine", &person(&world)).await;
    save_as(&world, page, "agent 1", &agent(&world, "Laptop", token)).await;
    save_as(&world, page, "mine again", &person(&world)).await;
    let listed = revisions(&world, page).await;
    assert_eq!(listed.len(), 3);
    assert!(listed[0].get("viaTokenName").is_none());
    assert_eq!(listed[1]["viaTokenName"], "Laptop");
    assert!(listed[2].get("viaTokenName").is_none());
    // The author stays the token's owner.
    assert_eq!(listed[1]["author"], listed[0]["author"]);
}

#[tokio::test]
async fn one_token_coalesces_with_itself_but_not_with_another() {
    let (world, page) = world_with_page().await;
    let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
    save_as(&world, page, "a1", &agent(&world, "Laptop", first)).await;
    // A rename in between does not rewrite the merged revision: it keeps its first name on purpose.
    save_as(&world, page, "a2", &agent(&world, "Renamed", first)).await;
    // The page's own creation revision, and one for the agent that wrote twice.
    assert_eq!(revisions(&world, page).await.len(), 2);
    save_as(&world, page, "b1", &agent(&world, "Desktop", second)).await;
    let listed = revisions(&world, page).await;
    assert_eq!(listed.len(), 3);
    assert_eq!(listed[0]["viaTokenName"], "Desktop");
    assert_eq!(listed[1]["viaTokenName"], "Laptop");
    assert!(listed[2].get("viaTokenName").is_none());
}

#[tokio::test]
async fn the_name_outlives_the_token_and_the_export_lists_the_columns() {
    let (world, page) = world_with_page().await;
    save_as(&world, page, "x", &agent(&world, "Laptop", Uuid::now_v7())).await;
    // No foreign key: nothing in api_tokens needs to exist, and the history still reads the same.
    let tokens: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM api_tokens")
        .fetch_one(&world.app.db.reader)
        .await
        .unwrap();
    assert_eq!(tokens, 0);
    assert_eq!(revisions(&world, page).await[0]["viaTokenName"], "Laptop");
    let (id, name): (Vec<u8>, String) = sqlx::query_as(
        "SELECT via_token_id, via_token_name FROM page_revisions WHERE via_token_id IS NOT NULL",
    )
    .fetch_one(&world.app.db.reader)
    .await
    .unwrap();
    assert_eq!((id.len(), name.as_str()), (16, "Laptop"));

    // Players still cannot read revisions at all, so the name is never theirs to see.
    let denied = world
        .app
        .get_as(&format!("/api/v1/pages/{page}/revisions"), &world.a.cookie)
        .await;
    assert_eq!(denied.status(), 403);
    assert!(!body_json(denied).await.to_string().contains("Laptop"));

    let export = loreforge_server::export::EXPORTED
        .iter()
        .find(|table| table.name == "page_revisions")
        .unwrap();
    assert!(export.columns.contains(&"via_token_id") && export.columns.contains(&"via_token_name"));
}

//! What a confirmation card says it is about (ADR-150): the page or map a call targets, found from
//! the ids in the call and read back from the database as the DM, so the label on the card is a
//! title the DM sees and never a string the model wrote.

use loreforge_domain::accounts::Role;
use loreforge_domain::chat::{RestoreFacts, StepTarget, card_label};
use loreforge_domain::viewer::Viewer;
use serde_json::{Map, Value};
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::app::AppState;
use crate::repo::revisions;
use crate::services::content::load_page;
use crate::services::maps::{map_of_part, map_view};
use crate::services::pages::restore_reveals;
use crate::services::relations::find_live;

fn id_arg(arguments: &Map<String, Value>, key: &str) -> Option<Uuid> {
    arguments.get(key)?.as_str()?.parse().ok()
}

/// The target a call is about and its title, when the call names one the DM can see. `None` for a
/// call that names nothing (a new page) or something that does not exist.
pub async fn target_of(
    state: &AppState,
    owner: Uuid,
    tool: &str,
    arguments: &Map<String, Value>,
) -> Option<(StepTarget, Uuid, String)> {
    let viewer = Viewer::new(owner, Role::Dm);
    let mut conn = state.db.reader.acquire().await.ok()?;
    let conn: &mut SqliteConnection = &mut conn;
    match tool {
        "update_page" | "set_sheet_fields" | "set_tags" | "trash_page" | "restore_revision" => {
            page_target(conn, &viewer, id_arg(arguments, "pageId")?).await
        }
        "create_page" => {
            // Under a parent the DM can see, the card is about that parent.
            page_target(conn, &viewer, id_arg(arguments, "parentId")?).await
        }
        "create_relation" => {
            relation_target(
                conn,
                &viewer,
                id_arg(arguments, "sourcePageId")?,
                id_arg(arguments, "targetPageId")?,
            )
            .await
        }
        "update_relation" | "delete_relation" => {
            relation_of(conn, &viewer, id_arg(arguments, "relationId")?).await
        }
        "set_audience" if arguments.contains_key("relationId") => {
            relation_of(conn, &viewer, id_arg(arguments, "relationId")?).await
        }
        "create_pin" | "create_area" | "set_audience" if arguments.contains_key("mapId") => {
            let map = id_arg(arguments, "mapId")?;
            map_target(state, conn, &viewer, map).await
        }
        "update_pin" | "update_area" => {
            let map = map_of_part(conn, id_arg(arguments, "pinId"), id_arg(arguments, "areaId"))
                .await
                .ok()?;
            map_target(state, conn, &viewer, map).await
        }
        "set_audience" => page_target(conn, &viewer, id_arg(arguments, "pageId")?).await,
        _ => None,
    }
}

async fn map_target(
    state: &AppState,
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    map: Uuid,
) -> Option<(StepTarget, Uuid, String)> {
    let view = map_view(conn, &state.map_jobs, viewer, map).await.ok()?;
    Some((StepTarget::Map, view.get().id, view.get().title.clone()))
}

async fn page_target(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    id: Uuid,
) -> Option<(StepTarget, Uuid, String)> {
    let page = load_page(conn, viewer, id).await.ok().flatten()?;
    Some((StepTarget::Page, page.id, page.title))
}

async fn relation_of(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    relation: Uuid,
) -> Option<(StepTarget, Uuid, String)> {
    let record = find_live(conn, relation).await.ok()?.record;
    relation_target(conn, viewer, record.source, record.target).await
}

/// A relation is named by its two ends, "A – B", as the DM sees their titles, and links to page A.
/// When the far end cannot be read, the card is about page A alone.
async fn relation_target(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    source: Uuid,
    target: Uuid,
) -> Option<(StepTarget, Uuid, String)> {
    let (kind, id, from) = page_target(conn, viewer, source).await?;
    let to = page_target(conn, viewer, target).await.map(|(_, _, title)| title);
    let name = match to {
        Some(to) => format!(
            "{} – {}",
            card_label(&from).unwrap_or_default(),
            card_label(&to).unwrap_or_default()
        ),
        None => from,
    };
    Some((kind, id, name))
}

/// What restoring a revision would do, for the card of a refused `restore_revision`: the
/// revision's number (the oldest is 1) and day, and whether it would show players hidden content.
pub async fn restore_facts(
    state: &AppState,
    owner: Uuid,
    arguments: &Map<String, Value>,
) -> Option<RestoreFacts> {
    let viewer = Viewer::new(owner, Role::Dm);
    let page = id_arg(arguments, "pageId")?;
    let revision = id_arg(arguments, "revisionId")?;
    let mut conn = state.db.reader.acquire().await.ok()?;
    let conn: &mut SqliteConnection = &mut conn;
    let all = revisions::list(&mut *conn, page).await.ok()?;
    // Newest first: the oldest is revision 1.
    let index = all.iter().position(|row| row.id == revision)?;
    let number = all.len() - index;
    let saved =
        time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(all[index].created_at) * 1_000_000)
            .ok()?;
    let date = saved.date().to_string();
    let reveals = restore_reveals(conn, &viewer, page, revision).await.ok()?;
    Some(RestoreFacts {
        number,
        date,
        reveals,
    })
}

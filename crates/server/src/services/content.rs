//! Content use cases shared by the universe and page routes: loading a viewer's page view,
//! validating writes, recording revisions and purging the trash.

use std::collections::{BTreeSet, HashMap};

use loreforge_domain::audience::Audience;
use loreforge_domain::pages::{
    BacklinkCandidate, MentionCandidate, PageContext, PageKind, PageRecord, PageTree, PageView,
    RevisionSnapshot, project_page,
};
use loreforge_domain::richtext::{self, Doc, Profile, RichTextError, extract_refs, mentioned_pages};
use loreforge_domain::universes::{HomePageCandidate, UniverseRecord};
use loreforge_domain::viewer::Viewer;
use loreforge_domain::visibility::Projected;
use serde_json::Value;
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::clock::DAY_MS;
use crate::db::Db;
use crate::http::ApiError;
use crate::repo::audience::ViewerKey;
use crate::repo::{pages, revisions, tags, universes, users};

/// Autosaves by the same author within this window update one revision (SPEC §5.1).
const COALESCE_MS: i64 = 10 * 60 * 1000;

/// Trashed pages are purged after 30 days (SPEC §5.1).
pub const TRASH_RETENTION_MS: i64 = 30 * DAY_MS;

/// The universe with this id, if the viewer may see it.
pub async fn load_universe(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    id: Uuid,
) -> Result<Option<(UniverseRecord, Option<HomePageCandidate>)>, ApiError> {
    universes::find_visible(&mut *conn, &ViewerKey::of(viewer), id)
        .await?
        .map(universes::UniverseRow::into_record)
        .transpose()
}

/// A page with its tags, if the viewer may see it (not trashed).
pub async fn load_page(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    id: Uuid,
) -> Result<Option<PageRecord>, ApiError> {
    let Some(row) = pages::find_visible(&mut *conn, &ViewerKey::of(viewer), id).await? else {
        return Ok(None);
    };
    let page_tags = tags::for_page(&mut *conn, id).await?;
    row.into_record(page_tags).map(Some)
}

/// One universe's navigation tree for a viewer.
pub async fn load_tree(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    universe: &UniverseRecord,
) -> Result<PageTree, ApiError> {
    let nodes = pages::skeleton(&mut *conn, universe.id)
        .await?
        .into_iter()
        .map(pages::NodeRow::into_node)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PageTree::new(viewer, universe.id, &universe.audience, nodes))
}

/// The page as `viewer` may see it: 404 for hidden, trashed and missing pages alike (INV-4).
pub async fn page_view(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    id: Uuid,
) -> Result<Projected<PageView>, ApiError> {
    let page = load_page(conn, viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let (universe, _) = load_universe(conn, viewer, page.universe_id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let tree = load_tree(conn, viewer, &universe).await?;
    let key = ViewerKey::of(viewer);

    let targets: Vec<Uuid> = mentioned_pages(&page.body).into_iter().collect();
    let mentions = pages::mention_targets(&mut *conn, &key, &targets)
        .await?
        .into_iter()
        .map(|row| {
            Ok(MentionCandidate {
                node: row.node()?,
                universe_audience: row.universe_audience()?,
                summary: row.summary,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let backlinks = pages::backlink_candidates(&mut *conn, &key, id)
        .await?
        .into_iter()
        .map(|row| {
            Ok(BacklinkCandidate {
                source: row.node()?,
                universe_audience: row.universe_audience()?,
                slot: row.slot()?,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let names = if viewer.is_dm() {
        users::display_names(&mut *conn).await?
    } else {
        HashMap::new()
    };

    let ctx = PageContext {
        universe: &universe,
        tree: &tree,
        backlinks: &backlinks,
        mentions: &mentions,
        names: &names,
    };
    project_page(viewer, &page, &ctx).ok_or_else(|| {
        // The SQL filter admitted the page but the projector refused it: fail closed.
        tracing::error!(page = %id, "visibility check disagrees with the SQL filter");
        ApiError::not_found()
    })
}

/// Checks that every player named in an audience is a player account.
pub async fn validate_audience(conn: &mut SqliteConnection, audience: &Audience) -> Result<(), ApiError> {
    check_players(conn, audience, "audience").await
}

/// Checks the audiences of every secret block in a body the same way (only player accounts).
pub async fn validate_body_audiences(conn: &mut SqliteConnection, body: &Doc) -> Result<(), ApiError> {
    for secret in body.secret_blocks() {
        check_players(&mut *conn, &secret.audience, "body").await?;
    }
    Ok(())
}

async fn check_players(
    conn: &mut SqliteConnection,
    audience: &Audience,
    field: &'static str,
) -> Result<(), ApiError> {
    if let Some(ids) = audience.player_ids() {
        let ids: Vec<Uuid> = ids.iter().copied().collect();
        let found = users::count_players(&mut *conn, &ids).await?;
        if usize::try_from(found).ok() != Some(ids.len()) {
            return Err(ApiError::invalid_field(
                "unknown_player",
                "The audience names an account that isn't a player.",
                field,
            ));
        }
    }
    Ok(())
}

/// Validates rich text for a page body (INV-7).
pub fn validate_body(value: &Value) -> Result<Doc, ApiError> {
    richtext::validate(value, Profile::Full).map_err(|err| rich_text_error(&err, "body"))
}

pub fn rich_text_error(err: &RichTextError, field: &'static str) -> ApiError {
    tracing::debug!(code = err.code, path = %err.path, "rich text rejected");
    ApiError::invalid_field(err.code, err.message(), field)
}

fn invalid_parent() -> ApiError {
    ApiError::invalid_field(
        "invalid_parent",
        "Choose a parent page of a fitting kind in the same universe (and not the page itself or one below it).",
        "parentId",
    )
}

/// Checks a new parent: it exists outside the trash, lives in the same universe, allows this
/// kind of child, and isn't the page itself or one of its descendants.
pub async fn check_parent(
    conn: &mut SqliteConnection,
    dm: &Viewer,
    universe: &UniverseRecord,
    page: Option<Uuid>,
    kind: PageKind,
    parent: Uuid,
) -> Result<(), ApiError> {
    let tree = load_tree(conn, dm, universe).await?;
    let parent_node = tree.get(parent).ok_or_else(invalid_parent)?;
    if !kind.allows_parent(parent_node.kind) || page.is_some_and(|page| tree.would_cycle(page, parent)) {
        return Err(invalid_parent());
    }
    Ok(())
}

/// Tag ids for a list of names, creating new tags as DM-only.
pub async fn resolve_tags(
    conn: &mut SqliteConnection,
    names: &[String],
    now: i64,
) -> Result<Vec<Uuid>, ApiError> {
    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    for raw in names {
        let name = loreforge_domain::pages::TagName::parse(raw)?;
        if seen.insert(name.key()) {
            ids.push(tags::ensure(&mut *conn, &name, now).await?);
        }
    }
    if ids.len() > 50 {
        return Err(ApiError::invalid_field(
            "invalid_tag",
            "A page can have at most 50 tags.",
            "tags",
        ));
    }
    Ok(ids)
}

/// The content snapshot of a page as it is now.
pub fn snapshot_of(page: &PageRecord) -> RevisionSnapshot {
    RevisionSnapshot::new(
        page.title.clone(),
        page.summary.clone(),
        page.body.clone(),
        page.tags.iter().map(|tag| tag.name.clone()).collect(),
    )
}

/// Records a revision after a save. Saves by the same author within 10 minutes update the latest
/// revision instead (unless `force_new`), and unchanged content adds nothing.
pub async fn record_revision(
    conn: &mut SqliteConnection,
    page: &PageRecord,
    author: Uuid,
    now: i64,
    force_new: bool,
) -> Result<(), ApiError> {
    let snapshot = snapshot_of(page);
    if let Some(latest) = revisions::latest(&mut *conn, page.id).await? {
        let unchanged = serde_json::from_str::<RevisionSnapshot>(&latest.snapshot)
            .ok()
            .as_ref()
            == Some(&snapshot);
        if unchanged {
            return Ok(());
        }
        if !force_new && latest.author_id == Some(author) && now - latest.created_at < COALESCE_MS {
            return revisions::replace_snapshot(conn, latest.id, now, &snapshot).await;
        }
    }
    revisions::insert(conn, page.id, author, now, &snapshot).await
}

/// Keeps the mention index in step with a page's body (slot-local audiences only, ADR-019).
pub async fn refresh_refs(conn: &mut SqliteConnection, page: &PageRecord) -> Result<(), ApiError> {
    pages::replace_refs(conn, page.id, &extract_refs(&page.body)).await?;
    Ok(())
}

/// Deletes trashed pages older than the retention period. Returns how many went.
pub async fn purge_expired_trash(db: &Db, now: i64) -> Result<usize, ApiError> {
    let cutoff = now - TRASH_RETENTION_MS;
    let mut tx = db.write().await?;
    let expired = pages::expired_trash(&mut *tx, cutoff).await?;
    let mut purged = 0;
    for id in expired {
        if pages::purge(&mut tx, id).await? {
            purged += 1;
        }
    }
    tx.commit().await?;
    Ok(purged)
}

//! Content use cases shared by the universe and page routes: loading a viewer's page view,
//! validating writes, recording revisions and purging the trash.

use std::collections::{BTreeSet, HashMap};
use std::sync::{LazyLock, Mutex};

use loreforge_domain::audience::Audience;
use loreforge_domain::kinds::{Sheet, SheetInputError};
use loreforge_domain::pages::{
    BacklinkCandidate, MentionCandidate, PageContext, PageKind, PageNode, PageRecord, PageTree, PageView,
    RevisionSnapshot, SessionCandidate, project_page, resident_kinds,
};
use loreforge_domain::relations::{RelationCandidate, RelationKind};
use loreforge_domain::richtext::{
    self, Doc, ImageRef, Profile, RichTextError, extract_image_refs, extract_refs, mentioned_pages,
    merge_image_refs,
};
use loreforge_domain::sheets::merge_refs;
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
use crate::repo::{assets, maps, pages, relations, revisions, tags, universes, users};
use crate::services::actor::WriteActor;
use crate::services::derive::{self, state_key};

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

/// Logs a stored row that no longer reads back (an allowlist tightened in an upgrade, say). The
/// caller then treats it as absent for everyone, DMs included: what can't be read about something
/// a viewer can't see must never turn a page they can see into an error (INV-4), just as a page
/// that can't be derived stays out of search instead of failing a write (ADR-117).
fn unreadable(what: &'static str, id: Uuid, err: &ApiError) {
    tracing::error!(%id, what, ?err, "stored content no longer reads back; it is left out");
}

/// One universe's navigation tree for a viewer. A page whose row no longer reads back stays in it
/// as a page nobody sees (as if trashed), so the pages below it keep their place.
pub async fn load_tree(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    universe: &UniverseRecord,
) -> Result<PageTree, ApiError> {
    let nodes = pages::skeleton(&mut *conn, universe.id)
        .await?
        .into_iter()
        .map(|row| {
            let (id, parent_id) = (row.id, row.parent_id);
            row.into_node().unwrap_or_else(|err| {
                unreadable("page", id, &err);
                PageNode {
                    id,
                    parent_id,
                    kind: PageKind::Generic,
                    title: String::new(),
                    slug: String::new(),
                    audience: Audience::Dm,
                    deleted: true,
                }
            })
        })
        .collect();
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

    // Mentions from the body and every sheet field (hidden ones too: the projector decides).
    let mut targets: BTreeSet<Uuid> = mentioned_pages(&page.body);
    if let Some(sheet) = &page.sheet {
        targets.extend(sheet.refs().into_iter().map(|reference| reference.target));
    }
    let targets: Vec<Uuid> = targets.into_iter().collect();
    let mentions = mention_candidates(&mut *conn, &key, &targets).await?;
    let backlink_rows = pages::backlink_candidates(&mut *conn, &key, id).await?;
    let mut backlinks = Vec::with_capacity(backlink_rows.len());
    let mut sessions: Vec<(SessionCandidate, Uuid)> = Vec::new();
    for row in backlink_rows {
        let candidate = BacklinkCandidate {
            source: row.node()?,
            universe_audience: row.universe_audience()?,
            slot: row.slot()?,
        };
        if candidate.source.kind == PageKind::SessionLog {
            sessions.push((
                SessionCandidate {
                    node: candidate.source.clone(),
                    universe_audience: candidate.universe_audience.clone(),
                    sheet: None,
                    mention: Some(candidate.slot.clone()),
                },
                candidate.source.id,
            ));
        }
        backlinks.push(candidate);
    }

    let relations = relations_at(&mut *conn, id).await?;
    // Sessions featuring the page through a relation (the projector checks the relation).
    for candidate in &relations {
        if candidate.record.kind == RelationKind::FeaturesCharacter
            && candidate.record.target == id
            && !sessions
                .iter()
                .any(|(_, session)| *session == candidate.record.source)
        {
            sessions.push((
                SessionCandidate {
                    node: candidate.source.node.clone(),
                    universe_audience: candidate.source.universe_audience.clone(),
                    sheet: None,
                    mention: None,
                },
                candidate.record.source,
            ));
        }
    }
    let session_ids: Vec<Uuid> = sessions.iter().map(|(_, id)| *id).collect();
    // A session's sheet that no longer reads back counts as none: the session shows unnumbered.
    let mut sheets: HashMap<Uuid, Option<Sheet>> = pages::sheets_of(&mut *conn, &session_ids)
        .await?
        .into_iter()
        .filter_map(|row| {
            let id = row.id;
            row.into_sheet()
                .inspect_err(|err| unreadable("session sheet", id, err))
                .ok()
        })
        .collect();
    let sessions: Vec<SessionCandidate> = sessions
        .into_iter()
        .map(|(mut session, id)| {
            session.sheet = sheets.remove(&id).flatten();
            session
        })
        .collect();

    // Characters placed here or below, as this viewer's tree places pages.
    let kinds = resident_kinds(page.kind);
    let residents = if kinds.is_empty() {
        Vec::new()
    } else {
        let mut places = tree.descendants(id);
        places.push(id);
        readable_relations(relations::pointing_at(&mut *conn, &places, kinds).await?)
    };

    // DMs see authors' names; everyone sees names of accounts in fields they may see (the
    // projector drops the others), so only those accounts' names are ever loaded for players.
    let accounts: Vec<Uuid> = page
        .sheet
        .as_ref()
        .map(|sheet| sheet.accounts().into_iter().collect())
        .unwrap_or_default();
    let names = if viewer.is_dm() {
        users::display_names(&mut *conn).await?
    } else {
        users::display_names_of(&mut *conn, &accounts).await?
    };

    // Maps depicting the page, pins and areas linking to it, and maps named in its map fields.
    let depicting = maps::depicting(&mut *conn, &key, id)
        .await?
        .into_iter()
        .map(maps::CandidateRow::into_candidate)
        .collect::<Result<Vec<_>, _>>()?;
    let placements = maps::placements(&mut *conn, &key, id)
        .await?
        .into_iter()
        .map(maps::PlacementRow::into_candidate)
        .collect::<Result<Vec<_>, _>>()?;
    let area_placements = maps::area_placements(&mut *conn, &key, id)
        .await?
        .into_iter()
        .map(maps::PlacementRow::into_candidate)
        .collect::<Result<Vec<_>, _>>()?;
    let named_maps: Vec<Uuid> = page
        .sheet
        .as_ref()
        .map(|sheet| sheet.maps().into_iter().collect())
        .unwrap_or_default();
    let map_refs = maps::candidates(&mut *conn, &key, &named_maps)
        .await?
        .into_iter()
        .map(maps::CandidateRow::into_candidate)
        .collect::<Result<Vec<_>, _>>()?;

    // The viewer's own `visible_changed_at`, never the raw `updated_at` (SPEC §7).
    let changed_at = crate::repo::derived::changed_at(&mut *conn, &state_key(viewer), id)
        .await?
        .map(crate::clock::datetime);

    let ctx = PageContext {
        universe: &universe,
        tree: &tree,
        backlinks: &backlinks,
        mentions: &mentions,
        relations: &relations,
        residents: &residents,
        sessions: &sessions,
        names: &names,
        depicting: &depicting,
        placements: &placements,
        area_placements: &area_placements,
        map_refs: &map_refs,
        changed_at,
    };
    project_page(viewer, &page, &ctx).ok_or_else(|| {
        // The SQL filter admitted the page but the projector refused it: fail closed.
        tracing::error!(page = %id, "visibility check disagrees with the SQL filter");
        ApiError::not_found()
    })
}

/// The pages among `ids` that exist, as mention targets: players get only pages they may see;
/// DMs also get trashed ones, to flag references to them.
pub async fn mention_candidates(
    conn: &mut SqliteConnection,
    key: &ViewerKey,
    ids: &[Uuid],
) -> Result<Vec<MentionCandidate>, ApiError> {
    pages::mention_targets(&mut *conn, key, ids)
        .await?
        .into_iter()
        .map(|row| {
            Ok(MentionCandidate {
                node: row.node()?,
                universe_audience: row.universe_audience()?,
                image: row.image(),
                summary: row.summary,
            })
        })
        .collect()
}

/// Checks that every map a sheet names exists (422 `unknown_map` otherwise).
pub async fn check_maps(conn: &mut SqliteConnection, ids: BTreeSet<Uuid>) -> Result<(), ApiError> {
    if ids.is_empty() {
        return Ok(());
    }
    let wanted: Vec<Uuid> = ids.into_iter().collect();
    let found = maps::existing(&mut *conn, &wanted).await?;
    if found.len() != wanted.len() {
        return Err(ApiError::invalid_field(
            "unknown_map",
            "A map field names a map that doesn't exist.",
            "sheet",
        ));
    }
    Ok(())
}

/// Every relation with `page` at either end, with both ends and their gates as stored (trashed
/// ends included; the domain hides those). One that no longer reads back is left out, for page
/// views and derived state alike.
pub async fn relations_at(
    conn: &mut SqliteConnection,
    page: Uuid,
) -> Result<Vec<RelationCandidate>, ApiError> {
    Ok(readable_relations(relations::touching(&mut *conn, page).await?))
}

/// Relation rows as candidates, leaving out (and logging) any that no longer read back.
fn readable_relations(rows: Vec<relations::RelationRow>) -> Vec<RelationCandidate> {
    rows.into_iter()
        .filter_map(|row| {
            let id = row.id;
            row.into_candidate()
                .inspect_err(|err| unreadable("relation", id, err))
                .ok()
        })
        .collect()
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

pub(crate) async fn check_players(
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

/// Checks that every player id a save adds (in sheet audiences and account fields, or in a
/// relation's notes) is a player account; `field` is the request field they came in. Ids already
/// stored are not checked again, so a later promotion or deactivation never blocks saving unchanged
/// content (ADR-074).
pub async fn check_new_players(
    conn: &mut SqliteConnection,
    before: &BTreeSet<Uuid>,
    after: &BTreeSet<Uuid>,
    field: &'static str,
) -> Result<(), ApiError> {
    let added: Vec<Uuid> = after.difference(before).copied().collect();
    if added.is_empty() {
        return Ok(());
    }
    let found = users::count_players(&mut *conn, &added).await?;
    if usize::try_from(found).ok() != Some(added.len()) {
        return Err(ApiError::invalid_field(
            "unknown_player",
            "An audience or account field names an account that isn't a player.",
            field,
        ));
    }
    Ok(())
}

/// `sheet.<group>.<field>` as a `'static` error field. There are finitely many fields, so each
/// path is built once and kept.
fn sheet_path(group: &'static str, field: &'static str) -> &'static str {
    static PATHS: LazyLock<Mutex<HashMap<(&'static str, &'static str), &'static str>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut paths = PATHS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    paths
        .entry((group, field))
        .or_insert_with(|| Box::leak(format!("sheet.{group}.{field}").into_boxed_str()))
}

pub(crate) fn sheet_error(err: SheetInputError) -> ApiError {
    match err {
        SheetInputError::WrongKind => ApiError::invalid_field(
            "invalid_sheet",
            "The sheet doesn't match the page's kind.",
            "sheet",
        ),
        SheetInputError::Shape { path, at } => {
            tracing::debug!(%path, "sheet rejected");
            match at {
                Some((group, field)) => ApiError::invalid_field(
                    "invalid_sheet",
                    "This field's value doesn't have the form the field takes.",
                    sheet_path(group, field),
                ),
                None => ApiError::invalid_field(
                    "invalid_sheet",
                    "The sheet has fields this kind of page doesn't have.",
                    "sheet",
                ),
            }
        }
        SheetInputError::RichText { group, field, error } => {
            rich_text_error(&error, sheet_path(group, field))
        }
        SheetInputError::Field(error) => ApiError::invalid_field(
            error.error.code(),
            error.error.message(),
            sheet_path(error.group, error.field),
        ),
    }
}

/// The sheet for a page of `kind`: the one sent, or an empty one. Generic articles take none.
pub fn parse_sheet(kind: PageKind, value: Option<Value>) -> Result<Option<Sheet>, ApiError> {
    match value {
        None => Ok(Sheet::empty(kind)),
        Some(value) => Sheet::parse(kind, value).map(Some).map_err(sheet_error),
    }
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
        page.image.clone(),
        page.sheet.clone(),
    )
}

/// Records a revision after a save. Saves by the same author, through the same channel (a
/// session, or one agent token), within 10 minutes update the latest revision instead (unless
/// `force_new`), and unchanged content adds nothing. A person's autosaves therefore never merge
/// into an agent's revision or the other way round, so the DM can undo an agent's session alone.
pub async fn record_revision(
    conn: &mut SqliteConnection,
    page: &PageRecord,
    actor: &WriteActor,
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
        let same_channel = latest.via_token_id == actor.via.as_ref().map(|via| via.id);
        if !force_new
            && latest.author_id == Some(actor.user_id)
            && same_channel
            && now - latest.created_at < COALESCE_MS
        {
            // The merged revision keeps the name the token had when it was first saved.
            return revisions::replace_snapshot(conn, latest.id, now, &snapshot).await;
        }
    }
    revisions::insert(conn, page.id, actor.user_id, actor.via.as_ref(), now, &snapshot).await
}

/// Keeps a page's derived rows in step with its content, inside the write transaction so any
/// narrowing takes effect at once (ADR-019): the mention index and the images it uses (body and
/// sheet with slot-local audiences only, and its own image), the gates its sheet puts on its
/// relations (ADR-023), and the maps its sheet names (ADR-122).
pub async fn refresh_refs(conn: &mut SqliteConnection, page: &PageRecord) -> Result<(), ApiError> {
    let mut refs = extract_refs(&page.body);
    let mut images = extract_image_refs(&page.body);
    let mut gates = Vec::new();
    let mut named_maps = BTreeSet::new();
    if let Some(sheet) = &page.sheet {
        refs.extend(sheet.refs());
        images.extend(sheet.image_refs());
        gates = sheet.relation_gates();
        named_maps = sheet.maps();
    }
    pages::replace_map_refs(&mut *conn, page.id, &named_maps).await?;
    if let Some(image) = &page.image {
        // Open to everyone who sees the page, like the summary (ADR-105).
        images.push(ImageRef {
            asset: image.asset_id,
            slot: None,
        });
    }
    pages::replace_refs(&mut *conn, page.id, &merge_refs(refs)).await?;
    assets::replace_refs(&mut *conn, page.id, &merge_image_refs(images)).await?;
    relations::replace_gates(conn, page.id, &gates).await?;
    Ok(())
}

/// Checks that every image in `ids` was uploaded; `field` is the request field they came in.
pub async fn check_assets(
    conn: &mut SqliteConnection,
    ids: BTreeSet<Uuid>,
    field: &'static str,
) -> Result<(), ApiError> {
    if assets::existing(&mut *conn, &ids).await?.len() != ids.len() {
        return Err(ApiError::invalid_field(
            "unknown_asset",
            "Choose an image that was uploaded.",
            field,
        ));
    }
    Ok(())
}

/// Deletes trashed pages older than the retention period. Returns how many went.
pub async fn purge_expired_trash(db: &Db, now: i64) -> Result<usize, ApiError> {
    let cutoff = now - TRASH_RETENTION_MS;
    let mut tx = db.write().await?;
    let expired = pages::expired_trash(&mut *tx, cutoff).await?;
    let mut purged = 0;
    for id in expired {
        derive::before_purge(&mut tx, id, now).await?;
        if pages::purge(&mut tx, id).await? {
            purged += 1;
        }
    }
    tx.commit().await?;
    Ok(purged)
}

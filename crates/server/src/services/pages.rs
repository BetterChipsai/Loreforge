//! Page writes shared by the REST handlers and the agent tools (ADR-146): create, change, trash,
//! restore, restore a revision. Callers parse and validate the text first (title, summary, body),
//! open the transaction with `begin_dm_write` or `begin_agent_write`, call one of these, read the
//! page back with `page_view`, commit and wake the deriver.

use std::collections::BTreeSet;

use loreforge_domain::audience::Audience;
use loreforge_domain::kinds::Sheet;
use loreforge_domain::pages::{
    PageImage, PageKind, PageRecord, RevisionSnapshot, TagName, Title, WidenCheck, audience_widens,
    effective_audience, live_page_changes, restore_widens, restore_widens_relations, slugify,
};
use loreforge_domain::richtext::Doc;
use loreforge_domain::sheets::RelationGate;
use serde_json::Value;
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::http::ApiError;
use crate::repo::pages::{self, PageWrite};
use crate::repo::{revisions, tags};
use crate::services::actor::WriteActor;
use crate::services::content::{
    check_assets, check_maps, check_new_players, check_parent, load_page, load_universe, parse_sheet,
    record_revision, refresh_refs, relations_at, resolve_tags, snapshot_of, validate_audience,
    validate_body_audiences,
};
use crate::services::derive;

pub fn version_conflict() -> ApiError {
    ApiError::conflict(
        "version_conflict",
        "Someone else changed this page. Reload it, or overwrite their changes.",
    )
}

/// The answer for a change a token without the `publish` scope may not make.
pub fn needs_publish_scope() -> ApiError {
    ApiError::invalid_field(
        "needs_publish_scope",
        "This change would show content to players. It needs a token with the publish scope.",
        "body",
    )
}

/// The answer for a change to what players can already read, from a token without `publish`.
pub fn live_page_scope() -> ApiError {
    ApiError::invalid_field(
        "needs_publish_scope",
        "Players can already see this. A token without the publish scope can't change what they read (the title, summary, parent, tags players see, text and fields players can read). It can add or edit DM-only secret blocks and fields.",
        "body",
    )
}

/// The live-page rule for a token without `publish` (ADR-146): nothing a player can see on this
/// page may change. `page` is the page as stored, `after` the content it will have.
async fn guard_live(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    page: &PageRecord,
    before: &RevisionSnapshot,
    after: &RevisionSnapshot,
    parent_changed: bool,
) -> Result<(), ApiError> {
    let (universe, _) = load_universe(&mut *tx, &actor.viewer(), page.universe_id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let reach = effective_audience(&universe.audience, &page.audience);
    if reach == Audience::Dm {
        // Players place a page they can read under its nearest *visible* ancestor, so moving a
        // page they can't see still moves every readable page below it in their tree.
        if parent_changed && universe.audience != Audience::Dm && has_live_descendant(&mut *tx, page).await? {
            return Err(live_page_scope());
        }
        return Ok(());
    }
    let visible_tags: BTreeSet<String> = tags::list_with_usage(&mut *tx)
        .await?
        .into_iter()
        .filter(|tag| tag.player_visible)
        .filter_map(|tag| TagName::parse(&tag.name).ok().map(|name| name.key()))
        .collect();
    match live_page_changes(&reach, before, after, parent_changed, &visible_tags) {
        WidenCheck::Ok => Ok(()),
        WidenCheck::Widens(_) => Err(live_page_scope()),
    }
}

/// Whether any live (not trashed) page below `page` has an audience beyond the DM.
async fn has_live_descendant(tx: &mut SqliteConnection, page: &PageRecord) -> Result<bool, ApiError> {
    let nodes = pages::skeleton(&mut *tx, page.universe_id).await?;
    let mut frontier = vec![page.id];
    let mut seen = BTreeSet::from([page.id]);
    while let Some(parent) = frontier.pop() {
        for row in nodes.iter().filter(|row| row.parent_id == Some(parent)) {
            if row.deleted_at.is_some() || !seen.insert(row.id) {
                continue;
            }
            if row.audience_kind != "dm" {
                return Ok(true);
            }
            frontier.push(row.id);
        }
    }
    Ok(false)
}

/// Whether some player can read this page now (its universe and the page both reach beyond the DM).
/// A read, with no side effect: the built-in chat uses it to turn trashing such a page into a card
/// (ADR-150). `NotFound` when the actor can't see the page.
pub async fn is_live_for_players(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    id: Uuid,
) -> Result<bool, ApiError> {
    let viewer = actor.viewer();
    let page = load_page(&mut *tx, &viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let (universe, _) = load_universe(&mut *tx, &viewer, page.universe_id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    Ok(effective_audience(&universe.audience, &page.audience) != Audience::Dm)
}

/// Every image a body uses, hidden or not.
fn body_images(body: &Doc) -> BTreeSet<Uuid> {
    body.images().into_iter().map(|image| image.asset_id).collect()
}

/// Every asset a page references: its body, image and sheet.
fn page_assets(page: &PageRecord) -> BTreeSet<Uuid> {
    let mut assets = body_images(&page.body);
    assets.extend(page.image.iter().map(|image| image.asset_id));
    if let Some(sheet) = &page.sheet {
        assets.extend(sheet.images());
    }
    assets
}

/// What decides who sees a page's relations from the other end: its audience and the gates its
/// sheet puts on them (ADR-023). When it changes, the related pages are derived again at once.
fn reach(page: &PageRecord) -> (Audience, Option<Vec<RelationGate>>) {
    (
        page.audience.clone(),
        page.sheet.as_ref().map(Sheet::relation_gates),
    )
}

/// The names in `after` that the page doesn't carry yet and that players can already see: showing
/// them on a page players see is a widening (needs `publish`).
pub async fn added_visible_tags(
    tx: &mut SqliteConnection,
    have: &[String],
    after: &[String],
) -> Result<Vec<String>, ApiError> {
    let have: BTreeSet<_> = have
        .iter()
        .filter_map(|name| TagName::parse(name).ok().map(|t| t.key()))
        .collect();
    let mut added = Vec::new();
    for name in after {
        let parsed = TagName::parse(name).map_err(ApiError::from)?;
        if !have.contains(&parsed.key()) {
            added.push(parsed.key());
        }
    }
    if added.is_empty() {
        return Ok(Vec::new());
    }
    Ok(tags::list_with_usage(&mut *tx)
        .await?
        .into_iter()
        .filter(|tag| tag.player_visible)
        .filter(|tag| TagName::parse(&tag.name).is_ok_and(|parsed| added.contains(&parsed.key())))
        .map(|tag| tag.name)
        .collect())
}

/// A page to create.
pub struct NewPage {
    pub universe_id: Uuid,
    pub kind: PageKind,
    pub title: Title,
    pub summary: Option<String>,
    pub image: Option<PageImage>,
    pub parent_id: Option<Uuid>,
    pub body: Doc,
    pub audience: Audience,
    pub tags: Option<Vec<String>>,
    pub sheet: Option<Sheet>,
}

/// The sheet of an update: as sent (parsed against the page's kind once it is loaded) or already
/// parsed.
pub enum SheetInput {
    Raw(Value),
    Parsed(Sheet),
}

/// Changes to a page: absent is unchanged, `Some(None)` clears where that is possible.
#[derive(Default)]
pub struct PagePatch {
    pub title: Option<Title>,
    pub summary: Option<Option<String>>,
    pub image: Option<Option<PageImage>>,
    pub body: Option<Doc>,
    pub tags: Option<Vec<String>>,
    pub parent_id: Option<Option<Uuid>>,
    pub audience: Option<Audience>,
    pub sheet: Option<SheetInput>,
}

/// How a page is saved.
struct Save<'a> {
    /// The page's [`reach`] before the changes.
    before: (Audience, Option<Vec<RelationGate>>),
    /// The version the change is based on.
    expected: i64,
    tag_names: Option<&'a [String]>,
    force_revision: bool,
    now: i64,
}

/// Everything around one DM write: the stored page, merged changes, the write and its side effects
/// (references, revisions, and every viewer's derived state, ADR-117).
async fn save(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    page: &mut PageRecord,
    write: Save<'_>,
) -> Result<(), ApiError> {
    let Save {
        before,
        expected,
        tag_names,
        force_revision,
        now,
    } = write;
    page.version = expected + 1;
    let written = pages::update(
        &mut *tx,
        &PageWrite {
            id: page.id,
            universe_id: page.universe_id,
            kind: page.kind,
            title: &page.title,
            slug: &page.slug,
            summary: page.summary.as_deref(),
            image: page.image.as_ref(),
            parent_id: page.parent_id,
            audience: &page.audience,
            body: &page.body,
            sheet: page.sheet.as_ref(),
            version: page.version,
            by: actor.user_id,
            now,
        },
        expected,
    )
    .await?;
    if !written {
        return Err(version_conflict());
    }
    if let Some(names) = tag_names {
        let ids = resolve_tags(&mut *tx, names, now).await?;
        tags::set_for_page(&mut *tx, page.id, &ids).await?;
        page.tags = tags::for_page(&mut *tx, page.id).await?;
    }
    record_revision(&mut *tx, page, actor, now, force_revision).await?;
    refresh_refs(&mut *tx, page).await?;
    derive::page_written(&mut *tx, page.id, now, reach(page) != before).await
}

/// Creates a page and returns its id.
pub async fn create_page(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    new: NewPage,
) -> Result<Uuid, ApiError> {
    let viewer = actor.viewer();
    let NewPage {
        universe_id,
        kind,
        title,
        summary,
        image,
        parent_id,
        body,
        audience,
        tags: tag_names,
        sheet,
    } = new;
    let (universe, _) = load_universe(&mut *tx, &viewer, universe_id)
        .await?
        .ok_or_else(|| {
            ApiError::invalid_field("invalid_universe", "Choose an existing universe.", "universeId")
        })?;
    validate_audience(&mut *tx, &audience).await?;
    validate_body_audiences(&mut *tx, &body).await?;
    check_assets(
        &mut *tx,
        image.iter().map(|image| image.asset_id).collect(),
        "image",
    )
    .await?;
    check_assets(&mut *tx, body_images(&body), "body").await?;
    if let Some(sheet) = &sheet {
        check_assets(&mut *tx, sheet.images(), "sheet").await?;
        check_maps(&mut *tx, sheet.maps()).await?;
        check_new_players(&mut *tx, &BTreeSet::new(), &sheet.player_ids(), "sheet").await?;
    }
    if let Some(parent) = parent_id {
        check_parent(&mut *tx, &viewer, &universe, None, kind, parent).await?;
    }
    let id = Uuid::now_v7();
    let slug = slugify(title.as_str());
    pages::insert(
        &mut *tx,
        &PageWrite {
            id,
            universe_id: universe.id,
            kind,
            title: title.as_str(),
            slug: &slug,
            summary: summary.as_deref(),
            image: image.as_ref(),
            parent_id,
            audience: &audience,
            body: &body,
            sheet: sheet.as_ref(),
            version: 1,
            by: actor.user_id,
            now,
        },
    )
    .await?;
    if let Some(names) = &tag_names {
        let ids = resolve_tags(&mut *tx, names, now).await?;
        tags::set_for_page(&mut *tx, id, &ids).await?;
    }
    let page = load_page(&mut *tx, &viewer, id)
        .await?
        .ok_or_else(|| ApiError::internal("page vanished after insert"))?;
    record_revision(&mut *tx, &page, actor, now, true).await?;
    refresh_refs(&mut *tx, &page).await?;
    // A new page has no relations and nothing mentions it yet.
    derive::page_written(&mut *tx, id, now, false).await?;
    Ok(id)
}

/// Changes a page based on `expected_version`; a stale one is `version_conflict`.
pub async fn update_page(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    id: Uuid,
    expected_version: i64,
    patch: PagePatch,
) -> Result<(), ApiError> {
    let viewer = actor.viewer();
    let mut page = load_page(&mut *tx, &viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    if page.version != expected_version {
        return Err(version_conflict());
    }
    let before = reach(&page);
    let snapshot_before = snapshot_of(&page);
    let page_before = page.clone();
    let assets_before = page_assets(&page);
    if let Some(title) = patch.title {
        page.slug = slugify(title.as_str());
        page.title = title.into_string();
    }
    if let Some(summary) = patch.summary {
        page.summary = summary;
    }
    if let Some(image) = patch.image {
        check_assets(
            &mut *tx,
            image.iter().map(|image| image.asset_id).collect(),
            "image",
        )
        .await?;
        page.image = image;
    }
    if let Some(body) = patch.body {
        validate_body_audiences(&mut *tx, &body).await?;
        check_assets(&mut *tx, body_images(&body), "body").await?;
        page.body = body;
    }
    if let Some(audience) = patch.audience {
        // Belt and braces: only a caller that may publish changes who sees a page.
        if !actor.can_widen && audience_widens(&page.audience, &audience) {
            return Err(needs_publish_scope());
        }
        validate_audience(&mut *tx, &audience).await?;
        page.audience = audience;
    }
    if let Some(input) = patch.sheet {
        let sheet = match input {
            SheetInput::Raw(value) => parse_sheet(page.kind, Some(value))?,
            SheetInput::Parsed(sheet) => Some(sheet),
        };
        let stored_players = page.sheet.as_ref().map(Sheet::player_ids).unwrap_or_default();
        let players = sheet.as_ref().map(Sheet::player_ids).unwrap_or_default();
        check_new_players(&mut *tx, &stored_players, &players, "sheet").await?;
        if let Some(sheet) = &sheet {
            check_assets(&mut *tx, sheet.images(), "sheet").await?;
            // Only maps the save adds: a map deleted since must not block saving the rest.
            let stored = page.sheet.as_ref().map(Sheet::maps).unwrap_or_default();
            check_maps(&mut *tx, sheet.maps().difference(&stored).copied().collect()).await?;
        }
        page.sheet = sheet;
    }
    if let Some(parent) = patch.parent_id {
        if let Some(parent) = parent {
            let (universe, _) = load_universe(&mut *tx, &viewer, page.universe_id)
                .await?
                .ok_or_else(ApiError::not_found)?;
            check_parent(&mut *tx, &viewer, &universe, Some(page.id), page.kind, parent).await?;
        }
        page.parent_id = parent;
    }
    // Belt and braces for tokens without `publish`: whatever the callers checked, content that
    // exists now may not become visible to a player through this write.
    if !actor.can_widen {
        // An asset the page doesn't use yet becomes fetchable by whoever sees the page, whatever
        // hid it before: bringing one in is a widening.
        if page.audience != Audience::Dm && !page_assets(&page).is_subset(&assets_before) {
            return Err(needs_publish_scope());
        }
        let mut after = snapshot_of(&page);
        // Tags are applied in `save`, so the page doesn't carry them yet.
        if let Some(names) = &patch.tags {
            after.tags = names.clone();
        }
        // Text units, and the relations a reopened section or condition would bring back.
        if restore_widens(&snapshot_before, &after)
            || restore_widens_relations(id, &snapshot_before, &after, &relations_at(&mut *tx, id).await?)
        {
            return Err(needs_publish_scope());
        }
        // What a player can read stays as it is.
        guard_live(
            &mut *tx,
            actor,
            &page_before,
            &snapshot_before,
            &after,
            page.parent_id != page_before.parent_id,
        )
        .await?;
    }
    save(
        &mut *tx,
        actor,
        &mut page,
        Save {
            before,
            expected: expected_version,
            tag_names: patch.tags.as_deref(),
            force_revision: false,
            now,
        },
    )
    .await
}

/// Moves a page to the trash.
pub async fn trash_page(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    id: Uuid,
) -> Result<(), ApiError> {
    if !pages::trash(&mut *tx, id, actor.user_id, now).await? {
        return Err(ApiError::not_found());
    }
    // Hidden from everyone now: its rows go, and so do its relations on the pages around it.
    derive::page_written(&mut *tx, id, now, true).await
}

/// Takes a page out of the trash.
pub async fn restore_page(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    id: Uuid,
) -> Result<(), ApiError> {
    if !pages::restore(&mut *tx, id, actor.user_id, now).await? {
        return Err(ApiError::not_found());
    }
    derive::page_written(&mut *tx, id, now, true).await
}

/// Whether restoring `revision_id` on page `id` would show players content that is hidden from
/// them now: tags players can see that the page lacks, content or relations that widen. A read
/// with no side effect, for the built-in chat's cards (ADR-150); it applies the same tests
/// `restore_revision` refuses on. `NotFound` for a page or revision that does not exist.
pub async fn restore_reveals(
    tx: &mut SqliteConnection,
    viewer: &loreforge_domain::viewer::Viewer,
    id: Uuid,
    revision_id: Uuid,
) -> Result<bool, ApiError> {
    let page = load_page(&mut *tx, viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let snapshot = revisions::find(&mut *tx, id, revision_id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()?
        .snapshot;
    if page.audience != Audience::Dm {
        let have: Vec<String> = page.tags.iter().map(|tag| tag.name.clone()).collect();
        if !added_visible_tags(&mut *tx, &have, &snapshot.tags)
            .await?
            .is_empty()
        {
            return Ok(true);
        }
    }
    let current = snapshot_of(&page);
    Ok(restore_widens(&current, &snapshot)
        || restore_widens_relations(id, &current, &snapshot, &relations_at(&mut *tx, id).await?))
}

/// Restores a revision's title, summary, body, sheet and tags (ADR-025). If that would show hidden
/// content to any player, `confirm_widening` must be set, or the answer is 409 `restore_widens`.
/// A token without the `publish` scope can never confirm (`needs_publish_scope`).
pub async fn restore_revision(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    id: Uuid,
    revision_id: Uuid,
    expected_version: i64,
    confirm_widening: bool,
) -> Result<(), ApiError> {
    let viewer = actor.viewer();
    let mut page = load_page(&mut *tx, &viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let revision = revisions::find(&mut *tx, id, revision_id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()?;
    if page.version != expected_version {
        return Err(version_conflict());
    }
    let snapshot = revision.snapshot;
    let before = reach(&page);
    if !actor.can_widen && page.audience != Audience::Dm {
        let have: Vec<String> = page.tags.iter().map(|tag| tag.name.clone()).collect();
        if !added_visible_tags(&mut *tx, &have, &snapshot.tags)
            .await?
            .is_empty()
        {
            return Err(needs_publish_scope());
        }
    }
    let confirmed = confirm_widening && actor.can_widen;
    if !confirmed {
        let current = snapshot_of(&page);
        // Content, and the relations the sheet's sections and conditions gate (ADR-023).
        let widens = restore_widens(&current, &snapshot)
            || restore_widens_relations(id, &current, &snapshot, &relations_at(&mut *tx, id).await?);
        if widens {
            if !actor.can_widen {
                return Err(needs_publish_scope());
            }
            return Err(ApiError::conflict(
                "restore_widens",
                "Restoring this revision would show hidden content to players. Confirm to restore anyway.",
            ));
        }
    }
    if !actor.can_widen {
        let mut after = snapshot.clone();
        // A snapshot's sheet only applies when its kind fits (below).
        if !snapshot.sheet().is_some_and(|sheet| sheet.kind() == page.kind) {
            after.sheet = snapshot_of(&page).sheet;
        }
        guard_live(&mut *tx, actor, &page, &snapshot_of(&page), &after, false).await?;
    }
    page.slug = slugify(&snapshot.title);
    page.title = snapshot.title;
    page.summary = snapshot.summary;
    page.image = snapshot.image;
    page.body = snapshot.body;
    // A kind never changes, so a snapshot's sheet always fits; an M3 snapshot has none.
    if let Some(sheet) = snapshot.sheet.map(|stored| stored.0)
        && sheet.kind() == page.kind
    {
        page.sheet = Some(sheet);
    }
    save(
        &mut *tx,
        actor,
        &mut page,
        Save {
            before,
            expected: expected_version,
            tag_names: Some(&snapshot.tags),
            force_revision: true,
            now,
        },
    )
    .await
}

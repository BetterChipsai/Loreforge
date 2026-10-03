//! Page storage. Every read that serves a viewer carries the whole effective-audience predicate
//! (universe ∩ page, not trashed) in SQL, so a hidden page and a missing one take the same path
//! (ADR-016). The domain projectors check every row again.

use loreforge_domain::audience::Audience;
use loreforge_domain::kinds::Sheet;
use loreforge_domain::pages::{PageImage, PageKind, PageNode, PageRecord, TagRecord};
use loreforge_domain::richtext::Doc;
use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use super::audience::{self, ViewerKey};
use crate::clock::datetime;
use crate::http::ApiError;

/// A full page row.
#[derive(Debug)]
pub struct PageRow {
    pub id: Uuid,
    pub universe_id: Uuid,
    pub kind: String,
    pub title: String,
    pub slug: String,
    pub summary: Option<String>,
    pub image_asset_id: Option<Uuid>,
    pub image_alt: Option<String>,
    pub parent_id: Option<Uuid>,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub body: String,
    pub sheet: Option<String>,
    pub version: i64,
    pub created_at: i64,
    pub created_by: Option<Uuid>,
    pub updated_at: i64,
    pub updated_by: Option<Uuid>,
    pub deleted_at: Option<i64>,
}

fn kind(value: &str) -> Result<PageKind, ApiError> {
    PageKind::parse(value).ok_or_else(|| ApiError::internal(format!("unknown page kind {value:?}")))
}

/// A stored sheet, read back through the domain (and its rich-text validator).
pub fn load_sheet(kind: PageKind, stored: Option<&str>) -> Result<Option<Sheet>, ApiError> {
    match stored {
        Some(stored) => Sheet::from_stored(kind, stored)
            .map(Some)
            .map_err(ApiError::internal),
        // A page of a kind with a sheet that was never filled in reads as an empty sheet.
        None => Ok(Sheet::empty(kind)),
    }
}

impl PageRow {
    pub fn into_record(self, tags: Vec<TagRecord>) -> Result<PageRecord, ApiError> {
        let body: Doc = serde_json::from_str(&self.body).map_err(ApiError::internal)?;
        let kind = kind(&self.kind)?;
        Ok(PageRecord {
            id: self.id,
            universe_id: self.universe_id,
            kind,
            title: self.title,
            slug: self.slug,
            summary: self.summary,
            image: self.image_asset_id.map(|asset_id| PageImage {
                asset_id,
                alt: self.image_alt,
            }),
            parent_id: self.parent_id,
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
            body,
            sheet: load_sheet(kind, self.sheet.as_deref())?,
            tags,
            version: self.version,
            created_at: datetime(self.created_at),
            created_by: self.created_by,
            updated_at: datetime(self.updated_at),
            updated_by: self.updated_by,
            deleted: self.deleted_at.is_some(),
        })
    }
}

/// A page, if the viewer may see it (not trashed, and admitted by both universe and page).
pub async fn find_visible(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    id: Uuid,
) -> Result<Option<PageRow>, sqlx::Error> {
    sqlx::query_as!(
        PageRow,
        r#"SELECT p.id AS "id: Uuid", p.universe_id AS "universe_id: Uuid", p.kind, p.title, p.slug, p.summary,
                  p.image_asset_id AS "image_asset_id?: Uuid", p.image_alt,
                  p.parent_id AS "parent_id?: Uuid", p.audience_kind, p.audience_players, p.body, p.sheet, p.version,
                  p.created_at, p.created_by AS "created_by?: Uuid", p.updated_at,
                  p.updated_by AS "updated_by?: Uuid", p.deleted_at
           FROM pages p JOIN universes u ON u.id = p.universe_id
           WHERE p.id = ?3 AND p.deleted_at IS NULL
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (p.audience_kind = 'all' OR (p.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(p.audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player,
        id
    )
    .fetch_optional(exec)
    .await
}

/// A page in or out of the trash, whoever may see it: for the derive service, which projects it
/// for every viewer in the domain.
pub async fn find_any(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<PageRow>, sqlx::Error> {
    sqlx::query_as!(
        PageRow,
        r#"SELECT id AS "id: Uuid", universe_id AS "universe_id: Uuid", kind, title, slug, summary,
                  image_asset_id AS "image_asset_id?: Uuid", image_alt,
                  parent_id AS "parent_id?: Uuid", audience_kind, audience_players, body, sheet, version,
                  created_at, created_by AS "created_by?: Uuid", updated_at,
                  updated_by AS "updated_by?: Uuid", deleted_at
           FROM pages WHERE id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

/// A trashed page (the trash is DM-only).
pub async fn find_in_trash(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<PageRow>, sqlx::Error> {
    sqlx::query_as!(
        PageRow,
        r#"SELECT id AS "id: Uuid", universe_id AS "universe_id: Uuid", kind, title, slug, summary,
                  image_asset_id AS "image_asset_id?: Uuid", image_alt,
                  parent_id AS "parent_id?: Uuid", audience_kind, audience_players, body, sheet, version,
                  created_at, created_by AS "created_by?: Uuid", updated_at,
                  updated_by AS "updated_by?: Uuid", deleted_at
           FROM pages WHERE id = ? AND deleted_at IS NOT NULL"#,
        id
    )
    .fetch_optional(exec)
    .await
}

/// The navigation facts of a page.
#[derive(Debug)]
pub struct NodeRow {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub kind: String,
    pub title: String,
    pub slug: String,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub deleted_at: Option<i64>,
}

impl NodeRow {
    pub fn into_node(self) -> Result<PageNode, ApiError> {
        Ok(PageNode {
            id: self.id,
            parent_id: self.parent_id,
            kind: kind(&self.kind)?,
            title: self.title,
            slug: self.slug,
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
            deleted: self.deleted_at.is_some(),
        })
    }
}

/// Every page of a universe, trashed ones included, for building a viewer's tree. The tree keeps
/// only what that viewer may see; the rest is needed to skip hidden ancestors and detect cycles.
pub async fn skeleton(exec: impl SqliteExecutor<'_>, universe_id: Uuid) -> Result<Vec<NodeRow>, sqlx::Error> {
    sqlx::query_as!(
        NodeRow,
        r#"SELECT id AS "id: Uuid", parent_id AS "parent_id?: Uuid", kind, title, slug,
                  audience_kind, audience_players, deleted_at
           FROM pages WHERE universe_id = ?"#,
        universe_id
    )
    .fetch_all(exec)
    .await
}

/// A page with its universe's audience, for mention, backlink and search candidates.
#[derive(Debug)]
pub struct CandidateRow {
    pub id: Uuid,
    pub universe_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub kind: String,
    pub title: String,
    pub slug: String,
    pub summary: Option<String>,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub deleted_at: Option<i64>,
    pub image_asset_id: Option<Uuid>,
    pub image_alt: Option<String>,
    pub universe_audience_kind: String,
    pub universe_audience_players: Option<String>,
    pub slot_audience_kind: Option<String>,
    pub slot_audience_players: Option<String>,
}

impl CandidateRow {
    pub fn node(&self) -> Result<PageNode, ApiError> {
        Ok(PageNode {
            id: self.id,
            parent_id: self.parent_id,
            kind: kind(&self.kind)?,
            title: self.title.clone(),
            slug: self.slug.clone(),
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
            deleted: self.deleted_at.is_some(),
        })
    }

    pub fn image(&self) -> Option<PageImage> {
        self.image_asset_id.map(|asset_id| PageImage {
            asset_id,
            alt: self.image_alt.clone(),
        })
    }

    pub fn universe_audience(&self) -> Result<Audience, ApiError> {
        Ok(audience::load(
            &self.universe_audience_kind,
            self.universe_audience_players.as_deref(),
        )?)
    }

    pub fn slot(&self) -> Result<Option<Audience>, ApiError> {
        Ok(audience::load_optional(
            self.slot_audience_kind.as_deref(),
            self.slot_audience_players.as_deref(),
        )?)
    }
}

/// The mentioned pages that exist. Players get only pages they may see; DMs also get trashed
/// ones, to flag mentions of them.
pub async fn mention_targets(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    ids: &[Uuid],
) -> Result<Vec<CandidateRow>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = id_list(ids);
    sqlx::query_as!(
        CandidateRow,
        r#"SELECT p.id AS "id: Uuid", p.universe_id AS "universe_id: Uuid", p.parent_id AS "parent_id?: Uuid",
                  p.kind, p.title, p.slug, p.summary, p.audience_kind, p.audience_players, p.deleted_at,
                  p.image_asset_id AS "image_asset_id?: Uuid", p.image_alt,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  NULL AS "slot_audience_kind?: String", NULL AS "slot_audience_players?: String"
           FROM pages p JOIN universes u ON u.id = p.universe_id
           WHERE p.id IN (SELECT unhex(value) FROM json_each(?3))
             AND (?1 OR (p.deleted_at IS NULL
                 AND (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (p.audience_kind = 'all' OR (p.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(p.audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player,
        ids
    )
    .fetch_all(exec)
    .await
}

/// Pages that mention `target`, with the slot audience of the mention, pre-filtered to what the
/// viewer may see (source visible and the slot admitting the viewer).
pub async fn backlink_candidates(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    target: Uuid,
) -> Result<Vec<CandidateRow>, sqlx::Error> {
    sqlx::query_as!(
        CandidateRow,
        r#"SELECT p.id AS "id: Uuid", p.universe_id AS "universe_id: Uuid", p.parent_id AS "parent_id?: Uuid",
                  p.kind, p.title, p.slug, p.summary, p.audience_kind, p.audience_players, p.deleted_at,
                  p.image_asset_id AS "image_asset_id?: Uuid", p.image_alt,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  r.slot_audience_kind AS "slot_audience_kind?", r.slot_audience_players AS "slot_audience_players?"
           FROM page_refs r
           JOIN pages p ON p.id = r.source_page_id
           JOIN universes u ON u.id = p.universe_id
           WHERE r.target_page_id = ?3 AND p.deleted_at IS NULL
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (p.audience_kind = 'all' OR (p.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(p.audience_players) WHERE value = ?2)))
                 AND (r.slot_audience_kind IS NULL OR r.slot_audience_kind = 'all'
                     OR (r.slot_audience_kind = 'players'
                         AND EXISTS (SELECT 1 FROM json_each(r.slot_audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player,
        target
    )
    .fetch_all(exec)
    .await
}

/// Pages the viewer may see, optionally within one universe and of one kind (search candidates).
pub async fn search_candidates(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    universe: Option<Uuid>,
    kind: Option<&str>,
) -> Result<Vec<CandidateRow>, sqlx::Error> {
    sqlx::query_as!(
        CandidateRow,
        r#"SELECT p.id AS "id: Uuid", p.universe_id AS "universe_id: Uuid", p.parent_id AS "parent_id?: Uuid",
                  p.kind, p.title, p.slug, p.summary, p.audience_kind, p.audience_players, p.deleted_at,
                  p.image_asset_id AS "image_asset_id?: Uuid", p.image_alt,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  NULL AS "slot_audience_kind?: String", NULL AS "slot_audience_players?: String"
           FROM pages p JOIN universes u ON u.id = p.universe_id
           WHERE p.deleted_at IS NULL
             AND (?3 IS NULL OR p.universe_id = ?3)
             AND (?4 IS NULL OR p.kind = ?4)
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (p.audience_kind = 'all' OR (p.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(p.audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player,
        universe,
        kind
    )
    .fetch_all(exec)
    .await
}

/// A page for a list (SPEC §10 sidebar lists: characters, sessions…).
#[derive(Debug)]
pub struct ListRow {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub kind: String,
    pub title: String,
    pub slug: String,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub sheet: Option<String>,
}

impl ListRow {
    pub fn node(&self) -> Result<PageNode, ApiError> {
        Ok(PageNode {
            id: self.id,
            parent_id: self.parent_id,
            kind: kind(&self.kind)?,
            title: self.title.clone(),
            slug: self.slug.clone(),
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
            deleted: false,
        })
    }
}

/// The pages of one universe the viewer may see, optionally of one kind. Filters on sheet
/// values run on each viewer's projection afterwards, never here (ADR-016).
pub async fn list_visible(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    universe: Uuid,
    kind: Option<&str>,
) -> Result<Vec<ListRow>, sqlx::Error> {
    sqlx::query_as!(
        ListRow,
        r#"SELECT p.id AS "id: Uuid", p.parent_id AS "parent_id?: Uuid", p.kind, p.title, p.slug,
                  p.audience_kind, p.audience_players, p.sheet
           FROM pages p JOIN universes u ON u.id = p.universe_id
           WHERE p.deleted_at IS NULL AND p.universe_id = ?3
             AND (?4 IS NULL OR p.kind = ?4)
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (p.audience_kind = 'all' OR (p.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(p.audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player,
        universe,
        kind
    )
    .fetch_all(exec)
    .await
}

/// The stored sheets of some pages (for session numbers), whoever may see them. Callers only ever
/// hand these to the domain, which projects them per viewer.
#[derive(Debug)]
pub struct SheetRow {
    pub id: Uuid,
    pub kind: String,
    pub sheet: Option<String>,
}

impl SheetRow {
    pub fn into_sheet(self) -> Result<(Uuid, Option<Sheet>), ApiError> {
        Ok((self.id, load_sheet(kind(&self.kind)?, self.sheet.as_deref())?))
    }
}

pub async fn sheets_of(exec: impl SqliteExecutor<'_>, ids: &[Uuid]) -> Result<Vec<SheetRow>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = id_list(ids);
    sqlx::query_as!(
        SheetRow,
        r#"SELECT id AS "id: Uuid", kind, sheet FROM pages WHERE id IN (SELECT unhex(value) FROM json_each(?))"#,
        ids
    )
    .fetch_all(exec)
    .await
}

/// A JSON array of hex ids for `IN (SELECT unhex(value) FROM json_each(?))`.
pub(crate) fn id_list(ids: &[Uuid]) -> String {
    let hex: Vec<String> = ids.iter().map(|id| id.simple().to_string()).collect();
    serde_json::to_string(&hex).expect("a list of strings serializes")
}

/// Everything a page write stores. Tags and references live in their own tables.
pub struct PageWrite<'a> {
    pub id: Uuid,
    pub universe_id: Uuid,
    pub kind: PageKind,
    pub title: &'a str,
    pub slug: &'a str,
    pub summary: Option<&'a str>,
    pub image: Option<&'a PageImage>,
    pub parent_id: Option<Uuid>,
    pub audience: &'a Audience,
    pub body: &'a Doc,
    pub sheet: Option<&'a Sheet>,
    pub version: i64,
    pub by: Uuid,
    pub now: i64,
}

pub async fn insert(conn: &mut SqliteConnection, page: &PageWrite<'_>) -> Result<(), ApiError> {
    let stored = audience::store(page.audience);
    let body = serde_json::to_string(page.body).map_err(ApiError::internal)?;
    let sheet = page.sheet.map(Sheet::to_stored);
    let kind = page.kind.as_str();
    let image_asset = page.image.map(|image| image.asset_id);
    let image_alt = page.image.and_then(|image| image.alt.as_deref());
    sqlx::query!(
        r#"INSERT INTO pages (id, universe_id, kind, title, slug, summary, image_asset_id, image_alt, parent_id,
                              audience_kind, audience_players, body, sheet, version, created_at, created_by,
                              updated_at, updated_by)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
        page.id,
        page.universe_id,
        kind,
        page.title,
        page.slug,
        page.summary,
        image_asset,
        image_alt,
        page.parent_id,
        stored.kind,
        stored.players,
        body,
        sheet,
        page.version,
        page.now,
        page.by,
        page.now,
        page.by
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Writes a changed page; `expected` is the version the change was based on. Returns false when
/// the stored version moved on (a concurrent change), in which case nothing was written.
pub async fn update(
    conn: &mut SqliteConnection,
    page: &PageWrite<'_>,
    expected: i64,
) -> Result<bool, ApiError> {
    let stored = audience::store(page.audience);
    let body = serde_json::to_string(page.body).map_err(ApiError::internal)?;
    let sheet = page.sheet.map(Sheet::to_stored);
    let image_asset = page.image.map(|image| image.asset_id);
    let image_alt = page.image.and_then(|image| image.alt.as_deref());
    let result = sqlx::query!(
        r#"UPDATE pages
           SET title = ?, slug = ?, summary = ?, image_asset_id = ?, image_alt = ?, parent_id = ?, audience_kind = ?, audience_players = ?,
               body = ?, sheet = ?, version = ?, updated_at = ?, updated_by = ?
           WHERE id = ? AND version = ? AND deleted_at IS NULL"#,
        page.title,
        page.slug,
        page.summary,
        image_asset,
        image_alt,
        page.parent_id,
        stored.kind,
        stored.players,
        body,
        sheet,
        page.version,
        page.now,
        page.by,
        page.id,
        expected
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Moves a page to the trash. Returns false if it wasn't there to trash.
pub async fn trash(conn: &mut SqliteConnection, id: Uuid, by: Uuid, now: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        r#"UPDATE pages SET deleted_at = ?, deleted_by = ?, version = version + 1
           WHERE id = ? AND deleted_at IS NULL"#,
        now,
        by,
        id
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn restore(conn: &mut SqliteConnection, id: Uuid, by: Uuid, now: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        r#"UPDATE pages SET deleted_at = NULL, deleted_by = NULL, version = version + 1, updated_at = ?, updated_by = ?
           WHERE id = ? AND deleted_at IS NOT NULL"#,
        now,
        by,
        id
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Deletes a trashed page for good. Its children move up to its parent; its revisions, tags and
/// outgoing references go with it; a universe that used it as home page loses the home page.
pub async fn purge(conn: &mut SqliteConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query!(
        r#"UPDATE pages SET parent_id = (SELECT parent_id FROM pages WHERE id = ?1) WHERE parent_id = ?1"#,
        id
    )
    .execute(&mut *conn)
    .await?;
    let result = sqlx::query!(r#"DELETE FROM pages WHERE id = ? AND deleted_at IS NOT NULL"#, id)
        .execute(&mut *conn)
        .await?;
    Ok(result.rows_affected() == 1)
}

/// Trashed pages whose 30 days are up.
pub async fn expired_trash(exec: impl SqliteExecutor<'_>, cutoff: i64) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT id AS "id: Uuid" FROM pages WHERE deleted_at IS NOT NULL AND deleted_at < ?"#,
        cutoff
    )
    .fetch_all(exec)
    .await
}

#[derive(Debug)]
pub struct TrashRow {
    pub id: Uuid,
    pub title: String,
    pub kind: String,
    pub universe_id: Uuid,
    pub universe_name: String,
    pub deleted_at: i64,
    pub deleted_by: Option<Uuid>,
}

pub async fn list_trash(exec: impl SqliteExecutor<'_>) -> Result<Vec<TrashRow>, sqlx::Error> {
    sqlx::query_as!(
        TrashRow,
        r#"SELECT p.id AS "id: Uuid", p.title, p.kind, p.universe_id AS "universe_id: Uuid",
                  u.name AS universe_name, p.deleted_at AS "deleted_at!: i64", p.deleted_by AS "deleted_by?: Uuid"
           FROM pages p JOIN universes u ON u.id = p.universe_id
           WHERE p.deleted_at IS NOT NULL
           ORDER BY p.deleted_at DESC, p.id"#
    )
    .fetch_all(exec)
    .await
}

/// Replaces a page's outgoing mention references (slot-local audiences, ADR-019).
pub async fn replace_refs(
    conn: &mut SqliteConnection,
    source: Uuid,
    refs: &[loreforge_domain::richtext::MentionRef],
) -> Result<(), sqlx::Error> {
    sqlx::query!(r#"DELETE FROM page_refs WHERE source_page_id = ?"#, source)
        .execute(&mut *conn)
        .await?;
    for reference in refs {
        let (kind, players) = audience::store_optional(reference.slot.as_ref());
        sqlx::query!(
            r#"INSERT INTO page_refs (source_page_id, target_page_id, slot_audience_kind, slot_audience_players)
               VALUES (?, ?, ?, ?)"#,
            source,
            reference.target,
            kind,
            players
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Replaces the maps a page's sheet names (ADR-122): what to re-derive when one of them changes.
pub async fn replace_map_refs(
    conn: &mut SqliteConnection,
    page: Uuid,
    maps: &std::collections::BTreeSet<Uuid>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(r#"DELETE FROM page_map_refs WHERE page_id = ?"#, page)
        .execute(&mut *conn)
        .await?;
    for map in maps {
        sqlx::query!(
            r#"INSERT INTO page_map_refs (page_id, map_id) VALUES (?, ?)"#,
            page,
            map
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

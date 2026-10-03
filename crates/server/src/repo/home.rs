//! The reads behind the home screen (SPEC §7): the feed, the latest recap, the viewer's own
//! character and the DM's dashboard. Every read for a player carries the whole effective-audience
//! predicate (universe ∩ page, not trashed); the domain checks every row again (ADR-016).

use loreforge_domain::audience::Audience;
use loreforge_domain::kinds::Sheet;
use loreforge_domain::pages::{PageKind, PageNode};
use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use super::audience::{self, ViewerKey};
use crate::http::ApiError;

fn kind(value: &str) -> Result<PageKind, ApiError> {
    PageKind::parse(value).ok_or_else(|| ApiError::internal(format!("unknown page kind {value:?}")))
}

impl HomePageRow {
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

    pub fn universe_audience(&self) -> Result<Audience, ApiError> {
        Ok(audience::load(
            &self.universe_audience_kind,
            self.universe_audience_players.as_deref(),
        )?)
    }
}

impl SheetPageRow {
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

    pub fn universe_audience(&self) -> Result<Audience, ApiError> {
        Ok(audience::load(
            &self.universe_audience_kind,
            self.universe_audience_players.as_deref(),
        )?)
    }

    /// The stored sheet, read back through the domain.
    pub fn sheet(&self) -> Result<Option<Sheet>, ApiError> {
        super::pages::load_sheet(kind(&self.kind)?, self.sheet.as_deref())
    }
}

/// A page with its universe, for the feed and the dashboard.
#[derive(Debug)]
pub struct HomePageRow {
    pub id: Uuid,
    pub universe_id: Uuid,
    pub universe_name: String,
    pub parent_id: Option<Uuid>,
    pub kind: String,
    pub title: String,
    pub slug: String,
    pub summary: Option<String>,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub deleted_at: Option<i64>,
    pub universe_audience_kind: String,
    pub universe_audience_players: Option<String>,
    /// The viewer's `visible_changed_at` (feed), or the page's `updated_at` (dashboard).
    pub at: i64,
}

/// Pages whose visible content changed for `state_key` after `since` (all of them without it),
/// newest first, among those the viewer may see now.
pub async fn feed(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    state_key: &str,
    since: Option<i64>,
    limit: i64,
) -> Result<Vec<HomePageRow>, sqlx::Error> {
    sqlx::query_as!(
        HomePageRow,
        r#"SELECT p.id AS "id: Uuid", p.universe_id AS "universe_id: Uuid", u.name AS universe_name,
                  p.parent_id AS "parent_id?: Uuid", p.kind, p.title, p.slug, p.summary,
                  p.audience_kind, p.audience_players, p.deleted_at,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  s.visible_changed_at AS at
           FROM viewer_page_state s
             JOIN pages p ON p.seq = s.page_seq
             JOIN universes u ON u.id = p.universe_id
           WHERE s.viewer_key = ?3 AND (?4 IS NULL OR s.visible_changed_at > ?4) AND p.deleted_at IS NULL
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (p.audience_kind = 'all' OR (p.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(p.audience_players) WHERE value = ?2)))))
           ORDER BY s.visible_changed_at DESC, p.id
           LIMIT ?5"#,
        viewer.is_dm,
        viewer.player,
        state_key,
        since,
        limit
    )
    .fetch_all(exec)
    .await
}

/// Every page outside the trash, most recently changed first (the DM's dashboard).
pub async fn dashboard(exec: impl SqliteExecutor<'_>) -> Result<Vec<HomePageRow>, sqlx::Error> {
    sqlx::query_as!(
        HomePageRow,
        r#"SELECT p.id AS "id: Uuid", p.universe_id AS "universe_id: Uuid", u.name AS universe_name,
                  p.parent_id AS "parent_id?: Uuid", p.kind, p.title, p.slug, p.summary,
                  p.audience_kind, p.audience_players, p.deleted_at,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  p.updated_at AS at
           FROM pages p JOIN universes u ON u.id = p.universe_id
           WHERE p.deleted_at IS NULL
           ORDER BY p.updated_at DESC, p.id"#
    )
    .fetch_all(exec)
    .await
}

/// A page with its stored sheet, for the latest recap and the viewer's character.
#[derive(Debug)]
pub struct SheetPageRow {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub kind: String,
    pub title: String,
    pub slug: String,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub deleted_at: Option<i64>,
    pub sheet: Option<String>,
    pub universe_audience_kind: String,
    pub universe_audience_players: Option<String>,
    pub changed_at: Option<i64>,
}

/// The session logs the viewer may see, with the viewer's `visible_changed_at` for each.
pub async fn sessions(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    state_key: &str,
) -> Result<Vec<SheetPageRow>, sqlx::Error> {
    sqlx::query_as!(
        SheetPageRow,
        r#"SELECT p.id AS "id: Uuid", p.parent_id AS "parent_id?: Uuid", p.kind, p.title, p.slug,
                  p.audience_kind, p.audience_players, p.deleted_at, p.sheet,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  s.visible_changed_at AS "changed_at?"
           FROM pages p
             JOIN universes u ON u.id = p.universe_id
             LEFT JOIN viewer_page_state s ON s.page_seq = p.seq AND s.viewer_key = ?3
           WHERE p.kind = 'sessionLog' AND p.deleted_at IS NULL
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (p.audience_kind = 'all' OR (p.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(p.audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player,
        state_key
    )
    .fetch_all(exec)
    .await
}

/// The character pages the viewer may see whose stored sheet names the viewer's account
/// anywhere: a pre-filter only, the domain decides on the viewer's projection.
pub async fn characters_naming(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
) -> Result<Vec<SheetPageRow>, sqlx::Error> {
    sqlx::query_as!(
        SheetPageRow,
        r#"SELECT p.id AS "id: Uuid", p.parent_id AS "parent_id?: Uuid", p.kind, p.title, p.slug,
                  p.audience_kind, p.audience_players, p.deleted_at, p.sheet,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  NULL AS "changed_at?: i64"
           FROM pages p JOIN universes u ON u.id = p.universe_id
           WHERE p.kind = 'character' AND p.deleted_at IS NULL AND instr(p.sheet, ?2) > 0
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (p.audience_kind = 'all' OR (p.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(p.audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player
    )
    .fetch_all(exec)
    .await
}

// ---- visits (ADR-119) --------------------------------------------------------------------------

/// Where an account's "New for you" starts (`None`: everything is new).
pub async fn feed_since(exec: impl SqliteExecutor<'_>, user: Uuid) -> Result<Option<i64>, sqlx::Error> {
    let since = sqlx::query_scalar!(r#"SELECT feed_since FROM users WHERE id = ?"#, user)
        .fetch_optional(exec)
        .await?;
    Ok(since.flatten())
}

/// Records a player's activity at `now`. Activity after at least `gap` milliseconds without any
/// starts a new visit: the feed then starts where the previous visit started (never earlier than
/// it already does), and the new visit starts now.
pub async fn record_activity(
    conn: &mut SqliteConnection,
    user: Uuid,
    now: i64,
    gap: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE users SET
               feed_since = CASE
                   WHEN active_at IS NOT NULL AND ?2 - active_at >= ?3 AND visit_started_at IS NOT NULL
                   THEN max(coalesce(feed_since, visit_started_at), visit_started_at)
                   ELSE feed_since END,
               visit_started_at = CASE
                   WHEN active_at IS NULL OR ?2 - active_at >= ?3 THEN ?2
                   ELSE visit_started_at END,
               active_at = ?2
           WHERE id = ?1"#,
        user,
        now,
        gap
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// "Mark all read": the feed starts now.
pub async fn mark_feed_read(conn: &mut SqliteConnection, user: Uuid, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(r#"UPDATE users SET feed_since = ? WHERE id = ?"#, now, user)
        .execute(conn)
        .await?;
    Ok(())
}

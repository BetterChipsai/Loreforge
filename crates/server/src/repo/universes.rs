use loreforge_domain::pages::PageKind;
use loreforge_domain::universes::{HomePageCandidate, UniverseRecord};
use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use super::audience::{self, ViewerKey};
use crate::clock::datetime;
use crate::http::ApiError;

/// A universe with the facts of its home page (if one is set).
#[derive(Debug)]
pub struct UniverseRow {
    pub id: Uuid,
    pub name: String,
    pub summary: Option<String>,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub home_page_id: Option<Uuid>,
    pub created_at: i64,
    pub updated_at: i64,
    pub home_title: Option<String>,
    pub home_slug: Option<String>,
    pub home_kind: Option<String>,
    pub home_audience_kind: Option<String>,
    pub home_audience_players: Option<String>,
    pub home_deleted_at: Option<i64>,
}

impl UniverseRow {
    pub fn into_record(self) -> Result<(UniverseRecord, Option<HomePageCandidate>), ApiError> {
        let home = match (self.home_page_id, self.home_title, self.home_audience_kind) {
            (Some(id), Some(title), Some(kind)) => Some(HomePageCandidate {
                id,
                title,
                slug: self.home_slug.unwrap_or_default(),
                kind: self
                    .home_kind
                    .as_deref()
                    .and_then(PageKind::parse)
                    .ok_or_else(|| ApiError::internal("home page of an unknown kind"))?,
                audience: audience::load(&kind, self.home_audience_players.as_deref())?,
                deleted: self.home_deleted_at.is_some(),
            }),
            _ => None,
        };
        let record = UniverseRecord {
            id: self.id,
            name: self.name,
            summary: self.summary,
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
            home_page_id: self.home_page_id,
            created_at: datetime(self.created_at),
            updated_at: datetime(self.updated_at),
        };
        Ok((record, home))
    }
}

/// The universes a viewer may see (SQL pre-filter; the projector checks again).
pub async fn list_visible(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
) -> Result<Vec<UniverseRow>, sqlx::Error> {
    sqlx::query_as!(
        UniverseRow,
        r#"SELECT u.id AS "id: Uuid", u.name, u.summary, u.audience_kind, u.audience_players,
                  u.home_page_id AS "home_page_id?: Uuid", u.created_at, u.updated_at,
                  hp.title AS "home_title?", hp.slug AS "home_slug?", hp.kind AS "home_kind?",
                  hp.audience_kind AS "home_audience_kind?", hp.audience_players AS "home_audience_players?",
                  hp.deleted_at AS "home_deleted_at?"
           FROM universes u LEFT JOIN pages hp ON hp.id = u.home_page_id AND hp.universe_id = u.id
           WHERE ?1 OR u.audience_kind = 'all'
              OR (u.audience_kind = 'players'
                  AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2))
           ORDER BY lower(u.name), u.id"#,
        viewer.is_dm,
        viewer.player
    )
    .fetch_all(exec)
    .await
}

/// One universe, if the viewer may see it; a hidden universe looks exactly like a missing one.
pub async fn find_visible(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    id: Uuid,
) -> Result<Option<UniverseRow>, sqlx::Error> {
    sqlx::query_as!(
        UniverseRow,
        r#"SELECT u.id AS "id: Uuid", u.name, u.summary, u.audience_kind, u.audience_players,
                  u.home_page_id AS "home_page_id?: Uuid", u.created_at, u.updated_at,
                  hp.title AS "home_title?", hp.slug AS "home_slug?", hp.kind AS "home_kind?",
                  hp.audience_kind AS "home_audience_kind?", hp.audience_players AS "home_audience_players?",
                  hp.deleted_at AS "home_deleted_at?"
           FROM universes u LEFT JOIN pages hp ON hp.id = u.home_page_id AND hp.universe_id = u.id
           WHERE u.id = ?3
             AND (?1 OR u.audience_kind = 'all'
                  OR (u.audience_kind = 'players'
                      AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))"#,
        viewer.is_dm,
        viewer.player,
        id
    )
    .fetch_optional(exec)
    .await
}

pub struct NewUniverse<'a> {
    pub id: Uuid,
    pub name: &'a str,
    pub summary: Option<&'a str>,
    pub audience: &'a loreforge_domain::audience::Audience,
    pub created_by: Uuid,
    pub now: i64,
}

pub async fn insert(conn: &mut SqliteConnection, universe: &NewUniverse<'_>) -> Result<(), sqlx::Error> {
    let stored = audience::store(universe.audience);
    sqlx::query!(
        r#"INSERT INTO universes (id, name, summary, audience_kind, audience_players, created_at, created_by, updated_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?)"#,
        universe.id,
        universe.name,
        universe.summary,
        stored.kind,
        stored.players,
        universe.now,
        universe.created_by,
        universe.now
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub struct UniverseUpdate<'a> {
    pub name: &'a str,
    pub summary: Option<&'a str>,
    pub audience: &'a loreforge_domain::audience::Audience,
    pub home_page_id: Option<Uuid>,
    pub now: i64,
}

pub async fn update(
    conn: &mut SqliteConnection,
    id: Uuid,
    update: &UniverseUpdate<'_>,
) -> Result<(), sqlx::Error> {
    let stored = audience::store(update.audience);
    sqlx::query!(
        r#"UPDATE universes
           SET name = ?, summary = ?, audience_kind = ?, audience_players = ?, home_page_id = ?, updated_at = ?
           WHERE id = ?"#,
        update.name,
        update.summary,
        stored.kind,
        stored.players,
        update.home_page_id,
        update.now,
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Pages (trashed ones included) and maps in the universe.
pub async fn content_count(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT (SELECT count(*) FROM pages WHERE universe_id = ?1)
                + (SELECT count(*) FROM maps WHERE universe_id = ?1) AS "n!: i64""#,
        id
    )
    .fetch_one(exec)
    .await
}

pub async fn delete(conn: &mut SqliteConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(r#"DELETE FROM universes WHERE id = ?"#, id)
        .execute(conn)
        .await?;
    Ok(result.rows_affected() == 1)
}

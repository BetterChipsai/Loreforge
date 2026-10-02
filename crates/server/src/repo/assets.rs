//! Asset storage (SPEC §9): the asset rows, and `asset_refs`, the slots that use each asset. Every
//! read that decides whether a player may fetch an asset carries the whole visibility predicate
//! (universe ∩ page ∩ slot, not trashed) in SQL, and the domain checks every row again (ADR-016).

use std::collections::BTreeSet;

use loreforge_domain::assets::{AssetRecord, AssetUse, ImageFormat};
use loreforge_domain::pages::{PageKind, PageNode};
use loreforge_domain::richtext::ImageRef;
use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use super::audience::{self, ViewerKey};
use super::pages::id_list;
use crate::clock::datetime;
use crate::http::ApiError;

#[derive(Debug)]
pub struct AssetRow {
    pub id: Uuid,
    pub filename: String,
    pub format: String,
    pub width: i64,
    pub height: i64,
    pub created_at: i64,
}

impl AssetRow {
    pub fn into_record(self) -> Result<AssetRecord, ApiError> {
        let format = ImageFormat::parse(&self.format)
            .ok_or_else(|| ApiError::internal(format!("unknown image format {:?}", self.format)))?;
        let size = |value: i64| u32::try_from(value).map_err(ApiError::internal);
        Ok(AssetRecord {
            id: self.id,
            filename: self.filename,
            format,
            width: size(self.width)?,
            height: size(self.height)?,
            created_at: datetime(self.created_at),
        })
    }
}

pub async fn find(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<AssetRow>, sqlx::Error> {
    sqlx::query_as!(
        AssetRow,
        r#"SELECT id AS "id: Uuid", filename, format, width, height, created_at FROM assets WHERE id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

/// Every asset, newest first (the DM's library).
pub async fn list(exec: impl SqliteExecutor<'_>) -> Result<Vec<AssetRow>, sqlx::Error> {
    sqlx::query_as!(
        AssetRow,
        r#"SELECT id AS "id: Uuid", filename, format, width, height, created_at
           FROM assets ORDER BY created_at DESC, id DESC"#
    )
    .fetch_all(exec)
    .await
}

/// Which of `ids` name stored assets.
pub async fn existing(
    exec: impl SqliteExecutor<'_>,
    ids: &BTreeSet<Uuid>,
) -> Result<BTreeSet<Uuid>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let list = id_list(&ids.iter().copied().collect::<Vec<_>>());
    let found = sqlx::query_scalar!(
        r#"SELECT id AS "id: Uuid" FROM assets WHERE id IN (SELECT unhex(value) FROM json_each(?))"#,
        list
    )
    .fetch_all(exec)
    .await?;
    Ok(found.into_iter().collect())
}

pub struct AssetWrite<'a> {
    pub id: Uuid,
    pub filename: &'a str,
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub by: Uuid,
    pub now: i64,
}

pub async fn insert(conn: &mut SqliteConnection, asset: &AssetWrite<'_>) -> Result<(), sqlx::Error> {
    let format = asset.format.key();
    sqlx::query!(
        r#"INSERT INTO assets (id, filename, format, width, height, created_at, created_by)
           VALUES (?, ?, ?, ?, ?, ?, ?)"#,
        asset.id,
        asset.filename,
        format,
        asset.width,
        asset.height,
        asset.now,
        asset.by
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// A use of an asset, with its page and the page's universe audience.
#[derive(Debug)]
pub struct UseRow {
    pub page_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub kind: String,
    pub title: String,
    pub slug: String,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub deleted_at: Option<i64>,
    pub universe_audience_kind: String,
    pub universe_audience_players: Option<String>,
    pub slot_audience_kind: Option<String>,
    pub slot_audience_players: Option<String>,
}

impl UseRow {
    pub fn into_use(self) -> Result<AssetUse, ApiError> {
        Ok(AssetUse {
            page: PageNode {
                id: self.page_id,
                parent_id: self.parent_id,
                kind: PageKind::parse(&self.kind)
                    .ok_or_else(|| ApiError::internal(format!("unknown page kind {:?}", self.kind)))?,
                title: self.title,
                slug: self.slug,
                audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
                deleted: self.deleted_at.is_some(),
            },
            universe_audience: audience::load(
                &self.universe_audience_kind,
                self.universe_audience_players.as_deref(),
            )?,
            slot: audience::load_optional(
                self.slot_audience_kind.as_deref(),
                self.slot_audience_players.as_deref(),
            )?,
        })
    }
}

/// The uses of `asset` the viewer may see: on a page outside the trash, admitted by universe and
/// page, in a slot that admits the viewer. DMs get every use outside the trash.
pub async fn visible_uses(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    asset: Uuid,
) -> Result<Vec<UseRow>, sqlx::Error> {
    sqlx::query_as!(
        UseRow,
        r#"SELECT p.id AS "page_id: Uuid", p.parent_id AS "parent_id?: Uuid", p.kind, p.title, p.slug,
                  p.audience_kind, p.audience_players, p.deleted_at,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  r.slot_audience_kind AS "slot_audience_kind?", r.slot_audience_players AS "slot_audience_players?"
           FROM asset_refs r
           JOIN pages p ON p.id = r.page_id
           JOIN universes u ON u.id = p.universe_id
           WHERE r.asset_id = ?3 AND p.deleted_at IS NULL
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
        asset
    )
    .fetch_all(exec)
    .await
}

/// Replaces the assets a page uses (slot-local audiences, ADR-019).
pub async fn replace_refs(
    conn: &mut SqliteConnection,
    page: Uuid,
    refs: &[ImageRef],
) -> Result<(), sqlx::Error> {
    sqlx::query!(r#"DELETE FROM asset_refs WHERE page_id = ?"#, page)
        .execute(&mut *conn)
        .await?;
    for reference in refs {
        let (kind, players) = audience::store_optional(reference.slot.as_ref());
        sqlx::query!(
            r#"INSERT INTO asset_refs (asset_id, page_id, slot_audience_kind, slot_audience_players)
               VALUES (?, ?, ?, ?)"#,
            reference.asset,
            page,
            kind,
            players
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

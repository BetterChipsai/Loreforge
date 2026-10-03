//! Queries behind the DM's settings screen.

use loreforge_domain::admin::InstanceCounts;
use sqlx::SqliteExecutor;

pub async fn counts(db: impl SqliteExecutor<'_>) -> Result<InstanceCounts, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT
             (SELECT count(*) FROM users WHERE role = 'dm' AND active = 1) AS "dms!: i64",
             (SELECT count(*) FROM users WHERE role = 'player' AND active = 1) AS "players!: i64",
             (SELECT count(*) FROM users WHERE active = 0) AS "deactivated!: i64",
             (SELECT count(*) FROM universes) AS "universes!: i64",
             (SELECT count(*) FROM pages WHERE deleted_at IS NULL) AS "pages!: i64",
             (SELECT count(*) FROM maps) AS "maps!: i64",
             (SELECT count(*) FROM assets) AS "assets!: i64""#
    )
    .fetch_one(db)
    .await?;
    let count = |n: i64| u64::try_from(n).unwrap_or(0);
    Ok(InstanceCounts {
        dms: count(row.dms),
        players: count(row.players),
        deactivated: count(row.deactivated),
        universes: count(row.universes),
        pages: count(row.pages),
        maps: count(row.maps),
        assets: count(row.assets),
    })
}

//! Per-viewer derived data (SPEC §7, ADR-116): `viewer_page_state` (projection hash and
//! `visible_changed_at`), one FTS5 table per viewer key, and the queue of pages a background job
//! refreshes.
//!
//! The full-text tables are named `search_<slot>` from an integer slot kept in `search_slots`
//! (ADR-038). Their SQL is built at run time, so it goes through [`SearchTable::name`], whose only
//! input is that bounded integer, and `AssertSqlSafe` (CLAUDE.md "Storage").

use sqlx::{AssertSqlSafe, Row, SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use super::audience::ViewerKey;
use super::pages::{CandidateRow, id_list};

/// The viewer key every DM shares (ADR-019): DMs see the same projection.
pub const DM_KEY: &str = "dm";

/// The largest slot number a search table may have (a CHECK in the migration, too).
const MAX_SLOT: i64 = 1_000_000;

/// The full-text table of one viewer key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchTable(i64);

impl SearchTable {
    /// A table for a stored slot; `None` for anything outside the allowed range.
    fn from_slot(slot: i64) -> Option<Self> {
        (0..=MAX_SLOT).contains(&slot).then_some(Self(slot))
    }

    /// The table's name: `search_` and the slot's digits, nothing else.
    fn name(self) -> String {
        format!("search_{}", self.0)
    }
}

// ---- viewer_page_state -------------------------------------------------------------------------

/// The stored hashes of one page, by viewer key.
pub async fn states_for_page(
    exec: impl SqliteExecutor<'_>,
    seq: i64,
) -> Result<Vec<(String, Vec<u8>)>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT viewer_key, projection_hash FROM viewer_page_state WHERE page_seq = ?"#,
        seq
    )
    .fetch_all(exec)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.viewer_key, row.projection_hash))
        .collect())
}

/// Stores a viewer's new hash for a page; the content they see changed at `now`.
pub async fn put_state(
    conn: &mut SqliteConnection,
    key: &str,
    seq: i64,
    hash: &[u8; 32],
    now: i64,
) -> Result<(), sqlx::Error> {
    let hash = hash.as_slice();
    sqlx::query!(
        r#"INSERT INTO viewer_page_state (viewer_key, page_seq, projection_hash, visible_changed_at)
           VALUES (?1, ?2, ?3, ?4)
           ON CONFLICT (viewer_key, page_seq)
           DO UPDATE SET projection_hash = excluded.projection_hash, visible_changed_at = excluded.visible_changed_at"#,
        key,
        seq,
        hash,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn delete_state(conn: &mut SqliteConnection, key: &str, seq: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"DELETE FROM viewer_page_state WHERE viewer_key = ? AND page_seq = ?"#,
        key,
        seq
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Deletes a page's rows for every viewer key not in `keep`.
pub async fn delete_states_except(
    conn: &mut SqliteConnection,
    seq: i64,
    keep: &[String],
) -> Result<(), sqlx::Error> {
    let keep = serde_json::to_string(keep).expect("a list of strings serializes");
    sqlx::query!(
        r#"DELETE FROM viewer_page_state
           WHERE page_seq = ?1 AND viewer_key NOT IN (SELECT value FROM json_each(?2))"#,
        seq,
        keep
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Every viewer's row for one page.
pub async fn delete_states_of_page(conn: &mut SqliteConnection, seq: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(r#"DELETE FROM viewer_page_state WHERE page_seq = ?"#, seq)
        .execute(conn)
        .await?;
    Ok(())
}

/// Every row of a viewer key (a player deactivated or promoted).
pub async fn delete_states_of(conn: &mut SqliteConnection, key: &str) -> Result<(), sqlx::Error> {
    sqlx::query!(r#"DELETE FROM viewer_page_state WHERE viewer_key = ?"#, key)
        .execute(conn)
        .await?;
    Ok(())
}

/// A viewer key's rows for the pages of one universe (the universe was narrowed past them).
pub async fn delete_states_in_universe(
    conn: &mut SqliteConnection,
    key: &str,
    universe: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"DELETE FROM viewer_page_state
           WHERE viewer_key = ?1 AND page_seq IN (SELECT seq FROM pages WHERE universe_id = ?2)"#,
        key,
        universe
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Rows of viewer keys that are neither DMs nor in `players` (reindex).
pub async fn delete_states_not_of(
    conn: &mut SqliteConnection,
    players: &[String],
) -> Result<(), sqlx::Error> {
    let keep = serde_json::to_string(players).expect("a list of strings serializes");
    sqlx::query!(
        r#"DELETE FROM viewer_page_state
           WHERE viewer_key <> 'dm' AND viewer_key NOT IN (SELECT value FROM json_each(?1))"#,
        keep
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// When what a viewer key can see of a page last changed, if derived. The caller has already
/// checked that the viewer may see the page.
pub async fn changed_at(
    exec: impl SqliteExecutor<'_>,
    key: &str,
    page: Uuid,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT s.visible_changed_at FROM viewer_page_state s JOIN pages p ON p.seq = s.page_seq
           WHERE s.viewer_key = ? AND p.id = ?"#,
        key,
        page
    )
    .fetch_optional(exec)
    .await
}

// ---- search slots and full-text tables ---------------------------------------------------------

/// Every slot, by viewer key.
pub async fn slots(exec: impl SqliteExecutor<'_>) -> Result<Vec<(String, SearchTable)>, sqlx::Error> {
    let rows = sqlx::query!(r#"SELECT slot, viewer_key FROM search_slots ORDER BY slot"#)
        .fetch_all(exec)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| SearchTable::from_slot(row.slot).map(|table| (row.viewer_key, table)))
        .collect())
}

/// The full-text table of a viewer key, if it has one.
pub async fn slot_of(exec: impl SqliteExecutor<'_>, key: &str) -> Result<Option<SearchTable>, sqlx::Error> {
    let slot = sqlx::query_scalar!(r#"SELECT slot FROM search_slots WHERE viewer_key = ?"#, key)
        .fetch_optional(exec)
        .await?;
    Ok(slot.and_then(SearchTable::from_slot))
}

/// The full-text table of a viewer key, created if it has none yet.
pub async fn ensure_slot(conn: &mut SqliteConnection, key: &str) -> Result<SearchTable, sqlx::Error> {
    if let Some(table) = slot_of(&mut *conn, key).await? {
        return Ok(table);
    }
    let slot = sqlx::query_scalar!(
        r#"INSERT INTO search_slots (slot, viewer_key)
           VALUES ((SELECT coalesce(max(slot) + 1, 0) FROM search_slots), ?)
           RETURNING slot"#,
        key
    )
    .fetch_one(&mut *conn)
    .await?;
    let table = SearchTable::from_slot(slot)
        .ok_or_else(|| sqlx::Error::Protocol("search slot out of range".into()))?;
    let sql = format!(
        "CREATE VIRTUAL TABLE {} USING fts5(title, body, tokenize = 'unicode61 remove_diacritics 2', prefix = '2 3')",
        table.name()
    );
    sqlx::query(AssertSqlSafe(sql)).execute(&mut *conn).await?;
    Ok(table)
}

/// Drops a viewer key's full-text table and frees its slot.
pub async fn drop_slot(conn: &mut SqliteConnection, key: &str) -> Result<(), sqlx::Error> {
    let Some(table) = slot_of(&mut *conn, key).await? else {
        return Ok(());
    };
    let sql = format!("DROP TABLE IF EXISTS {}", table.name());
    sqlx::query(AssertSqlSafe(sql)).execute(&mut *conn).await?;
    sqlx::query!(r#"DELETE FROM search_slots WHERE viewer_key = ?"#, key)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The document a viewer's table holds for a page, as (title, body), if any.
pub async fn fts_document(
    conn: &mut SqliteConnection,
    table: SearchTable,
    seq: i64,
) -> Result<Option<(String, String)>, sqlx::Error> {
    let sql = format!("SELECT title, body FROM {} WHERE rowid = ?", table.name());
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(seq)
        .fetch_optional(&mut *conn)
        .await?;
    row.map(|row| Ok((row.try_get("title")?, row.try_get("body")?)))
        .transpose()
}

/// Writes a page's document into a viewer's table, replacing what was there.
pub async fn fts_put(
    conn: &mut SqliteConnection,
    table: SearchTable,
    seq: i64,
    title: &str,
    body: &str,
) -> Result<(), sqlx::Error> {
    fts_delete(&mut *conn, table, seq).await?;
    let sql = format!(
        "INSERT INTO {} (rowid, title, body) VALUES (?, ?, ?)",
        table.name()
    );
    sqlx::query(AssertSqlSafe(sql))
        .bind(seq)
        .bind(title)
        .bind(body)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub async fn fts_delete(
    conn: &mut SqliteConnection,
    table: SearchTable,
    seq: i64,
) -> Result<(), sqlx::Error> {
    let sql = format!("DELETE FROM {} WHERE rowid = ?", table.name());
    sqlx::query(AssertSqlSafe(sql)).bind(seq).execute(conn).await?;
    Ok(())
}

/// Deletes the documents of the pages of one universe from a viewer's table.
pub async fn fts_delete_universe(
    conn: &mut SqliteConnection,
    table: SearchTable,
    universe: Uuid,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        "DELETE FROM {} WHERE rowid IN (SELECT seq FROM pages WHERE universe_id = ?)",
        table.name()
    );
    sqlx::query(AssertSqlSafe(sql))
        .bind(universe)
        .execute(conn)
        .await?;
    Ok(())
}

/// Deletes the documents of some pages (by id) from a viewer's table.
pub async fn fts_delete_pages(
    conn: &mut SqliteConnection,
    table: SearchTable,
    pages: &[Uuid],
) -> Result<(), sqlx::Error> {
    if pages.is_empty() {
        return Ok(());
    }
    let sql = format!(
        "DELETE FROM {} WHERE rowid IN (SELECT seq FROM pages WHERE id IN (SELECT unhex(value) FROM json_each(?)))",
        table.name()
    );
    sqlx::query(AssertSqlSafe(sql))
        .bind(id_list(pages))
        .execute(conn)
        .await?;
    Ok(())
}

/// Empties a viewer's table (reindex) and merges its index afterwards.
pub async fn fts_clear(conn: &mut SqliteConnection, table: SearchTable) -> Result<(), sqlx::Error> {
    let sql = format!("DELETE FROM {}", table.name());
    sqlx::query(AssertSqlSafe(sql)).execute(conn).await?;
    Ok(())
}

pub async fn fts_optimize(conn: &mut SqliteConnection, table: SearchTable) -> Result<(), sqlx::Error> {
    let name = table.name();
    let sql = format!("INSERT INTO {name} ({name}) VALUES ('optimize')");
    sqlx::query(AssertSqlSafe(sql)).execute(conn).await?;
    Ok(())
}

/// A page whose text matched in the viewer's table, with the snippet found there.
pub struct TextHitRow {
    pub candidate: CandidateRow,
    pub snippet: String,
}

/// Pages matching `expression` (an FTS5 query built by the domain's `match_expression`) in the
/// viewer's own table, best first, pre-filtered to what the viewer may see now: the page's live
/// visibility (universe ∩ page, not trashed) is joined here, so a stale row can only hide a page
/// (ADR-019). Snippets wrap matched words in U+E000 … U+E001.
pub async fn text_hits(
    exec: impl SqliteExecutor<'_>,
    table: SearchTable,
    expression: &str,
    viewer: &ViewerKey,
    universe: Option<Uuid>,
    kind: Option<&str>,
    limit: i64,
) -> Result<Vec<TextHitRow>, sqlx::Error> {
    let name = table.name();
    let sql = format!(
        r#"SELECT p.id AS id, p.universe_id AS universe_id, p.parent_id AS parent_id, p.kind AS kind,
                  p.title AS title, p.slug AS slug, p.summary AS summary,
                  p.audience_kind AS audience_kind, p.audience_players AS audience_players,
                  p.deleted_at AS deleted_at,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  snippet({name}, -1, char(57344), char(57345), '…', 16) AS snippet
           FROM {name} JOIN pages p ON p.seq = {name}.rowid JOIN universes u ON u.id = p.universe_id
           WHERE {name} MATCH ?1 AND p.deleted_at IS NULL
             AND (?2 IS NULL OR p.universe_id = ?2)
             AND (?3 IS NULL OR p.kind = ?3)
             AND (?4 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?5)))
                 AND (p.audience_kind = 'all' OR (p.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(p.audience_players) WHERE value = ?5)))))
           ORDER BY bm25({name}, 5.0, 1.0), p.seq
           LIMIT ?6"#
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(expression)
        .bind(universe)
        .bind(kind)
        .bind(viewer.is_dm)
        .bind(&viewer.player)
        .bind(limit)
        .fetch_all(exec)
        .await?;
    rows.into_iter()
        .map(|row| {
            Ok(TextHitRow {
                candidate: CandidateRow {
                    id: row.try_get("id")?,
                    universe_id: row.try_get("universe_id")?,
                    parent_id: row.try_get("parent_id")?,
                    kind: row.try_get("kind")?,
                    title: row.try_get("title")?,
                    slug: row.try_get("slug")?,
                    summary: row.try_get("summary")?,
                    audience_kind: row.try_get("audience_kind")?,
                    audience_players: row.try_get("audience_players")?,
                    deleted_at: row.try_get("deleted_at")?,
                    image_asset_id: None,
                    image_alt: None,
                    universe_audience_kind: row.try_get("universe_audience_kind")?,
                    universe_audience_players: row.try_get("universe_audience_players")?,
                    slot_audience_kind: None,
                    slot_audience_players: None,
                },
                snippet: row.try_get("snippet")?,
            })
        })
        .collect()
}

// ---- the queue ---------------------------------------------------------------------------------

// `queued_at` is the time of the event that queued the page, and the job stamps what changed with
// it (ADR-123): pages one event queues share one time, however the job splits them into steps. A
// page queued again before the job reached it keeps the later event's time.

/// Queues pages (by id) for the background job, as of the event at `now`.
pub async fn enqueue_pages(conn: &mut SqliteConnection, pages: &[Uuid], now: i64) -> Result<(), sqlx::Error> {
    if pages.is_empty() {
        return Ok(());
    }
    let ids = id_list(pages);
    sqlx::query!(
        r#"INSERT INTO derive_queue (page_seq, queued_at)
           SELECT seq, ?2 FROM pages WHERE id IN (SELECT unhex(value) FROM json_each(?1))
           ON CONFLICT (page_seq) DO UPDATE SET queued_at = max(queued_at, excluded.queued_at)"#,
        ids,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Queues every page (a player joined or came back, or a reindex), as of the event at `now`.
pub async fn enqueue_all(conn: &mut SqliteConnection, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"INSERT INTO derive_queue (page_seq, queued_at) SELECT seq, ? FROM pages WHERE true
           ON CONFLICT (page_seq) DO UPDATE SET queued_at = max(queued_at, excluded.queued_at)"#,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Queues the pages of a universe, the pages related to them or mentioning them, and the pages
/// (anywhere) whose sheets name its maps: what a viewer sees of each may change when the
/// universe's audience does.
pub async fn enqueue_universe(
    conn: &mut SqliteConnection,
    universe: Uuid,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"INSERT INTO derive_queue (page_seq, queued_at)
           SELECT seq, ?2 FROM pages
           WHERE universe_id = ?1
              OR id IN (SELECT r.target_page_id FROM relations r JOIN pages s ON s.id = r.source_page_id
                        WHERE s.universe_id = ?1)
              OR id IN (SELECT r.source_page_id FROM relations r JOIN pages t ON t.id = r.target_page_id
                        WHERE t.universe_id = ?1)
              OR id IN (SELECT f.source_page_id FROM page_refs f JOIN pages t ON t.id = f.target_page_id
                        WHERE t.universe_id = ?1)
              OR id IN (SELECT f.page_id FROM page_map_refs f JOIN maps m ON m.id = f.map_id
                        WHERE m.universe_id = ?1)
           ON CONFLICT (page_seq) DO UPDATE SET queued_at = max(queued_at, excluded.queued_at)"#,
        universe,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// A queued page: its seq, id, and the time of the event that queued it.
pub struct QueuedPage {
    pub seq: i64,
    pub id: Uuid,
    pub queued_at: i64,
}

/// The oldest queued pages, at most `limit`.
pub async fn queued(conn: &mut SqliteConnection, limit: i64) -> Result<Vec<QueuedPage>, sqlx::Error> {
    sqlx::query_as!(
        QueuedPage,
        r#"SELECT q.page_seq AS seq, p.id AS "id: Uuid", q.queued_at
           FROM derive_queue q JOIN pages p ON p.seq = q.page_seq
           ORDER BY q.queued_at, q.page_seq LIMIT ?"#,
        limit
    )
    .fetch_all(conn)
    .await
}

pub async fn dequeue(conn: &mut SqliteConnection, seq: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(r#"DELETE FROM derive_queue WHERE page_seq = ?"#, seq)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn queue_is_empty(exec: impl SqliteExecutor<'_>) -> Result<bool, sqlx::Error> {
    let queued = sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM derive_queue) AS "queued!: bool""#)
        .fetch_one(exec)
        .await?;
    Ok(!queued)
}

// ---- lookups for the derive service ------------------------------------------------------------

pub async fn page_seq(exec: impl SqliteExecutor<'_>, page: Uuid) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT seq FROM pages WHERE id = ?"#, page)
        .fetch_optional(exec)
        .await
}

/// Every active player account.
pub async fn active_players(exec: impl SqliteExecutor<'_>) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT id AS "id: Uuid" FROM users WHERE role = 'player' AND active = 1 ORDER BY id"#
    )
    .fetch_all(exec)
    .await
}

/// The pages at the other end of a page's relations.
pub async fn related_pages(exec: impl SqliteExecutor<'_>, page: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT target_page_id AS "id: Uuid" FROM relations WHERE source_page_id = ?1
           UNION SELECT source_page_id FROM relations WHERE target_page_id = ?1"#,
        page
    )
    .fetch_all(exec)
    .await
}

/// The pages mentioning a page.
pub async fn mentioning_pages(exec: impl SqliteExecutor<'_>, page: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT source_page_id AS "id: Uuid" FROM page_refs WHERE target_page_id = ?"#,
        page
    )
    .fetch_all(exec)
    .await
}

/// The pages carrying a tag.
pub async fn tagged_pages(exec: impl SqliteExecutor<'_>, tag: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT page_id AS "id: Uuid" FROM page_tags WHERE tag_id = ?"#,
        tag
    )
    .fetch_all(exec)
    .await
}

/// Pages outside a universe related to pages in it (their relation panels depend on it).
pub async fn related_outside(
    exec: impl SqliteExecutor<'_>,
    universe: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT o.id AS "id: Uuid" FROM relations r
             JOIN pages s ON s.id = r.source_page_id JOIN pages o ON o.id = r.target_page_id
           WHERE s.universe_id = ?1 AND o.universe_id <> ?1
           UNION
           SELECT o.id FROM relations r
             JOIN pages t ON t.id = r.target_page_id JOIN pages o ON o.id = r.source_page_id
           WHERE t.universe_id = ?1 AND o.universe_id <> ?1"#,
        universe
    )
    .fetch_all(exec)
    .await
}

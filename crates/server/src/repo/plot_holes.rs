//! The Plothole finder's checks and what they found (ADR-162). DM only: every DM sees every check,
//! and nothing here is ever read for a player.

use loreforge_domain::plot_holes::{
    CheckReason, CheckRecord, CheckStatus, FindingKey, FindingRecord, PlotHoleKind, PlotHoleScope,
    read_pages_json,
};
use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use crate::http::ApiError;

/// A check as stored, with its universe's name, its starter's name and its counts.
#[derive(Debug)]
pub struct CheckRow {
    pub id: Uuid,
    pub universe_id: Uuid,
    pub universe_name: String,
    pub started_by: Option<String>,
    pub scope: String,
    pub since: Option<i64>,
    pub status: String,
    pub reason: Option<String>,
    pub pages_total: i64,
    pub pages_done: i64,
    pub pages_failed: i64,
    pub pages_left_out: i64,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub found: i64,
    pub open: i64,
}

fn count(value: i64) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(u32::MAX)
}

impl CheckRow {
    /// The row as a record. `running` says whether this server runs the check now: a row still
    /// marked running that it doesn't is one a stopped server left, and reads as interrupted.
    pub fn record(self, running: bool) -> Result<CheckRecord, ApiError> {
        let mut status = CheckStatus::parse(&self.status)
            .ok_or_else(|| ApiError::internal("plot hole check with an unknown status"))?;
        if status == CheckStatus::Running && !running {
            status = CheckStatus::Interrupted;
        }
        let reason = match self.reason.as_deref() {
            None => None,
            Some(stored) => Some(
                CheckReason::parse(stored)
                    .ok_or_else(|| ApiError::internal("plot hole check with an unknown reason"))?,
            ),
        };
        Ok(CheckRecord {
            id: self.id,
            universe_id: self.universe_id,
            universe_name: self.universe_name,
            started_by: self.started_by,
            scope: PlotHoleScope::parse(&self.scope)
                .ok_or_else(|| ApiError::internal("plot hole check with an unknown scope"))?,
            since: self.since,
            status,
            reason,
            pages_total: count(self.pages_total),
            pages_done: count(self.pages_done),
            pages_failed: count(self.pages_failed),
            pages_left_out: count(self.pages_left_out),
            started_at: self.started_at,
            finished_at: self.finished_at,
            found: count(self.found),
            open: count(self.open),
        })
    }
}

/// A finding as stored.
#[derive(Debug)]
pub struct FindingRow {
    pub id: Uuid,
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub pages: String,
    pub dismissed_at: Option<i64>,
}

impl FindingRow {
    pub fn record(self) -> Result<FindingRecord, ApiError> {
        Ok(FindingRecord {
            id: self.id,
            kind: PlotHoleKind::parse(&self.kind)
                .ok_or_else(|| ApiError::internal("plot hole with an unknown kind"))?,
            title: self.title,
            detail: self.detail,
            pages: read_pages_json(&self.pages),
            dismissed: self.dismissed_at.is_some(),
        })
    }
}

/// The latest checks, newest first.
pub async fn list_checks(exec: impl SqliteExecutor<'_>, limit: i64) -> Result<Vec<CheckRow>, sqlx::Error> {
    sqlx::query_as!(
        CheckRow,
        r#"SELECT c.id AS "id: Uuid", c.universe_id AS "universe_id: Uuid", u.name AS universe_name,
                  us.display_name AS "started_by?", c.scope, c.since, c.status, c.reason,
                  c.pages_total, c.pages_done, c.pages_failed, c.pages_left_out, c.started_at,
                  c.finished_at,
                  (SELECT count(*) FROM plot_hole_findings f WHERE f.check_id = c.id) AS "found!: i64",
                  (SELECT count(*) FROM plot_hole_findings f
                    WHERE f.check_id = c.id AND f.dismissed_at IS NULL) AS "open!: i64"
           FROM plot_hole_checks c
           JOIN universes u ON u.id = c.universe_id
           LEFT JOIN users us ON us.id = c.started_by
           ORDER BY c.started_at DESC, c.id DESC
           LIMIT ?"#,
        limit
    )
    .fetch_all(exec)
    .await
}

/// One check.
pub async fn find_check(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<CheckRow>, sqlx::Error> {
    sqlx::query_as!(
        CheckRow,
        r#"SELECT c.id AS "id: Uuid", c.universe_id AS "universe_id: Uuid", u.name AS universe_name,
                  us.display_name AS "started_by?", c.scope, c.since, c.status, c.reason,
                  c.pages_total, c.pages_done, c.pages_failed, c.pages_left_out, c.started_at,
                  c.finished_at,
                  (SELECT count(*) FROM plot_hole_findings f WHERE f.check_id = c.id) AS "found!: i64",
                  (SELECT count(*) FROM plot_hole_findings f
                    WHERE f.check_id = c.id AND f.dismissed_at IS NULL) AS "open!: i64"
           FROM plot_hole_checks c
           JOIN universes u ON u.id = c.universe_id
           LEFT JOIN users us ON us.id = c.started_by
           WHERE c.id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

/// A check's findings, in the order they were found.
pub async fn list_findings(
    exec: impl SqliteExecutor<'_>,
    check: Uuid,
) -> Result<Vec<FindingRow>, sqlx::Error> {
    sqlx::query_as!(
        FindingRow,
        r#"SELECT id AS "id: Uuid", kind, title, detail, pages, dismissed_at
           FROM plot_hole_findings WHERE check_id = ? ORDER BY seq"#,
        check
    )
    .fetch_all(exec)
    .await
}

/// When the universe's last check that read every page it meant to started: the pages changed
/// after it are the ones a `changed` check reads.
pub async fn last_done(exec: impl SqliteExecutor<'_>, universe: Uuid) -> Result<Option<i64>, sqlx::Error> {
    let found: Option<Option<i64>> = sqlx::query_scalar!(
        r#"SELECT max(started_at) AS "started_at?: i64" FROM plot_hole_checks
           WHERE universe_id = ? AND status = 'done'"#,
        universe
    )
    .fetch_optional(exec)
    .await?;
    Ok(found.flatten())
}

/// The universe's pages (not in the trash) changed after `since`, or all of them, most recently
/// changed first.
pub async fn changed_pages(
    exec: impl SqliteExecutor<'_>,
    universe: Uuid,
    since: Option<i64>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT id AS "id: Uuid" FROM pages
           WHERE universe_id = ?1 AND deleted_at IS NULL AND (?2 IS NULL OR updated_at > ?2)
           ORDER BY updated_at DESC, id"#,
        universe,
        since
    )
    .fetch_all(exec)
    .await
}

/// The pages connected to `page` in its universe, closest first: the pages it mentions, then its
/// relations either way, then the pages that mention it, then its parent. Pages in the trash are
/// left out.
pub async fn neighbors(
    exec: impl SqliteExecutor<'_>,
    page: Uuid,
    universe: Uuid,
    limit: i64,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT n.id AS "id!: Uuid"
           FROM (
               SELECT target_page_id AS id, 0 AS rank FROM page_refs WHERE source_page_id = ?1
               UNION ALL SELECT target_page_id, 1 FROM relations WHERE source_page_id = ?1
               UNION ALL SELECT source_page_id, 1 FROM relations WHERE target_page_id = ?1
               UNION ALL SELECT source_page_id, 2 FROM page_refs WHERE target_page_id = ?1
               UNION ALL SELECT parent_id, 3 FROM pages WHERE id = ?1 AND parent_id IS NOT NULL
           ) n
           JOIN pages p ON p.id = n.id
           WHERE p.deleted_at IS NULL AND p.universe_id = ?2 AND p.id <> ?1
           GROUP BY n.id
           ORDER BY min(n.rank), max(p.updated_at) DESC, n.id
           LIMIT ?3"#,
        page,
        universe,
        limit
    )
    .fetch_all(exec)
    .await
}

/// What a new check stores when it starts.
pub struct NewCheck {
    pub id: Uuid,
    pub universe: Uuid,
    pub started_by: Uuid,
    pub scope: PlotHoleScope,
    pub since: Option<i64>,
    pub pages_total: u32,
    pub pages_left_out: u32,
    pub now: i64,
}

/// Stores a new running check. Rows still marked running are ones a stopped server left (only one
/// check runs at a time, and the caller holds the slot): they are closed as interrupted.
pub async fn insert_check(conn: &mut SqliteConnection, check: &NewCheck) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE plot_hole_checks SET status = 'interrupted', finished_at = ?1
           WHERE status = 'running'"#,
        check.now
    )
    .execute(&mut *conn)
    .await?;
    let scope = check.scope.as_str();
    let total = i64::from(check.pages_total);
    let left_out = i64::from(check.pages_left_out);
    sqlx::query!(
        r#"INSERT INTO plot_hole_checks
               (id, universe_id, started_by, scope, since, status, pages_total, pages_left_out, started_at)
           VALUES (?, ?, ?, ?, ?, 'running', ?, ?, ?)"#,
        check.id,
        check.universe,
        check.started_by,
        scope,
        check.since,
        total,
        left_out,
        check.now
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Deletes the oldest finished checks beyond `keep`, with their findings.
pub async fn prune_checks(conn: &mut SqliteConnection, keep: i64) -> Result<u64, sqlx::Error> {
    let result = sqlx::query!(
        r#"DELETE FROM plot_hole_checks
           WHERE status <> 'running' AND id NOT IN (
               SELECT id FROM plot_hole_checks ORDER BY started_at DESC, id DESC LIMIT ?
           )"#,
        keep
    )
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected())
}

/// Records how far a running check got.
pub async fn set_progress(
    conn: &mut SqliteConnection,
    id: Uuid,
    done: u32,
    failed: u32,
) -> Result<(), sqlx::Error> {
    let done = i64::from(done);
    let failed = i64::from(failed);
    sqlx::query!(
        r#"UPDATE plot_hole_checks SET pages_done = ?, pages_failed = ? WHERE id = ? AND status = 'running'"#,
        done,
        failed,
        id
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Ends a running check. A check that is no longer running (deleted, or closed by another server
/// start) is left as it is.
pub async fn finish(
    conn: &mut SqliteConnection,
    id: Uuid,
    status: CheckStatus,
    reason: Option<CheckReason>,
    now: i64,
) -> Result<(), sqlx::Error> {
    let status = status.as_str();
    let reason = reason.map(CheckReason::as_str);
    sqlx::query!(
        r#"UPDATE plot_hole_checks SET status = ?, reason = ?, finished_at = ?
           WHERE id = ? AND status = 'running'"#,
        status,
        reason,
        now,
        id
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// What one finding stores.
pub struct NewFindingRow<'a> {
    pub id: Uuid,
    pub check: Uuid,
    pub seq: i64,
    pub kind: PlotHoleKind,
    pub title: &'a str,
    pub detail: &'a str,
    pub pages: &'a str,
}

/// Stores a finding of a check that is still running; `false` when the check is gone or over.
pub async fn insert_finding(
    conn: &mut SqliteConnection,
    finding: &NewFindingRow<'_>,
) -> Result<bool, sqlx::Error> {
    let kind = finding.kind.as_str();
    let result = sqlx::query!(
        r#"INSERT INTO plot_hole_findings (id, check_id, seq, kind, title, detail, pages)
           SELECT ?, id, ?, ?, ?, ?, ? FROM plot_hole_checks WHERE id = ? AND status = 'running'"#,
        finding.id,
        finding.seq,
        kind,
        finding.title,
        finding.detail,
        finding.pages,
        finding.check
    )
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// The plot holes a DM dismissed in the universe's earlier checks: a check doesn't report them
/// again.
pub async fn dismissed_keys(
    exec: impl SqliteExecutor<'_>,
    universe: Uuid,
) -> Result<Vec<FindingKey>, ApiError> {
    let rows = sqlx::query!(
        r#"SELECT f.kind, f.title, f.pages
           FROM plot_hole_findings f JOIN plot_hole_checks c ON c.id = f.check_id
           WHERE c.universe_id = ? AND f.dismissed_at IS NOT NULL"#,
        universe
    )
    .fetch_all(exec)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let kind = PlotHoleKind::parse(&row.kind)?;
            let pages = read_pages_json(&row.pages).into_iter().map(|page| page.id);
            Some(FindingKey::new(kind, &row.title, pages))
        })
        .collect())
}

/// Dismisses a finding, or brings it back. `None` when there is no such finding.
pub async fn set_dismissed(
    conn: &mut SqliteConnection,
    id: Uuid,
    dismissed: bool,
    now: i64,
) -> Result<Option<FindingRow>, sqlx::Error> {
    let at = dismissed.then_some(now);
    sqlx::query!(
        r#"UPDATE plot_hole_findings
           SET dismissed_at = CASE WHEN ?1 IS NULL THEN NULL ELSE coalesce(dismissed_at, ?1) END
           WHERE id = ?2"#,
        at,
        id
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query_as!(
        FindingRow,
        r#"SELECT id AS "id: Uuid", kind, title, detail, pages, dismissed_at
           FROM plot_hole_findings WHERE id = ?"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await
}

/// Deletes a check with its findings; `false` when there is no such check. The caller refuses a
/// check that is running first.
pub async fn delete_check(conn: &mut SqliteConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(r#"DELETE FROM plot_hole_checks WHERE id = ?"#, id)
        .execute(&mut *conn)
        .await?;
    Ok(result.rows_affected() == 1)
}

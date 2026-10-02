//! Relation storage (SPEC §5.3). Reads return rows with both endpoint pages, their universes'
//! audiences and each end's gate; the domain decides visibility from those (one rule for every
//! list, ADR-016, checked against an independent oracle in `tests/predicates.rs`). Relations of a
//! page are few, so no SQL pre-filter is needed.

use loreforge_domain::dates::InWorldDate;
use loreforge_domain::pages::{PageKind, PageNode};
use loreforge_domain::relations::{
    RelationCandidate, RelationContent, RelationEnd, RelationKind, RelationNotes, RelationRecord,
};
use loreforge_domain::sheets::RelationGate;
use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use super::audience;
use super::pages::id_list;
use crate::clock::datetime;
use crate::http::ApiError;

/// A relation with both ends.
#[derive(Debug)]
pub struct RelationRow {
    pub id: Uuid,
    pub source_page_id: Uuid,
    pub target_page_id: Uuid,
    pub kind: String,
    pub custom_label: Option<String>,
    pub custom_inverse: Option<String>,
    pub descriptor: Option<String>,
    pub attitude_forward: Option<i64>,
    pub attitude_backward: Option<i64>,
    pub since: Option<String>,
    pub until: Option<String>,
    pub notes: String,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub version: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub s_parent_id: Option<Uuid>,
    pub s_kind: String,
    pub s_title: String,
    pub s_slug: String,
    pub s_audience_kind: String,
    pub s_audience_players: Option<String>,
    pub s_deleted_at: Option<i64>,
    pub su_audience_kind: String,
    pub su_audience_players: Option<String>,
    pub sg_audience_kind: Option<String>,
    pub sg_audience_players: Option<String>,
    pub t_parent_id: Option<Uuid>,
    pub t_kind: String,
    pub t_title: String,
    pub t_slug: String,
    pub t_audience_kind: String,
    pub t_audience_players: Option<String>,
    pub t_deleted_at: Option<i64>,
    pub tu_audience_kind: String,
    pub tu_audience_players: Option<String>,
    pub tg_audience_kind: Option<String>,
    pub tg_audience_players: Option<String>,
}

fn page_kind(value: &str) -> Result<PageKind, ApiError> {
    PageKind::parse(value).ok_or_else(|| ApiError::internal(format!("unknown page kind {value:?}")))
}

fn relation_kind(value: &str) -> Result<RelationKind, ApiError> {
    RelationKind::parse(value).ok_or_else(|| ApiError::internal(format!("unknown relation kind {value:?}")))
}

fn date(value: Option<&str>) -> Result<Option<InWorldDate>, ApiError> {
    value
        .map(serde_json::from_str)
        .transpose()
        .map_err(ApiError::internal)
}

fn attitude(value: Option<i64>) -> Result<Option<i8>, ApiError> {
    value.map(i8::try_from).transpose().map_err(ApiError::internal)
}

impl RelationRow {
    pub fn into_candidate(self) -> Result<RelationCandidate, ApiError> {
        let notes: RelationNotes = serde_json::from_str(&self.notes).map_err(ApiError::internal)?;
        let record = RelationRecord {
            id: self.id,
            source: self.source_page_id,
            target: self.target_page_id,
            kind: relation_kind(&self.kind)?,
            content: RelationContent {
                custom_label: self.custom_label,
                custom_inverse: self.custom_inverse,
                descriptor: self.descriptor,
                attitude_forward: attitude(self.attitude_forward)?,
                attitude_backward: attitude(self.attitude_backward)?,
                since: date(self.since.as_deref())?,
                until: date(self.until.as_deref())?,
                notes,
            },
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
            version: self.version,
            created_at: datetime(self.created_at),
            updated_at: datetime(self.updated_at),
        };
        let source = RelationEnd {
            node: PageNode {
                id: self.source_page_id,
                parent_id: self.s_parent_id,
                kind: page_kind(&self.s_kind)?,
                title: self.s_title,
                slug: self.s_slug,
                audience: audience::load(&self.s_audience_kind, self.s_audience_players.as_deref())?,
                deleted: self.s_deleted_at.is_some(),
            },
            universe_audience: audience::load(&self.su_audience_kind, self.su_audience_players.as_deref())?,
            gate: audience::load_optional(
                self.sg_audience_kind.as_deref(),
                self.sg_audience_players.as_deref(),
            )?,
        };
        let target = RelationEnd {
            node: PageNode {
                id: self.target_page_id,
                parent_id: self.t_parent_id,
                kind: page_kind(&self.t_kind)?,
                title: self.t_title,
                slug: self.t_slug,
                audience: audience::load(&self.t_audience_kind, self.t_audience_players.as_deref())?,
                deleted: self.t_deleted_at.is_some(),
            },
            universe_audience: audience::load(&self.tu_audience_kind, self.tu_audience_players.as_deref())?,
            gate: audience::load_optional(
                self.tg_audience_kind.as_deref(),
                self.tg_audience_players.as_deref(),
            )?,
        };
        Ok(RelationCandidate {
            record,
            source,
            target,
        })
    }
}

/// Every relation with `page` at either end, trashed ends included (the domain hides those).
pub async fn touching(exec: impl SqliteExecutor<'_>, page: Uuid) -> Result<Vec<RelationRow>, sqlx::Error> {
    sqlx::query_as!(
        RelationRow,
        r#"SELECT r.id AS "id: Uuid", r.source_page_id AS "source_page_id: Uuid",
                  r.target_page_id AS "target_page_id: Uuid", r.kind, r.custom_label, r.custom_inverse,
                  r.descriptor, r.attitude_forward, r.attitude_backward, r.since, r.until, r.notes,
                  r.audience_kind, r.audience_players, r.version, r.created_at, r.updated_at,
                  s.parent_id AS "s_parent_id?: Uuid", s.kind AS s_kind, s.title AS s_title, s.slug AS s_slug,
                  s.audience_kind AS s_audience_kind, s.audience_players AS s_audience_players,
                  s.deleted_at AS s_deleted_at,
                  su.audience_kind AS su_audience_kind, su.audience_players AS su_audience_players,
                  sg.audience_kind AS "sg_audience_kind?", sg.audience_players AS "sg_audience_players?",
                  t.parent_id AS "t_parent_id?: Uuid", t.kind AS t_kind, t.title AS t_title, t.slug AS t_slug,
                  t.audience_kind AS t_audience_kind, t.audience_players AS t_audience_players,
                  t.deleted_at AS t_deleted_at,
                  tu.audience_kind AS tu_audience_kind, tu.audience_players AS tu_audience_players,
                  tg.audience_kind AS "tg_audience_kind?", tg.audience_players AS "tg_audience_players?"
           FROM relations r
           JOIN pages s ON s.id = r.source_page_id
           JOIN universes su ON su.id = s.universe_id
           JOIN pages t ON t.id = r.target_page_id
           JOIN universes tu ON tu.id = t.universe_id
           LEFT JOIN relation_gates sg ON sg.page_id = r.source_page_id AND sg.kind = r.kind AND sg.side = 'source'
           LEFT JOIN relation_gates tg ON tg.page_id = r.target_page_id AND tg.kind = r.kind AND tg.side = 'target'
           WHERE r.source_page_id = ?1 OR r.target_page_id = ?1
           ORDER BY r.id"#,
        page
    )
    .fetch_all(exec)
    .await
}

/// Relations of some kinds pointing at any of `targets` (e.g. characters living in a region or
/// anywhere below it).
pub async fn pointing_at(
    exec: impl SqliteExecutor<'_>,
    targets: &[Uuid],
    kinds: &[RelationKind],
) -> Result<Vec<RelationRow>, sqlx::Error> {
    if targets.is_empty() || kinds.is_empty() {
        return Ok(Vec::new());
    }
    let targets = id_list(targets);
    let kinds: Vec<&str> = kinds.iter().map(|kind| kind.key()).collect();
    let kinds = serde_json::to_string(&kinds).expect("a list of strings serializes");
    sqlx::query_as!(
        RelationRow,
        r#"SELECT r.id AS "id: Uuid", r.source_page_id AS "source_page_id: Uuid",
                  r.target_page_id AS "target_page_id: Uuid", r.kind, r.custom_label, r.custom_inverse,
                  r.descriptor, r.attitude_forward, r.attitude_backward, r.since, r.until, r.notes,
                  r.audience_kind, r.audience_players, r.version, r.created_at, r.updated_at,
                  s.parent_id AS "s_parent_id?: Uuid", s.kind AS s_kind, s.title AS s_title, s.slug AS s_slug,
                  s.audience_kind AS s_audience_kind, s.audience_players AS s_audience_players,
                  s.deleted_at AS s_deleted_at,
                  su.audience_kind AS su_audience_kind, su.audience_players AS su_audience_players,
                  sg.audience_kind AS "sg_audience_kind?", sg.audience_players AS "sg_audience_players?",
                  t.parent_id AS "t_parent_id?: Uuid", t.kind AS t_kind, t.title AS t_title, t.slug AS t_slug,
                  t.audience_kind AS t_audience_kind, t.audience_players AS t_audience_players,
                  t.deleted_at AS t_deleted_at,
                  tu.audience_kind AS tu_audience_kind, tu.audience_players AS tu_audience_players,
                  tg.audience_kind AS "tg_audience_kind?", tg.audience_players AS "tg_audience_players?"
           FROM relations r
           JOIN pages s ON s.id = r.source_page_id
           JOIN universes su ON su.id = s.universe_id
           JOIN pages t ON t.id = r.target_page_id
           JOIN universes tu ON tu.id = t.universe_id
           LEFT JOIN relation_gates sg ON sg.page_id = r.source_page_id AND sg.kind = r.kind AND sg.side = 'source'
           LEFT JOIN relation_gates tg ON tg.page_id = r.target_page_id AND tg.kind = r.kind AND tg.side = 'target'
           WHERE r.target_page_id IN (SELECT unhex(value) FROM json_each(?1))
             AND r.kind IN (SELECT value FROM json_each(?2))
           ORDER BY r.id"#,
        targets,
        kinds
    )
    .fetch_all(exec)
    .await
}

/// One relation with both ends (DM writes).
pub async fn find(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<RelationRow>, sqlx::Error> {
    sqlx::query_as!(
        RelationRow,
        r#"SELECT r.id AS "id: Uuid", r.source_page_id AS "source_page_id: Uuid",
                  r.target_page_id AS "target_page_id: Uuid", r.kind, r.custom_label, r.custom_inverse,
                  r.descriptor, r.attitude_forward, r.attitude_backward, r.since, r.until, r.notes,
                  r.audience_kind, r.audience_players, r.version, r.created_at, r.updated_at,
                  s.parent_id AS "s_parent_id?: Uuid", s.kind AS s_kind, s.title AS s_title, s.slug AS s_slug,
                  s.audience_kind AS s_audience_kind, s.audience_players AS s_audience_players,
                  s.deleted_at AS s_deleted_at,
                  su.audience_kind AS su_audience_kind, su.audience_players AS su_audience_players,
                  sg.audience_kind AS "sg_audience_kind?", sg.audience_players AS "sg_audience_players?",
                  t.parent_id AS "t_parent_id?: Uuid", t.kind AS t_kind, t.title AS t_title, t.slug AS t_slug,
                  t.audience_kind AS t_audience_kind, t.audience_players AS t_audience_players,
                  t.deleted_at AS t_deleted_at,
                  tu.audience_kind AS tu_audience_kind, tu.audience_players AS tu_audience_players,
                  tg.audience_kind AS "tg_audience_kind?", tg.audience_players AS "tg_audience_players?"
           FROM relations r
           JOIN pages s ON s.id = r.source_page_id
           JOIN universes su ON su.id = s.universe_id
           JOIN pages t ON t.id = r.target_page_id
           JOIN universes tu ON tu.id = t.universe_id
           LEFT JOIN relation_gates sg ON sg.page_id = r.source_page_id AND sg.kind = r.kind AND sg.side = 'source'
           LEFT JOIN relation_gates tg ON tg.page_id = r.target_page_id AND tg.kind = r.kind AND tg.side = 'target'
           WHERE r.id = ?1"#,
        id
    )
    .fetch_optional(exec)
    .await
}

/// Everything a relation write stores.
pub struct RelationWrite<'a> {
    pub id: Uuid,
    pub source: Uuid,
    pub target: Uuid,
    pub kind: RelationKind,
    pub content: &'a RelationContent,
    pub audience: &'a loreforge_domain::audience::Audience,
    pub version: i64,
    pub by: Uuid,
    pub now: i64,
}

struct StoredContent {
    since: Option<String>,
    until: Option<String>,
    notes: String,
}

fn store_content(content: &RelationContent) -> Result<StoredContent, ApiError> {
    let json = |date: &Option<InWorldDate>| date.as_ref().map(serde_json::to_string).transpose();
    Ok(StoredContent {
        since: json(&content.since).map_err(ApiError::internal)?,
        until: json(&content.until).map_err(ApiError::internal)?,
        notes: serde_json::to_string(&content.notes).map_err(ApiError::internal)?,
    })
}

pub async fn insert(conn: &mut SqliteConnection, relation: &RelationWrite<'_>) -> Result<(), ApiError> {
    let stored = audience::store(relation.audience);
    let content = store_content(relation.content)?;
    let kind = relation.kind.key();
    let forward = relation.content.attitude_forward.map(i64::from);
    let backward = relation.content.attitude_backward.map(i64::from);
    sqlx::query!(
        r#"INSERT INTO relations (id, source_page_id, target_page_id, kind, custom_label, custom_inverse,
                                  descriptor, attitude_forward, attitude_backward, since, until, notes,
                                  audience_kind, audience_players, version, created_at, created_by,
                                  updated_at, updated_by)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
        relation.id,
        relation.source,
        relation.target,
        kind,
        relation.content.custom_label,
        relation.content.custom_inverse,
        relation.content.descriptor,
        forward,
        backward,
        content.since,
        content.until,
        content.notes,
        stored.kind,
        stored.players,
        relation.version,
        relation.now,
        relation.by,
        relation.now,
        relation.by
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Writes a changed relation; `expected` is the version the change was based on. Returns false
/// when the stored version moved on, in which case nothing was written.
pub async fn update(
    conn: &mut SqliteConnection,
    relation: &RelationWrite<'_>,
    expected: i64,
) -> Result<bool, ApiError> {
    let stored = audience::store(relation.audience);
    let content = store_content(relation.content)?;
    let kind = relation.kind.key();
    let forward = relation.content.attitude_forward.map(i64::from);
    let backward = relation.content.attitude_backward.map(i64::from);
    let result = sqlx::query!(
        r#"UPDATE relations
           SET source_page_id = ?, target_page_id = ?, kind = ?,
               custom_label = ?, custom_inverse = ?, descriptor = ?, attitude_forward = ?, attitude_backward = ?,
               since = ?, until = ?, notes = ?, audience_kind = ?, audience_players = ?, version = ?,
               updated_at = ?, updated_by = ?
           WHERE id = ? AND version = ?"#,
        relation.source,
        relation.target,
        kind,
        relation.content.custom_label,
        relation.content.custom_inverse,
        relation.content.descriptor,
        forward,
        backward,
        content.since,
        content.until,
        content.notes,
        stored.kind,
        stored.players,
        relation.version,
        relation.now,
        relation.by,
        relation.id,
        expected
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn delete(conn: &mut SqliteConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(r#"DELETE FROM relations WHERE id = ?"#, id)
        .execute(conn)
        .await?;
    Ok(result.rows_affected() == 1)
}

/// How many relations of `kind` have `page` at the given end, counting only relations whose ends
/// are both out of the trash (SPEC §5.3 cardinality).
pub async fn count_at(
    conn: &mut SqliteConnection,
    page: Uuid,
    kind: RelationKind,
    as_source: bool,
) -> Result<i64, sqlx::Error> {
    let kind = kind.key();
    sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!: i64"
           FROM relations r
           JOIN pages s ON s.id = r.source_page_id
           JOIN pages t ON t.id = r.target_page_id
           WHERE r.kind = ?2 AND s.deleted_at IS NULL AND t.deleted_at IS NULL
             AND ((?3 AND r.source_page_id = ?1) OR (NOT ?3 AND r.target_page_id = ?1))"#,
        page,
        kind,
        as_source
    )
    .fetch_one(conn)
    .await
}

/// Relations of `kind` between these two pages, in either direction: each one's id, with its
/// source and target.
pub async fn between(
    conn: &mut SqliteConnection,
    kind: RelationKind,
    a: Uuid,
    b: Uuid,
) -> Result<Vec<(Uuid, (Uuid, Uuid))>, sqlx::Error> {
    let kind = kind.key();
    let rows = sqlx::query!(
        r#"SELECT id AS "id: Uuid", source_page_id AS "source: Uuid", target_page_id AS "target: Uuid"
           FROM relations
           WHERE kind = ?1 AND ((source_page_id = ?2 AND target_page_id = ?3)
                             OR (source_page_id = ?3 AND target_page_id = ?2))"#,
        kind,
        a,
        b
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.id, (row.source, row.target)))
        .collect())
}

/// Replaces a page's relation gates (ADR-023), inside the page's write transaction.
pub async fn replace_gates(
    conn: &mut SqliteConnection,
    page: Uuid,
    gates: &[RelationGate],
) -> Result<(), sqlx::Error> {
    sqlx::query!(r#"DELETE FROM relation_gates WHERE page_id = ?"#, page)
        .execute(&mut *conn)
        .await?;
    for gate in gates {
        let stored = audience::store(&gate.audience);
        let kind = gate.kind.key();
        let side = gate.side.as_str();
        sqlx::query!(
            r#"INSERT INTO relation_gates (page_id, kind, side, audience_kind, audience_players)
               VALUES (?, ?, ?, ?, ?)"#,
            page,
            kind,
            side,
            stored.kind,
            stored.players
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

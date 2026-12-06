"""SQLite system of record: entities, aliases and an FTS5 table for BM25 over them, the
passage corpus (passages + passages_fts, whose rows share their passage's rowid), and a
files table for incremental (sha256-keyed) ingest.

Faceted fields (kind, cr, type, size, spell_level, school, rarity) are columns so
they can be filtered in SQL (today's queries filter on kind, cr and type); the full
Entity is stored as JSON for reconstruction.
"""
from __future__ import annotations

import sqlite3
from pathlib import Path

from src.ingest.chunk import Passage
from src.ingest.entities import Entity
from src.ingest.textnorm import normalize_name

SCHEMA = """
CREATE TABLE IF NOT EXISTS files (
    path        TEXT PRIMARY KEY,
    sha256      TEXT NOT NULL,
    parser      TEXT,
    n_entities  INTEGER DEFAULT 0,
    ingested_at TEXT
);

CREATE TABLE IF NOT EXISTS entities (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    norm_name    TEXT NOT NULL,
    kind         TEXT NOT NULL,
    source_pdf   TEXT NOT NULL,
    first_page   INTEGER,
    cr           REAL,
    type         TEXT,
    size         TEXT,
    spell_level  INTEGER,
    school       TEXT,
    rarity       TEXT,
    provenance   TEXT,
    needs_review INTEGER DEFAULT 0,
    json         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_entities_normname ON entities(norm_name);
CREATE INDEX IF NOT EXISTS idx_entities_kind ON entities(kind);
CREATE INDEX IF NOT EXISTS idx_entities_cr ON entities(cr);
CREATE INDEX IF NOT EXISTS idx_entities_source ON entities(source_pdf);

CREATE TABLE IF NOT EXISTS aliases (
    norm_alias TEXT NOT NULL,
    alias      TEXT NOT NULL,
    entity_id  TEXT NOT NULL,
    source     TEXT,
    PRIMARY KEY (norm_alias, entity_id)
);
CREATE INDEX IF NOT EXISTS idx_aliases_norm ON aliases(norm_alias);

CREATE VIRTUAL TABLE IF NOT EXISTS entities_fts USING fts5(
    entity_id UNINDEXED, name, aliases, body_text, tokenize='unicode61'
);

CREATE TABLE IF NOT EXISTS passages (
    id         TEXT PRIMARY KEY,
    source_pdf TEXT NOT NULL,
    page       INTEGER,
    text       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_passages_source ON passages(source_pdf);

CREATE VIRTUAL TABLE IF NOT EXISTS passages_fts USING fts5(
    passage_id UNINDEXED, text, tokenize='unicode61'
);
"""


def connect(index_dir: Path) -> sqlite3.Connection:
    index_dir.mkdir(parents=True, exist_ok=True)
    # check_same_thread=False: the FastAPI app shares one read-mostly connection across
    # its threadpool. WAL + single-user makes concurrent reads safe.
    con = sqlite3.connect(index_dir / "rag.sqlite3", check_same_thread=False)
    con.row_factory = sqlite3.Row
    con.execute("PRAGMA journal_mode=WAL")
    con.execute("PRAGMA busy_timeout=30000")   # wait, don't hard-fail, if a writer holds the lock
    con.executescript(SCHEMA)
    # migration: files.duplicate_of (canonical path a suppressed variant points at). SCHEMA
    # uses CREATE IF NOT EXISTS, so add the column on existing DBs; ignore if already present.
    try:
        con.execute("ALTER TABLE files ADD COLUMN duplicate_of TEXT")
    except sqlite3.OperationalError:
        pass
    # migration: files.source_tier ("official" | "homebrew") from the _official/ folder
    # convention — captured now so official-vs-homebrew labeling drops in without a re-ingest.
    try:
        con.execute("ALTER TABLE files ADD COLUMN source_tier TEXT")
    except sqlite3.OperationalError:
        pass
    _migrate(con)
    return con


def _migrate(con: sqlite3.Connection) -> None:
    """Versioned, one-time data migrations (PRAGMA user_version). BEGIN IMMEDIATE + re-check,
    so two processes connecting at once don't both run a migration."""
    if con.execute("PRAGMA user_version").fetchone()[0] >= 1:
        return
    con.execute("BEGIN IMMEDIATE")
    if con.execute("PRAGMA user_version").fetchone()[0] < 1:
        # v1: passages_fts rows share their passage's rowid, so a file's FTS rows are deleted by
        # an indexed rowid lookup instead of a full scan per passage (passage_id is UNINDEXED).
        # Rebuild once for indexes built before that; drop+recreate beats a row-by-row delete.
        con.execute("DROP TABLE IF EXISTS passages_fts")
        con.execute("CREATE VIRTUAL TABLE passages_fts USING fts5("
                    "passage_id UNINDEXED, text, tokenize='unicode61')")
        con.execute("INSERT INTO passages_fts (rowid, passage_id, text) "
                    "SELECT rowid, id, text FROM passages")
        con.execute("PRAGMA user_version = 1")
    con.commit()


def clear_file(con: sqlite3.Connection, source_pdf: str) -> list[str]:
    """Remove all rows from a previously-ingested file (before re-ingest); return the entity
    ids so their vectors can go too."""
    ids = [r["id"] for r in con.execute(
        "SELECT id FROM entities WHERE source_pdf=?", (source_pdf,))]
    if ids:
        # one statement per table, not one per id: no index leads with entity_id (it is
        # UNINDEXED in the FTS table), so every statement is a full scan
        con.execute("DELETE FROM entities_fts WHERE entity_id IN "
                    "(SELECT id FROM entities WHERE source_pdf=?)", (source_pdf,))
        con.execute("DELETE FROM aliases WHERE entity_id IN "
                    "(SELECT id FROM entities WHERE source_pdf=?)", (source_pdf,))
    con.execute("DELETE FROM entities WHERE source_pdf=?", (source_pdf,))
    return ids


def fts_entity_ids(con: sqlite3.Connection, ids: list[str]) -> set[str]:
    """Which of `ids` have a row in entities_fts: one scan for a whole file's entities, so
    upsert_entity can skip its own scan for all the others."""
    found: set[str] = set()
    for k in range(0, len(ids), 500):                # bounded IN-lists
        part = ids[k:k + 500]
        marks = ",".join("?" * len(part))
        found.update(r[0] for r in con.execute(
            f"SELECT entity_id FROM entities_fts WHERE entity_id IN ({marks})", part))
    return found


def upsert_entity(con: sqlite3.Connection, ent: Entity, fts_stale: bool = True) -> None:
    """Write an entity's row and its FTS row, replacing those of the same id. Pass
    `fts_stale=False` only when entities_fts holds no row for this id (see fts_entity_ids):
    it skips the delete, which is a full scan of the FTS table (entity_id is UNINDEXED)."""
    norm = normalize_name(ent.name)
    con.execute(
        """INSERT OR REPLACE INTO entities
           (id,name,norm_name,kind,source_pdf,first_page,cr,type,size,spell_level,
            school,rarity,provenance,needs_review,json)
           VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)""",
        (ent.id, ent.name, norm, ent.kind, ent.source_pdf,
         ent.pages[0] if ent.pages else None, ent.cr, ent.type, ent.size,
         ent.spell_level, ent.school, ent.rarity, ent.provenance,
         int(ent.needs_review), ent.model_dump_json()),
    )
    if fts_stale:
        con.execute("DELETE FROM entities_fts WHERE entity_id=?", (ent.id,))
    con.execute(
        "INSERT INTO entities_fts (entity_id,name,aliases,body_text) VALUES (?,?,?,?)",
        (ent.id, ent.name, " ".join(ent.aliases), ent.body_text or ent.raw_span[:2000]),
    )


def insert_passages(con: sqlite3.Connection, passages: list[Passage]) -> None:
    """Insert one file's passages (its old ones were cleared first). Each FTS row takes its
    passage's rowid, so clear_file_passages can delete by rowid; a per-id delete would be a
    full scan of passages_fts (passage_id is UNINDEXED) for every passage."""
    con.executemany("INSERT INTO passages (id,source_pdf,page,text) VALUES (?,?,?,?)",
                    [(p.id, p.source_pdf, p.page, p.text) for p in passages])
    for src in {p.source_pdf for p in passages}:
        con.execute("INSERT INTO passages_fts (rowid, passage_id, text) "
                    "SELECT rowid, id, text FROM passages WHERE source_pdf=?", (src,))


def reset_entities(con: sqlite3.Connection) -> None:
    """Delete the entity layer (entities, aliases, their FTS) but keep passages and file
    records — for re-segmenting. FTS is dropped and recreated: a DELETE on FTS5 removes rows
    one by one."""
    con.execute("DELETE FROM entities")
    con.execute("DELETE FROM aliases")
    con.execute("DROP TABLE IF EXISTS entities_fts")
    con.executescript(SCHEMA)          # recreates the dropped FTS table (CREATE IF NOT EXISTS)


def reset_index(con: sqlite3.Connection) -> None:
    """Delete every derived index row (entities, aliases, FTS, passages, file records) for a
    clean-slate rebuild. The parse cache is on disk, not in this DB, and is untouched."""
    reset_entities(con)
    con.execute("DELETE FROM passages")
    con.execute("DELETE FROM files")
    con.execute("DROP TABLE IF EXISTS passages_fts")
    con.executescript(SCHEMA)


def clear_file_passages(con: sqlite3.Connection, source_pdf: str) -> list[str]:
    """Drop a file's passages (before re-ingest); return the ids so their vectors can go too."""
    ids = [r["id"] for r in con.execute(
        "SELECT id FROM passages WHERE source_pdf=?", (source_pdf,))]
    con.execute("DELETE FROM passages_fts WHERE rowid IN "
                "(SELECT rowid FROM passages WHERE source_pdf=?)", (source_pdf,))
    con.execute("DELETE FROM passages WHERE source_pdf=?", (source_pdf,))
    return ids


def get_passage(con: sqlite3.Connection, pid: str) -> Passage | None:
    r = con.execute("SELECT id,source_pdf,page,text FROM passages WHERE id=?", (pid,)).fetchone()
    return Passage(id=r["id"], source_pdf=r["source_pdf"], page=r["page"], text=r["text"]) \
        if r else None


def upsert_alias(con: sqlite3.Connection, alias: str, entity_id: str, source: str) -> None:
    con.execute(
        "INSERT OR REPLACE INTO aliases (norm_alias,alias,entity_id,source) VALUES (?,?,?,?)",
        (normalize_name(alias), alias, entity_id, source),
    )


def record_file(con: sqlite3.Connection, path: str, sha: str, parser: str,
                n_entities: int, ts: str, duplicate_of: str | None = None,
                source_tier: str | None = None) -> None:
    con.execute(
        "INSERT OR REPLACE INTO files (path,sha256,parser,n_entities,ingested_at,duplicate_of,"
        "source_tier) VALUES (?,?,?,?,?,?,?)",
        (path, sha, parser, n_entities, ts, duplicate_of, source_tier),
    )


def file_sha(con: sqlite3.Connection, path: str) -> str | None:
    row = con.execute("SELECT sha256 FROM files WHERE path=?", (path,)).fetchone()
    return row["sha256"] if row else None


def canonical_files(con: sqlite3.Connection) -> list[tuple[str, int]]:
    """(path, n_entities) for every non-suppressed file — the pool a new file is deduped
    against. Suppressed variants (duplicate_of set) are excluded."""
    return [(r["path"], r["n_entities"]) for r in con.execute(
        "SELECT path, n_entities FROM files WHERE duplicate_of IS NULL")]


def get_entity(con: sqlite3.Connection, entity_id: str) -> Entity | None:
    row = con.execute("SELECT json FROM entities WHERE id=?", (entity_id,)).fetchone()
    return Entity.model_validate_json(row["json"]) if row else None


def entities_by_norm(con: sqlite3.Connection, norm: str) -> list[Entity]:
    rows = con.execute("SELECT json FROM entities WHERE norm_name=?", (norm,)).fetchall()
    return [Entity.model_validate_json(r["json"]) for r in rows]


def all_entities(con: sqlite3.Connection) -> list[Entity]:
    rows = con.execute("SELECT json FROM entities").fetchall()
    return [Entity.model_validate_json(r["json"]) for r in rows]


def name_rows(con: sqlite3.Connection) -> list[tuple[str, str, str]]:
    """(id, name, norm_name) for every entity — cheap fuel for exact/fuzzy matching."""
    return [(r["id"], r["name"], r["norm_name"])
            for r in con.execute("SELECT id, name, norm_name FROM entities")]


def aliases_for(con: sqlite3.Connection, norm_alias: str) -> list[str]:
    return [r["entity_id"] for r in con.execute(
        "SELECT entity_id FROM aliases WHERE norm_alias=?", (norm_alias,))]


def alias_rows(con: sqlite3.Connection) -> list[tuple[str, str, str]]:
    """(entity_id, alias, norm_alias) for fuzzy matching over aliases."""
    return [(r["entity_id"], r["alias"], r["norm_alias"])
            for r in con.execute("SELECT entity_id, alias, norm_alias FROM aliases")]


def entities_filtered(
    con: sqlite3.Connection, kind: str | None = None,
    cr_min: float | None = None, cr_max: float | None = None,
    type_: str | None = None,
) -> list[Entity]:
    clauses: list[str] = []
    params: list = []
    if kind:
        clauses.append("kind=?")
        params.append(kind)
    if cr_min is not None:
        clauses.append("cr>=?")
        params.append(cr_min)
    if cr_max is not None:
        clauses.append("cr<=?")
        params.append(cr_max)
    if type_:
        clauses.append("type LIKE ?")
        params.append(f"%{type_}%")
    where = (" WHERE " + " AND ".join(clauses)) if clauses else ""
    rows = con.execute(f"SELECT json FROM entities{where} ORDER BY cr", params).fetchall()
    return [Entity.model_validate_json(r["json"]) for r in rows]


def stats(con: sqlite3.Connection) -> dict:
    n = con.execute("SELECT COUNT(*) c FROM entities").fetchone()["c"]
    by_kind = {r["kind"]: r["c"] for r in con.execute(
        "SELECT kind, COUNT(*) c FROM entities GROUP BY kind")}
    nfiles = con.execute("SELECT COUNT(*) c FROM files").fetchone()["c"]
    review = con.execute("SELECT COUNT(*) c FROM entities WHERE needs_review=1").fetchone()["c"]
    npass = con.execute("SELECT COUNT(*) c FROM passages").fetchone()["c"]
    return {"entities": n, "by_kind": by_kind, "files": nfiles, "needs_review": review,
            "passages": npass}

"""Passage storage in SQLite: bulk insert, per-file clear, FTS, and clean-slate reset."""
from __future__ import annotations

from src.index import db
from src.ingest.chunk import Passage
from src.ingest.entities import Entity


def _con(tmp_path):
    return db.connect(tmp_path / "index")


def test_insert_and_clear_passages_by_file(tmp_path):
    con = _con(tmp_path)
    db.insert_passages(con, [Passage("a1", "A.pdf", 1, "grappling uses athletics"),
                             Passage("a2", "A.pdf", 2, "exhaustion has six levels"),
                             Passage("b1", "B.pdf", 1, "grappling uses strength")])
    con.commit()
    hits = [r["passage_id"] for r in con.execute(
        "SELECT passage_id FROM passages_fts WHERE passages_fts MATCH 'grappling'")]
    assert sorted(hits) == ["a1", "b1"]                         # FTS populated
    assert sorted(db.clear_file_passages(con, "A.pdf")) == ["a1", "a2"]
    left = [r["passage_id"] for r in con.execute("SELECT passage_id FROM passages_fts")]
    assert left == ["b1"] and db.stats(con)["passages"] == 1    # only B's passage remains
    assert db.get_passage(con, "b1").citation() == "[B.pdf p.1]"


def test_fts_rows_share_passage_rowids(tmp_path):
    # clear_file_passages deletes FTS rows by rowid — only correct if the rowids match
    con = _con(tmp_path)
    db.insert_passages(con, [Passage("a1", "A.pdf", 1, "alpha text"),
                             Passage("b1", "B.pdf", 1, "beta text")])
    db.insert_passages(con, [Passage("c1", "C.pdf", 2, "gamma text")])
    con.commit()
    pairs = {(r["rowid"], r["id"]) for r in con.execute("SELECT rowid, id FROM passages")}
    fts = {(r["rowid"], r["passage_id"]) for r in
           con.execute("SELECT rowid, passage_id FROM passages_fts")}
    assert pairs == fts


def test_migration_realigns_fts_built_the_old_way(tmp_path):
    con = _con(tmp_path)
    # simulate an index from before v1: FTS rows with rowids unrelated to their passages
    con.execute("INSERT INTO passages (id,source_pdf,page,text) VALUES ('p1','A.pdf',1,'owlbear lair')")
    con.execute("INSERT INTO passages_fts (rowid, passage_id, text) VALUES (99, 'p1', 'owlbear lair')")
    con.execute("PRAGMA user_version = 0")
    con.commit()
    con.close()
    con = _con(tmp_path)                                         # reconnect -> migration runs
    assert con.execute("PRAGMA user_version").fetchone()[0] == 1
    rid = con.execute("SELECT rowid FROM passages WHERE id='p1'").fetchone()[0]
    hit = con.execute("SELECT rowid, passage_id FROM passages_fts WHERE passages_fts MATCH 'owlbear'").fetchall()
    assert [(h[0], h[1]) for h in hit] == [(rid, "p1")]            # aligned, still searchable
    db.clear_file_passages(con, "A.pdf")
    assert con.execute("SELECT COUNT(*) FROM passages_fts").fetchone()[0] == 0


def test_reset_index_clears_everything(tmp_path):
    con = _con(tmp_path)
    db.upsert_entity(con, Entity(id="e1", name="Dragon", kind="creature", source_pdf="A.pdf",
                                 pages=[1]))
    db.insert_passages(con, [Passage("a1", "A.pdf", 1, "some text")])
    db.record_file(con, "A.pdf", "sha", "pymupdf", 1, "now", source_tier="homebrew")
    con.commit()
    db.reset_index(con)
    con.commit()
    s = db.stats(con)
    assert s["entities"] == 0 and s["passages"] == 0 and s["files"] == 0
    assert con.execute("SELECT COUNT(*) c FROM entities_fts").fetchone()["c"] == 0
    assert con.execute("SELECT COUNT(*) c FROM passages_fts").fetchone()["c"] == 0
    db.insert_passages(con, [Passage("b1", "B.pdf", 1, "fresh text after reset")])   # FTS usable
    assert con.execute("SELECT passage_id FROM passages_fts WHERE passages_fts MATCH 'fresh'"
                       ).fetchone()[0] == "b1"

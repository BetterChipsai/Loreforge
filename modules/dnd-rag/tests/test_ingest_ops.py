"""Expandability ops: purge_missing removes entities for deleted PDFs (isolated index)."""
from __future__ import annotations

from src.config import Config
from src.index import db, ingest
from src.ingest.entities import Entity


def _cfg(tmp_path) -> Config:
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.pdf_dir = "pdfs"
    cfg.paths.index_dir = "index"
    cfg.paths.cache_dir = "index/cache"
    (tmp_path / "pdfs").mkdir(parents=True, exist_ok=True)
    return cfg


def test_purge_missing_removes_deleted_file(tmp_path):
    cfg = _cfg(tmp_path)
    con = db.connect(cfg.index_dir)
    ent = Entity(id="ghost-creature-ghost-p1", name="Ghost", kind="creature",
                 source_pdf="Ghost.pdf", pages=[1])
    db.upsert_entity(con, ent)
    db.record_file(con, "Ghost.pdf", "deadbeef", "pymupdf", 1, "now")
    con.commit()
    con.close()

    # Ghost.pdf is recorded but not present on disk -> purge should remove it
    removed = ingest.purge_missing(cfg)
    assert "Ghost.pdf" in removed

    con2 = db.connect(cfg.index_dir)
    assert db.get_entity(con2, ent.id) is None
    assert db.file_sha(con2, "Ghost.pdf") is None
    con2.close()


def test_purge_keeps_present_file(tmp_path):
    cfg = _cfg(tmp_path)
    (tmp_path / "pdfs" / "Keep.pdf").write_bytes(b"%PDF-1.4\n")
    con = db.connect(cfg.index_dir)
    ent = Entity(id="keep-creature-keeper-p1", name="Keeper", kind="creature",
                 source_pdf="Keep.pdf", pages=[1])
    db.upsert_entity(con, ent)
    db.record_file(con, "Keep.pdf", "sha", "pymupdf", 1, "now")
    con.commit()
    con.close()

    assert ingest.purge_missing(cfg) == []
    con2 = db.connect(cfg.index_dir)
    assert db.get_entity(con2, ent.id) is not None
    con2.close()


def test_discovery_recurses_and_keys_are_collision_safe(tmp_path):
    # subfolders are discovered, and same-basename files in different folders get
    # distinct relative keys (top-level keeps its bare basename).
    cfg = _cfg(tmp_path)
    pdfs = tmp_path / "pdfs"
    (pdfs / "A").mkdir(parents=True)
    (pdfs / "B").mkdir(parents=True)
    for p in [pdfs / "top.pdf", pdfs / "A" / "dup.pdf", pdfs / "B" / "dup.pdf"]:
        p.write_bytes(b"%PDF-1.4\n")

    found = ingest.discover_pdfs(cfg)
    keys = sorted(ingest._rel_key(cfg, p) for p in found)
    assert keys == ["A/dup.pdf", "B/dup.pdf", "top.pdf"]


def test_discovery_skips_dot_folders_and_resource_forks(tmp_path):
    # .incoming/ holds uploads still streaming in; they must never be ingested half-written
    cfg = _cfg(tmp_path)
    root = tmp_path / "pdfs"
    for rel in ("Book.pdf", "Tables/Road.pdf", ".incoming/abc.pdf", ".incoming/x.part",
                "Tables/.hidden/Old.pdf", "._Book.pdf"):
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        (root / rel).write_bytes(b"%PDF-1.4\n")
    found = [p.relative_to(root).as_posix() for p in ingest.discover_pdfs(cfg)]
    assert found == ["Book.pdf", "Tables/Road.pdf"]

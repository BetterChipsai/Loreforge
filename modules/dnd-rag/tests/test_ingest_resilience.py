"""A file whose ingest fails midway is rolled back and fully removed — including vectors it
already wrote — the rest of the run continues, and a later plain `ingest` retries it.

Offline: parser/segmenter/embedder/vector store are stubbed; SQLite is real (temp dir)."""
from __future__ import annotations

import types

import numpy as np

from src.config import Config
from src.index import db
from src.index import ingest as ing
from src.ingest.entities import Entity


class _VS:
    """Shared-state fake vector store; fails passage writes for 'bad' ids while `fail` is set
    (mirrors the LanceDB IO error seen on the Windows bind mount)."""
    rows: dict = {}
    fail = True

    def __init__(self, cfg=None):
        pass

    def add(self, table, rows):
        if _VS.fail and table == "passage" and any("bad" in r[0] for r in rows):
            raise RuntimeError("lance error: LanceError(IO): simulated")
        for eid, _t, _v in rows:
            _VS.rows[table].add(eid)

    def delete_entities(self, ids):
        for t in ("name", "body"):
            _VS.rows[t].difference_update(ids)

    def delete_passages(self, ids):
        _VS.rows["passage"].difference_update(ids)

    def optimize(self):
        pass

    def reset(self, tables=None):
        for t in tables or ("name", "body", "passage"):
            _VS.rows[t] = set()


def _setup(tmp_path, monkeypatch):
    _VS.rows = {"name": set(), "body": set(), "passage": set()}
    _VS.fail = True
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.pdf_dir, cfg.paths.index_dir, cfg.paths.reports_dir = "pdfs", "index", "reports"
    cfg.pdf_dir.mkdir(parents=True)
    for n in ("bad", "fine", "good"):
        (cfg.pdf_dir / f"{n}.pdf").write_bytes(b"%PDF-1.4 " + n.encode())

    page = types.SimpleNamespace(page=1, text=lambda: "A passage long enough for the chunker. " * 3)
    monkeypatch.setattr(ing, "assemble_document",
                        lambda cfg, pdf, image_parser=None: types.SimpleNamespace(pages=[page]))
    monkeypatch.setattr(ing, "segment_document", lambda parsed, key, cfg=None: [
        Entity(id=f"{key}-e1", name=f"Thing {key}", kind="creature", source_pdf=key,
               pages=[1], raw_span="Thing.", body_text="thing")])
    monkeypatch.setattr(ing, "embedder", lambda cfg: types.SimpleNamespace(
        encode=lambda texts: np.zeros((len(texts), 4), dtype=np.float32)))
    monkeypatch.setattr(ing, "VectorStore", _VS)
    return cfg, ing.discover_pdfs(cfg)


def test_failed_file_is_rolled_back_and_run_continues(tmp_path, monkeypatch):
    cfg, paths = _setup(tmp_path, monkeypatch)
    s = ing.ingest_paths(cfg, paths, force=True)
    assert [f["file"] for f in s["failed"]] == ["bad.pdf"]            # first file failed…
    assert sorted(i["file"] for i in s["ingested"]) == ["fine.pdf", "good.pdf"]   # …run went on
    con = db.connect(cfg.index_dir)
    assert {r["source_pdf"] for r in con.execute("SELECT source_pdf FROM entities")} == \
        {"fine.pdf", "good.pdf"}                                        # nothing of bad.pdf kept
    assert db.file_sha(con, "bad.pdf") is None                          # unrecorded -> retried
    assert "bad.pdf-e1" not in _VS.rows["name"] | _VS.rows["body"]     # vectors it wrote: gone
    assert not any("bad" in pid for pid in _VS.rows["passage"])


def test_resegment_rebuilds_entities_and_keeps_passages(tmp_path, monkeypatch):
    cfg, paths = _setup(tmp_path, monkeypatch)
    _VS.fail = False
    ing.ingest_paths(cfg, paths, force=True)
    con = db.connect(cfg.index_dir)
    passages = {r["id"] for r in con.execute("SELECT id FROM passages")}
    con.close()
    passage_vectors = set(_VS.rows["passage"])

    # segmentation improved: every file now yields a second entity
    monkeypatch.setattr(ing, "segment_document", lambda parsed, key, cfg=None: [
        Entity(id=f"{key}-e{i}", name=f"Thing {i} {key}", kind="creature", source_pdf=key,
               pages=[1], raw_span=f"Thing {i}.", body_text="thing") for i in (1, 2)])
    s = ing.resegment_entities(cfg)
    assert s["entities"] == 6 and not s["failed"]
    con = db.connect(cfg.index_dir)
    assert con.execute("SELECT COUNT(*) FROM entities").fetchone()[0] == 6
    assert {r["n_entities"] for r in con.execute("SELECT n_entities FROM files")} == {2}
    assert {r["id"] for r in con.execute("SELECT id FROM passages")} == passages   # untouched
    assert _VS.rows["passage"] == passage_vectors                                  # not re-embedded
    assert _VS.rows["name"] == {f"{k}-e{i}" for k in ("bad.pdf", "fine.pdf", "good.pdf")
                                for i in (1, 2)}                                   # no stale copies


def test_plain_ingest_retries_only_the_failed_file(tmp_path, monkeypatch):
    cfg, paths = _setup(tmp_path, monkeypatch)
    ing.ingest_paths(cfg, paths, force=True)
    _VS.fail = False                                                    # transient error gone
    s = ing.ingest_paths(cfg, paths)                                    # incremental, no force
    assert [i["file"] for i in s["ingested"]] == ["bad.pdf"]
    assert sorted(s["skipped"]) == ["fine.pdf", "good.pdf"] and not s["failed"]
    assert "bad.pdf-e1" in _VS.rows["name"]

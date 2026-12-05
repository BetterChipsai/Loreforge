"""What an ingest run leaves in the index, stage by stage: the entity, alias and FTS rows
(with rowids), the file records, and every call the vector store receives, in order.

Offline: parser, segmenter, embedder and vector store are stubbed; SQLite is real."""
from __future__ import annotations

import logging
import sqlite3
import threading
import types

import numpy as np
import pytest

from src.config import Config
from src.index import db
from src.index import ingest as ing
from src.ingest.chunk import Passage
from src.ingest.entities import Entity


class _VS:
    """Fake vector store that records its calls; `fail_passages_of` makes the passage write
    of one file raise, like a storage error halfway through that file."""
    log: list = []
    fail_passages_of = ""

    def __init__(self, cfg=None):
        pass

    def add(self, table, rows):
        _VS.log.append(("add", table, [r[0] for r in rows]))
        if table == "passage" and _VS.fail_passages_of and \
                any(_VS.fail_passages_of in r[0] for r in rows):
            raise RuntimeError("simulated storage error")

    def delete_entities(self, ids):
        _VS.log.append(("delete_entities", list(ids)))

    def delete_passages(self, ids):
        _VS.log.append(("delete_passages", list(ids)))

    def optimize(self):
        _VS.log.append(("optimize",))

    def reset(self, tables=None):
        _VS.log.append(("reset", tables))


def _ent(eid: str, name: str, key: str, **kw) -> Entity:
    return Entity(id=eid, name=name, kind="creature", source_pdf=key, pages=[1],
                  raw_span=f"{name} of the fen.", **kw)


def _setup(tmp_path, monkeypatch, books: dict[str, list[tuple[str, str]]],
           same_bytes: tuple[str, ...] = ()) -> tuple[Config, dict]:
    """books: file -> [(entity id, name)]. The returned dict is what the stub segmenter reads,
    so a test changes a file's entities by assigning to it."""
    _VS.log = []
    _VS.fail_passages_of = ""
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.pdf_dir, cfg.paths.index_dir, cfg.paths.reports_dir = "pdfs", "index", "reports"
    cfg.pdf_dir.mkdir(parents=True)
    for name in books:
        (cfg.pdf_dir / name).write_bytes(
            b"%PDF-1.4 " + (b"twin" if name in same_bytes else name.encode()))
    plan = {key: [_ent(i, n, key) for i, n in ents] for key, ents in books.items()}

    def assemble(cfg, pdf, image_parser=None):
        key = ing._rel_key(cfg, pdf)
        text = f"The chronicle of {key} tells of lanterns, reeds and slow water. " * 3
        return types.SimpleNamespace(pages=[types.SimpleNamespace(page=1, text=lambda: text)])

    monkeypatch.setattr(ing, "assemble_document", assemble)
    monkeypatch.setattr(ing, "segment_document",
                        lambda parsed, key, cfg=None: [e.model_copy() for e in plan[key]])
    monkeypatch.setattr(ing, "embedder", lambda cfg: types.SimpleNamespace(
        encode=lambda texts: np.zeros((len(texts), 4), dtype=np.float32)))
    monkeypatch.setattr(ing, "VectorStore", _VS)
    monkeypatch.setattr(ing, "_now", lambda: "then")
    return cfg, plan


def _rows(cfg, sql: str) -> list[tuple]:
    con = db.connect(cfg.index_dir)
    out = [tuple(r) for r in con.execute(sql)]
    con.close()
    return out


def _fts(cfg):
    return _rows(cfg, "SELECT rowid, entity_id, name FROM entities_fts ORDER BY rowid")


def _aliases(cfg):
    return _rows(cfg, "SELECT rowid, alias, entity_id, source FROM aliases ORDER BY rowid")


def _owners(cfg):
    return _rows(cfg, "SELECT id, source_pdf FROM entities ORDER BY rowid")


def _files(cfg):
    return _rows(cfg, "SELECT path, parser, n_entities, ingested_at, duplicate_of, source_tier "
                      "FROM files ORDER BY path")


def _pids(cfg, key: str) -> list[str]:
    return [r[0] for r in _rows(cfg, "SELECT id, source_pdf FROM passages ORDER BY rowid")
            if r[1] == key]


_FEN = [("fen-1", "Mossback Toad"), ("fen-2", "Reed Stalker")]
_HILLS = [("hill-1", "Crag Goat")]


def test_first_ingest_writes_rows_in_file_order(tmp_path, monkeypatch):
    cfg, _plan = _setup(tmp_path, monkeypatch, {"Fen.pdf": _FEN, "Hills.pdf": _HILLS})
    s = ing.ingest_paths(cfg, ing.discover_pdfs(cfg))
    assert s == {"ingested": [{"file": "Fen.pdf", "entities": 2},
                              {"file": "Hills.pdf", "entities": 1}],
                 "skipped": [], "suppressed": [], "failed": [], "entities": 3, "passages": 2}
    assert _fts(cfg) == [(1, "fen-1", "Mossback Toad"), (2, "fen-2", "Reed Stalker"),
                         (3, "hill-1", "Crag Goat")]
    assert _aliases(cfg) == [(1, "Mossback Toad", "fen-1", "generated"),
                             (2, "Toad, Mossback", "fen-1", "generated"),
                             (3, "Reed Stalker", "fen-2", "generated"),
                             (4, "Stalker, Reed", "fen-2", "generated"),
                             (5, "Crag Goat", "hill-1", "generated"),
                             (6, "Goat, Crag", "hill-1", "generated")]
    assert _files(cfg) == [("Fen.pdf", "pymupdf", 2, "then", None, "homebrew"),
                           ("Hills.pdf", "pymupdf", 1, "then", None, "homebrew")]
    fen_p, hill_p = _pids(cfg, "Fen.pdf"), _pids(cfg, "Hills.pdf")
    assert len(fen_p) == 1 and len(hill_p) == 1
    assert _VS.log == [
        ("delete_entities", []), ("delete_passages", []),
        ("add", "name", ["fen-1", "fen-2"]), ("add", "body", ["fen-1", "fen-2"]),
        ("add", "passage", fen_p),
        ("delete_entities", []), ("delete_passages", []),
        ("add", "name", ["hill-1"]), ("add", "body", ["hill-1"]), ("add", "passage", hill_p),
        ("optimize",)]

    _VS.log = []
    again = ing.ingest_paths(cfg, ing.discover_pdfs(cfg))     # unchanged files: nothing written
    assert again["skipped"] == ["Fen.pdf", "Hills.pdf"] and not again["ingested"]
    assert _VS.log == []
    assert _fts(cfg)[0] == (1, "fen-1", "Mossback Toad") and len(_aliases(cfg)) == 6


def test_reingest_of_a_changed_file_replaces_its_rows_and_vectors(tmp_path, monkeypatch):
    cfg, plan = _setup(tmp_path, monkeypatch, {"Fen.pdf": _FEN, "Hills.pdf": _HILLS})
    ing.ingest_paths(cfg, ing.discover_pdfs(cfg))
    old_fen_p = _pids(cfg, "Fen.pdf")
    # the file now yields: a kept id, a new id twice (one id inside the file), and an id
    # that Hills.pdf already owns
    plan["Fen.pdf"] = [_ent("fen-2", "Reed Stalker", "Fen.pdf"),
                       _ent("fen-3", "Sedge Crab", "Fen.pdf"),
                       _ent("fen-3", "Sedge Crab Twin", "Fen.pdf"),
                       _ent("hill-1", "Poached Goat", "Fen.pdf")]
    _VS.log = []
    s = ing.ingest_paths(cfg, [cfg.pdf_dir / "Fen.pdf"], force=True)
    assert s["ingested"] == [{"file": "Fen.pdf", "entities": 4}] and not s["failed"]

    assert _fts(cfg) == [(4, "fen-2", "Reed Stalker"), (5, "fen-3", "Sedge Crab Twin"),
                         (6, "hill-1", "Poached Goat")]
    assert _owners(cfg) == [("fen-2", "Fen.pdf"), ("fen-3", "Fen.pdf"), ("hill-1", "Fen.pdf")]
    assert _aliases(cfg) == [(5, "Crag Goat", "hill-1", "generated"),      # kept: not Fen's then
                             (6, "Goat, Crag", "hill-1", "generated"),
                             (7, "Reed Stalker", "fen-2", "generated"),
                             (8, "Stalker, Reed", "fen-2", "generated"),
                             (9, "Crab, Sedge", "fen-3", "generated"),
                             (10, "Sedge Crab", "fen-3", "generated"),
                             (11, "Sedge Crab Twin", "fen-3", "generated"),
                             (12, "Twin, Sedge Crab", "fen-3", "generated"),
                             (13, "Goat, Poached", "hill-1", "generated"),
                             (14, "Poached Goat", "hill-1", "generated")]
    ids = ["fen-2", "fen-3", "fen-3", "hill-1"]
    assert _VS.log == [("delete_entities", ["fen-1", "fen-2"]), ("delete_passages", old_fen_p),
                       ("add", "name", ids), ("add", "body", ids),
                       ("add", "passage", _pids(cfg, "Fen.pdf")), ("optimize",)]
    assert _files(cfg)[0] == ("Fen.pdf", "pymupdf", 4, "then", None, "homebrew")

    # Hills.pdf comes round again: the id Fen.pdf took is not Hills' to delete, but its
    # FTS row is replaced by the upsert
    _VS.log = []
    ing.ingest_paths(cfg, [cfg.pdf_dir / "Hills.pdf"], force=True)
    assert _fts(cfg) == [(4, "fen-2", "Reed Stalker"), (5, "fen-3", "Sedge Crab Twin"),
                         (6, "hill-1", "Crag Goat")]
    assert _owners(cfg) == [("fen-2", "Fen.pdf"), ("fen-3", "Fen.pdf"), ("hill-1", "Hills.pdf")]
    assert _VS.log[0] == ("delete_entities", [])


def test_aliases_yaml_attaches_to_the_named_entities(tmp_path, monkeypatch):
    cfg, _plan = _setup(tmp_path, monkeypatch, {"Fen.pdf": _FEN, "Hills.pdf": _HILLS})
    (tmp_path / "aliases.yaml").write_text(
        'aliases:\n  "Krötchen": "mossback  TOAD"\n  "Geiss": "Crag Goat"\n  "Nix": "Nobody"\n',
        encoding="utf-8")
    ing.ingest_paths(cfg, ing.discover_pdfs(cfg))
    assert [r[1:] for r in _aliases(cfg) if r[3] == "aliases.yaml"] == [
        ("Krötchen", "fen-1", "aliases.yaml"),      # attached once its book is in
        ("Geiss", "hill-1", "aliases.yaml")]
    assert _rows(cfg, "SELECT norm_alias FROM aliases WHERE source='aliases.yaml' "
                      "ORDER BY rowid") == [("kroetchen",), ("geiss",)]


def test_failed_reingest_drops_the_files_old_rows_too(tmp_path, monkeypatch):
    cfg, plan = _setup(tmp_path, monkeypatch, {"Fen.pdf": _FEN, "Hills.pdf": _HILLS})
    ing.ingest_paths(cfg, ing.discover_pdfs(cfg))
    old_fen_p = _pids(cfg, "Fen.pdf")
    plan["Fen.pdf"] = [_ent("fen-2", "Reed Stalker", "Fen.pdf"),
                       _ent("fen-3", "Sedge Crab", "Fen.pdf")]
    _VS.log = []
    _VS.fail_passages_of = "fen"
    s = ing.ingest_paths(cfg, [cfg.pdf_dir / "Fen.pdf"], force=True)
    assert s["failed"] == [{"file": "Fen.pdf", "error": "simulated storage error",
                            "reason": "index"}]
    assert s["ingested"] == [] and s["entities"] == 0 and s["passages"] == 0

    assert _fts(cfg) == [(3, "hill-1", "Crag Goat")]
    assert _owners(cfg) == [("hill-1", "Hills.pdf")]
    assert _aliases(cfg) == [(5, "Crag Goat", "hill-1", "generated"),
                             (6, "Goat, Crag", "hill-1", "generated")]
    assert [f[0] for f in _files(cfg)] == ["Hills.pdf"]       # unrecorded -> retried next run
    assert _pids(cfg, "Fen.pdf") == []
    assert _VS.log[:4] == [("delete_entities", ["fen-1", "fen-2"]),
                           ("delete_passages", old_fen_p),
                           ("add", "name", ["fen-2", "fen-3"]),
                           ("add", "body", ["fen-2", "fen-3"])]
    assert _VS.log[4][:2] == ("add", "passage")
    # the cleanup: what the earlier ingest left plus what this one wrote (a set: any order)
    assert [(c[0], sorted(c[1])) for c in _VS.log[5:]] == [
        ("delete_entities", ["fen-1", "fen-2", "fen-3"]),
        ("delete_passages", old_fen_p)]


def test_identical_and_variant_copies_lose_their_rows(tmp_path, monkeypatch):
    books = {"Fen.pdf": [*_FEN, ("fen-3", "Sedge Crab")],
             "Fen Spread.pdf": [("spread-1", "Mossback Toad"), ("spread-2", "Reed Stalker")],
             "Marsh.pdf": [("marsh-1", "Bog Lantern")],
             "Marsh Copy.pdf": [("copy-1", "Bog Lantern")]}
    cfg, _plan = _setup(tmp_path, monkeypatch, books, same_bytes=("Marsh.pdf", "Marsh Copy.pdf"))
    s = ing.ingest_paths(cfg, ing.discover_pdfs(cfg))
    # byte-identical: the first path is kept; layout variant: the file with more entities
    assert s["suppressed"] == [{"file": "Marsh.pdf", "duplicate_of": "Marsh Copy.pdf"},
                               {"file": "Fen Spread.pdf", "duplicate_of": "Fen.pdf"}]
    assert _fts(cfg) == [(3, "fen-1", "Mossback Toad"), (4, "fen-2", "Reed Stalker"),
                         (5, "fen-3", "Sedge Crab"), (6, "copy-1", "Bog Lantern")]
    assert _owners(cfg) == [("fen-1", "Fen.pdf"), ("fen-2", "Fen.pdf"), ("fen-3", "Fen.pdf"),
                            ("copy-1", "Marsh Copy.pdf")]
    assert [(r[1], r[2]) for r in _aliases(cfg)] == [
        ("Mossback Toad", "fen-1"), ("Toad, Mossback", "fen-1"), ("Reed Stalker", "fen-2"),
        ("Stalker, Reed", "fen-2"), ("Crab, Sedge", "fen-3"), ("Sedge Crab", "fen-3"),
        ("Bog Lantern", "copy-1"), ("Lantern, Bog", "copy-1")]
    assert _files(cfg) == [("Fen Spread.pdf", "pymupdf", 0, "then", "Fen.pdf", None),
                           ("Fen.pdf", "pymupdf", 3, "then", None, "homebrew"),
                           ("Marsh Copy.pdf", "pymupdf", 1, "then", None, "homebrew"),
                           ("Marsh.pdf", "pymupdf", 0, "then", "Marsh Copy.pdf", None)]
    assert _pids(cfg, "Marsh.pdf") == [] and _pids(cfg, "Fen Spread.pdf") == []
    tail = _VS.log[_VS.log.index(("optimize",)):]
    assert [c[:1] + c[1:2] for c in tail] == [
        ("optimize",),
        ("delete_entities", ["marsh-1"]), ("delete_passages", tail[2][1]),
        ("delete_entities", ["spread-1", "spread-2"]), ("delete_passages", tail[4][1]),
        ("optimize",)]
    assert len(tail[2][1]) == 1 and len(tail[4][1]) == 1


def test_purge_drops_a_removed_files_rows_compacts_once_and_says_so(tmp_path, monkeypatch,
                                                                    caplog):
    cfg, _plan = _setup(tmp_path, monkeypatch, {"Fen.pdf": _FEN, "Hills.pdf": _HILLS})
    ing.ingest_paths(cfg, ing.discover_pdfs(cfg))
    fen_p = _pids(cfg, "Fen.pdf")
    (cfg.pdf_dir / "Fen.pdf").unlink()
    _VS.log = []
    caplog.set_level(logging.INFO, logger="src.index.ingest")
    assert ing.purge_missing(cfg) == ["Fen.pdf"]
    assert _fts(cfg) == [(3, "hill-1", "Crag Goat")]
    assert _aliases(cfg) == [(5, "Crag Goat", "hill-1", "generated"),
                             (6, "Goat, Crag", "hill-1", "generated")]
    assert _owners(cfg) == [("hill-1", "Hills.pdf")]
    assert [f[0] for f in _files(cfg)] == ["Hills.pdf"] and _pids(cfg, "Fen.pdf") == []
    assert _VS.log == [("delete_entities", ["fen-1", "fen-2"]), ("delete_passages", fen_p),
                       ("optimize",)]
    assert [r.getMessage() for r in caplog.records] == ["purged 1 removed file(s): Fen.pdf"]

    _VS.log = []
    caplog.clear()
    assert ing.purge_missing(cfg) == []                       # nothing gone: no compaction
    assert _VS.log == [] and caplog.records == []


def test_resegment_rebuilds_the_entity_rows_from_rowid_one(tmp_path, monkeypatch):
    cfg, plan = _setup(tmp_path, monkeypatch, {"Fen.pdf": _FEN, "Hills.pdf": _HILLS})
    ing.ingest_paths(cfg, ing.discover_pdfs(cfg))
    passages = _rows(cfg, "SELECT rowid, id FROM passages ORDER BY rowid")
    plan["Fen.pdf"] = [_ent("fen-2", "Reed Stalker", "Fen.pdf"),
                       _ent("fen-2", "Reed Stalker Elder", "Fen.pdf")]
    _VS.log = []
    s = ing.resegment_entities(cfg)
    assert s["ingested"] == [{"file": "Fen.pdf", "entities": 2},
                             {"file": "Hills.pdf", "entities": 1}] and not s["failed"]
    assert _fts(cfg) == [(1, "fen-2", "Reed Stalker Elder"), (2, "hill-1", "Crag Goat")]
    assert _aliases(cfg) == [(1, "Reed Stalker", "fen-2", "generated"),
                             (2, "Stalker, Reed", "fen-2", "generated"),
                             (3, "Elder, Reed Stalker", "fen-2", "generated"),
                             (4, "Reed Stalker Elder", "fen-2", "generated"),
                             (5, "Crag Goat", "hill-1", "generated"),
                             (6, "Goat, Crag", "hill-1", "generated")]
    assert _rows(cfg, "SELECT rowid, id FROM passages ORDER BY rowid") == passages
    assert [f[:3] for f in _files(cfg)] == [("Fen.pdf", "pymupdf", 2), ("Hills.pdf", "pymupdf", 1)]
    assert _VS.log == [("reset", ("name", "body")),
                       ("add", "name", ["fen-2", "fen-2"]), ("add", "body", ["fen-2", "fen-2"]),
                       ("add", "name", ["hill-1"]), ("add", "body", ["hill-1"]),
                       ("optimize",)]


def test_rebuild_after_a_reset_equals_a_first_ingest(tmp_path, monkeypatch):
    cfg, _plan = _setup(tmp_path, monkeypatch, {"Fen.pdf": _FEN, "Hills.pdf": _HILLS})
    ing.ingest_paths(cfg, ing.discover_pdfs(cfg))
    first = (_fts(cfg), _aliases(cfg), _owners(cfg), _files(cfg), list(_VS.log))
    ing.ingest_paths(cfg, [cfg.pdf_dir / "Fen.pdf"], force=True)      # moves rowids on
    assert _fts(cfg) != first[0]
    _VS.log = []
    ing.reset_index(cfg)
    assert _VS.log == [("reset", None)]
    assert (_fts(cfg), _aliases(cfg), _owners(cfg), _files(cfg)) == ([], [], [], [])
    _VS.log = []
    ing.ingest_paths(cfg, ing.discover_pdfs(cfg))
    assert (_fts(cfg), _aliases(cfg), _owners(cfg), _files(cfg), _VS.log) == first


def test_store_entities_equals_one_upsert_per_entity(tmp_path):
    # _store_entities against plain per-entity upserts, on an index that already holds FTS
    # rows for some of the ids (one of them twice, one without an entity row)
    def seed(path):
        con = db.connect(path)
        for i in range(4):
            e = _ent(f"old-{i}", f"Old Thing {i}", "Old.pdf", aliases=[f"Thing {i}, Old"])
            db.upsert_entity(con, e)
            db.upsert_alias(con, e.aliases[0], e.id, "generated")
        for name in ("Stray", "Stray Again"):
            con.execute("INSERT INTO entities_fts (entity_id,name,aliases,body_text) "
                        "VALUES ('stray',?,'','')", (name,))
        con.commit()
        return con

    batch = [_ent("new-1", "Sedge Crab", "New.pdf", aliases=["Crab, Sedge"]),
             _ent("old-2", "Taken Over", "New.pdf"),            # another file's id
             _ent("new-2", "Übel Wisp", "New.pdf", body_text="It glows."),
             _ent("new-1", "Sedge Crab Twin", "New.pdf"),       # the same id again
             _ent("stray", "Found Stray", "New.pdf"),           # FTS rows without an entity
             _ent("it's", 'Quote "Beast"', "New.pdf"),
             _ent("new-1", "Sedge Crab Triplet", "New.pdf")]
    emb = types.SimpleNamespace(encode=lambda texts: np.zeros((len(texts), 4), np.float32))

    plain = seed(tmp_path / "plain")
    for e in batch:
        db.upsert_entity(plain, e)
        for alias in e.aliases:
            db.upsert_alias(plain, alias, e.id, "generated")
    stored = seed(tmp_path / "stored")
    _VS.log = []
    ing._store_entities(stored, emb, _VS(), batch, {})

    def dump(con):
        return {t: [tuple(r) for r in con.execute(f"SELECT rowid, * FROM {t} ORDER BY rowid")]
                for t in ("entities", "aliases", "entities_fts")}

    assert dump(stored) == dump(plain)
    assert [(r[0], r[1], r[2]) for r in dump(stored)["entities_fts"]] == [
        (1, "old-0", "Old Thing 0"), (2, "old-1", "Old Thing 1"), (4, "old-3", "Old Thing 3"),
        (8, "old-2", "Taken Over"), (9, "new-2", "Übel Wisp"), (11, "stray", "Found Stray"),
        (12, "it's", 'Quote "Beast"'), (13, "new-1", "Sedge Crab Triplet")]
    ids = [e.id for e in batch]
    assert _VS.log == [("add", "name", ids), ("add", "body", ids)]

    _VS.log = []
    ing._store_entities(stored, emb, _VS(), [], {})             # an empty file: nothing happens
    assert dump(stored) == dump(plain) and _VS.log == []


class _Stop(Exception):
    pass


def test_watch_ingests_changed_files_and_purges_removed_ones(tmp_path, monkeypatch, caplog):
    cfg, _plan = _setup(tmp_path, monkeypatch, {"a.pdf": [], "b.pdf": []})
    calls: list = []
    monkeypatch.setattr(ing, "ingest_paths",
                        lambda cfg, paths: calls.append(("ingest", [p.name for p in paths])))
    monkeypatch.setattr(ing, "purge_missing", lambda cfg: calls.append(("purge",)))
    sleeps: list[float] = []
    watcher, real_sleep = threading.get_ident(), ing.time.sleep

    def sleep(seconds):                 # each poll interval, the library changes
        if threading.get_ident() != watcher:
            return real_sleep(seconds)  # another thread's sleep is not the watch loop's
        sleeps.append(seconds)
        calls.append(("sleep",))
        if len(sleeps) == 2:
            (cfg.pdf_dir / "a.pdf").write_bytes(b"%PDF-1.4 a, but longer now")
        elif len(sleeps) == 3:
            (cfg.pdf_dir / "b.pdf").unlink()
        elif len(sleeps) == 4:
            (cfg.pdf_dir / "c.pdf").write_bytes(b"%PDF-1.4 c")
        elif len(sleeps) == 5:
            raise _Stop

    # the loop calls time.sleep on the module (code before the cleanup imported it inside the
    # function), so this attribute is the one name both read
    monkeypatch.setattr(ing.time, "sleep", sleep)
    caplog.set_level(logging.INFO, logger="src.index.ingest")
    with pytest.raises(_Stop):
        ing.ingest_watch(cfg)
    assert calls == [("ingest", ["a.pdf", "b.pdf"]), ("purge",),       # the initial reconcile
                     ("sleep",),                                         # nothing changed
                     ("sleep",), ("ingest", ["a.pdf"]),                  # a.pdf changed
                     ("sleep",), ("purge",),                             # b.pdf removed
                     ("sleep",), ("ingest", ["c.pdf"]),                  # c.pdf is new
                     ("sleep",)]
    assert sleeps == [3.0] * 5
    assert [r.getMessage() for r in caplog.records] == [
        f"watching {cfg.pdf_dir} (every 3s) — drop PDFs in to index them"]


# --- the variant pass on groups of three and more ---------------------------------------

_NO_VS = types.SimpleNamespace(delete_entities=lambda ids: None, delete_passages=lambda ids: None)
_LORE = ("The ferryman counts nine lanterns along the drowned causeway and never the tenth, "
         "for the tenth belongs to whoever is still walking it after the bell. ")
_OTHER = ("A quarry of green slate lies above the village, and the masons there cut no stone "
          "on the day the goats refuse the path. ")


def _seed(cfg, source: str, names: list[str], text: str = "") -> None:
    con = db.connect(cfg.index_dir)
    for n in names:
        db.upsert_entity(con, Entity(id=f"{source}-{n}", name=n, kind="creature",
                                     source_pdf=source, pages=[1]))
    if text:
        db.insert_passages(con, [Passage(f"{source}-p1-c0", source, 1, text)])
    db.record_file(con, source, f"sha-{source}", "pymupdf", len(names), "now")
    con.commit()
    con.close()


def _variant_cfg(tmp_path) -> Config:
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.pdf_dir, cfg.paths.index_dir = "pdfs", "index"
    return cfg


def test_variant_group_of_four_is_decided_member_by_member_on_text(tmp_path, caplog):
    # no entities anywhere, so the first path is the canonical and the page text decides
    cfg = _variant_cfg(tmp_path)
    _seed(cfg, "Guide.pdf", [], _LORE * 3 + "An appendix lists the ferry tolls by season.")
    _seed(cfg, "Guide Spread.pdf", [], _OTHER * 3)                # same stem, other text
    _seed(cfg, "Guide Printer Friendly.pdf", [], _LORE * 3)
    _seed(cfg, "Guide Compressed.pdf", [], _LORE * 3)
    _seed(cfg, "Almanac.pdf", [], _LORE * 3)                      # same text, another book
    caplog.set_level(logging.INFO, logger="src.index.ingest")
    con = db.connect(cfg.index_dir)
    sup = ing._dedupe_variants_pass(cfg, con, _NO_VS)
    assert sup == [("Guide Printer Friendly.pdf", "Guide Compressed.pdf"),
                   ("Guide.pdf", "Guide Compressed.pdf")]
    assert sorted(p for p, _ in db.canonical_files(con)) == [
        "Almanac.pdf", "Guide Compressed.pdf", "Guide Spread.pdf"]
    assert [r[0] for r in con.execute("SELECT DISTINCT source_pdf FROM passages "
                                      "ORDER BY source_pdf")] == [
        "Almanac.pdf", "Guide Compressed.pdf", "Guide Spread.pdf"]
    con.close()
    assert [r.getMessage() for r in caplog.records] == [
        "dedupe: Guide Printer Friendly.pdf -> variant of Guide Compressed.pdf",
        "dedupe: Guide.pdf -> variant of Guide Compressed.pdf"]

    con = db.connect(cfg.index_dir)                               # a second pass finds no more
    assert ing._dedupe_variants_pass(cfg, con, _NO_VS) == []
    con.close()


def test_variant_group_mixes_name_and_text_decisions(tmp_path):
    cfg = _variant_cfg(tmp_path)
    _seed(cfg, "Bestiary.pdf", ["Alpha", "Beta", "Gamma", "Delta", "Epsilon"], _LORE * 3)
    _seed(cfg, "Bestiary Spread.pdf", ["Alpha", "Beta", "Gamma"], _OTHER * 3)   # by its names
    _seed(cfg, "Bestiary Printer.pdf", ["Xi", "Omicron"], _LORE * 3)            # by its text
    _seed(cfg, "Bestiary Digital.pdf", ["Sigma", "Tau"], _OTHER * 3)            # neither: kept
    _seed(cfg, "Bestiary Compressed.pdf", ["Unnamed statblock 4"], _LORE * 3)   # no names: text
    _seed(cfg, "Bestiary Deluxe.pdf", ["Rho"])                                  # no text: kept
    con = db.connect(cfg.index_dir)
    sup = ing._dedupe_variants_pass(cfg, con, _NO_VS)
    con.close()
    # the canonical has the most entities; the others follow by entity count, then path
    assert sup == [("Bestiary Spread.pdf", "Bestiary.pdf"),
                   ("Bestiary Printer.pdf", "Bestiary.pdf"),
                   ("Bestiary Compressed.pdf", "Bestiary.pdf")]


def test_variant_pass_switched_off_suppresses_nothing(tmp_path):
    cfg = _variant_cfg(tmp_path)
    cfg.ingest.dedupe_variants = False
    _seed(cfg, "Guide.pdf", ["Alpha"], _LORE * 3)
    _seed(cfg, "Guide Spread.pdf", ["Alpha"], _LORE * 3)
    con = db.connect(cfg.index_dir)
    con.execute("UPDATE files SET sha256='same'")                 # even byte-identical files
    con.commit()
    assert ing._dedupe_variants_pass(cfg, con, _NO_VS) == []
    assert len(db.canonical_files(con)) == 2
    con.close()


# new with the cleanup (not a pin of older behaviour): fails on code before it by design
def test_store_entities_looks_for_stale_rows_under_the_write_lock(tmp_path):
    # a re-segment gets here outside a transaction: no other writer may commit the same ids
    # between the look for stale FTS rows and the inserts, or both would leave a row
    con = db.connect(tmp_path / "idx")
    other = db.connect(tmp_path / "idx")
    other.execute("PRAGMA busy_timeout=0")
    emb = types.SimpleNamespace(encode=lambda texts: np.zeros((len(texts), 4), np.float32))
    seen = []
    real = db.fts_entity_ids

    def looking(c, ids):
        with pytest.raises(sqlite3.OperationalError, match="locked"):
            other.execute("BEGIN IMMEDIATE")
        seen.append(list(ids))
        return real(c, ids)

    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(db, "fts_entity_ids", looking)
        assert not con.in_transaction
        ing._store_entities(con, emb, _VS(), [_ent("fen-0", "Fen Lantern", "Fen.pdf")], {})
    assert seen == [["fen-0"]] and con.in_transaction
    con.commit()
    other.execute("BEGIN IMMEDIATE")                            # free again once committed
    other.rollback()

    ing._store_entities(con, emb, _VS(), [], {})                # nothing to store: no lock
    assert not con.in_transaction

"""Vector store maintenance: compaction, scoped passage deletes, clean-slate reset.

Real LanceDB in a temp dir (embedded, no network, no models)."""
from __future__ import annotations

import numpy as np

from src.config import Config
from src.index.vectors import VectorStore


def _store(tmp_path) -> VectorStore:
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.index_dir = "index"
    return VectorStore(cfg)


def _vec(i: int, dim: int) -> np.ndarray:
    v = np.zeros(dim, dtype=np.float32)
    v[i % dim] = 1.0
    return v


def _fragments(vs: VectorStore, table: str) -> int:
    return len(vs.tables[table].to_lance().get_fragments())


def test_optimize_compacts_fragments_and_keeps_rows(tmp_path):
    vs = _store(tmp_path)
    for b in range(6):                        # 6 separate appends -> 6 fragments
        vs.add("passage", [(f"p{b}-{i}", "t", _vec(b * 3 + i, vs.dim)) for i in range(3)])
    assert _fragments(vs, "passage") == 6
    vs.optimize()
    assert _fragments(vs, "passage") == 1     # compacted
    assert vs.count("passage") == 18          # nothing lost
    assert vs.search("passage", _vec(4, vs.dim), 1)[0][0] == "p1-1"


def test_delete_passages_is_scoped_to_passage_table(tmp_path):
    vs = _store(tmp_path)
    vs.add("body", [("same-id", "entity", _vec(1, vs.dim))])
    vs.add("passage", [("same-id", "passage", _vec(1, vs.dim)),
                       ("other", "passage", _vec(2, vs.dim))])
    vs.delete_passages(["same-id"])
    assert vs.count("passage") == 1 and vs.count("body") == 1   # entity row untouched


def test_reset_empties_every_table(tmp_path):
    vs = _store(tmp_path)
    for t in ("name", "body", "passage"):
        vs.add(t, [("x", "t", _vec(0, vs.dim))])
    vs.reset()
    assert all(vs.count(t) == 0 for t in ("name", "body", "passage"))
    vs.add("passage", [("y", "t", _vec(1, vs.dim))])            # usable after reset
    assert vs.count("passage") == 1

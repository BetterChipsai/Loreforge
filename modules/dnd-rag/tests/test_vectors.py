"""Vector store maintenance: compaction, scoped passage deletes, deletes and reads by ids that
hold an apostrophe, clean-slate reset.

Real LanceDB in a temp dir (embedded, no network, no models)."""
from __future__ import annotations

import numpy as np
import pytest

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


# ids that end a quoted literal early, name a second row, or add a condition of their own
_AWKWARD = ["it's-a-trap", "o'ha'ra", "o''hara", "x' OR '1'='1", "x') OR ('1'='1",
            "x','plain", "a\\'b", "'"]
# rows such an id must leave alone, the ones a broken filter would hit among them
_BYSTANDERS = ["plain", "x", "1", "o'hara", "its-a-trap", "a\\", "''"]


def _ids(vs: VectorStore, table: str) -> list[str]:
    rows = vs.tables[table].to_lance().to_table(columns=["entity_id"])
    return sorted(rows.column("entity_id").to_pylist())


def _awkward_store(tmp_path) -> tuple[VectorStore, list[str]]:
    vs = _store(tmp_path)
    rows = [*_AWKWARD, *_BYSTANDERS]
    for table in ("name", "body", "passage"):
        vs.add(table, [(r, "t", _vec(i, vs.dim)) for i, r in enumerate(rows)])
    return vs, rows


@pytest.mark.parametrize("target", _AWKWARD)
def test_delete_entities_removes_only_the_named_id(tmp_path, target):
    vs, rows = _awkward_store(tmp_path)
    vs.delete_entities([target])
    left = sorted(set(rows) - {target})
    assert _ids(vs, "name") == left and _ids(vs, "body") == left
    assert _ids(vs, "passage") == sorted(rows)


@pytest.mark.parametrize("target", _AWKWARD)
def test_delete_passages_removes_only_the_named_id(tmp_path, target):
    vs, rows = _awkward_store(tmp_path)
    vs.delete_passages([target])
    assert _ids(vs, "passage") == sorted(set(rows) - {target})
    assert _ids(vs, "name") == sorted(rows) and _ids(vs, "body") == sorted(rows)


def test_deletes_take_several_awkward_ids_at_once(tmp_path):
    vs, rows = _awkward_store(tmp_path)
    vs.delete_entities([*_AWKWARD, "missing", "it's"])
    vs.delete_passages([*_AWKWARD[:4], "plain"])
    assert _ids(vs, "name") == _ids(vs, "body") == sorted(_BYSTANDERS)
    assert _ids(vs, "passage") == sorted(set(rows) - {*_AWKWARD[:4], "plain"})


def test_fetch_reads_only_the_named_awkward_ids(tmp_path):
    vs, rows = _awkward_store(tmp_path)
    for target in _AWKWARD:
        got = vs.fetch("body", [target])
        assert list(got) == [target]
        assert got[target].tolist() == _vec(rows.index(target), vs.dim).tolist()
    assert set(vs.fetch("passage", [*_AWKWARD, "missing"])) == set(_AWKWARD)


def test_reset_empties_every_table(tmp_path):
    vs = _store(tmp_path)
    for t in ("name", "body", "passage"):
        vs.add(t, [("x", "t", _vec(0, vs.dim))])
    vs.reset()
    assert all(vs.count(t) == 0 for t in ("name", "body", "passage"))
    vs.add("passage", [("y", "t", _vec(1, vs.dim))])            # usable after reset
    assert vs.count("passage") == 1

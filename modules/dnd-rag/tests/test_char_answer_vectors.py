"""Characterization of the stored body vectors behind the faceted list and the suggestion
pool: what `stored_body_vectors` reads from a real LanceDB table (ids with an apostrophe,
missing and repeated ids, more ids than one IN-list holds), the exact read it issues, what a
failed read leaves, and the faceted route of `answer_query` on top of it. Real SQLite +
LanceDB in a temp dir with a bag-of-words embedder; no models."""
from __future__ import annotations

import dataclasses
import logging
from types import SimpleNamespace

import numpy as np
import pyarrow as pa
import pytest

from src.answer import answer as A
from src.config import Config
from src.index.vectors import VectorStore
from src.ingest.entities import Entity
from tests._library import build_index

DIM = 6
_LOG = "src.answer.answer"


def _store(tmp_path) -> VectorStore:
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.index_dir = "index"
    cfg.models.embedding.dim = DIM
    return VectorStore(cfg)


def _vec(i: int) -> np.ndarray:
    """Distinct, not exactly representable values: a lossy round trip would show."""
    return (np.arange(1, DIM + 1, dtype=np.float32) / np.float32(3)
            + np.float32(i) * np.float32(0.1)).astype(np.float32)


def _same(got: np.ndarray, want: np.ndarray) -> bool:
    return got.dtype == np.float32 and got.shape == want.shape and \
        got.tobytes() == want.tobytes()


# --- a real table --------------------------------------------------------------------------
def test_stored_vectors_come_back_bit_for_bit(tmp_path):
    vs = _store(tmp_path)
    names = ["wolf", "it's-a-trap", "o''hara", "Zoë's näme", "a,b", "x) OR (1=1"]
    for k in range(0, len(names), 2):                      # several fragments
        vs.add("body", [(n, "t", _vec(names.index(n))) for n in names[k:k + 2]])
    index = SimpleNamespace(vs=vs)

    got = A.stored_body_vectors(index, [*names, "missing", "wolf", "it's"])
    assert set(got) == set(names)                          # no row: left out; repeats: once
    for n in names:
        assert _same(got[n], _vec(names.index(n))), n
    assert A.stored_body_vectors(index, []) == {}
    assert A.stored_body_vectors(index, ["missing", "wol", "WOLF"]) == {}


def test_more_ids_than_one_in_list_are_read_in_chunks(tmp_path):
    vs = _store(tmp_path)
    ids = [f"e{i:04d}" for i in range(1203)]
    for k in range(0, len(ids), 450):
        vs.add("body", [(i, "t", _vec(int(i[1:]))) for i in ids[k:k + 450]])
    asked = [*reversed(ids[::2]), "missing", *ids[1::2]]             # 'missing' is the 603rd
    got = A.stored_body_vectors(SimpleNamespace(vs=vs), asked)
    assert set(got) == set(ids) and len(got) == len(ids)
    assert all(_same(got[i], _vec(int(i[1:]))) for i in ids)
    # a chunk's ids come before the next chunk's, whatever order the table returns them in
    order = list(got)
    assert [set(order[:500]), set(order[500:999]), set(order[999:])] == \
        [set(asked[:500]), set(asked[500:1000]) - {"missing"}, set(asked[1000:])]


def test_a_row_stored_twice_is_one_vector(tmp_path):
    vs = _store(tmp_path)
    vs.add("body", [("twin", "t", _vec(1)), ("solo", "t", _vec(2))])
    vs.add("body", [("twin", "t", _vec(1))])
    got = A.stored_body_vectors(SimpleNamespace(vs=vs), ["twin", "solo"])
    assert set(got) == {"twin", "solo"} and _same(got["twin"], _vec(1))


# --- the read itself, and what the rows become ---------------------------------------------
class _Query:
    """Records the query-builder calls; yields `table` (or raises it) like LanceDB's builder."""

    def __init__(self, log: list, table):
        self.log, self.table = log, table

    def where(self, clause: str):
        self.log.append(("where", clause))
        return self

    def select(self, cols):
        self.log.append(("select", cols))
        return self

    def limit(self, n):
        self.log.append(("limit", n))
        return self

    def to_arrow(self) -> pa.Table:
        if isinstance(self.table, BaseException):
            raise self.table
        return self.table

    def to_list(self) -> list[dict]:
        return self.to_arrow().to_pylist()                 # what LanceDB's builder does


class _Table:
    def __init__(self, *results):
        self.results, self.log = list(results), []

    def search(self):
        self.log.append(("search",))
        return _Query(self.log, self.results.pop(0))


def _rows(ids: list[str], vecs: list[np.ndarray]) -> pa.Table:
    return pa.table({"entity_id": pa.array(ids, pa.string()),
                     "vector": pa.array([v.tolist() for v in vecs], pa.list_(pa.float32(), DIM))})


def _index(table) -> SimpleNamespace:
    return SimpleNamespace(vs=SimpleNamespace(tables={"body": table}))


def test_the_read_is_one_bounded_in_list_per_500_ids():
    ids = ["a", "it's", "o''b"] + [f"e{i}" for i in range(600)]
    table = _Table(_rows([], []), _rows([], []))
    assert A.stored_body_vectors(_index(table), ids) == {}
    quoted = ["'a'", "'it''s'", "'o''''b'"] + [f"'e{i}'" for i in range(600)]
    assert table.log == [
        ("search",), ("where", f"entity_id IN ({','.join(quoted[:500])})"),
        ("select", ["entity_id", "vector"]), ("limit", 1000),
        ("search",), ("where", f"entity_id IN ({','.join(quoted[500:])})"),
        ("select", ["entity_id", "vector"]), ("limit", 206)]
    none = _Table()
    assert A.stored_body_vectors(_index(none), []) == {} and none.log == []


def test_rows_keep_their_order_and_the_last_row_of_an_id_wins():
    first = pa.concat_tables([_rows(["b", "a"], [_vec(1), _vec(2)]),          # two batches
                              _rows(["c", "b"], [_vec(3), _vec(4)])])
    assert first.column("vector").num_chunks == 2
    second = _rows(["z", "a"], [_vec(5), _vec(6)]).slice(1)                   # a sliced batch
    got = A.stored_body_vectors(_index(_Table(first, second)), [f"e{i}" for i in range(501)])
    assert list(got) == ["b", "a", "c"]
    assert _same(got["b"], _vec(4)) and _same(got["a"], _vec(6)) and _same(got["c"], _vec(3))


def test_a_wider_stored_type_is_narrowed_to_float32():
    wide = pa.table({"entity_id": pa.array(["a"]),
                     "vector": pa.array([[0.1, 1 / 3, 1e-9, 3.0e38, -2.5, 0.0]],
                                        pa.list_(pa.float64(), DIM))})
    got = A.stored_body_vectors(_index(_Table(wide)), ["a"])
    assert _same(got["a"], np.array([0.1, 1 / 3, 1e-9, 3.0e38, -2.5, 0.0], dtype=np.float32))


# --- a store that can't be read ------------------------------------------------------------
def test_no_store_or_no_body_table_is_no_vectors(caplog):
    with caplog.at_level(logging.DEBUG, logger=_LOG):
        assert A.stored_body_vectors(SimpleNamespace(), ["a"]) == {}
        assert A.stored_body_vectors(SimpleNamespace(vs=None), ["a"]) == {}
        assert A.stored_body_vectors(SimpleNamespace(vs=SimpleNamespace(tables={})), ["a"]) == {}
    assert caplog.records == []


def test_a_failed_read_keeps_what_was_read_and_warns_once(caplog):
    class _Gone:
        def search(self):
            raise RuntimeError("table is gone")

    ids = [f"e{i}" for i in range(501)]
    for table, want in ((_Gone(), []),                                         # search() raises
                        (_Table(OSError("table is gone")), []),               # the read raises
                        (_Table(_rows(["e1", "e0"], [_vec(1), _vec(0)]),
                                ValueError("table is gone"), _rows(["e9"], [_vec(9)])),
                         ["e1", "e0"])):                                       # the second chunk
        caplog.clear()
        with caplog.at_level(logging.DEBUG, logger=_LOG):
            got = A.stored_body_vectors(_index(table), ids)
        assert list(got) == want
        assert all(_same(got[i], _vec(int(i[1:]))) for i in got)
        assert [(r.name, r.levelname, r.getMessage()) for r in caplog.records] == [
            (_LOG, "WARNING", "stored body vectors unavailable (table is gone); encoding instead")]


def test_an_interrupt_is_not_swallowed():
    with pytest.raises(KeyboardInterrupt):
        A.stored_body_vectors(_index(_Table(KeyboardInterrupt())), ["a"])


# --- on top of it: body_vectors and the faceted list ---------------------------------------
def _creature(id_: str, name: str, type_: str, cr: float, body: str, page: int) -> Entity:
    return Entity(id=id_, name=name, kind="creature", type=type_, cr=cr, source_pdf="Mire.pdf",
                  pages=[page], raw_span=f"{name}. {body}", body_text=f"{name} {type_} {body}")


_VOCAB = ["undead", "crypt", "marsh", "ember", "plant", "moss"]
_CREATURES = [
    _creature("u-crypt", "Crypt Warden", "undead", 2, "guards the crypt", 3),
    _creature("u-marsh", "Bog Shade", "undead", 3, "haunts the marsh", 4),
    _creature("u-ember", "Ash Wight", "undead", 0.5, "ember in the marsh under moss", 5),
    _creature("u-old", "Elder Lich", "undead", 12, "rules the ember crypt", 6),
    _creature("p-moss", "Moss Heap", "plant", 2, "moss of the marsh", 7),
    _creature("p-dead", "Rot Bloom", "plant (undead)", 1, "crypt moss", 8),
]


def test_body_vectors_encode_only_what_the_store_lacks(tmp_path, monkeypatch):
    idx = build_index(tmp_path, monkeypatch, _VOCAB, entities=_CREATURES)
    idx.vs.tables["body"].delete("entity_id = 'u-marsh'")
    ents = [_CREATURES[2], _CREATURES[1], _CREATURES[0]]
    vecs = A.body_vectors(idx, ents)
    assert idx.emb.encoded == [A.vector_text(_CREATURES[1])]
    assert vecs.dtype == np.float32 and vecs.shape == (3, len(_VOCAB) + 1)
    assert all(_same(v, idx.emb.vec(A.vector_text(e))) for v, e in zip(vecs, ents, strict=True))
    idx.close()


def test_a_cr_range_or_a_list_request_is_a_faceted_list(tmp_path, monkeypatch):
    idx = build_index(tmp_path, monkeypatch, _VOCAB, entities=_CREATURES)

    class _NoResolver:
        def resolve(self, query):
            raise AssertionError("a faceted request never reaches the cascade")

    def ask(query: str) -> A.Answer:
        return A.answer_query(idx.cfg, idx, _NoResolver(), query)

    a = ask("undead of the crypt cr 1/2-3")
    facet = "{'cr_min': 0.5, 'cr_max': 3.0, 'types': ['undead'], 'type': 'undead'}"
    assert a.kind == "faceted" and a.text == (
        f"Matches ({facet}):\n\n"
        "  1. Crypt Warden  CR 2.0  undead  [Mire.pdf p.3]\n"
        "  2. Rot Bloom  CR 1.0  plant (undead)  [Mire.pdf p.8]\n"
        "  3. Bog Shade  CR 3.0  undead  [Mire.pdf p.4]\n"
        "  4. Ash Wight  CR 0.5  undead  [Mire.pdf p.5]")
    assert dataclasses.asdict(a) | {"text": ""} == {
        "kind": "faceted", "text": "", "stage": "", "entity": None, "citation": None,
        "resolved_from": None, "candidates": [],
        "data": {"filter": {"cr_min": 0.5, "cr_max": 3.0, "types": ["undead"], "type": "undead"},
                 "results": [
                     {"name": "Crypt Warden", "cr": 2.0, "type": "undead",
                      "citation": "[Mire.pdf p.3]"},
                     {"name": "Rot Bloom", "cr": 1.0, "type": "plant (undead)",
                      "citation": "[Mire.pdf p.8]"},
                     {"name": "Bog Shade", "cr": 3.0, "type": "undead",
                      "citation": "[Mire.pdf p.4]"},
                     {"name": "Ash Wight", "cr": 0.5, "type": "undead",
                      "citation": "[Mire.pdf p.5]"}]}}
    assert idx.emb.encoded == ["undead of the crypt cr 1/2-3"]       # the query; no body text

    both = ask("list every undead plant of the marsh")               # more types covered first
    assert [r["name"] for r in both.data["results"]] == [
        "Rot Bloom", "Bog Shade", "Moss Heap", "Ash Wight", "Crypt Warden"]
    assert both.data["filter"] == {"types": ["undead", "plant"], "type": "undead"}

    one = ask("which monsters are cr 12")
    assert one.data == {"filter": {"cr_min": 12.0, "cr_max": 12.0},
                        "results": [{"name": "Elder Lich", "cr": 12.0, "type": "undead",
                                     "citation": "[Mire.pdf p.6]"}]}

    none = ask("list all dragons cr 4-9")
    assert (none.kind, none.text) == ("faceted", "No dragon creatures in CR 4.0-9.0 in your library.")
    assert none.data == {"filter": {"cr_min": 4.0, "cr_max": 9.0, "types": ["dragon"],
                                    "type": "dragon"}, "results": []}
    assert ask("list all oozes").text == "No ooze creatures in your library."
    # quirk, pinned for the cleanup; free to fix deliberately
    assert ask("cr 20-30").text == "No  creatures in CR 20.0-30.0 in your library."
    idx.close()


def _foreign_table(tmp_path, name: str, vectors: list, typ=None):
    """A `body` table written straight through Arrow, as no ingest of ours writes it. The null
    tests rest on the locked lancedb and pyarrow storing a null (a vector or an element) and
    handing it back as written: if an upgrade changes that, the read must be checked again,
    not these tests loosened."""
    import lancedb

    typ = typ or pa.list_(pa.float32(), 4)
    ids = [chr(ord("a") + i) for i in range(len(vectors))]
    table = lancedb.connect(str(tmp_path / "foreign")).create_table(name, schema=pa.schema(
        [pa.field("entity_id", pa.string()), pa.field("vector", typ)]))
    table.add(pa.table({"entity_id": pa.array(ids), "vector": pa.array(vectors, typ)}))
    return SimpleNamespace(vs=SimpleNamespace(tables={"body": table})), ids


def test_a_null_inside_a_stored_vector_reads_as_nan(tmp_path):
    index, ids = _foreign_table(tmp_path, "null_element", [[1, None, 0, 0], [0.5] * 4])
    got = A.stored_body_vectors(index, ids)
    assert list(got) == ["a", "b"] and all(v.dtype == np.float32 for v in got.values())
    assert got["a"].tolist()[::2] == [1.0, 0.0] and np.isnan(got["a"][1])
    assert got["b"].tolist() == [0.5] * 4


def test_a_null_stored_vector_reads_as_a_lone_nan(tmp_path):
    index, ids = _foreign_table(tmp_path, "null_vector", [None, [0.5] * 4])
    got = A.stored_body_vectors(index, ids)
    # quirk, pinned for the cleanup; free to fix deliberately
    assert got["a"].shape == () and np.isnan(got["a"])
    assert got["b"].tolist() == [0.5] * 4


def test_stored_vectors_in_a_plain_list_column_read_the_same(tmp_path):
    index, ids = _foreign_table(tmp_path, "plain_list", [[1, 2, 3, 4], [5, 6, 7, 8]],
                                pa.list_(pa.float32()))
    got = A.stored_body_vectors(index, ids)
    assert [got[i].tolist() for i in ids] == [[1.0, 2.0, 3.0, 4.0], [5.0, 6.0, 7.0, 8.0]]
    assert all(v.dtype == np.float32 for v in got.values())

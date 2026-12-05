"""The suggestion pool on a real index (SQLite + LanceDB, a bag-of-words embedder): the
query is encoded once, for the recall, and the pool is scored with that same vector."""
from __future__ import annotations

import numpy as np

from src.answer import suggest as S
from src.ingest.entities import Entity
from tests._library import build_index

_VOCAB = ["marsh", "lantern", "hound", "frost", "warden", "sprite"]


def _creature(eid: str, name: str, body: str) -> Entity:
    return Entity(id=eid, name=name, kind="creature", type="fey", cr=1.0, source_pdf="Book.pdf",
                  pages=[1], raw_span=f"{name}. {body}", body_text=f"{name} fey {body}")


# new with the cleanup (not a pin of older behaviour): fails on code before it by design
def test_pool_on_a_real_index_encodes_the_query_once(tmp_path, monkeypatch):
    ents = [_creature("a", "Marsh Lantern", "A marsh sprite carrying a lantern."),
            _creature("b", "Frost Hound", "A hound of frost."),
            _creature("c", "Marsh Warden", "A warden of the marsh.")]
    idx = build_index(tmp_path, monkeypatch, _VOCAB, entities=ents)
    idx.cfg.suggest.min_score = 0.3
    query = "marsh lantern sprite"

    pool = S._retrieve_pool(idx.cfg, idx, query, {}, set())

    assert [s.entity.id for s in pool][:1] == ["a"]
    assert idx.emb.encoded.count(query) == 1                    # recall and scoring share it
    qv = idx.emb.vec(query)
    for s in pool:                                              # scored against stored vectors
        want = float(idx.emb.vec(s.entity.body_text) @ qv)
        assert abs(s.score - want) < 1e-6
    assert all(isinstance(s.score, float) for s in pool) and np.isfinite(qv).all()

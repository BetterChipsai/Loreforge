"""Hybrid entity search over a tiny real index (SQLite + LanceDB, bag-of-words embedder): the
fused order, the RRF scores and the per-retriever ranks a Hit carries, and what `k` means."""
from __future__ import annotations

import pytest

from src.ingest.entities import Entity
from src.retrieve.search import Hit
from tests._library import build_index

VOCAB = ["ember", "marsh", "warden", "lantern", "hound", "frost"]


def _ent(i, name, body, aliases=()):
    return Entity(id=f"e{i}", name=name, kind="creature", source_pdf="Book.pdf", pages=[i + 1],
                  body_text=body, aliases=list(aliases))


_ENTS = [_ent(0, "Ember Hound", "A hound of ember and ash that guards the forge."),
         _ent(1, "Marsh Warden", "The warden of the marsh carries a lantern.", ["Bog Keeper"]),
         _ent(2, "Lantern Wisp", "A lantern light drifting over the marsh at night."),
         _ent(3, "Frost Hound", "A hound of frost."),
         _ent(4, "Quiet Stone", "Nothing here matches any query word.")]


@pytest.fixture
def idx(tmp_path, monkeypatch):
    return build_index(tmp_path, monkeypatch, VOCAB, entities=_ENTS)


def _flat(hits):
    return [(h.entity.id, h.score, h.retrievers) for h in hits]


def test_hybrid_fuses_the_three_rankings_into_hits(idx):
    # rrf_k = 60: rank 1 in all three lists = 3/61, rank 2 in all three = 3/62
    assert _flat(idx.hybrid("marsh lantern", 2)) == [
        ("e2", 0.04918032786885246, {"fts": 1, "name": 1, "body": 1}),
        ("e1", 0.04838709677419355, {"fts": 2, "name": 2, "body": 2})]
    hits = idx.hybrid("marsh lantern", 2)
    assert all(isinstance(h, Hit) for h in hits)
    assert hits[0].entity == _ENTS[2] and hits[0].entity.citation() == "[Book.pdf p.3]"
    # a mixed ranking: e1 and e2 swap between the name and body lists
    assert _flat(idx.hybrid("ember hound of the marsh", 4)) == [
        ("e0", 0.04918032786885246, {"fts": 1, "name": 1, "body": 1}),
        ("e3", 0.04838709677419355, {"fts": 2, "name": 2, "body": 2}),
        ("e1", 0.047371031746031744, {"fts": 3, "name": 3, "body": 4}),
        ("e2", 0.04688263125763126, {"fts": 4, "name": 5, "body": 3})]


def test_hybrid_k_caps_the_hits_and_zero_or_none_mean_the_configured_final_k(idx):
    assert idx.cfg.retrieve.final_k == 5
    top2 = _flat(idx.hybrid("marsh lantern", 2))
    for k in (None, 0):
        hits = idx.hybrid("marsh lantern", k)
        assert len(hits) == 5 and _flat(hits)[:2] == top2
        assert {h.entity.id for h in hits} == {"e0", "e1", "e2", "e3", "e4"}
        assert all("fts" not in h.retrievers for h in hits[2:])      # dense-only stragglers
    assert _flat(idx.hybrid("marsh lantern")) == _flat(idx.hybrid("marsh lantern", None))
    assert len(idx.hybrid("marsh lantern", 1)) == 1
    idx.cfg.retrieve.final_k = 3
    assert len(idx.hybrid("marsh lantern", 0)) == 3 and len(idx.hybrid("marsh lantern", 4)) == 4


def test_entity_hits_pair_each_hit_with_its_cosine_and_encode_the_question_once(idx):
    idx.emb.encoded.clear()
    pairs = idx.entity_hits("marsh lantern", 2)
    assert _flat([h for h, _ in pairs]) == _flat(idx.hybrid("marsh lantern", 2))
    assert [round(cos, 5) for _, cos in pairs] == [1.0, 0.8165]
    assert idx.emb.encoded == ["marsh lantern"]
    assert idx.entity_hits("marsh lantern", 2)[0][0].retrievers == {"fts": 1, "name": 1, "body": 1}


# new with the cleanup (not a pin of older behaviour): fails on code before it by design
def test_qvec_is_the_vector_the_retrievers_use_and_costs_no_second_encode(idx):
    idx.emb.encoded.clear()
    qv = idx.qvec("marsh lantern")
    assert qv is idx.qvec("marsh lantern")
    assert qv is idx.passage_candidates("marsh lantern", 2).qv
    idx.hybrid("marsh lantern", 2)
    assert idx.emb.encoded == ["marsh lantern"]
    assert (qv == idx.emb.vec("marsh lantern")).all()
    assert idx.qvec("frost hound") is not qv and idx.emb.encoded == ["marsh lantern", "frost hound"]
    idx.dense("name", "marsh lantern", 1)       # only the last question is kept: encoded again
    assert idx.emb.encoded == ["marsh lantern", "frost hound", "marsh lantern"]


def test_a_hit_is_an_entity_a_score_and_its_retriever_ranks():
    a = Hit(_ENTS[0], 0.25, retrievers={"fts": 2})
    b = Hit(entity=_ENTS[1], score=0.5)
    assert (a.entity, a.score, a.retrievers) == (_ENTS[0], 0.25, {"fts": 2})
    assert b.retrievers == {} and b.retrievers is not Hit(_ENTS[1], 0.5).retrievers

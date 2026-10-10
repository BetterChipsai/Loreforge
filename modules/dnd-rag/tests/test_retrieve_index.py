"""Index plumbing for grounded Q&A over a tiny real index (SQLite + LanceDB in a temp dir,
bag-of-words embedder): stored vectors are fetched by id instead of re-encoding, reading-order
neighbours, book length, library word frequencies."""
from __future__ import annotations

import numpy as np
import pytest

from src.ingest.chunk import Passage
from src.ingest.entities import Entity
from tests._library import build_index

VOCAB = ["grappl", "athletics", "strength", "climb", "swim", "injur", "madness"]


def _p(pdf, page, i, text):
    return Passage(f"{pdf[0].lower()}-p{page}-c{i}", pdf, page, text)


_LIB = [_p("A.pdf", 1, 0, "Climb and swim rules for the wilds."),
        _p("A.pdf", 1, 1, "Grappling needs a free hand and an Athletics check."),
        _p("A.pdf", 2, 0, "Escaping a grapple uses Athletics or Acrobatics."),
        _p("A.pdf", 4, 0, "Madness lingers. Injuries heal slowly."),
        _p("B.pdf", 7, 0, "Grappled creatures in this book."),
        _p("B.pdf", 8, 0, "A climb check. Swim speed. A festering injury from a rusty blade.")]


@pytest.fixture
def idx(tmp_path, monkeypatch):
    return build_index(tmp_path, monkeypatch, VOCAB, _LIB)


def test_fetch_returns_stored_vectors_by_id(idx):
    got = idx.vs.fetch("passage", ["a-p1-c1", "b-p7-c0", "missing", "a-p1-c1"])
    assert set(got) == {"a-p1-c1", "b-p7-c0"}                      # unknown ids left out
    assert np.allclose(got["a-p1-c1"], idx.emb.vec(_LIB[1].text))


def test_candidates_are_scored_from_stored_vectors_not_reencoded(idx):
    idx.emb.encoded.clear()
    c = idx.passage_candidates("How does grappling work?", 2)
    assert idx.emb.encoded == ["How does grappling work?"]      # only the question is encoded
    qv = idx.emb.vec("How does grappling work?")
    assert c.passages and all(
        abs(p.score - float(idx.emb.vec(p.text) @ qv)) < 1e-5 for p in c.passages)
    assert set(c.lex_rank) <= {p.id for p in c.passages} and min(c.lex_rank.values()) == 1
    ids = [p.id for p in c.passages]
    assert ids[: len(c.lex_rank)] == sorted(c.lex_rank, key=c.lex_rank.get)   # BM25 order first


def test_one_question_is_encoded_once_across_retrievers(idx):
    idx.emb.encoded.clear()
    idx.passage_candidates("grappling", 3)
    idx.hybrid("grappling", 3)
    assert idx.emb.encoded == ["grappling"]


def test_reading_order_stays_inside_the_file(idx):
    order = [p.id for _, p in idx.reading_order("a-p1-c1", 2, 5)]
    assert order == ["a-p1-c0", "a-p1-c1", "a-p2-c0", "a-p4-c0"]   # B.pdf never mixed in
    assert [p.id for _, p in idx.reading_order("b-p7-c0", 1, 0)] == ["b-p7-c0"]  # file start
    assert idx.reading_order("nope", 1, 1) == []
    assert idx.last_page("A.pdf") == 4 and idx.last_page("C.pdf") == 0


def test_term_df_counts_passages_per_stem(idx):
    assert idx.term_df("injury") == 2          # 'injuries' (A p.4) + 'injury' (B p.8)
    assert idx.term_df("grappl") == 2          # grappling + grappled; 'grapple' is its own stem
    assert idx.term_df("grapple") == 1
    assert idx.term_df("zzzzz") == 0


def test_term_df_counts_a_passage_once_whatever_inflections_it_holds(tmp_path, monkeypatch):
    # regression: per-inflection doc counts were summed, so a passage holding both 'injury' and
    # 'injuries' counted twice and common question words looked commoner than they are
    lib = [_p("A.pdf", 1, 0, "An injury, or several injuries, heal slowly."),
           _p("A.pdf", 2, 0, "Injuries linger."), _p("A.pdf", 3, 0, "Spells and a spell.")]
    idx = build_index(tmp_path, monkeypatch, VOCAB, lib)
    assert idx.term_df("injury") == 2 and idx.term_df("spell") == 1


def test_passage_bm25_matches_the_word_as_typed(tmp_path, monkeypatch):
    # regression: 'ranged' was searched as the exact term "rang" and matched nothing
    lib = [_p("A.pdf", 1, 0, "Ranged weapons use Dexterity."), _p("A.pdf", 2, 0, "Rangers.")]
    idx = build_index(tmp_path, monkeypatch, VOCAB, lib)
    assert idx.passage_candidates("Explain ranged.", 5).lex_rank == {"a-p1-c0": 1}


def test_entity_hits_use_stored_body_vectors(tmp_path, monkeypatch):
    e = Entity(id="v-1", name="Grapple Master", kind="creature", source_pdf="V.pdf", pages=[3],
               raw_span="Grapple Master. Armor Class 15.", body_text="grappling athletics brute")
    idx = build_index(tmp_path, monkeypatch, VOCAB, entities=[e])
    idx.emb.encoded.clear()
    (hit, cos), = idx.entity_hits("grappling", 4)
    assert hit.entity.id == "v-1" and idx.emb.encoded == ["grappling"]
    assert cos == pytest.approx(float(idx.emb.vec(e.body_text) @ idx.emb.vec("grappling")))


def test_entity_without_a_stored_body_vector_is_encoded_from_its_ingest_text(tmp_path,
                                                                              monkeypatch):
    e = Entity(id="v-1", name="Grapple Master", kind="creature", source_pdf="V.pdf", pages=[3],
               raw_span="Grapple Master. A grappling brute.")
    idx = build_index(tmp_path, monkeypatch, VOCAB, entities=[e])
    idx.vs.tables["body"].delete("entity_id = 'v-1'")
    idx.emb.encoded.clear()
    (hit, cos), = idx.entity_hits("grappling", 4)
    assert idx.emb.encoded == ["grappling", e.raw_span] and cos > 0.5

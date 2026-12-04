"""Grounded suggestion chatbot: the LLM may only pick from the retrieved pool, never
invent. Offline — synthetic entities, a model-free fake index, LLM seam monkeypatched.
"""
from __future__ import annotations

import numpy as np

from src.answer import llm
from src.answer.suggest import ChatSession, suggest_turn
from src.config import Config
from src.index import db
from src.ingest.entities import Entity

# --- a tiny deterministic "embedder": bag-of-words cosine over a fixed vocabulary -----
VOCAB = ["fey", "fairy", "dragon", "undead", "rogue", "stealth", "item", "whimsical",
         "spooky", "tough", "powerful", "construct", "cloak", "trinket", "charm"]


def _vec(text: str) -> np.ndarray:
    v = np.zeros(len(VOCAB), dtype=np.float32)
    t = (text or "").lower()
    for i, w in enumerate(VOCAB):
        if w in t:
            v[i] = 1.0
    n = float(np.linalg.norm(v))
    return v / n if n else v


class _FakeEmb:
    def encode_one(self, t: str) -> np.ndarray:
        return _vec(t)

    def encode(self, texts: list[str]) -> np.ndarray:
        return np.stack([_vec(t) for t in texts]) if texts else np.zeros((0, len(VOCAB)))


class _Hit:
    def __init__(self, e: Entity):
        self.entity = e
        self.score = 0.0


class _FakeIndex:
    """Only the surface suggest.py touches: hybrid(), emb, con."""
    def __init__(self, con, ents: list[Entity]):
        self.con = con
        self.emb = _FakeEmb()
        self._ents = ents

    def hybrid(self, query: str, k=None):
        return [_Hit(e) for e in self._ents]

    def qvec(self, query: str) -> np.ndarray:
        return self.emb.encode_one(query)


def _cfg(tmp_path) -> Config:
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.pdf_dir = "pdfs"
    cfg.paths.index_dir = "index"
    cfg.paths.reports_dir = "reports"
    (tmp_path / "pdfs").mkdir(parents=True, exist_ok=True)
    return cfg


def _entities() -> list[Entity]:
    return [
        Entity(id="whimsy", name="Whimsy Wyrmling", kind="creature", type="dragon",
               source_pdf="Fey.pdf", pages=[3], cr=3.0, ac=13, hp=33,
               raw_span="Whimsy Wyrmling. A whimsical fey fairy dragon.",
               body_text="a whimsical fey fairy dragon of the feywild"),
        Entity(id="gloom", name="Gloom Serpent", kind="creature", type="dragon",
               source_pdf="Dark.pdf", pages=[7], cr=12.0, ac=18, hp=190,
               raw_span="Gloom Serpent. A spooky undead dragon.",
               body_text="a spooky undead dragon"),
        Entity(id="golem", name="Stone Golem", kind="creature", type="construct",
               source_pdf="Con.pdf", pages=[1], cr=5.0, ac=17, hp=170,
               raw_span="Stone Golem.", body_text="a tough powerful construct"),
        Entity(id="cloak", name="Sneaks Cloak", kind="item", item_type="wondrous item",
               rarity="rare", source_pdf="Loot.pdf", pages=[2],
               raw_span="Sneaks Cloak.", body_text="a rogue stealth item cloak"),
        Entity(id="charm", name="Dragon Charm", kind="item", item_type="wondrous item",
               source_pdf="Loot.pdf", pages=[9],
               raw_span="Dragon Charm.", body_text="a dragon charm item trinket"),
    ]


def _make_index(tmp_path):
    cfg = _cfg(tmp_path)
    ents = _entities()
    con = db.connect(cfg.index_dir)
    for e in ents:
        db.upsert_entity(con, e)
    con.commit()
    return cfg, _FakeIndex(con, ents)


def _stub(monkeypatch, *, select, condense=None):
    calls = {"systems": []}

    def fake(cfg, system, prompt):
        calls["systems"].append(system)
        if "search query" in system:          # _CONDENSE_SYSTEM
            return condense
        return select                          # _SELECT_SYSTEM

    monkeypatch.setattr(llm, "complete_json", fake)
    return calls


def test_no_invention_out_of_range_pick_dropped(tmp_path, monkeypatch):
    cfg, idx = _make_index(tmp_path)
    # valid pick (1) + an invented out-of-range pick (99)
    _stub(monkeypatch, select=[{"i": 1, "reason": "fits the theme"},
                               {"i": 99, "reason": "an entity that does not exist"}])
    res = suggest_turn(cfg, idx, ChatSession(id="t"), "a fairy-like dragon")
    assert res.kind == "suggestion"
    assert [s.entity.name for s in res.suggestions] == ["Whimsy Wyrmling"]  # 99 dropped


def test_empty_pool_refuses_without_calling_llm(tmp_path, monkeypatch):
    cfg, idx = _make_index(tmp_path)
    calls = _stub(monkeypatch, select=[{"i": 1, "reason": "x"}])
    res = suggest_turn(cfg, idx, ChatSession(id="t"), "xyzzy plutonium reactor core")
    assert res.kind == "not_found"
    assert not res.suggestions
    assert calls["systems"] == []            # LLM never consulted when nothing matches


def test_reason_sanitation_strips_fabricated_number(tmp_path, monkeypatch):
    cfg, idx = _make_index(tmp_path)
    _stub(monkeypatch, select=[{"i": 1, "reason": "a whimsical dragon that fits. It has AC 99."}])
    res = suggest_turn(cfg, idx, ChatSession(id="t"), "a fairy fey dragon")
    s = res.suggestions[0]
    assert s.entity.name == "Whimsy Wyrmling"       # entity kept
    assert "99" not in s.reason                      # fabricated stat sentence dropped
    assert "whimsical" in s.reason                   # thematic sentence survives


def test_no_llm_fallback_returns_ranked_matches(tmp_path, monkeypatch):
    cfg, idx = _make_index(tmp_path)
    _stub(monkeypatch, select=None)                  # LLM unreachable / unparseable
    res = suggest_turn(cfg, idx, ChatSession(id="t"), "a fey fairy dragon")
    assert res.kind == "suggestion"
    names = [s.entity.name for s in res.suggestions]
    assert names and names[0] == "Whimsy Wyrmling"
    # honest: no rationale invented — an entry only partly evidencing 'fey' + 'dragon' (fey
    # is in its body text only, which is no match) carries the deterministic evidence line
    assert [s.reason for s in res.suggestions] == [
        "Matches: dragon (type); mentioned only in its text: fey (“fey”)"]


def test_multiturn_excludes_already_shown(tmp_path, monkeypatch):
    cfg, idx = _make_index(tmp_path)
    # condense query keeps BOTH dragons above the floor, so ONLY exclude_shown removes Whimsy
    calls = _stub(monkeypatch, select=[{"i": 1, "reason": "fits"}],
                  condense={"query": "spooky fey dragon", "exclude_shown": True})
    session = ChatSession(id="t")

    r1 = suggest_turn(cfg, idx, session, "a fairy fey dragon")
    assert r1.suggestions[0].entity.name == "Whimsy Wyrmling"
    assert calls["systems"] == [_only_select()]      # no condense on the first turn

    r2 = suggest_turn(cfg, idx, session, "something else")
    shown2 = [s.entity.name for s in r2.suggestions]
    assert "Whimsy Wyrmling" not in shown2           # excluded via exclude_shown
    assert "Gloom Serpent" in shown2
    assert any("search query" in s for s in calls["systems"])  # condense ran on turn 2


def test_facet_narrowing_to_creatures(tmp_path, monkeypatch):
    cfg, idx = _make_index(tmp_path)
    _stub(monkeypatch, select=None)                  # retrieval-only, pure facet+cosine
    res = suggest_turn(cfg, idx, ChatSession(id="t"), "a dragon")
    names = [s.entity.name for s in res.suggestions]
    assert names                                     # dragons surface
    assert all(s.entity.kind == "creature" for s in res.suggestions)
    assert "Dragon Charm" not in names               # the item is filtered out by type/kind


def _only_select() -> str:
    from src.answer.suggest import _select_system
    return _select_system(Config().suggest.max_suggestions)


def test_select_accepts_object_shaped_picks(tmp_path, monkeypatch):
    # Ollama's JSON mode returns objects: a single pick, or the list wrapped in a key
    cfg, idx = _make_index(tmp_path)
    # (a reason calling it 'fey' would be cut: its fey evidence is a body mention only)
    for shape in ({"i": 1, "reason": "a whimsical dragon"},
                  {"picks": [{"i": 1, "reason": "a whimsical dragon"}]}):
        _stub(monkeypatch, select=shape)
        res = suggest_turn(cfg, idx, ChatSession(id="t"), "a fairy fey dragon")
        assert res.suggestions[0].entity.name == "Whimsy Wyrmling"
        assert res.suggestions[0].reason == "a whimsical dragon"    # reason kept, not dropped


def test_reason_starting_with_a_capital_is_not_treated_as_a_proper_noun():
    from src.answer.suggest import _safe_reason
    e = _entities()[0]
    assert _safe_reason("Fits the fey theme. It has AC 99.", e) == "Fits the fey theme."


def test_retrieval_query_strips_request_filler():
    from src.answer.suggest import _retrieval_query
    assert _retrieval_query("suggest a fey dragon for my party") == "a fey dragon"
    assert _retrieval_query("give me a random tavern rumor") == "a random tavern rumor"
    assert _retrieval_query("a boss for a level 5 party") == "a boss for a level 5 party"

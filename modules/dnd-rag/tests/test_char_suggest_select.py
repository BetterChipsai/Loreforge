"""Characterization of a suggestion turn's planning and selection, pinned before fallbacks
and argument defaults nobody used were removed from suggest.py: the facets a request (or the
condensed follow-up) yields and the kinds / types read from them, the subject-word gate keyed
on the pool's NAMES (possessives and British spelling folded), which picks of the selector
count, and the wording of the reply header. Offline — synthetic entities with chosen cosines,
LLM stubbed.
"""
from __future__ import annotations

import pytest

from src.answer import llm
from src.answer import suggest as S
from src.ingest.entities import Entity, TableRow
from tests.test_suggest_pool import _creature, _other, _setup, _stub_llm, _v


def _table(id_: str, name: str, texts: list[str]) -> Entity:
    rows = [TableRow(lo=k, hi=k, text=t) for k, t in enumerate(texts, 1)]
    return Entity(id=id_, name=name, kind="table", source_pdf=f"{id_}.pdf", pages=[4],
                  die=f"1d{len(texts)}", rows=rows,
                  raw_span="\n".join(f"{r.lo}  {r.text}" for r in rows),
                  body_text=name + ". " + " ".join(r.text for r in rows))


def _cards(res: S.SuggestionResult) -> list[tuple[str, str]]:
    return [(s.entity.id, s.reason) for s in res.suggestions]


def _small_library(tmp_path):
    """Names the soft-type rules read: 'giant spider' is a beast, 'faerie fire' a spell."""
    return _setup(tmp_path, [(_creature("gs", "Giant Spider", "beast"), _v(0.6)),
                             (_other("ff", "Faerie Fire", "spell"), _v(0.6, 2))])


# --- query planning: facets, and the kinds / types read from them --------------------------
@pytest.mark.parametrize(("message", "facets", "kinds", "types", "all_types"), [
    ("", {}, None, [], []),
    ("a fey dragon",
     {"types": ["fey", "dragon"], "type": "fey", "kinds": {"creature"}, "kind": "creature",
      "phrase": ["fey", "dragon"]},
     {"creature"}, ["fey", "dragon"], ["fey", "dragon"]),
    ("dragons and giants",
     {"types": ["dragon", "giant"], "type": "dragon", "any_type": True, "kinds": {"creature"},
      "kind": "creature"},
     {"creature"}, ["dragon", "giant"], []),
    ("a giant spider for a cave", {"kinds": {"creature"}, "kind": "creature"},
     {"creature"}, [], []),
    ("faerie fire", {}, None, [], []),
    ("magic items for a rogue", {"kinds": {"item"}, "kind": "item"}, {"item"}, [], []),
    ("a dragon loot table", {"kinds": {"table"}, "kind": "table"}, {"table"}, [], []),
    ("loot for a goblin encounter", {"kinds": {"item", "table"}}, {"item", "table"}, [], []),
    ("an encounter with a dragon",
     {"types": ["dragon"], "type": "dragon", "kinds": {"creature", "table"}},
     {"creature", "table"}, ["dragon"], []),
    ("a goblin boss with loot", {"kinds": {"creature", "item", "table"}},
     {"creature", "item", "table"}, [], []),
    ("something spooky cr 3-5", {"cr_min": 3.0, "cr_max": 5.0}, None, [], []),
    ("an undead giant brute cr 1/2",
     {"cr_min": 0.5, "cr_max": 0.5, "types": ["undead", "giant"], "type": "undead",
      "kinds": {"creature"}, "kind": "creature", "phrase": ["undead", "giant"]},
     {"creature"}, ["undead", "giant"], ["undead", "giant"]),
    ("spells for a boss encounter", {"kinds": {"spell"}, "kind": "spell"}, {"spell"}, [], []),
    ("a fey-dragon swarm",
     {"types": ["fey", "dragon", "swarm"], "type": "fey", "kinds": {"creature"},
      "kind": "creature", "phrase": ["fey", "dragon", "swarm"]},
     {"creature"}, ["fey", "dragon", "swarm"], ["fey", "dragon", "swarm"]),
    ("a fey dragon and its hoard",
     {"types": ["fey", "dragon"], "type": "fey", "kinds": {"creature", "item", "table"},
      "phrase": ["fey", "dragon"]},
     {"creature", "item", "table"}, ["fey", "dragon"], ["fey", "dragon"]),
])
def test_first_turn_facets_and_the_kinds_and_types_read_from_them(
        tmp_path, monkeypatch, message, facets, kinds, types, all_types):
    cfg, idx = _small_library(tmp_path)
    calls = _stub_llm(monkeypatch, {"query": "never asked"})
    query, got, exclude = S._plan_query(cfg, idx, S.ChatSession(id="t"), message)
    assert (query, got, exclude) == (message, facets, False)
    assert calls == []                                      # a first turn is never condensed
    assert S._kind_set(got) == kinds
    assert S._types(got) == types
    assert S._all_types(got) == all_types
    assert S._local_facets(message, idx.con) == facets


@pytest.mark.parametrize(("data", "query", "facets", "exclude", "kinds", "types", "all_types"), [
    # the model's kind and CR bounds win over what the rewritten query itself says
    ({"query": " tough dragon ", "kind": "item", "cr_min": 3, "cr_max": 5.5,
      "exclude_shown": True},
     "tough dragon",
     {"kind": "item", "kinds": {"item"}, "cr_min": 3.0, "cr_max": 5.5, "types": ["dragon"],
      "type": "dragon"},
     True, {"item"}, [], []),
    ({"query": "tough fey dragon", "kind": "creature", "cr_min": "3", "cr_max": None,
      "exclude_shown": False},
     "tough fey dragon",
     {"kind": "creature", "kinds": {"creature"}, "types": ["fey", "dragon"], "type": "fey",
      "phrase": ["fey", "dragon"]},
     False, {"creature"}, ["fey", "dragon"], ["fey", "dragon"]),
    ({"query": "loot for a dragon hoard", "kind": "table"}, "loot for a dragon hoard",
     {"kind": "table", "kinds": {"table"}}, False, {"table"}, [], []),
    ({"query": "magic items for a rogue", "kind": "creature"}, "magic items for a rogue",
     {"kind": "creature", "kinds": {"creature"}}, False, {"creature"}, [], []),
    ({"query": "a dragon or a giant", "kind": None, "cr_max": 4}, "a dragon or a giant",
     {"cr_max": 4.0, "types": ["dragon", "giant"], "type": "dragon", "any_type": True,
      "kinds": {"creature"}, "kind": "creature"},
     False, {"creature"}, ["dragon", "giant"], []),
    # a blank query, an unknown kind, no usable answer: the message as written
    # quirk, pinned for the cleanup; free to fix deliberately (true read as CR 1)
    ({"query": "  ", "kind": "villain", "cr_min": True}, "something tougher",
     {"cr_min": 1.0}, False, None, [], []),
    (["not", "an", "object"], "something tougher", {}, False, None, [], []),
    (None, "something tougher", {}, False, None, [], []),
])
def test_follow_up_facets_condensed_hints_first_then_the_querys_own(
        tmp_path, monkeypatch, data, query, facets, exclude, kinds, types, all_types):
    cfg, idx = _small_library(tmp_path)
    calls = _stub_llm(monkeypatch, data)
    session = S.ChatSession(id="t", turns=[S.Turn(query="a fey dragon", shown_ids=["gs"])])
    assert S._plan_query(cfg, idx, session, "something tougher") == (query, facets, exclude)
    assert [system for system, _ in calls] == [S._CONDENSE_SYSTEM]
    assert S._kind_set(facets) == kinds
    assert S._types(facets) == types
    assert S._all_types(facets) == all_types


def test_condensed_kind_and_exclusion_shape_the_turn(tmp_path, monkeypatch):
    cfg, idx = _setup(tmp_path, [
        (_creature("rd", "Red Dragon", "dragon", cr=4.0), _v(0.62)),
        (_other("ds", "Dragon Scale Buckler", "item", body="A dragon scale."), _v(0.60, 2)),
        (_other("dt", "Dragon Tooth Dagger", "item", body="A dragon tooth."), _v(0.58, 3)),
    ])

    def fake(cfg, system, prompt):
        if system == S._CONDENSE_SYSTEM:
            return {"query": "dragon gear", "kind": "item", "exclude_shown": True}
        return None                                         # no selector: retrieval-only

    monkeypatch.setattr(llm, "complete_json", fake)
    session = S.ChatSession(id="t", turns=[S.Turn(query="a dragon", shown_ids=["rd", "ds"])])
    res = S.suggest_turn(cfg, idx, session, "what would it carry")
    assert (res.kind, res.reply, res.query_used) == \
        ("suggestion", "Here is 1 from your library:", "dragon gear")
    assert _cards(res) == [("dt", "Matches: dragon (name)")]
    assert [(t.query, t.shown_ids) for t in session.turns] == \
        [("a dragon", ["rd", "ds"]), ("dragon gear", ["dt"])]


# --- the subject-word gate: on only where a pool NAME holds a subject word -----------------
def _rumour_tables(tmp_path, named: bool):
    ents = [(_table("dw", "Dockside Whispers", ["A sailor saw lights.", "The tavern cellar "
                                                "floods.", "A cat talks.", "Nets go missing."]),
             _v(0.60)),
            (_table("mg", "Market Gossip", ["The baker lies.", "Eggs cost double.",
                                            "A goose bit the reeve.", "Rain is due."]),
             _v(0.59, 2)),
            (_table("il", "the innkeeper's ledger", ["Unpaid tabs.", "A torn page.",
                                                     "Wine stains.", "A pressed flower."]),
             _v(0.58, 3))]
    if named:
        ents.append((_table("tr", "TAVERN RUMOURS", ["The well is dry.", "A stranger pays in "
                                                     "old coin.", "The miller sleepwalks.",
                                                     "Owls gather."]), _v(0.57, 4)))
    return _setup(tmp_path, ents)


@pytest.mark.parametrize(("named", "picks", "cards"), [
    # 'tavern' only in a row of one table: no entry is NAMED for the request, the gate is off
    (False, None, [("dw", "Matches: tavern (text)"), ("mg", ""), ("il", "")]),
    (False, {"picks": []}, [("dw", "Matches: tavern (text)"), ("mg", ""), ("il", "")]),
    (False, {"picks": [{"i": 2, "reason": "The baker lies."}]},
     [("mg", "The baker lies."), ("dw", "Matches: tavern (text)"), ("il", "")]),
    # a table named for it ('RUMOURS' ~ rumor): an added entry must hold a subject word
    (True, None, [("dw", "Matches: tavern (text)"),
                  ("tr", "Matches: tavern (name), rumor (name)")]),
    (True, {"picks": []}, [("dw", "Matches: tavern (text)"),
                           ("tr", "Matches: tavern (name), rumor (name)")]),
    (True, {"picks": [{"i": 2, "reason": "The baker lies."}]},
     [("mg", "The baker lies."), ("dw", "Matches: tavern (text)"),
      ("tr", "Matches: tavern (name), rumor (name)")]),
])
def test_subject_word_gate_follows_the_pools_names(tmp_path, monkeypatch, named, picks, cards):
    cfg, idx = _rumour_tables(tmp_path, named)
    _stub_llm(monkeypatch, picks)
    assert S._request_terms("a random tavern rumor") == [("tavern", "tavern"), ("rumor", "rumor")]
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a random tavern rumor")
    assert _cards(res) == cards
    assert res.reply == f"Here are {len(cards)} from your library:"


def test_subject_word_gate_reads_names_without_possessives_or_plurals(tmp_path, monkeypatch):
    cfg, idx = _rumour_tables(tmp_path, named=False)
    _stub_llm(monkeypatch, None)
    assert S._request_terms("rumours about innkeepers") == \
        [("rumours", "rumor"), ("innkeepers", "innkeeper")]
    for message, word in (("an innkeeper rumour", "innkeeper"),
                          ("rumours about innkeepers", "innkeepers")):
        res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), message)
        assert _cards(res) == [("il", f"Matches: {word} (name)")]       # the gate is on
        assert res.reply == "Here is 1 from your library:"


# --- the selector's picks ------------------------------------------------------------------
_ITEMS = [("Brass Lantern", "It glows amber."), ("Reed Flute", "It hums at dusk."),
          ("Salt Charm", "It wards off damp."), ("Tin Whistle", "It is shrill."),
          ("Wax Seal", "It never cracks."), ("Oak Token", "It is carved."),
          ("Bone Die", "It lands on six.")]
_PICKS = ["junk", 7, None,
          {"i": 2, "reason": "It hums at dusk."},
          {"i": 2, "reason": "Again."},                     # the same entry twice
          {"i": 0, "reason": "x"}, {"i": 8, "reason": "x"},  # out of range
          {"i": "1", "reason": "x"}, {"reason": "x"},       # no entry number
          {"i": 5, "reason": 7},                            # a reason that is no text
          {"i": 1, "reason": "It glows amber and costs 500 gp."},   # a number it lacks
          {"i": 7},
          {"i": 3, "reason": "It wards off damp."},
          {"i": 4, "reason": "Shrill."}]


@pytest.mark.parametrize(("n", "picks", "cards"), [
    (5, _PICKS, [("i1", "It hums at dusk."), ("i4", ""), ("i0", ""), ("i6", ""),
                 ("i2", "It wards off damp.")]),
    (5, {"picks": _PICKS}, [("i1", "It hums at dusk."), ("i4", ""), ("i0", ""), ("i6", ""),
                            ("i2", "It wards off damp.")]),
    (3, _PICKS, [("i1", "It hums at dusk."), ("i4", ""), ("i0", "")]),
    (5, {"i": 4, "reason": "It is shrill."}, [("i3", "It is shrill."), ("i0", ""), ("i1", "")]),
    (5, {"picks": [{"i": 6, "reason": ""}]}, [("i5", ""), ("i0", ""), ("i1", "")]),
    # no list of picks at all: retrieval-only, the closest entries
    (5, {"note": "none"}, [("i0", ""), ("i1", ""), ("i2", ""), ("i3", ""), ("i4", "")]),
    (3, "nonsense", [("i0", ""), ("i1", ""), ("i2", "")]),
])
def test_picks_count_once_in_pick_order_up_to_the_limit(tmp_path, monkeypatch, n, picks, cards):
    cfg, idx = _setup(tmp_path, [(_other(f"i{k}", name, "item", body=body),
                                  _v(0.62 - k * 0.01, k + 1))
                                 for k, (name, body) in enumerate(_ITEMS)])
    cfg.suggest.max_suggestions = n
    calls = _stub_llm(monkeypatch, picks)
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "magic items for a rogue")
    assert _cards(res) == cards
    assert res.reply == f"Here are {len(cards)} from your library:"
    assert [system for system, _ in calls] == [S._select_system(n)]


# --- the reply header ----------------------------------------------------------------------
def _picked(tier: int, flagged: bool = False) -> S.Suggestion:
    return S.Suggestion(entity=_creature("c", "Pond Warden", "beast"), reason="", summary="",
                        score=0.6, tier=tier, flagged=flagged)


def test_reply_header_wording():
    two, three = ["fey", "dragon"], ["undead", "giant", "dragon"]
    assert S._reply([], [], [], {}, excluded=False) == "No close fit in your library."
    assert S._reply([], [], [], {}, excluded=True) == "No close fit in your library."
    one, pair = [_picked(0)], [_picked(0), _picked(2)]
    assert S._reply(one, one, [], {}, excluded=False) == "Here is 1 from your library:"
    assert S._reply(pair, pair, [], {}, excluded=True) == "Here are 2 from your library:"
    assert S._reply(pair, pair, two, {}, excluded=False) == \
        "Here are 2 from your library (1 matches all of: fey, dragon):"
    assert S._reply(one * 2, pair, three, {}, excluded=False) == \
        "Here are 2 from your library (2 match all of: undead, giant, dragon):"
    flagged = [_picked(0, flagged=True)]
    assert S._reply(flagged, flagged, [], {}, excluded=False) == \
        "Only flagged match in your library — check it against the cited page:"
    assert S._reply(flagged * 2, flagged, [], {}, excluded=False) == \
        "Only flagged matches in your library — check each against the cited page:"
    # no pool entry evidences every requested type
    partial = [_picked(2)]
    assert S._reply(partial, partial, two, {}, excluded=False) == \
        "No close match in your library is both fey and dragon — closest partial matches:"
    assert S._reply([], partial, two, {}, excluded=False) == \
        "No close match in your library is both fey and dragon."
    assert S._reply([], partial, three, {}, excluded=True) == \
        "No other close match in your library is all of undead, giant and dragon."


@pytest.mark.parametrize(("facets", "phrase"), [
    ({}, ""),
    ({"cr_min": 3.0, "cr_max": 3.0}, " at CR 3"),
    ({"cr_min": 0.5}, " at CR 1/2 or higher"),
    ({"cr_max": 0.125}, " at CR 1/8 or lower"),
    ({"cr_min": 1.0, "cr_max": 4.0}, " in CR 1–4"),
    ({"cr_min": 2.5, "cr_max": 3.0}, " in CR 2.5–3"),
])
def test_reply_header_names_the_cr_range_no_match_was_found_in(facets, phrase):
    assert S._cr_phrase(facets) == phrase
    partial = [_picked(3)]
    assert S._reply([], partial, ["fey", "dragon"], facets, excluded=False) == \
        f"No close match in your library is both fey and dragon{phrase}."
    assert S._reply([], partial, ["fey", "dragon"], facets, excluded=True) == \
        f"No other close match in your library is both fey and dragon{phrase}."

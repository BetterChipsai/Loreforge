"""Suggestion pool: multi-type facets (library-derived soft types), kind sets, stored-vector
scoring, typed universe + name-head candidates, evidence tiers, the relaxed floor, content
dedupe, the select prompt's Matches line / KWIC snippet, deterministic backfill and the honest
reply. Offline — synthetic entities with chosen cosines, a fake vector store, LLM stubbed.
"""
from __future__ import annotations

import math
import re
from types import SimpleNamespace

import numpy as np

from src.answer import answer as A
from src.answer import llm
from src.answer import suggest as S
from src.config import Config
from src.index import db
from src.ingest.entities import Entity, NamedText

DIM = 8
Q = np.eye(DIM, dtype=np.float32)[0]                   # every query embeds to this


def _v(cos: float, axis: int = 1) -> np.ndarray:
    """A unit vector at cosine `cos` to Q, tilted along `axis`. Entries on different axes are
    distinct content (mutual cosine cos1*cos2); on the same axis with close cosines they are
    near-identical — what the content dedupe merges."""
    v = np.zeros(DIM, dtype=np.float32)
    v[0], v[axis] = cos, math.sqrt(1 - cos * cos)
    return v


class _Query:                                          # LanceDB query-builder surface used
    def __init__(self, vecs: dict):
        self.vecs, self.ids = vecs, []

    def where(self, clause: str):
        self.ids = [x.replace("''", "'") for x in re.findall(r"'((?:[^']|'')*)'", clause)]
        return self

    def select(self, cols):
        return self

    def limit(self, n):
        return self

    def to_arrow(self):
        import pyarrow as pa

        ids = [i for i in self.ids if i in self.vecs]
        return pa.table({"entity_id": pa.array(ids, pa.string()),
                         "vector": pa.array([self.vecs[i].tolist() for i in ids],
                                            pa.list_(pa.float32(), DIM))})

    def to_list(self):
        return self.to_arrow().to_pylist()             # what LanceDB's builder does


class _Table:
    def __init__(self, vecs: dict):
        self.vecs = vecs

    def search(self):
        return _Query(self.vecs)


class _Emb:
    def __init__(self, by_text: dict | None = None):
        self.by_text, self.queries, self.encoded = by_text or {}, [], []

    def encode_one(self, text: str) -> np.ndarray:
        self.queries.append(text)
        return Q

    def encode(self, texts: list[str]) -> np.ndarray:
        self.encoded += list(texts)
        return np.stack([self.by_text[t] for t in texts])


class _Hit:
    def __init__(self, e: Entity):
        self.entity, self.score = e, 0.0


class _Index:
    """hybrid() returns the configured recall; body vectors come from the fake store."""

    def __init__(self, con, recall: list[Entity], stored: dict, by_text: dict | None = None):
        self.con, self.recall, self.recall_queries = con, recall, []
        self.emb = _Emb(by_text)
        self.vs = SimpleNamespace(tables={"body": _Table(stored)})

    def hybrid(self, query: str, k=None):
        self.recall_queries.append(query)
        return [_Hit(e) for e in self.recall]

    def qvec(self, query: str) -> np.ndarray:
        return self.emb.encode_one(query)


def _cfg(tmp_path) -> Config:
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.index_dir = "index"
    return cfg


def _creature(id_: str, name: str, type_: str, *, cr: float = 1.0, body: str = "",
              traits: tuple[str, ...] = (), actions: tuple[str, ...] = (),
              src: str = "Book.pdf") -> Entity:
    return Entity(id=id_, name=name, kind="creature", type=type_, cr=cr, source_pdf=src,
                  pages=[1], raw_span=f"{name}. {body}", body_text=f"{name} {type_} {body}",
                  traits=[NamedText(name=t, text="x") for t in traits],
                  actions=[NamedText(name=a, text="x") for a in actions])


def _other(id_: str, name: str, kind: str, body: str = "") -> Entity:
    return Entity(id=id_, name=name, kind=kind, source_pdf="Book.pdf", pages=[2],
                  raw_span=f"{name}. {body}", body_text=f"{name} {body}")


def _setup(tmp_path, ents: list[tuple[Entity, np.ndarray]], recall: list[str] | None = None,
           unstored: tuple[str, ...] = ()):
    """Index the entities; `recall` = ids hybrid returns (default: all); `unstored` = ids the
    vector store lacks (encoded from their text instead)."""
    cfg = _cfg(tmp_path)
    con = db.connect(cfg.index_dir)
    for e, _ in ents:
        db.upsert_entity(con, e)
    con.commit()
    stored = {e.id: v for e, v in ents if e.id not in unstored}
    by_text = {A.vector_text(e): v for e, v in ents}
    rec = [e for e, _ in ents if recall is None or e.id in recall]
    return cfg, _Index(con, rec, stored, by_text)


def _pool(cfg, idx, message: str, exclude: set[str] | None = None) -> list[S.Suggestion]:
    q = S._retrieval_query(message)
    return S._retrieve_pool(cfg, idx, q, S._local_facets(q, idx.con), exclude or set())


def _stub_llm(monkeypatch, picks):
    calls = []

    def fake(cfg, system, prompt):
        calls.append((system, prompt))
        return picks

    monkeypatch.setattr(llm, "complete_json", fake)
    return calls


# --- facet parsing (answer.py) ------------------------------------------------------
def test_all_types_in_query_order_with_adjective_forms():
    p = A.parse_creature_types
    assert p(None, "a fey dragon") == ["fey", "dragon"]         # not alphabetical 'dragon' only
    assert p(None, "a draconic fiend") == ["dragon", "fiend"]
    assert p(None, "a fiendish construct") == ["fiend", "construct"]
    assert p(None, "a faerie dragon") == ["fey", "dragon"]
    assert p(None, "monstrous aberrant bestial things") == ["monstrosity", "aberration", "beast"]
    f = A._parse_facets("an undead dragon cr 1-4")
    assert f["types"] == ["undead", "dragon"] and f["type"] == "undead"   # legacy key = first
    assert (f["cr_min"], f["cr_max"]) == (1.0, 4.0)


def _library(tmp_path, *ents: Entity):
    con = db.connect(_cfg(tmp_path).index_dir)
    for e in ents:
        db.upsert_entity(con, e)
    con.commit()
    return con


def test_library_name_pair_makes_type_soft(tmp_path):
    con = _library(tmp_path,
                   _creature("gs", "Giant Spider", "beast"),
                   _creature("fg", "Frost Giant", "giant"),
                   _creature("bdt", "Baby Dragon Turtle", "beast"),
                   _creature("dt", "Dragon Turtle", "dragon"))
    p = A.parse_creature_types
    assert p(con, "a giant spider for a cave") == []          # Giant Spider is a beast
    assert p(con, "giant spiders") == []
    assert p(con, "a dragon turtle") == []                     # Baby Dragon Turtle is a beast
    assert p(None, "a giant spider") == ["giant"]              # no library -> stays a facet


def test_non_name_pair_keeps_type_hard(tmp_path):
    con = _library(tmp_path,
                   _creature("fm", "Frost Giant Mountain", "giant"),   # pair exists, all giants
                   _creature("wd", "Lantern Dragon", "dragon"))
    p = A.parse_creature_types
    assert p(con, "a fey dragon ally") == ["fey", "dragon"]    # no 'Dragon Ally' in the library
    assert p(con, "a giant mountain") == ["giant"]            # named pair, but every one a giant
    assert p(con, "a giant with a club") == ["giant"]         # filler word after the type
    assert p(con, "a construct guardian") == ["construct"]


def test_cr_after_a_type_word_keeps_it_hard(tmp_path):
    con = _library(tmp_path, _creature("dc", "Dragon Crab", "beast"))
    assert A.parse_creature_types(con, "a dragon crab") == []          # the library pair
    assert A.parse_creature_types(con, "a fey dragon cr 1-5") == ["fey", "dragon"]


def test_type_word_in_a_non_creature_name_is_not_a_creature_request(tmp_path):
    # regression: the adjective forms made 'faerie fire' a fey-creature request, so the
    # Faerie Fire spell was filtered out and the query refused
    con = _library(tmp_path,
                   _other("ff", "Faerie Fire", "spell"),
                   _other("fr", "Fiendish Resilience", "spell"),
                   _other("bgs", "Belt of Giant Strength", "item"),
                   _other("dtt", "DRAGON TURTLE", "table"),
                   _creature("bdt", "Baby Dragon Turtle", "beast"),
                   _creature("fd", "Faerie Dragon", "dragon"))
    roles = [role for *_, role in A.type_mentions(con, "faerie fire")]
    assert roles == ["name"]
    for q in ("faerie fire", "fiendish resilience", "giant strength"):
        assert A.parse_creature_types(con, q) == []
        assert S._local_facets(q, con) == {}                 # every kind, no type facet
    assert A.parse_creature_types(con, "a faerie dragon") == ["fey", "dragon"]
    # a pair that also names creatures is a creature name: soft, still a creature request
    f = S._local_facets("a dragon turtle", con)
    assert f["kinds"] == {"creature"} and "types" not in f
    assert A.parse_creature_types(None, "faerie fire") == ["fey"]   # no library -> facet


def test_faerie_fire_spell_stays_in_the_pool(tmp_path):
    cfg, idx = _setup(tmp_path, [
        (_other("ff", "Faerie Fire", "spell"), _v(0.597)),
        (_creature("px", "Pixie", "fey"), _v(0.53, 2)),
    ])
    assert [s.entity.name for s in _pool(cfg, idx, "faerie fire")] == ["Faerie Fire", "Pixie"]


def test_types_listed_as_alternatives_are_not_a_conjunction():
    f = A._parse_facets
    for q in ("dragons and giants", "undead or fiends", "fiends and undead for a dungeon",
              "fiend lords & undead minions", "dragons and giants that fly"):
        assert f(q).get("any_type") is True, q
    for q in ("a fey dragon", "an undead giant", "a dragon that is undead",
              "something both fey and draconic", "a dragon"):
        assert "any_type" not in f(q), q
    assert f("dragons and giants")["types"] == ["dragon", "giant"]


def test_creature_scan_is_cached_until_the_database_changes(tmp_path):
    con = _library(tmp_path, _creature("a", "Wolf", "beast"))
    first = A.creature_rows(con)
    assert A.creature_rows(con) is first                      # no second library scan
    db.upsert_entity(con, _creature("b", "Bear", "beast"))
    con.commit()
    assert {r[0] for r in A.creature_rows(con)} == {"a", "b"}
    other = db.connect(_cfg(tmp_path).index_dir)              # a write from another connection
    db.upsert_entity(other, _creature("c", "Owl", "beast"))
    other.commit()
    assert {r[0] for r in A.creature_rows(con)} == {"a", "b", "c"}


# --- kind facet as a set ------------------------------------------------------------
def test_encounter_words_allow_creatures_and_tables():
    f = S._local_facets("random encounters in a forest")
    assert f["kinds"] == {"creature", "table"} and "kind" not in f
    assert S._local_facets("a random encounter table")["kinds"] == {"table"}
    assert S._local_facets("a random encounter table")["kind"] == "table"


def test_loot_words_allow_items_and_tables_and_drop_the_creature_type():
    f = S._local_facets("treasure for a dragon hoard")
    assert f["kinds"] == {"item", "table"}
    assert "types" not in f and "type" not in f              # not a request for dragons
    assert S._local_facets("loot for a goblin")["kinds"] == {"item", "table"}
    assert S._local_facets("a reward for the party")["kinds"] == {"item", "table"}
    assert S._local_facets("a loot table")["kinds"] == {"table"}
    item = next(k for pat, k in S._KIND_PATTERNS if pat.search("a pile of treasure"))
    assert item == "item"                                     # 'treas' never matched 'treasure'


def test_explicit_kind_word_wins_over_an_ambiguous_one():
    # regression: 'encounter' / 'reward' overrode the stated kind and excluded it entirely
    assert S._local_facets("spells for a boss encounter")["kinds"] == {"spell"}
    assert S._local_facets("magic items for an encounter")["kinds"] == {"item"}
    assert S._local_facets("a feat as a reward")["kinds"] == {"feat"}
    assert S._local_facets("spell rewards for a wizard")["kinds"] == {"spell"}
    f = S._local_facets("good spells for an encounter with undead")
    assert f["kinds"] == {"spell"} and "types" not in f


def test_loot_word_after_a_creature_subject_keeps_the_creatures():
    # regression: 'hoard' made 'a dragon guarding its hoard' items/tables only, no dragon
    f = S._local_facets("a dragon guarding its hoard")
    assert f["kinds"] == {"creature", "item", "table"} and f["types"] == ["dragon"]
    f = S._local_facets("an undead boss and its loot")
    assert f["kinds"] == {"creature", "item", "table"} and f["types"] == ["undead"]
    assert S._local_facets("a goblin boss with loot")["kinds"] == {"creature", "item", "table"}
    # the loot word is the subject: treasure, not dragons
    assert S._local_facets("treasure for a dragon hoard")["kinds"] == {"item", "table"}


def test_hoard_guardian_pool_mixes_dragons_with_loot(tmp_path):
    cfg, idx = _setup(tmp_path, [
        (_creature("rd", "Red Dragon", "dragon"), _v(0.62)),
        (_other("h", "Dragon Hoard (1d100)", "table"), _v(0.60, 2)),
        (_other("c", "Crown of Scales", "item"), _v(0.57, 3)),
        (_creature("tr", "Hoard Troll", "giant"), _v(0.61, 4)),        # not a dragon
    ])
    names = [s.entity.name for s in _pool(cfg, idx, "a dragon guarding its hoard")]
    assert names == ["Red Dragon", "Dragon Hoard (1d100)", "Crown of Scales"]


def test_soft_type_word_still_asks_for_creatures(tmp_path):
    con = _library(tmp_path, _creature("gs", "Giant Spider", "beast"))
    f = S._local_facets("giant spiders", con)
    assert f["kinds"] == {"creature"} and "types" not in f


def test_kind_set_pool_mixes_tables_and_creatures(tmp_path):
    cfg, idx = _setup(tmp_path, [
        (_other("t1", "Forest Encounters", "table"), _v(0.66)),
        (_creature("w", "Wolf", "beast"), _v(0.55, 2)),
        (_other("c", "Elven Cloak", "item"), _v(0.60, 3)),
    ])
    names = [s.entity.name for s in _pool(cfg, idx, "random encounters in a forest")]
    assert names == ["Forest Encounters", "Wolf"]             # the item is not an encounter


def test_type_facet_constrains_only_creatures_in_a_kind_set(tmp_path):
    cfg, idx = _setup(tmp_path, [
        (_other("t1", "Wyrm Encounters", "table"), _v(0.60)),
        (_creature("rd", "Red Dragon", "dragon"), _v(0.58, 2)),
        (_creature("w", "Wolf", "beast"), _v(0.59, 3)),
    ])
    names = [s.entity.name for s in _pool(cfg, idx, "an encounter with a dragon")]
    assert names == ["Wyrm Encounters", "Red Dragon"]        # a table needs no type; Wolf does


# --- pool ---------------------------------------------------------------------------
def test_pool_scores_with_stored_vectors_and_encodes_only_missing(tmp_path):
    cfg, idx = _setup(tmp_path, [
        (_creature("a", "Red Dragon", "dragon"), _v(0.60)),
        (_creature("b", "Blue Dragon", "dragon"), _v(0.58, 2)),
    ], unstored=("b",))
    pool = _pool(cfg, idx, "a dragon")
    assert [s.entity.id for s in pool] == ["a", "b"]
    assert idx.emb.encoded == ["Blue Dragon dragon "]         # only the id the store lacks
    assert abs(pool[0].score - 0.60) < 1e-6


def test_cr_phrase_is_neither_embedded_nor_searched(tmp_path):
    cfg, idx = _setup(tmp_path, [(_creature("p", "Pixie", "fey", cr=2.0), _v(0.6))])
    _pool(cfg, idx, "fey creatures cr 1-4")
    assert idx.emb.queries == ["fey creatures"]
    assert idx.recall_queries == ["fey creatures"]


def test_typed_universe_and_name_head_add_creatures_recall_missed(tmp_path):
    cfg, idx = _setup(tmp_path, [
        (_creature("a", "Red Dragon", "dragon"), _v(0.55)),
        (_creature("b", "Lantern Dragon", "dragon"), _v(0.62, 2)),   # recall missed it
        (_creature("c", "Cogdrake", "construct"), _v(0.58, 3)),     # dragon by name head
        (_creature("d", "Dragon Turtle Rider", "humanoid"), _v(0.65, 4)),  # 'dragon' modifies
    ], recall=["a"])
    assert [s.entity.name for s in _pool(cfg, idx, "a dragon")] == \
        ["Lantern Dragon", "Cogdrake", "Red Dragon"]


def test_name_hit_head_versus_modifier():
    assert S._name_hit("Giant Spider", "giant") == "mid"
    assert S._name_hit("Field Giant", "giant") == "head"
    assert S._name_hit("Cogdrake", "dragon") == "head"
    assert S._name_hit("GLOWDRAKE Pup", "dragon") == "mid"
    assert S._name_hit("Silver Dragon (CR 5)", "dragon") == "head"
    assert S._name_hit("石灯籠", "dragon") is None


def test_feature_names_that_act_on_a_type_are_not_evidence():
    cleric = _creature("cl", "War Priest", "humanoid", actions=("Turn Undead",),
                       body="Turn Undead. The priest presents a holy symbol.")
    assert S._evidence(cleric, "undead") == ("weak", "text “Undead”")   # body only, no trait
    assert S._tier(cleric, ["undead", "humanoid"]) == 2
    for name in ("Speak with Beasts and Plants", "Summon Swarm", "Infuse Plant", "Fiend Slayer"):
        assert S._ACTS_ON_TYPE.search(name)
    elf = _creature("el", "Elf Scout", "humanoid", traits=("Fey Ancestry",))
    assert S._evidence(elf, "fey") == ("medium", "trait “Fey Ancestry”")
    assert S._tier(elf, ["fey", "humanoid"]) == 1


def test_relaxed_floor_admits_only_entries_that_satisfy_every_facet(tmp_path):
    # regression: Lantern Dragon was recalled and is a dragon with 'Fey Ancestry', but its
    # cosine (0.516) sat under the 0.52 floor and it was cut
    cfg, idx = _setup(tmp_path, [
        (_creature("w", "Lantern Dragon", "dragon", traits=("Fey Ancestry",)), _v(0.516)),
        (_creature("p", "Kiln Dragon", "dragon"), _v(0.55, 2)),
        (_creature("s", "Slate Dragon", "dragon"), _v(0.50, 3)),        # no fey evidence
    ])
    pool = _pool(cfg, idx, "a fey dragon")
    assert [(s.entity.name, s.tier, s.relaxed) for s in pool] == \
        [("Lantern Dragon", 1, True), ("Kiln Dragon", 3, False)]


def test_relax_needs_an_explicit_facet(tmp_path):
    cfg, idx = _setup(tmp_path, [
        (_other("a", "Haunted Bell", "item"), _v(0.60)),
        (_other("b", "Grim Lantern", "item"), _v(0.50, 2)),
    ])
    assert [s.entity.name for s in _pool(cfg, idx, "something spooky")] == ["Haunted Bell"]
    # a stated kind is explicit: the 0.50 item now gets in, marked relaxed
    pool = _pool(cfg, idx, "spooky magic items")
    assert [(s.entity.name, s.relaxed) for s in pool] == \
        [("Haunted Bell", False), ("Grim Lantern", True)]


def test_query_gate_refuses_when_nothing_clears_the_floor(tmp_path):
    cfg, idx = _setup(tmp_path, [
        (_creature("a", "Red Dragon", "dragon"), _v(0.51)),
        (_creature("b", "Blue Dragon", "dragon"), _v(0.50, 2)),
    ])
    assert _pool(cfg, idx, "a dragon") == []                  # relax never rescues the query


def test_content_dedupe_within_kind_keeps_the_higher_scored(tmp_path):
    cfg, idx = _setup(tmp_path, [
        (_creature("v1", "Mirefox", "beast", src="Spread.pdf"), _v(0.60)),
        (_creature("v2", "Mirefox", "beast", src="Single.pdf"), _v(0.62)),   # same body
        (_other("t1", "Critical Ledger (1d12)", "table"), _v(0.59, 2)),
        (_other("t2", "Critical Ledger (1d12)", "table"), _v(0.58, 3)),          # distinct rows
        (_other("i1", "Mirefox Charm", "item"), _v(0.60)),                 # other kind
    ])
    pool = _pool(cfg, idx, "critical mirefox")
    assert [s.entity.id for s in pool] == ["v2", "i1", "t1", "t2"]


# --- select prompt --------------------------------------------------------------------
def test_select_prompt_shows_matches_line_and_evidence_window(tmp_path):
    filler = "It coils around old ruins and sings in the evening. " * 6
    lan = _creature("w", "Lantern Dragon", "dragon", traits=("Fey Ancestry",),
                    body=filler + "Fey Ancestry. It has advantage against being charmed.")
    pool = [S.Suggestion(entity=lan, reason="", summary="Huge dragon", score=0.52, tier=1)]
    prompt = S._select_prompt(pool, "a fey dragon", ["fey", "dragon"])
    assert "Matches: fey (trait “Fey Ancestry”), dragon (type)" in prompt
    snippet = prompt.splitlines()[-3]
    assert "Fey Ancestry. It has advantage" in snippet         # beyond the 140-char head
    assert " … " in snippet
    plain = S._select_prompt(pool, "a fey dragon", [])
    assert "Matches:" not in plain
    body = re.sub(r"\s+", " ", lan.body_text).strip()
    assert plain.splitlines()[-3] == "    " + body[:220]      # untyped: the plain head


def test_select_system_asks_for_every_fitting_entry():
    s = S._select_system(5)
    assert "Pick up to 5 entries" in s and "Include EVERY entry that fits" in s
    assert '{"picks": [{"i": <the entry number>' in s


# --- backfill + reply -----------------------------------------------------------------
def _fey_dragon_library(tmp_path):
    return _setup(tmp_path, [
        (_creature("cw", "Corrupted Lantern Dragon", "dragon", traits=("Fey Ancestry",)),
         _v(0.537)),
        (_creature("w", "Lantern Dragon", "dragon", traits=("Fey Ancestry",)), _v(0.516, 2)),
        (_creature("lp", "GLOWDRAKE Pup", "fey"), _v(0.478, 3)),
        (_creature("md", "Master Quillby", "fey", body="dragon leather boots"), _v(0.521, 4)),
        (_creature("pd", "Kiln Dragon", "dragon"), _v(0.573, 5)),
        (_creature("wd", "White Dragon", "dragon"), _v(0.563, 6)),
    ])


def test_backfill_adds_every_all_types_entry_the_llm_skipped(tmp_path, monkeypatch):
    cfg, idx = _fey_dragon_library(tmp_path)
    _stub_llm(monkeypatch, {"picks": [{"i": 5, "reason": "a dragon"}]})   # picks Kiln only
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "suggest a fey dragon for my party")
    got = [(s.entity.name, s.reason) for s in res.suggestions]
    assert got[0] == ("Kiln Dragon", "a dragon")
    assert got[1:] == [
        ("Corrupted Lantern Dragon", "Matches: fey (trait “Fey Ancestry”), dragon (type)"),
        ("Lantern Dragon", "Matches: fey (trait “Fey Ancestry”), dragon (type)"),
        ("GLOWDRAKE Pup", "Matches: fey (type), dragon (name)"),
    ]
    assert res.reply == "Here are 4 from your library (3 match all of: fey, dragon):"


def test_top_up_never_uses_relaxed_or_partial_entries(tmp_path, monkeypatch):
    cfg, idx = _fey_dragon_library(tmp_path)
    _stub_llm(monkeypatch, {"picks": []})                    # the model judged nothing fits
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a fey dragon")
    # only the three all-types entries, with their evidence — no bare partial matches
    assert [s.entity.id for s in res.suggestions] == ["cw", "w", "lp"]
    assert all(s.reason.startswith("Matches:") for s in res.suggestions)


def test_single_type_top_up_to_three_skips_relaxed(tmp_path, monkeypatch):
    cfg, idx = _setup(tmp_path, [
        (_creature("a", "Feywolf", "fey", cr=2.0), _v(0.60)),
        (_creature("b", "Kelpie", "fey", cr=3.0), _v(0.49, 2)),         # relaxed
        (_creature("c", "Sylph", "fey", cr=1.0), _v(0.55, 3)),
        (_creature("d", "Pooka", "fey", cr=4.0), _v(0.53, 4)),
    ])
    _stub_llm(monkeypatch, [{"i": 2, "reason": "a fey creature"}])
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "fey creatures cr 1-4")
    # a topped-up entry carries its own evidence line, never a bare card
    assert [(s.entity.id, s.reason) for s in res.suggestions] == \
        [("c", "a fey creature"), ("a", "Matches: fey (type)"), ("d", "Matches: fey (type)")]
    assert res.reply == "Here are 3 from your library:"
    _stub_llm(monkeypatch, None)                              # no LLM: top matches, no relaxed
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "fey creatures cr 1-4")
    assert [s.entity.id for s in res.suggestions] == ["a", "c", "d"]


def test_honest_reply_when_no_entry_matches_every_type(tmp_path, monkeypatch):
    cfg, idx = _setup(tmp_path, [
        (_creature("sw", "Silver Dragon Wyrmling", "dragon", cr=2.0), _v(0.55)),
        (_creature("fw", "Feywolf", "fey", cr=3.0), _v(0.547, 2)),
        (_creature("big", "Duskmere Dragon", "dragon", cr=17.0,
                   traits=("Fey Ancestry",)), _v(0.60, 3)),           # outside CR 1-5
    ])
    _stub_llm(monkeypatch, {"picks": [{"i": 1, "reason": "a young dragon"}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a fey dragon cr 1-5")
    assert [s.entity.id for s in res.suggestions] == ["sw"]  # no bare partial top-up
    assert res.reply == ("No close match in your library is both fey and dragon in CR 1–5 "
                         "— closest partial matches:")
    _stub_llm(monkeypatch, {"picks": []})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a fey dragon cr 1-5")
    assert res.suggestions == []
    assert res.reply == "No close match in your library is both fey and dragon in CR 1–5."


def test_no_llm_multi_type_never_shows_a_partial_match_bare(tmp_path, monkeypatch):
    cfg, idx = _fey_dragon_library(tmp_path)
    _stub_llm(monkeypatch, None)                              # LLM down: retrieval-only
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a fey dragon")
    assert [(s.entity.id, s.reason) for s in res.suggestions] == [
        ("cw", "Matches: fey (trait “Fey Ancestry”), dragon (type)"),
        ("w", "Matches: fey (trait “Fey Ancestry”), dragon (type)"),
        ("lp", "Matches: fey (type), dragon (name)"),
        ("md", "Matches: fey (type); mentioned only in its text: dragon (“dragon”)"),
        ("pd", "Matches: dragon (type); no evidence for: fey"),
    ]
    assert res.reply == "Here are 5 from your library (3 match all of: fey, dragon):"


def test_no_llm_and_no_all_types_entry_labels_every_partial_match(tmp_path, monkeypatch):
    cfg, idx = _setup(tmp_path, [
        (_creature("sw", "Silver Dragon Wyrmling", "dragon", cr=2.0), _v(0.55)),
        (_creature("fw", "Feywolf", "fey", cr=3.0), _v(0.547, 2)),
    ])
    _stub_llm(monkeypatch, None)
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a fey dragon cr 1-5")
    assert [s.reason for s in res.suggestions] == [
        "Matches: dragon (type); no evidence for: fey",
        "Matches: fey (type); no evidence for: dragon"]
    assert res.reply == ("No close match in your library is both fey and dragon in CR 1–5 "
                         "— closest partial matches:")


def test_all_types_entries_displace_partial_picks_when_slots_run_out(tmp_path, monkeypatch):
    cfg, idx = _fey_dragon_library(tmp_path)
    cfg.suggest.max_suggestions = 4
    # the selector spends its slots on partial matches: Kiln, White Dragon, Master Quillby
    _stub_llm(monkeypatch, {"picks": [{"i": 5, "reason": "a dragon"},
                                      {"i": 6, "reason": "a dragon"},
                                      {"i": 4, "reason": "a fey"}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a fey dragon")
    assert [s.entity.id for s in res.suggestions] == ["pd", "cw", "w", "lp"]
    assert res.reply == "Here are 4 from your library (3 match all of: fey, dragon):"


def test_relaxed_pick_without_a_reason_is_dropped(tmp_path, monkeypatch):
    cfg, idx = _setup(tmp_path, [
        (_other("a", "Haunted Bell", "item"), _v(0.60)),
        (_other("b", "Grim Lantern", "item"), _v(0.50, 2)),      # relaxed
    ])
    # the reason is stripped (a number the entry doesn't show), or missing
    for pick in ({"i": 2, "reason": "It deals 4d6 necrotic damage."}, {"i": 2}):
        _stub_llm(monkeypatch, {"picks": [pick]})
        res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "spooky magic items")
        assert [(s.entity.name, s.relaxed) for s in res.suggestions] == [("Haunted Bell", False)]


def test_pick_without_a_reason_gets_its_type_evidence(tmp_path, monkeypatch):
    cfg, idx = _setup(tmp_path, [
        (_creature("a", "Feywolf", "fey"), _v(0.60)),
        (_creature("b", "Kelpie", "fey"), _v(0.49, 2)),           # relaxed
    ])
    _stub_llm(monkeypatch, {"picks": [{"i": 2, "reason": "It has 300 hit points."}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "fey creatures")
    s = res.suggestions[0]
    assert (s.entity.id, s.relaxed, s.reason) == ("b", True, "Matches: fey (type)")


def test_follow_up_reply_does_not_deny_entries_already_shown(tmp_path, monkeypatch):
    # regression: after a turn showed three fey dragons, 'other fey dragons' replied that no
    # entry in the library is both fey and dragon
    cfg, idx = _fey_dragon_library(tmp_path)
    _stub_llm(monkeypatch, {"picks": []})                     # condense + select: no hints
    session = S.ChatSession(id="t")
    r1 = S.suggest_turn(cfg, idx, session, "a fey dragon")
    assert [s.entity.id for s in r1.suggestions] == ["cw", "w", "lp"]
    r2 = S.suggest_turn(cfg, idx, session, "show me other fey dragons")
    assert r2.reply == "No other close match in your library is both fey and dragon."


def test_follow_up_refusal_says_nothing_else(tmp_path, monkeypatch):
    cfg, idx = _setup(tmp_path, [(_creature("a", "Feywolf", "fey"), _v(0.60))])
    _stub_llm(monkeypatch, None)
    session = S.ChatSession(id="t")
    assert S.suggest_turn(cfg, idx, session, "fey creatures").suggestions
    res = S.suggest_turn(cfg, idx, session, "more fey creatures")
    assert res.kind == "not_found"
    assert res.reply.startswith("Nothing else in your library matches “more fey creatures” "
                                "beyond what was already shown.")


def test_alternatives_are_a_union_without_tiers_or_backfill(tmp_path, monkeypatch):
    # regression: 'undead or fiends' was read as 'both undead and fiend' — ranked fiend+undead
    # entries first, backfilled them and said how many 'match all of' the two
    cfg, idx = _setup(tmp_path, [
        (_creature("f", "Bone Devil", "fiend"), _v(0.58)),
        (_creature("u", "Wight", "undead"), _v(0.56, 2)),
        (_creature("fu", "Fiend Lich", "undead"), _v(0.50, 3)),   # both, but relaxed
    ])
    pool = _pool(cfg, idx, "undead or fiends")
    assert [(s.entity.id, s.tier) for s in pool] == [("f", 0), ("u", 0), ("fu", 0)]
    _stub_llm(monkeypatch, {"picks": []})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "undead or fiends")
    assert [s.entity.id for s in res.suggestions] == ["f", "u"]
    assert res.reply == "Here are 2 from your library:"


# --- CLI list path (answer.py) --------------------------------------------------------
def test_faceted_list_takes_every_requested_type(tmp_path):
    cfg, idx = _setup(tmp_path, [
        (_creature("px", "Pixie", "fey"), _v(0.70)),
        (_creature("rd", "Red Dragon", "dragon"), _v(0.60, 2)),
        (_creature("fd", "Feydrake", "dragon (fey)"), _v(0.50, 3)),
        (_creature("w", "Wolf", "beast"), _v(0.90, 4)),
    ])
    facet = A._parse_facets("list fey dragons", idx.con)
    ans = A._faceted(cfg, idx, "list fey dragons", facet)
    assert [r["name"] for r in ans.data["results"]] == ["Feydrake", "Pixie", "Red Dragon"]
    assert idx.emb.encoded == []                              # stored vectors, no re-encode

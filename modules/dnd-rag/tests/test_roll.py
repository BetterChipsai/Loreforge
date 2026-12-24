"""Grounded 'roll it': routing, target resolution from the conversation, the roll plan (die
check, duplicates, continuations, '00', statuses) and the outcomes. Offline — synthetic tables in
a temp SQLite index, a fixed RNG; no LLM, no embeddings.
"""
from __future__ import annotations

from types import SimpleNamespace

import pytest

from src.answer import roll as R
from src.answer.suggest import ChatSession, Turn, route_intent
from src.config import Config
from src.index import db
from src.ingest.chunk import Passage
from src.ingest.entities import Entity, TableRow


class FixedRng:
    """randint returns the queued values, recording each (a, b) it was asked for."""

    def __init__(self, *values: int):
        self.values = list(values)
        self.calls: list[tuple[int, int]] = []

    def randint(self, a: int, b: int) -> int:
        self.calls.append((a, b))
        return self.values.pop(0)


def _table(name: str, rows, die: str, pages=(3,), pdf: str = "book.pdf", suffix: str = "",
           needs_review: bool = False) -> Entity:
    rows = [TableRow(lo=lo, hi=hi, text=text) for lo, hi, text in rows]
    slug = "".join(c if c.isalnum() else "-" for c in name.lower())
    return Entity(id=f"book-table-{slug}-p{pages[0]}{suffix}", name=name, kind="table",
                  source_pdf=pdf, pages=list(pages), die=die, rows=rows,
                  raw_span="\n".join(f"{r.lo}  {r.text}" for r in rows),
                  body_text=name + ". " + " ".join(r.text for r in rows),
                  needs_review=needs_review)


def _creature(name: str, page: int = 9) -> Entity:
    return Entity(id=f"book-creature-{name.lower()}-p{page}", name=name, kind="creature",
                  source_pdf="book.pdf", pages=[page], raw_span=name, body_text=name)


def _d20(name: str = "Arcane Flux", **kw) -> Entity:
    return _table(name, [(i, i, f"Result number {i}.") for i in range(1, 21)], "1d20", **kw)


@pytest.fixture
def make_con(tmp_path):
    cons = []

    def make(entities=(), pages: dict | None = None):
        con = db.connect(tmp_path / f"idx{len(cons)}")
        for e in entities:
            db.upsert_entity(con, e)
        if pages:
            db.insert_passages(con, [Passage(id=f"{pdf}-p{pg}", source_pdf=pdf, page=pg, text=t)
                                     for (pdf, pg), t in pages.items()])
        con.commit()
        cons.append(con)
        return con

    yield make
    for c in cons:
        c.close()


def _roll(con, table: Entity, value=None, rng=None) -> R.RollResult:
    return R.roll_plan(con, R.build_plan(con, R.collapse_siblings(con, table)), value, rng)


# --- routing --------------------------------------------------------------------------
@pytest.mark.parametrize("message,expected", [
    ("roll it", "roll"), ("roll on it", "roll"), ("roll again", "roll"), ("reroll", "roll"),
    ("roll the second one", "roll"), ("roll one for me", "roll"), ("ok roll it", "roll"),
    ("give me a random result", "roll"), ("pick one at random", "roll"),
    ("roll on the arcane backlash table", "roll"), ("roll for me", "roll"),
    ("I rolled a 17 on the backlash table, what happens?", "lookup"),
    ("I got a 42 on it", "lookup"),
    ("I rolled a 17 on the critical hit table", "lookup"),
    # a table as the thing asked for, a dice expression, a question, a game mechanic: no roll
    ("suggest a table I can roll on", None),
    ("give me a d100 table to roll on for tavern rumours", None),
    ("what do I roll for initiative?", None), ("how do I roll a death saving throw?", None),
    ("can the dragon roll for initiative with advantage?", None),
    ("a random encounter for a forest", None), ("which one should I roll on?", None),
    ("roll a d20", None), ("roll 2d6 for damage", None), ("roll for initiative", None),
    ("I got a 15 on my stealth check, does that beat it?", None),
    # a count is no die result; an own roll and advantage are rules questions
    ("I got 3 new players, can you suggest a forest encounter for that?", None),
    ("We got 4 players, is that enough for a CR 5 dragon?", None),
    ("I got 2 goblins in the fight, what should I do with that?", None),
    ("Rolled 3 sixes, what's that called?", None),
    ("I got a 12 on my persuasion roll, does that work?", None),
    ("roll with advantage - how does that work?", None), ("roll on my stealth check", None),
    # 'roll on <name>' names a table whatever its words; results stated in other ways
    ("roll on damage type", "roll"), ("roll on the base dc 11+", "roll"),
    ("roll on breath weapons / special attacks", "roll"),
    ("I rolled a 00 on it", "lookup"), ("I rolled 17, what does that mean?", "lookup"),
    ("I rolled a 3 on the second one", "lookup"), ("I got a natural 20 on that table", "lookup"),
])
def test_roll_intent(message, expected):
    assert R.roll_intent(message) == expected


def test_route_intent_dispatches_rolls_before_suggest_and_ask():
    assert route_intent("roll it") == "roll"
    assert route_intent("give me a random result") == "roll"     # 'give me' is a suggest verb
    assert route_intent("I got a 42 on it") == "lookup"
    assert route_intent("suggest a table I can roll on") == "suggest"
    assert route_intent("how do I roll a death saving throw?") == "ask"
    # regressions: these routed to suggest / ask before roll mode existed, and still do
    assert route_intent("I got 3 new players, can you suggest a forest encounter for that?") \
        == "suggest"
    assert route_intent("We got 4 players, is that enough for a CR 5 dragon?") == "ask"
    assert route_intent("I got a 12 on my persuasion roll, does that work?") == "ask"
    assert route_intent("roll with advantage - how does that work?") == "ask"
    assert route_intent("roll on damage type") == "roll"


def test_rolled_value_and_content_words():
    assert R.rolled_value("I rolled a 17 on the backlash table") == 17
    assert R.rolled_value("I got a natural 20 on it") == 20
    assert R.rolled_value("I rolled a 00 on it") == 0              # read as 100 on a d100
    assert R.rolled_value("roll it") is None
    # an ordinal before a name word is part of the name; as a list index it is dropped
    assert R.content_words("roll on the 3rd level spells table") == ["3rd", "level", "spells"]
    assert R.content_words("roll the 2nd one for the forest") == ["forest"]
    assert R.content_words("roll it for the first time") == []
    assert R.content_words("ok roll on the d100 Forest encounters table for my party") == \
        ["forest", "encounters"]
    assert R.content_words("roll it again please") == []


# --- dice, statuses -------------------------------------------------------------------
def test_fixed_rng_hit_returns_the_row_verbatim_with_page(make_con):
    t = _d20()
    con = make_con([t])
    rng = FixedRng(11)
    res = _roll(con, t, rng=rng)
    assert rng.calls == [(1, 20)]
    assert res.outcome == "hit" and res.value == 11 and res.value_source == "rng"
    assert [(r.lo, r.hi, r.text, r.page) for r in res.rows] == [(11, 11, "Result number 11.", 3)]
    assert res.citation == "[book.pdf p.3]" and res.dice == "1d20"
    assert "Result number 11." in res.message and res.caveat == ""


def test_gap_reports_missing_without_nearest_row(make_con):
    rows = [(i, i, f"Result number {i}.") for i in range(1, 21) if i != 13]
    t = _table("Gappy", rows, "1d20")
    con = make_con([t])
    plan = R.build_plan(con, t)
    assert plan.status == "gaps" and plan.gaps == [13]
    res = R.roll_plan(con, plan, rng=FixedRng(13))
    assert res.outcome == "missing" and res.rows == []
    assert "row 13 is missing" in res.message and "1 of 20 results" in res.message
    assert "Result number 12." not in res.message and "Result number 14." not in res.message


def test_missing_row_shows_long_row_below_unsplit_as_merge_suspect(make_con):
    long_text = "The cargo was not logged. A shipment of spices smelled of blood"
    rows = [(i, i, f"Result {i}.") for i in range(3, 21)] + [(1, 1, long_text)]
    t = _table("Dockyard Rumours", rows, "1d20")
    con = make_con([t])
    res = _roll(con, t, rng=FixedRng(2))
    assert res.outcome == "missing"
    assert [r.text for r in res.rows] == [long_text]           # verbatim, unsplit
    assert f"«{long_text}»" in res.message and "may contain row 2" in res.message


def test_overlapping_rows_are_ambiguous_and_all_shown(make_con):
    t = _table("Overlap", [(1, 10, "Alpha."), (8, 12, "Beta."), (13, 20, "Gamma.")], "1d20")
    con = make_con([t])
    plan = R.build_plan(con, t)
    assert plan.status == "overlaps" and plan.overlaps == [8, 9, 10]
    res = R.roll_plan(con, plan, rng=FixedRng(9))
    assert res.outcome == "ambiguous" and [r.text for r in res.rows] == ["Alpha.", "Beta."]
    assert R.roll_plan(con, plan, rng=FixedRng(15)).outcome == "hit"


def test_double_zero_is_100_on_a_d100(make_con):
    t = _table("Percentile", [(1, 50, "Low."), (51, 95, "High."), (96, 0, "Top.")], "1d100")
    con = make_con([t])
    plan = R.build_plan(con, t)
    assert plan.status == "ok" and plan.cover == 1.0
    res = R.roll_plan(con, plan, rng=FixedRng(100))
    assert res.outcome == "hit" and res.rows[0].text == "Top." and res.rows[0].key == "96–00"
    # a table numbered 00-99: its '00' row is the 100 result
    t2 = _table("Zero Based", [(0, 49, "First half."), (50, 99, "Second half.")], "1d100")
    plan2 = R.plan_rows([t2])
    assert plan2.status == "ok"
    assert R.roll_plan(None, plan2, rng=FixedRng(100)).rows[0].text == "First half."
    assert R.roll_plan(None, plan2, rng=FixedRng(7)).rows[0].text == "First half."


def test_header_die_agreeing_is_labelled_declared(make_con):
    t = _d20("Arcane Backlash")
    con = make_con([t], {("book.pdf", 3): "Chapter 2. Arcane Backlash d20 Effect 1 Result one"})
    plan = R.build_plan(con, t)
    assert plan.dice_source == "header" and plan.declared == (1, 20) and plan.status == "ok"
    res = R.roll_plan(con, plan, rng=FixedRng(4))
    assert res.dice_source == "header" and "die declared on p.3" in res.message


def test_header_die_conflict_refuses_and_shows_the_table(make_con):
    t = _table("Gloomy Painter Flaws", [(i, i, f"Flaw {i}.") for i in range(1, 9)], "1d8")
    con = make_con([t], {("book.pdf", 3): "Gloomy Painter Flaws d6 Flaw 1 I fear rain."})
    plan = R.build_plan(con, t)
    assert plan.status == "die_conflict"
    rng = FixedRng()
    res = R.roll_plan(con, plan, rng=rng)
    assert rng.calls == []                                       # never rolled
    assert res.outcome == "refused" and res.value is None and len(res.rows) == 8
    assert "p.3 declares d6, but extraction found rows 1–8" in res.message


def test_header_die_is_not_taken_from_prose_or_modifiers(make_con):
    t = _d20("Siege Events")
    con = make_con([t], {("book.pdf", 3): "Siege Events roll 1d20+2 each day 1 Result"})
    assert R.declared_die(con, t) is None                        # '1d20+2' is no header die


def test_declared_2d6_matching_the_row_span_rolls_2d6(make_con):
    rows = [(i, i, f"Room {i}.") for i in range(2, 13)]
    t = _table("Underground Chambers", rows, "1d12")
    con = make_con([t], {("book.pdf", 3): "Underground Chambers 2d6 Type of room 2 Room 2."})
    plan = R.build_plan(con, t)
    assert (plan.n, plan.faces, plan.status, plan.dice_source) == (2, 6, "ok", "header")
    rng = FixedRng(3, 4)
    res = R.roll_plan(con, plan, rng=rng)
    assert rng.calls == [(1, 6), (1, 6)] and res.value == 7 and res.rows[0].text == "Room 7."


def test_multi_dice_never_inferred_from_rows(make_con):
    rows = [(i, i, f"Room {i}.") for i in range(2, 13)]
    t = _table("Underground Chambers", rows, "1d12")
    plan = R.build_plan(make_con([t]), t)
    assert (plan.n, plan.faces, plan.status, plan.gaps) == (1, 12, "gaps", [1])


def test_unrollable_tables_are_shown_not_rolled(make_con):
    sparse = _table("Cursed Items", [(i, i, f"Item {i}.") for i in range(8, 16)], "1d20")
    junk = _table("Catalogue", [(i, i, f"Item {i}.") for i in range(1, 124)], "1d123")
    con = make_con([sparse, junk])
    res = _roll(con, sparse, rng=FixedRng())
    assert res.outcome == "refused" and "only 40% of the 1d20 results" in res.message
    assert len(res.rows) == 8
    res = _roll(con, junk, rng=FixedRng())
    assert res.outcome == "refused" and "no standard die covers" in res.message


def test_a_die_the_rows_tile_exactly_is_rolled(make_con):
    t = _table("Moods", [(1, 1, "Calm."), (2, 2, "Wary."), (3, 3, "Angry.")], "1d3")
    con = make_con([t])
    rng = FixedRng(2)
    res = _roll(con, t, rng=rng)
    assert rng.calls == [(1, 3)] and res.outcome == "hit" and res.rows[0].text == "Wary."


FRAGMENTED = [
    (1, 1, "A coil of hemp cord that knots itself at its owner's word"),
    (2, 2, "to bind a crate shut. A small iron key that fits no door"),
    (3, 3, "known in the land. A purse of nine silver coins struck"),
    (4, 4, "in a city that sank beneath the sea. A clay whistle."),
    (5, 5, "A jar of pickled toes."),
    (6, 6, "A tin cup."),
]


def test_fragmented_table_gives_value_and_page_not_the_fragment(make_con):
    t = _table("Bag of Wriggles", FRAGMENTED, "1d6")
    con = make_con([t])
    plan = R.build_plan(con, t)
    assert plan.status == "fragmented" and plan.split_pairs == {0, 1, 2}
    res = R.roll_plan(con, plan, rng=FixedRng(2))
    assert res.outcome == "unreliable_text" and res.value == 2
    assert "can't be shown reliably — read row 2 on p.3" in res.message
    assert FRAGMENTED[1][2] not in res.message                  # only in the collapsed rows
    assert [r.text for r in res.rows] == [FRAGMENTED[1][2]]


def test_hit_on_a_line_split_row_or_review_flag_carries_a_caveat(make_con):
    rows = [(i, i, f"Result number {i}.") for i in range(1, 11)]
    rows[2] = (3, 3, "A short sword whose blade hums when danger draws near and")
    rows[3] = (4, 4, "glows faintly blue.")
    t = _table("Odd Weapons", rows, "1d10")
    flagged = _d20("Flagged Table", needs_review=True)
    con = make_con([t, flagged])
    plan = R.build_plan(con, t)
    assert plan.status == "ok" and plan.split_pairs == {2}
    for v in (3, 4):
        res = R.roll_plan(con, plan, rng=FixedRng(v))
        assert res.outcome == "hit" and "cut at a line break" in res.caveat
    assert R.roll_plan(con, plan, rng=FixedRng(7)).caveat == ""
    res = _roll(con, flagged, rng=FixedRng(5))
    assert "flagged for review" in res.caveat and "Note:" in res.message


# --- duplicates and continuations ---------------------------------------------------------
def test_sibling_duplicate_collapses_to_the_most_complete(make_con):
    texts = {i: f"Treasure {i}." for i in range(1, 21)}
    full = _table("Young Moss Drake", [(i, i, texts[i]) for i in range(1, 21)], "1d20",
                  pages=(13,))
    dup = _table("YOUNG MOSS DRAKE", [(i, i, texts[i]) for i in range(2, 21)], "1d20",
                 pages=(13,), suffix="-2")
    other = _table("Young Moss Drake", [(i, i, f"Other {i}.") for i in range(1, 9)], "1d8",
                   pages=(13,), suffix="-3")                    # same name, different table
    con = make_con([full, dup, other])
    assert R.collapse_siblings(con, dup).id == full.id
    assert R.collapse_siblings(con, other).id == other.id
    res = _roll(con, dup, rng=FixedRng(1))
    assert res.outcome == "hit" and res.rows[0].text == "Treasure 1."


def test_same_name_tables_with_different_rows_are_both_offered(make_con):
    # two loot cards on one page, both headed by one drake's name: only the rows tell them apart
    moss = _table("YOUNG MOSS DRAKE", [(2, 3, "Spore sac bursts."),
                                       (4, 20, "Mossy hide.")], "1d20", pages=(13,),
                  suffix="-2")
    storm = _table("YOUNG MOSS DRAKE", [(1, 1, "Static jolt; looters are stunned."),
                                        (2, 20, "Young storm drake talons.")], "1d20",
                   pages=(13,))
    con = make_con([moss, storm])
    assert R.collapse_siblings(con, moss).id == moss.id
    res = R.roll_turn(Config(), con, _session(),
                      "roll on the young moss drake table", rng=FixedRng())
    assert res.outcome == "clarify" and {e.id for e in res.options} == {moss.id, storm.id}
    assert "“Spore sac bursts.”" in res.message
    assert "“Static jolt; looters are stunned.”" in res.message
    assert {o["preview"] for o in res.to_dict()["options"]} == {
        "Spore sac bursts.", "Static jolt; looters are stunned."}


def test_continued_table_rolls_over_both_parts_and_cites_both_pages(make_con):
    head = _table("Major Mutation", [(i, i, f"Mutation {i}.") for i in range(1, 12)], "1d12",
                  pages=(5,))
    tail = _table("Mutations Continued", [(i, i, f"Mutation {i}.") for i in range(12, 21)],
                  "1d20", pages=(6,))
    stray = _table("Far Away", [(i, i, f"Stray {i}.") for i in range(12, 21)], "1d20",
                   pages=(9,))                                  # not adjacent: unrelated
    con = make_con([head, tail, stray],
                   {("book.pdf", 5): "Major Mutation d20 Mutation Effect 1 Mutation 1."})
    assert [p.id for p in R.continuation(con, head)] == [head.id, tail.id]
    assert [p.id for p in R.continuation(con, tail)] == [head.id, tail.id]   # either part
    plan = R.build_plan(con, head)
    assert (plan.faces, plan.status, plan.dice_source) == (20, "ok", "header")
    res = R.roll_plan(con, plan, rng=FixedRng(15))
    assert res.outcome == "hit" and res.rows[0].text == "Mutation 15."
    assert res.citation == "[book.pdf p.6]" and res.rows[0].page == 6
    assert res.source == {"entity_id": tail.id, "page": 6}
    assert res.to_dict()["source"] == res.source
    assert R.roll_plan(con, plan, rng=FixedRng(15)).table.id == head.id
    assert R.cite("book.pdf", [5, 6]) == "[book.pdf p.5–6]"


def test_source_names_the_part_and_the_page_the_row_is_on():
    t = _table("Long Table", [(i, i, f"Row {i}.") for i in range(1, 21)], "1d20", pages=(5, 6))
    assert R._source(t, 6) == {"entity_id": t.id, "page": 6}
    # the row's page unknown, or not one of the part's: the part's first page
    assert R._source(t, None) == {"entity_id": t.id, "page": 5}
    assert R._source(t, 99) == {"entity_id": t.id, "page": 5}
    t.pages = []
    assert R._source(t, 3) is None


def test_complete_table_is_not_joined_to_a_following_one(make_con):
    a = _table("Part A", [(i, i, f"A {i}.") for i in range(1, 13)], "1d12", pages=(5,))
    b = _table("Part B", [(i, i, f"B {i}.") for i in range(13, 21)], "1d20", pages=(5,))
    assert [p.id for p in R.continuation(make_con([a, b]), a)] == [a.id]


def test_a_head_cut_short_is_not_rolled_on_its_own_small_die(make_con):
    # rows 1-16 (die sized 'd20' from them) and, next page, rows 17-35 (sized 'd100'): one table
    # numbered on, whose prose — not its header — calls it a d100 table. Rolling the head alone
    # on a d20 would use a die the book doesn't; the joined plan shows what was recovered
    head = _table("Pocket Dimension", [(i, i, f"Pocket {i}.") for i in range(1, 17)], "1d20",
                  pages=(24,))
    nxt = _table("Pocket Dimension II", [(i, i, f"Pocket {i}.") for i in range(17, 36)], "1d100",
                 pages=(25,))
    con = make_con([head, nxt], {("book.pdf", 24): (
        "Pocket Dimension This hoard is so huge, so crammed with curios, odds and ends, that it "
        "fills a full four-page d100 roll table. Curios d100 1 Pocket 1.")})
    assert R.declared_die(con, head) is None             # beyond the header window: no check
    assert [p.id for p in R.continuation(con, head)] == [head.id, nxt.id]
    assert [p.id for p in R.continuation(con, nxt)] == [head.id, nxt.id]
    res = _roll(con, head, rng=FixedRng())
    assert res.outcome == "refused" and res.dice == "1d100" and len(res.rows) == 35
    assert "only 35% of the 1d100 results were recovered (rows 1–35)" in res.message
    assert res.citation == "[book.pdf p.24–25]"


# --- lookup ---------------------------------------------------------------------------------
def test_lookup_uses_the_users_value_and_checks_its_range(make_con):
    t = _d20()
    con = make_con([t])
    rng = FixedRng()
    res = _roll(con, t, value=17, rng=rng)
    assert rng.calls == [] and res.value_source == "user" and res.outcome == "hit"
    assert res.rows[0].text == "Result number 17." and res.message.startswith("You rolled 17")
    res = _roll(con, t, value=25)
    assert res.outcome == "refused" and "25 isn't a possible 1d20 result" in res.message
    assert len(res.rows) == 20 and not any(r.match for r in res.rows)


def test_users_double_zero_is_100_on_a_d100(make_con):
    t = _table("Percentile", [(1, 50, "Low."), (51, 95, "High."), (96, 0, "Top.")], "1d100")
    con = make_con([t])
    rng = FixedRng()
    res = R.roll_turn(Config(), con, _session([t.id]), "I rolled a 00 on it", rng=rng)
    assert rng.calls == [] and res.outcome == "hit" and res.value == 100
    assert res.rows[0].text == "Top." and res.rows[0].key == "96–00"
    assert res.message.startswith("You rolled 00 (= 100) on “Percentile”")
    d20 = _d20()                     # only percentile dice (and a d10) read 0 as their top face
    res = _roll(make_con([d20]), d20, value=0)
    assert res.outcome == "refused" and "0 isn't a possible 1d20 result" in res.message


def test_lookup_on_a_refused_table_marks_the_users_row(make_con):
    t = _table("Gloomy Painter Flaws", [(i, i, f"Flaw {i}.") for i in range(1, 9)], "1d8")
    con = make_con([t], {("book.pdf", 3): "Gloomy Painter Flaws d6 Flaw 1 I fear rain."})
    res = _roll(con, t, value=5)
    assert res.outcome == "refused" and res.value == 5
    assert [r.lo for r in res.rows if r.match] == [5]


# --- target resolution ------------------------------------------------------------------------
@pytest.fixture
def library(make_con):
    forest = _table("Forest Encounters", [(i, i, f"Forest {i}.") for i in range(1, 21)], "1d20",
                    pages=(10,))
    swamp = _table("Swamp Encounters", [(i, i, f"Swamp {i}.") for i in range(1, 21)], "1d20",
                   pages=(11,))
    desert = _table("Desert Weather", [(i, i, f"Weather {i}.") for i in range(1, 9)], "1d8",
                    pages=(12,))
    goblin = _creature("Goblin")
    con = make_con([forest, swamp, desert, goblin])
    return SimpleNamespace(con=con, forest=forest, swamp=swamp, desert=desert, goblin=goblin)


def _session(*lists: list[str], last: str | None = None) -> ChatSession:
    s = ChatSession(id="t", turns=[Turn(query="q", shown_ids=ids) for ids in lists])
    s.last_rolled_id = last
    return s


def test_target_by_ordinal_from_the_last_list(library):
    lib = library
    s = _session([lib.goblin.id, lib.forest.id, lib.swamp.id])
    assert R.resolve_target(lib.con, s, "roll the second one").table.id == lib.forest.id
    assert R.resolve_target(lib.con, s, "roll #3").table.id == lib.swamp.id
    t = R.resolve_target(lib.con, s, "roll the first one")
    assert t.table is None and "Goblin is a creature, not a roll table" in t.message
    assert "there is no #5" in R.resolve_target(lib.con, s, "roll the fifth one").message
    assert "no list" in R.resolve_target(lib.con, _session(), "roll the second one").message


def test_target_by_shown_name_again_and_the_only_table(library):
    lib = library
    s = _session([lib.forest.id, lib.swamp.id], last=lib.desert.id)
    assert R.resolve_target(lib.con, s, "roll on the swamp one").table.id == lib.swamp.id
    assert R.resolve_target(lib.con, s, "reroll").table.id == lib.desert.id
    assert R.resolve_target(lib.con, s, "roll it again").table.id == lib.desert.id
    only = _session([lib.goblin.id, lib.forest.id])
    assert R.resolve_target(lib.con, only, "roll it").table.id == lib.forest.id
    t = R.resolve_target(lib.con, _session([lib.goblin.id]), "roll it")
    assert t.table is None and "not a roll table" in t.message


def test_bare_roll_asks_which_when_several_tables_were_shown(library):
    lib = library
    s = _session([lib.forest.id, lib.swamp.id])
    t = R.resolve_target(lib.con, s, "roll it")
    assert t.table is None and [e.id for e in t.options] == [lib.forest.id, lib.swamp.id]
    # ... unless one of them was just rolled: 'it' is that one
    s.last_rolled_id = lib.swamp.id
    assert R.resolve_target(lib.con, s, "roll it").table.id == lib.swamp.id


def test_target_by_library_name_when_nothing_was_shown(library):
    lib = library
    assert R.resolve_target(lib.con, _session(), "roll on the desert weather table").table.id \
        == lib.desert.id
    t = R.resolve_target(lib.con, _session(), "roll on an encounters table")
    assert {e.id for e in t.options} == {lib.forest.id, lib.swamp.id} and "2 roll tables" in \
        t.message
    t = R.resolve_target(lib.con, _session(), "roll on the swamp weather table")
    assert {e.id for e in t.options} == {lib.swamp.id, lib.desert.id}       # partial: ask
    t = R.resolve_target(lib.con, _session(), "roll on the volcano table")
    assert t.table is None and "No roll table in your library matches “volcano”" in t.message
    t = R.resolve_target(lib.con, _session(), "roll it")
    assert t.table is None and "Which table" in t.message


def test_named_creature_is_refused_not_rolled(library):
    lib = library
    t = R.resolve_target(lib.con, _session([lib.goblin.id, lib.forest.id]), "roll the goblin")
    assert t.table is None and "Goblin is a creature, not a roll table" in t.message


def _d20s(*names_pages) -> list[Entity]:
    return [_table(n, [(i, i, f"{n} {i}.") for i in range(1, 21)], "1d20", pages=(p,))
            for n, p in names_pages]


def test_ordinal_words_inside_a_table_name_are_name_words(make_con):
    spells, down, forest, swamp, desert = _d20s(
        ("3rd Level Spells", 20), ("Second Level Down", 21), ("Forest Encounters", 10),
        ("Swamp Encounters", 11), ("Desert Weather", 12))
    con = make_con([spells, down, forest, swamp, desert])
    listed = _session([forest.id, swamp.id, desert.id])       # '3rd' could index this list
    for s in (listed, _session()):
        assert R.resolve_target(con, s, "roll on the 3rd level spells table").table.id == \
            spells.id
        assert R.resolve_target(con, s, "roll on the second level down table").table.id == \
            down.id
    # a list index is still one, also with other words around it
    assert R.resolve_target(con, listed, "roll the 3rd one").table.id == desert.id
    assert R.resolve_target(con, listed, "roll the second").table.id == swamp.id
    res = R.roll_turn(Config(), con, listed, "I rolled a 7 on the 2nd one, what's the effect?")
    assert res.outcome == "hit" and res.rows[0].text == "Swamp Encounters 7."
    # an ordinal that is part of no name is dropped; 'for the first time' is no index
    assert R.resolve_target(con, listed, "roll the first swamp one").table.id == swamp.id
    assert R.resolve_target(con, _session([desert.id]), "roll it for the first time").table.id \
        == desert.id


def test_it_means_the_conversations_table_whatever_else_the_message_says(make_con):
    forest, villain, effects, inns = _d20s(
        ("Forest Encounters", 10), ("Villain", 30), ("Spell Effects", 31), ("Roadside Inns", 32))
    con = make_con([forest, villain, effects, inns])
    s = _session([forest.id])
    for msg in ("roll it for the villain", "roll it for the road", "roll on it for the effect"):
        assert R.resolve_target(con, s, msg).table.id == forest.id, msg
    res = R.roll_turn(Config(), con, s, "I rolled a 17 on it, what's the effect?", rng=FixedRng())
    assert res.outcome == "hit" and res.rows[0].text == "Forest Encounters 17."
    assert [t.shown_ids for t in s.turns] == [[forest.id]]     # no library list replaced it
    # 'that' before a name is no pronoun: the table named
    assert R.resolve_target(con, s, "roll on that villain table").table.id == villain.id


def test_reroll_with_words_about_the_result_rerolls_the_last_table(library):
    lib = library
    s = _session([lib.desert.id], last=lib.desert.id)
    for msg in ("reroll the encounter", "roll again for the encounter"):
        t = R.resolve_target(lib.con, s, msg)
        assert (t.table.id, t.via) == (lib.desert.id, "again"), msg
    # a table named after 'on', or a shown table the words name, is the one meant
    assert R.resolve_target(lib.con, s, "roll again on the swamp encounters table").table.id \
        == lib.swamp.id
    s = _session([lib.forest.id, lib.swamp.id], last=lib.forest.id)
    assert R.resolve_target(lib.con, s, "reroll the swamp one").table.id == lib.swamp.id
    assert R.resolve_target(lib.con, s, "reroll the forest one").table.id == lib.forest.id


def test_exact_name_first_and_same_name_tables_narrowed_by_page_die_or_book(make_con):
    clans = ["Oak", "Ash", "Elm", "Yew", "Fir", "Bay", "Rue", "Ivy", "Sage"]
    longer = _d20s(*((f"Personality Traits of the {c} Clan", 50 + i) for i, c in enumerate(clans)))
    exact = _table("Traits", [(i, i, f"Trait {i}.") for i in range(1, 7)], "1d6", pages=(70,))
    trinkets = [_table("Trinkets", [(i, i, f"Trinket {k}-{i}.") for i in range(1, n + 1)],
                       f"1d{n}", pages=(40 + k,),
                       pdf="Tinker Fair.pdf" if k == 9 else "Goblin Bazaar.pdf")
                for k, n in enumerate([6, 6, 6, 8, 6, 6, 6, 6, 6, 6])]
    con = make_con([*longer, exact, *trinkets])
    t = R.resolve_target(con, _session(), "roll on the traits table")
    assert t.options[0].id == exact.id and len(t.options) == R.MAX_OPTIONS
    # the list filled up before every match was examined: the count is of matches, not of
    # roll tables (one past the cap could be no roll table)
    assert "10 tables in your library match “traits”" in t.message
    assert f"Here are the {R.MAX_OPTIONS} closest roll tables" in t.message
    t = R.resolve_target(con, _session(), "roll on the trinkets table")
    assert len(t.options) == R.MAX_OPTIONS and "add the book's name, the page" in t.message
    assert R.resolve_target(con, _session(), "roll on the trinkets table on p.45").table.id == \
        trinkets[5].id
    assert R.resolve_target(con, _session(), "roll on the d8 trinkets table").table.id == \
        trinkets[3].id
    assert R.resolve_target(con, _session(), "roll on the trinkets table from the tinker "
                                             "fair").table.id == trinkets[9].id


# --- the chat turn ------------------------------------------------------------------------------
def test_roll_turn_remembers_options_and_the_rolled_table(library):
    lib = library
    cfg = Config()
    s = _session([lib.goblin.id, lib.forest.id, lib.swamp.id])
    res = R.roll_turn(cfg, lib.con, s, "roll it", rng=FixedRng())
    assert res.outcome == "clarify" and len(res.options) == 2
    assert s.turns[-1].shown_ids == [lib.forest.id, lib.swamp.id]   # 'the 2nd one' = swamp
    res = R.roll_turn(cfg, lib.con, s, "roll #2", rng=FixedRng(5))
    assert res.outcome == "hit" and res.rows[0].text == "Swamp 5." and s.last_rolled_id == \
        lib.swamp.id
    res = R.roll_turn(cfg, lib.con, s, "roll again", rng=FixedRng(6))
    assert res.rows[0].text == "Swamp 6."
    # found by name: it becomes the table in the conversation, so 'roll it' means it
    R.roll_turn(cfg, lib.con, s, "roll on the desert weather table", rng=FixedRng(1))
    assert R.roll_turn(cfg, lib.con, s, "roll it", rng=FixedRng(2)).rows[0].text == "Weather 2."


def test_roll_turn_lookup_and_api_shape(library):
    lib = library
    cfg = Config()
    s = _session([lib.forest.id])
    rng = FixedRng()
    out = R.roll_turn(cfg, lib.con, s, "I got a 12 on it", rng=rng).to_dict()
    assert rng.calls == []
    assert {"mode", "table", "dice", "dice_source", "value", "value_source", "outcome", "rows",
            "message", "source"} <= set(out)
    assert "source_url" not in out
    assert out["mode"] == "roll" and out["outcome"] == "hit" and out["value"] == 12
    assert out["message"].startswith("You rolled 12 on “Forest Encounters” (1d20) ")
    assert out["value_source"] == "user" and out["dice"] == "1d20"
    assert out["table"] == {"id": lib.forest.id, "name": "Forest Encounters",
                            "citation": "[book.pdf p.10]"}
    assert out["rows"][0] == {"lo": 12, "hi": 12, "key": "12", "text": "Forest 12.",
                              "page": 10, "match": False}
    assert out["source"] == {"entity_id": lib.forest.id, "page": 10}
    out = R.roll_turn(cfg, lib.con, _session(), "roll it").to_dict()
    assert out["outcome"] == "clarify" and out["table"] is None and out["options"] == []
    # a lookup that needs a clarification keeps the user's value for the follow-up
    s = _session()
    res = R.roll_turn(cfg, lib.con, s, "I rolled a 6 on an encounters table", rng=rng)
    assert res.outcome == "clarify" and res.value == 6 and "I rolled a 6 on table #2" in \
        res.message
    res = R.roll_turn(cfg, lib.con, s, "I rolled a 6 on table #2", rng=rng)
    assert res.outcome == "hit" and res.value_source == "user" and res.rows[0].text == "Swamp 6."
    assert rng.calls == []


# --- 'which one?' lists count only roll tables; a question back is no failure -------------------
def _junk(name: str = "Location", page: int = 5) -> Entity:
    """A contents list read as a table (T1's 'Location'): its keys are page numbers — 8 results
    of a d100 — zipped with prose lines; flagged for review at extraction."""
    keys = [46, 57, 61, 65, 71, 79, 87, 91]
    return _table(name, [(k, k, f"Prose line {k} of a tavern description") for k in keys],
                  "1d100", pages=(page,), needs_review=True)


def _rumours(pdf: str, suffix: str) -> Entity:
    return _table("TAVERN RUMOURS", [(i, i, f"{pdf} rumour {i}.") for i in range(1, 101)],
                  "1d100", pages=(2,), pdf=pdf, suffix=suffix)


JUNK_WHY = "only 8% of the 1d100 results were recovered (rows 46–91)"


def test_which_one_list_leaves_out_a_table_no_row_can_be_rolled_from(make_con):
    # T1: after two TAVERN RUMOURS tables and 'Location' were shown, 'roll it' answered 'The last
    # list has 3 roll tables' and offered '3. Location (1d100)'
    tavern, jungle, junk = _rumours("Tavern.pdf", "-a"), _rumours("Jungle.pdf", "-b"), _junk()
    con = make_con([tavern, jungle, junk])
    s = _session([tavern.id, jungle.id, junk.id])
    rng = FixedRng()
    res = R.roll_turn(Config(), con, s, "roll it", rng=rng)
    assert rng.calls == [] and res.outcome == "clarify"
    assert [e.id for e in res.options] == [tavern.id, jungle.id]
    assert res.message.startswith("The last list has 2 roll tables — which one?\n1. TAVERN")
    assert "Location (1d100)" not in res.message and "\n3. " not in res.message
    assert f"Not counted as a roll table: Location [book.pdf p.5] — {JUNK_WHY}." in res.message
    out = res.to_dict()
    assert [x["id"] for x in out["excluded"]] == [junk.id] and out["excluded"][0]["why"] == JUNK_WHY
    assert all(o["rollable"] and o["note"] == "" for o in out["options"])
    # the list remembered is the one offered: there is no #3, '#2' is the jungle table
    assert s.turns[-1].shown_ids == [tavern.id, jungle.id]
    assert "there is no #3" in R.roll_turn(Config(), con, s, "roll #3", rng=rng).message
    res = R.roll_turn(Config(), con, s, "roll the 2nd one", rng=FixedRng(5))
    assert res.outcome == "hit" and res.rows[0].text == "Jungle.pdf rumour 5."


def test_the_only_roll_table_on_a_list_is_it_and_the_rest_are_named(make_con):
    forest, junk = _d20("Forest Encounters", pages=(10,)), _junk()
    con = make_con([forest, junk])
    rng = FixedRng(7)
    res = R.roll_turn(Config(), con, _session([junk.id, forest.id]), "roll it", rng=rng)
    assert rng.calls == [(1, 20)] and res.outcome == "hit" and res.table.id == forest.id
    assert res.lead == f"Not counted as a roll table: Location [book.pdf p.5] — {JUNK_WHY}."
    assert [x["id"] for x in res.to_dict()["excluded"]] == [junk.id]
    # by name too: of two tables named 'Location', one can give a row
    real = _d20("Location", pages=(8,))
    con = make_con([junk, real])
    res = R.roll_turn(Config(), con, _session(), "roll on the location table", rng=FixedRng(3))
    assert res.outcome == "hit" and res.table.id == real.id and res.rows[0].text == \
        "Result number 3."
    assert res.lead.startswith("Not counted as a roll table: Location [book.pdf p.5]")


def test_a_looser_name_is_never_rolled_in_place_of_a_closer_one_that_cant_be(make_con):
    # review round 2: 'roll on the Reagents List table' rolled “Alchemist's Reagent CR 2
    # (undead) …” from another book, because the exact-named table can't be rolled
    exact = _junk("Reagents List", 14)
    looser = _table("Alchemist's Reagent CR 2 (undead)",
                    [(i, i, f"Reagent effect {i}.") for i in range(1, 11)], "1d10", pages=(25,),
                    pdf="Hollis.pdf")
    con = make_con([exact, looser])
    s = _session()
    rng = FixedRng()
    res = R.roll_turn(Config(), con, s, "roll on the Reagents List table", rng=rng)
    assert rng.calls == [] and res.outcome == "clarify"
    assert [e.id for e in res.options] == [looser.id, exact.id] and res.excluded == []
    assert res.message.startswith("1 roll table and 1 table that can't be rolled faithfully in "
                                  "your library match “reagents” — which one?")
    assert (f"2. Reagents List [book.pdf p.14] — can't be rolled faithfully: {JUNK_WHY}"
            in res.message)
    assert [(o["rollable"], o["note"]) for o in res.to_dict()["options"]] == \
        [(True, ""), (False, JUNK_WHY)]
    # either can be chosen: the exact one is shown as extracted, the other rolled
    res = R.roll_turn(Config(), con, s, "roll the 2nd one", rng=rng)
    assert rng.calls == [] and res.outcome == "refused" and res.table.id == exact.id
    assert len(res.rows) == 8
    res = R.roll_turn(Config(), con, s, "roll the 1st one", rng=FixedRng(4))
    assert res.outcome == "hit" and res.rows[0].text == "Reagent effect 4."
    # the same when both were shown in the conversation
    res = R.roll_turn(Config(), con, _session([exact.id, looser.id]), "roll the reagents one",
                      rng=rng)
    assert rng.calls == [] and [e.id for e in res.options] == [looser.id, exact.id]
    assert res.message.startswith("1 roll table and 1 table that can't be rolled faithfully fit "
                                  "— which one?")
    # the exact name that can be rolled still is, past a looser one that can't
    drow, dread = _d20("DROW", pages=(3,), pdf="Deck.pdf"), _junk("lantern of the drowned", 120)
    con = make_con([drow, dread])
    res = R.roll_turn(Config(), con, _session(), "roll on the drow table", rng=FixedRng(5))
    assert res.outcome == "hit" and res.table.id == drow.id
    assert res.rows[0].text == "Result number 5."
    assert res.lead == f"Not counted as a roll table: lantern of the drowned [book.pdf p.120] — " \
                       f"{JUNK_WHY}."
    # a plural is another name too ('OBSTACLES' is not 'Obstacle'): offered, not picked
    obstacles = _junk("OBSTACLES", 51)
    obstacle = _d20("Obstacle", pages=(197,), pdf="Guide.pdf")
    con = make_con([obstacles, obstacle])
    res = R.roll_turn(Config(), con, _session(), "roll on the obstacles table", rng=rng)
    assert rng.calls == [] and res.outcome == "clarify"
    assert [e.id for e in res.options] == [obstacle.id, obstacles.id]


def test_a_flagged_table_is_offered_not_picked_as_the_lists_only_roll_table(make_con):
    # review round 2: the other entries left out, a bare 'roll it' rolled the flagged table
    flagged, junk = _d20("Boot Loot", pages=(11,), needs_review=True), _junk()
    con = make_con([flagged, junk])
    s = _session([flagged.id, junk.id])
    rng = FixedRng()
    res = R.roll_turn(Config(), con, s, "roll it", rng=rng)
    assert rng.calls == [] and res.outcome == "clarify" and res.options == [flagged]
    assert res.message.startswith("The last list has 1 table flagged for review at extraction "
                                  "— roll it?\n1. Boot Loot (1d20) [book.pdf p.11] — flagged")
    assert f"Not counted as a roll table: Location [book.pdf p.5] — {JUNK_WHY}." in res.message
    res = R.roll_turn(Config(), con, s, "roll it", rng=FixedRng(3))    # confirmed: rolled
    assert res.outcome == "hit" and "flagged for review" in res.caveat
    # by name, with a same-named table that can't be rolled: also offered, not picked
    real = _d20("Location", pages=(8,), needs_review=True)
    con = make_con([junk, real])
    res = R.roll_turn(Config(), con, _session(), "roll on the location table", rng=rng)
    assert rng.calls == [] and res.outcome == "clarify" and res.options == [real]
    assert res.message.startswith("1 table flagged for review at extraction in your library "
                                  "matches “location” — roll it?")


def test_a_flagged_table_stays_selectable_but_is_marked_and_not_counted(make_con):
    forest = _d20("Forest Encounters", pages=(10,))
    flagged = _d20("Boot Loot", pages=(11,), needs_review=True)
    con = make_con([forest, flagged])
    s = _session([flagged.id, forest.id])
    res = R.roll_turn(Config(), con, s, "roll it", rng=FixedRng())
    assert res.outcome == "clarify" and [e.id for e in res.options] == [forest.id, flagged.id]
    assert res.message.startswith("The last list has 1 roll table and 1 table flagged for review "
                                  "at extraction — which one?")
    assert ("2. Boot Loot (1d20) [book.pdf p.11] — flagged for review at extraction, not counted "
            "as a roll table") in res.message
    opts = res.to_dict()["options"]
    assert opts[1]["rollable"] and opts[1]["note"] == "flagged for review at extraction"
    assert opts[0]["note"] == ""
    res = R.roll_turn(Config(), con, s, "roll the 2nd one", rng=FixedRng(3))   # chosen: rolled
    assert res.outcome == "hit" and res.rows[0].text == "Result number 3."
    assert "flagged for review" in res.caveat


def test_a_list_none_of_which_can_be_rolled_offers_them_marked(make_con):
    a, b = _junk("Location", 5), _junk("Contents", 6)
    con = make_con([a, b])
    s = _session([a.id, b.id])
    res = R.roll_turn(Config(), con, s, "roll it", rng=FixedRng())
    assert res.outcome == "clarify" and [e.id for e in res.options] == [a.id, b.id]
    assert res.message.startswith("None of the 2 tables on the last list can be rolled faithfully "
                                  "— which one should I show as extracted?")
    assert "(1d100)" not in res.message                # no die: nothing is rolled on it
    assert f"1. Location [book.pdf p.5] — can't be rolled faithfully: {JUNK_WHY}" in res.message
    assert [(o["rollable"], o["note"]) for o in res.to_dict()["options"]] == \
        [(False, JUNK_WHY), (False, JUNK_WHY)]
    rng = FixedRng()
    res = R.roll_turn(Config(), con, s, "roll the 1st one", rng=rng)
    assert rng.calls == [] and res.outcome == "refused" and len(res.rows) == 8


def test_screening_builds_a_bounded_number_of_full_plans(make_con, monkeypatch):
    junk = [_junk("Contents", p) for p in range(100, 100 + R.MAX_CONFIRM + 6)]
    con = make_con(junk)
    built = []
    real = R.build_plan
    monkeypatch.setattr(R, "build_plan", lambda c, t: built.append(t.id) or real(c, t))
    t = R.resolve_target(con, _session(), "roll on the contents table")
    assert len(built) == R.MAX_CONFIRM
    assert t.table is None and len(t.options) == min(R.MAX_CONFIRM, R.MAX_OPTIONS)
    assert t.message.startswith(f"{len(junk)} tables in your library match “contents”, but none "
                                f"of the {R.MAX_CONFIRM} closest can be rolled faithfully")
    # past the cap, tables a roll can use are still collected: junk ahead of them hides none
    good = _d20s(*((f"Contents {k}", 300 + k) for k in range(3)))
    con = make_con([*junk, *good])
    built.clear()
    sc = R._screen(con, [*junk, *good])
    assert len(built) == R.MAX_CONFIRM and [e.id for e in sc.clean] == [e.id for e in good]
    assert len(sc.dropped) == R.MAX_CONFIRM and not sc.complete


def test_one_roll_table_is_picked_only_when_every_candidate_was_examined(make_con):
    junk = [_junk("Contents", p) for p in range(100, 100 + R.MAX_CONFIRM + 2)]
    good = _d20("Contents", pages=(300,))
    con = make_con([*junk, good])
    # a list just shown is examined whole: its one roll table is 'it', each other entry named
    res = R.roll_turn(Config(), con, _session([*(e.id for e in junk), good.id]), "roll it",
                      rng=FixedRng(4))
    assert res.outcome == "hit" and res.table.id == good.id and len(res.excluded) == len(junk)
    assert f"… and {len(junk) - R.MAX_EXCLUDED} more not counted." in res.lead
    # a library search past the cap left candidates unexamined: it offers, it doesn't pick
    t = R._one_or_options(con, [*junk, good], "name", ["contents"])
    assert t.table is None and [e.id for e in t.options] == [good.id]
    assert "Here is the closest roll table; add the book's name" in t.message


def test_a_part_cut_short_but_continued_is_not_left_out(make_con):
    # rows 1-4 of a d20 alone are 20% of it ('unrollable'); joined with the next page they're whole
    head = _table("Wild Surges", [(i, i, f"Surge {i}.") for i in range(1, 5)], "1d20", pages=(5,))
    tail = _table("Wild Surges II", [(i, i, f"Surge {i}.") for i in range(5, 21)], "1d20",
                  pages=(6,))
    junk = _junk()
    con = make_con([head, tail, junk])
    assert R.plan_rows([head]).status == "unrollable" and R.unrollable_note(con, head) == ""
    assert R.unrollable_note(con, junk) == JUNK_WHY
    res = R.roll_turn(Config(), con, _session([head.id, junk.id]), "roll it", rng=FixedRng(12))
    assert res.outcome == "hit" and res.rows[0].text == "Surge 12." and res.lead


def test_a_question_back_is_clarify_and_a_refusal_stays_not_found(make_con):
    # X3: 'roll it' with no table in the conversation is a question, not an error
    forest, goblin, orc = _d20("Forest Encounters", pages=(10,)), _creature("Goblin"), \
        _creature("Orc", 10)
    con = make_con([forest, goblin, orc])
    cfg = Config()
    for s, msg, text in (
            (_session(), "roll it", "Which table should I roll on?"),
            (_session(), "roll the second one", "There is no list to pick from yet"),
            (_session([goblin.id, orc.id]), "roll it", "None of the entries I last showed"),
            (_session([goblin.id, orc.id], last=forest.id), "roll it", "say “roll again”")):
        res = R.roll_turn(cfg, con, s, msg, rng=FixedRng())
        assert (res.outcome, res.options, res.table) == ("clarify", [], None), msg
        assert text in res.message, msg
    for s, msg in ((_session(), "roll on the volcano table"),
                   (_session([goblin.id, forest.id]), "roll the goblin")):
        assert R.roll_turn(cfg, con, s, msg, rng=FixedRng()).outcome == "not_found", msg


def test_api_chat_dispatches_rolls_and_keeps_the_session(library, tmp_path):
    from tests._api import LLM, SID, api_config, con_app, serve

    lib = library
    app = con_app(api_config(tmp_path), lib.con)
    with serve(app) as client:
        out = client.post("/api/chat", json={"session_id": SID,
                                             "message": "roll on the desert weather table",
                                             "llm": LLM})
        out = out.json()
        assert out["mode"] == "roll" and out["outcome"] == "hit" and out["value_source"] == "rng"
        assert out["table"]["id"] == lib.desert.id
        assert out["rows"][0]["text"].startswith("Weather ")
        assert out["source"] == {"entity_id": lib.desert.id, "page": 12}
        again = client.post("/api/chat", json={"session_id": SID,
                                               "message": "I rolled a 3 on it",
                                               "llm": LLM}).json()
        assert again["outcome"] == "hit" and again["rows"][0]["text"] == "Weather 3."
        with app.state.rag.sessions.turn(SID) as session:
            assert session.last_rolled_id == lib.desert.id


def test_cli_chat_rolls_without_loading_the_index(library, tmp_path, monkeypatch):
    from typer.testing import CliRunner

    import src.cli as cli
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.index_dir = "idx0"                       # the library fixture's first index
    monkeypatch.setattr(cli, "load_config", lambda: cfg)
    monkeypatch.setattr("src.retrieve.search.Index", None)   # a roll must not need it
    res = CliRunner().invoke(cli.app, ["chat", "I rolled a 4 on the desert weather table"])
    assert res.exit_code == 0, res.output
    assert "You rolled 4 on “Desert Weather”" in res.output and "Weather 4." in res.output


def test_cli_labels_the_fragment_and_the_table_shown_instead(make_con, monkeypatch):
    from io import StringIO

    from rich.console import Console

    import src.cli as cli
    out = StringIO()
    monkeypatch.setattr(cli, "console", Console(file=out, width=200, color_system=None))
    frag = _table("Bag of Wriggles", FRAGMENTED, "1d6")
    flaws = _table("Gloomy Painter Flaws", [(i, i, f"Flaw [{i}].") for i in range(1, 9)], "1d8")
    con = make_con([frag, flaws], {("book.pdf", 3): "Gloomy Painter Flaws d6 Flaw 1 I fear."})
    cli._print_roll(_roll(con, frag, rng=FixedRng(2)))
    cli._print_roll(_roll(con, flaws, value=5))
    text = out.getvalue()
    assert "extracted text, may be cut across rows:" in text and FRAGMENTED[1][2] in text
    # the whole table, the user's row marked; '[5]' printed as text, not taken as markup
    assert "the table as extracted:" in text and "→ 5  Flaw [5]." in text and "Flaw [1]." in text


def test_api_source_renders_the_page_a_row_is_on(make_con, tmp_path, monkeypatch):
    import src.answer.crops as crops
    from tests._api import api_config, con_app, serve

    t = _table("Long Table", [(i, i, f"Row {i}.") for i in range(1, 21)], "1d20", pages=(5, 6))
    t.bbox = (1.0, 2.0, 3.0, 4.0)
    con = make_con([t])
    cfg = api_config(tmp_path)
    cfg.pdf_dir.mkdir(parents=True)
    (cfg.pdf_dir / "book.pdf").write_bytes(b"%PDF-1.4\n")
    calls = []
    monkeypatch.setattr(crops, "render_crop_png",
                        lambda pdf, page, bbox=None, dpi=0: calls.append((page, bbox)) or b"png")
    with serve(con_app(cfg, con)) as client:
        url = f"/api/entities/{t.id}/source"
        assert client.get(url, params={"page": 6}).content == b"png"   # the page a row is on
        assert client.get(url).content == b"png"                       # the region crop
        assert calls == [(6, None), (5, t.bbox)]       # the region crop is first-page only
        # a page that is not one of the entity's is no fallback any more: 404
        assert client.get(url, params={"page": 99}).json()["error"] == "not_found"
        assert client.get("/api/entities/no-such-id/source").status_code == 404
        assert client.get("/api/entities/Bad_Id/source").status_code == 400
    assert len(calls) == 2

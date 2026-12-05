"""Characterization of roll paths the other roll tests leave unpinned: where a fragmented
table's row is read when the row has no page, which parts a table is joined with, which of
several extractions stay distinct, a wordless 'roll it' over a longer conversation, the
did-you-mean list and the conversation's length. Offline — synthetic tables in a temp SQLite
index, a fixed RNG.
"""
from __future__ import annotations

import random

import pytest

from src.answer import roll as R
from src.answer.suggest import ChatSession, Suggestion, SuggestionResult, Turn
from src.config import Config
from src.index import db
from src.ingest.chunk import Passage
from src.ingest.entities import Entity, TableRow
from tests.test_roll import FRAGMENTED, FixedRng, _creature, _d20, _session, _table

SPLIT = "can't be shown reliably"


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


def _ids(entities) -> list[str]:
    return [e.id for e in entities]


# --- a fragmented table: where the row is read ------------------------------------------------
def test_fragmented_roll_of_a_missing_row_points_at_the_tables_citation(make_con):
    t = _table("Bag of Wriggles", [r for r in FRAGMENTED if r[0] != 5], "1d6")
    con = make_con([t])
    plan = R.build_plan(con, t)
    assert plan.status == "fragmented" and plan.gaps == [5]
    res = R.roll_plan(con, plan, rng=FixedRng(5))
    assert (res.outcome, res.value, res.rows) == ("unreliable_text", 5, [])
    assert res.message == (
        "🎲 1d6 → 5 on “Bag of Wriggles”. This table's rows were extracted split at line "
        "breaks, so row 5's text can't be shown reliably — read row 5 on [book.pdf p.3].")
    assert res.citation == "[book.pdf p.3]" and res.source == {"entity_id": t.id, "page": 3}
    res = R.roll_plan(con, plan, value=5)                       # the user's own roll
    assert res.message == (
        "You rolled 5 on “Bag of Wriggles” (1d6). This table's rows were extracted split at "
        "line breaks, so row 5's text can't be shown reliably — read row 5 on [book.pdf p.3].")


def test_fragmented_row_of_a_part_spanning_pages_is_read_on_its_page_or_the_span(make_con):
    t = _table("Bag of Wriggles", FRAGMENTED, "1d6", pages=(7, 8))
    # no page text to find the row in: the part's whole span
    con = make_con([t])
    res = R.roll_plan(con, R.build_plan(con, t), rng=FixedRng(2))
    assert res.outcome == "unreliable_text" and [r.page for r in res.rows] == [None]
    assert res.message.endswith(f"{SPLIT} — read row 2 on [book.pdf p.7–8].")
    assert res.citation == "[book.pdf p.7–8]" and res.source == {"entity_id": t.id, "page": 7}
    # the row's opening is on the second page
    con = make_con([t], {("book.pdf", 7): "Bag of Wriggles d6 1 " + FRAGMENTED[0][2],
                         ("book.pdf", 8): "2 " + FRAGMENTED[1][2] + " 3 " + FRAGMENTED[2][2]})
    res = R.roll_plan(con, R.build_plan(con, t), rng=FixedRng(2))
    assert [r.page for r in res.rows] == [8]
    assert res.message.endswith(f"{SPLIT} — read row 2 on p.8.")
    assert res.citation == "[book.pdf p.7–8]" and res.source == {"entity_id": t.id, "page": 8}
    # a row too short to find stays without a page
    res = R.roll_plan(con, R.build_plan(con, t), rng=FixedRng(6))
    assert [r.page for r in res.rows] == [None]
    assert res.message.endswith(f"{SPLIT} — read row 6 on [book.pdf p.7–8].")


def test_fragmented_continued_table_cites_every_parts_pages_for_a_missing_row(make_con):
    head = _table("Bag of Wriggles", FRAGMENTED[:3], "1d4", pages=(5,))
    tail = _table("Bag of Wriggles II", [(5, 5, "A jar of pickled toes."), (6, 6, "A tin cup.")],
                  "1d6", pages=(6,))
    con = make_con([head, tail])
    for part in (head, tail):
        plan = R.build_plan(con, part)
        assert _ids(plan.parts) == [head.id, tail.id]
        assert (plan.status, plan.dice, plan.gaps) == ("fragmented", "1d6", [4])
        res = R.roll_plan(con, plan, rng=FixedRng(4))
        assert res.outcome == "unreliable_text" and res.rows == []
        assert res.message.endswith(f"{SPLIT} — read row 4 on [book.pdf p.5–6].")
        assert res.source == {"entity_id": part.id, "page": part.pages[0]}
    res = R.roll_plan(con, R.build_plan(con, head), rng=FixedRng(5))    # a row of the 2nd part
    assert res.message.endswith(f"{SPLIT} — read row 5 on p.6.")
    assert res.source == {"entity_id": tail.id, "page": 6}


# --- which entities a table is joined with ---------------------------------------------------
def test_a_table_complete_on_its_own_is_never_joined(make_con):
    rows100 = [(i, i, f"Omen {i}.") for i in range(1, 100)] + [(0, 0, "Omen 100.")]
    whole = _table("Omens", rows100, "1d100", pages=(5,))
    two = _table("Bell Curve", [(i, i, f"Toll {i}.") for i in range(2, 13)], "2d6", pages=(5,))
    over = _table("Overshoot", [(i, i, f"Over {i}.") for i in range(1, 15)], "1d12", pages=(5,))
    # neighbours whose rows would continue or precede a table cut short
    after = _table("After", [(i, i, f"After {i}.") for i in range(13, 21)], "1d20", pages=(5,))
    more = _table("More", [(i, i, f"More {i}.") for i in range(15, 21)], "1d20", pages=(6,))
    before = _table("Before", [(1, 1, "Before 1.")], "2d6", pages=(4,))
    con = make_con([whole, two, over, after, more, before, _creature("Goblin", 5)])
    for t in (whole, two, over):
        assert _ids(R.continuation(con, t)) == [t.id], t.name
        assert _ids(R.build_plan(con, t).parts) == [t.id], t.name
    assert [R.build_plan(con, t).status for t in (whole, two, over)] == ["ok", "ok", "ok"]
    res = R.roll_plan(con, R.build_plan(con, whole), value=0)
    assert res.outcome == "hit" and res.rows[0].text == "Omen 100."


def test_a_table_cut_short_at_either_end_is_joined_that_way_only(make_con):
    first = _table("Hoard", [(i, i, f"Hoard {i}.") for i in range(1, 5)], "1d6", pages=(8,))
    mid = _table("Hoard II", [(i, i, f"Hoard {i}.") for i in range(5, 13)], "1d20", pages=(9,))
    last = _table("Hoard III", [(i, i, f"Hoard {i}.") for i in range(14, 21)], "1d20",
                  pages=(9,))                                   # one key (13) missing
    alone = _table("Stub", [(i, i, f"Stub {i}.") for i in range(5, 9)], "1d8", pages=(30,))
    con = make_con([first, mid, last, alone])
    joined = [first.id, mid.id, last.id]
    for t in (first, mid, last):
        assert _ids(R.continuation(con, t)) == joined, t.name
    assert _ids(R.continuation(con, alone)) == [alone.id]      # nothing before it on p.29-30
    plan = R.build_plan(con, mid)
    assert (plan.dice, plan.status, plan.gaps, plan.table.id) == ("1d20", "gaps", [13], mid.id)


# new with the cleanup (not a pin of older behaviour): fails on code before it by design
def test_a_complete_table_is_planned_without_reading_the_files_other_tables(make_con):
    whole = _d20("Whole", pages=(5,))
    cut = _table("Cut", [(i, i, f"Cut {i}.") for i in range(1, 12)], "1d12", pages=(7,))
    rest = _table("Cut II", [(i, i, f"Cut {i}.") for i in range(12, 21)], "1d20", pages=(8,))
    con = make_con([whole, cut, rest])
    queries: list[str] = []
    con.set_trace_callback(queries.append)
    assert _ids(R.continuation(con, whole)) == [whole.id]
    assert queries == []
    assert _ids(R.continuation(con, cut)) == [cut.id, rest.id]         # cut short: it looks
    con.set_trace_callback(None)
    assert len(queries) == 1 and "source_pdf" in queries[0]


@pytest.mark.parametrize("kw", [{"die": None}, {"rows": []}, {"pages": []}])
def test_a_table_without_die_rows_or_pages_is_not_joined(make_con, kw):
    t = _d20("Lost Parts", pages=(5,)).model_copy(update=kw)
    nxt = _table("Next", [(i, i, f"Next {i}.") for i in range(21, 31)], "1d100", pages=(5,))
    con = make_con([t, nxt])
    assert _ids(R.continuation(con, t)) == [t.id]
    res = R.roll_turn(Config(), con, _session([t.id]), "roll it", rng=FixedRng(3))
    if "pages" in kw:                                           # rolled, cited without a page
        assert (res.outcome, res.citation, res.source) == ("hit", "[book.pdf p.?]", None)
    else:
        assert (res.outcome, res.dice, res.status) == ("refused", "", "unrollable")
        assert res.message == ("I can't roll “Lost Parts” faithfully: no die or rows were "
                               "extracted. Here is the table as extracted [book.pdf p.5].")


# --- one entry per table ----------------------------------------------------------------------
def _loot(rows: range, suffix: str, name: str = "Young Moss Drake", page: int = 13,
          word: str = "Treasure") -> Entity:
    return _table(name, [(i, i, f"{word} {i}.") for i in rows], "1d20", pages=(page,),
                  suffix=suffix)


def test_distinct_keeps_the_first_extraction_of_each_table_in_order():
    a = _loot(range(1, 21), "")
    a_dup = _loot(range(2, 21), "-2", name="YOUNG MOSS DRAKE!")       # same rows, same heading
    b = _loot(range(1, 9), "-3", word="Other")                        # same heading, other rows
    b_dup = _loot(range(1, 7), "-4", word="Other")
    c = _loot(range(1, 21), "-5", page=14)                            # same rows, another page
    d = _loot(range(1, 21), "-6", name="Old Moss Drake")              # same rows, another name
    e1, e2 = (_loot(range(0), s) for s in ("-7", "-8"))               # no rows: never 'the same'
    nowhere = [_loot(range(1, 21), s).model_copy(update={"pages": []}) for s in ("-9", "-10")]
    other_file = _loot(range(1, 21), "-11").model_copy(update={"source_pdf": "other.pdf"})
    got = R._distinct([a, b, a_dup, c, b_dup, e1, d, a, e2, *nowhere, other_file, b])
    assert _ids(got) == _ids([a, b, c, e1, d, e2, nowhere[0], other_file])
    assert R._distinct([]) == [] and _ids(R._distinct([a_dup, a])) == [a_dup.id]


def test_distinct_compares_only_with_the_entries_it_kept():
    # x and z share no row, y shares half of each: 'the same table' is not transitive
    x = _loot(range(1, 5), "")
    y = _loot(range(3, 7), "-2")
    z = _loot(range(5, 9), "-3")
    assert R.same_table(x, y) and R.same_table(y, z) and not R.same_table(x, z)
    assert _ids(R._distinct([x, y, z])) == [x.id, z.id]
    assert _ids(R._distinct([x, z, y])) == [x.id, z.id]
    assert _ids(R._distinct([y, x, z])) == [y.id]
    assert _ids(R._distinct([z, y, x])) == [z.id, x.id]


# new with the cleanup (not a pin of older behaviour): fails on code before it by design
def test_distinct_compares_only_extractions_of_one_heading_on_one_page(monkeypatch):
    tables = [_loot(range(1, 21), f"-{p}", page=p) for p in range(20, 60)]
    dup = _loot(range(2, 21), "-dup", page=20)
    compared = []
    real = R.same_table
    monkeypatch.setattr(R, "same_table",
                        lambda a, b: compared.append((a.id, b.id)) or real(a, b))
    assert _ids(R._distinct([*tables, dup])) == _ids(tables)
    assert compared == [(dup.id, tables[0].id)]


def test_namesakes_and_duplicates_found_by_name_are_listed_once_each(make_con):
    a = _loot(range(1, 21), "")
    a_dup = _loot(range(2, 21), "-2")
    b = _loot(range(1, 21), "-3", word="Other")
    c = _loot(range(1, 21), "-4", page=14)
    con = make_con([a, a_dup, b, c])
    res = R.roll_turn(Config(), con, _session(), "roll on the young moss drake table",
                      rng=FixedRng())
    assert res.outcome == "clarify" and len(res.options) == 3
    assert {e.id for e in res.options} in ({a.id, b.id, c.id}, {a_dup.id, b.id, c.id})
    assert res.message.startswith("3 roll tables in your library match “young moss drake” — "
                                  "which one?")


# --- a wordless roll over a longer conversation ----------------------------------------------
@pytest.fixture
def talk(make_con):
    forest, swamp, desert = (_d20(n, pages=(p,)) for n, p in (
        ("Forest Encounters", 10), ("Swamp Encounters", 11), ("Desert Weather", 12)))
    goblin, orc = _creature("Goblin"), _creature("Orc", 10)
    con = make_con([forest, swamp, desert, goblin, orc])
    return con, forest, swamp, desert, goblin, orc


def test_a_wordless_roll_looks_only_at_the_last_list_and_the_last_rolled_table(talk):
    con, forest, swamp, desert, goblin, orc = talk
    older = [forest.id, "gone-id", swamp.id]                    # an older list: never 'it'
    for msg in ("roll it", "roll that", "roll this", "ok roll it", "give me a random result"):
        t = R.resolve_target(con, _session(older, [goblin.id, desert.id]), msg)
        assert (t.table.id, t.via) == (desert.id, "latest"), msg
        t = R.resolve_target(con, _session(older, [swamp.id, desert.id]), msg)
        assert t.table is None and _ids(t.options) == [swamp.id, desert.id], msg
        assert t.message == "The last list has 2 roll tables — which one?", msg
        t = R.resolve_target(con, _session(older, [goblin.id, orc.id]), msg)
        assert t.question and t.message.startswith("None of the entries I last showed is a "
                                                   "roll table. Ask for one"), msg
        t = R.resolve_target(con, _session(older, [goblin.id]), msg)
        assert t.message == "Goblin is a creature, not a roll table [book.pdf p.9].", msg
        t = R.resolve_target(con, _session(older, [goblin.id, orc.id], last=forest.id), msg)
        assert t.question and "say “roll again” to roll “Forest Encounters” again" in t.message
        # the table just rolled from the last list is 'it'
        t = R.resolve_target(con, _session(older, [swamp.id, desert.id], last=swamp.id), msg)
        assert (t.table.id, t.via) == (swamp.id, "latest"), msg
        # no list at all, or one whose entries are gone: the last rolled table
        for s in (_session(last=desert.id), _session(["gone-id"], last=desert.id)):
            t = R.resolve_target(con, s, msg)
            assert (t.table.id, t.via) == (desert.id, "again"), msg
        t = R.resolve_target(con, _session(), msg)
        assert t.question and t.message.startswith("Which table should I roll on?"), msg


def test_a_wordless_reroll_and_a_wordless_list_index(talk):
    con, forest, swamp, desert, goblin, _ = talk
    s = _session([forest.id], [goblin.id, swamp.id, desert.id], last=forest.id)
    for msg in ("reroll", "roll again", "roll it again", "roll the last one again"):
        t = R.resolve_target(con, s, msg)
        assert (t.table.id, t.via) == (forest.id, "again"), msg
    assert R.resolve_target(con, s, "roll the last one").table.id == desert.id
    assert R.resolve_target(con, s, "roll #2").table.id == swamp.id
    # nothing was rolled yet: 'reroll' is a bare reference to the last list
    t = R.resolve_target(con, _session([forest.id], [goblin.id, swamp.id]), "reroll")
    assert (t.table.id, t.via) == (swamp.id, "latest")
    t = R.resolve_target(con, _session(["gone-id", forest.id]), "roll the first one")
    assert t.message == "That entry is no longer in your library."
    # the last rolled table is gone from the library: 'again' falls back to the list
    t = R.resolve_target(con, _session([swamp.id], last="gone-id"), "roll again")
    assert (t.table.id, t.via) == (swamp.id, "latest")


def test_a_wordless_roll_turn_leaves_the_same_conversation(talk):
    con, forest, swamp, desert, goblin, _ = talk
    s = _session([forest.id], [swamp.id, desert.id])
    res = R.roll_turn(Config(), con, s, "roll it", rng=FixedRng())
    assert res.outcome == "clarify" and s.last_rolled_id is None
    assert [t.shown_ids for t in s.turns] == [[forest.id], [swamp.id, desert.id],
                                              [swamp.id, desert.id]]
    assert s.turns[-1].query == "roll it"
    res = R.roll_turn(Config(), con, s, "roll the 2nd one", rng=FixedRng(4))
    assert res.outcome == "hit" and s.last_rolled_id == desert.id and len(s.turns) == 3
    res = R.roll_turn(Config(), con, s, "roll it", rng=FixedRng(6))     # the one just rolled
    assert res.rows[0].text == "Result number 6." and res.table.id == desert.id
    assert len(s.turns) == 3


def test_roll_turns_keep_the_conversation_within_history_turns(talk):
    con, forest, swamp, desert, _, _ = talk
    cfg = Config()
    cfg.suggest.history_turns = 2
    s = _session([forest.id, swamp.id])
    for k in range(3):
        res = R.roll_turn(cfg, con, s, f"roll on the encounters table p.{k}", rng=FixedRng())
        assert res.outcome == "clarify" and _ids(res.options) == [forest.id, swamp.id]
        assert len(s.turns) == 2
    assert [t.query for t in s.turns] == ["roll on the encounters table p.1",
                                          "roll on the encounters table p.2"]
    R.roll_turn(cfg, con, s, "roll on the desert weather table", rng=FixedRng(2))
    assert [t.shown_ids for t in s.turns] == [[forest.id, swamp.id], [desert.id]]


# --- did you mean ------------------------------------------------------------------------------
def test_did_you_mean_offers_the_tables_naming_the_most_words_in_search_order(make_con):
    both = [_d20(f"Ember Quarry {w}", pages=(40 + k,)) for k, w in enumerate(
        "Finds Tools Hazards Rumours Weather Visitors Tolls Songs Ghosts Feasts".split())]
    plural = _d20("Embers of the Quarries", pages=(60,))
    one = [_d20("Ember Paths", pages=(70,)), _d20("Quarry", pages=(71,)),
           _d20("Lantern Oils", pages=(72,))]
    con = make_con([*one, *both, plural])
    words = ["ember", "quarry", "zzzz"]
    best = {e.id for e in (*both, plural)}
    order = [e.id for e in R.named_tables(con, words, all_words=False) if e.id in best]
    assert len(order) == 11
    assert _ids(R._partial_matches(con, words)) == order[:R.MAX_OPTIONS]
    assert R._partial_matches(con, ["zzzz"]) == [] == R._partial_matches(con, ["zzzz", "yyyy"])
    assert _ids(R._partial_matches(con, ["lantern", "zzzz"])) == [one[2].id]
    res = R.roll_turn(Config(), con, _session(), "roll on the ember quarry zzzz table",
                      rng=FixedRng())
    assert res.outcome == "clarify" and _ids(res.options) == order[:R.MAX_OPTIONS]
    lines = res.message.split("\n")
    assert lines[0] == ("No roll table in your library is named “ember quarry zzzz”. Did you "
                        "mean one of these?")
    assert len(lines) == R.MAX_OPTIONS + 2 and lines[-1] == "Say e.g. “roll the 2nd one”."
    by_id = {e.id: e for e in (*both, plural)}
    assert lines[1:-1] == [f"{k}. {by_id[i].name} (1d20) {by_id[i].citation()}"
                           for k, i in enumerate(order[:R.MAX_OPTIONS], 1)]
    # a single did-you-mean is still only offered
    res = R.roll_turn(Config(), con, _session(), "roll on the lantern zzzz table", rng=FixedRng())
    assert res.outcome == "clarify" and _ids(res.options) == [one[2].id]
    assert res.message.split("\n")[0] == ("No roll table in your library is named “lantern "
                                          "zzzz”. Did you mean one of these?")


def test_tables_shown_in_the_conversation_are_asked_about_by_their_shared_word(talk):
    con, forest, swamp, _, goblin, _ = talk
    res = R.roll_turn(Config(), con, _session([goblin.id, forest.id], [swamp.id]),
                      "roll the encounters one", rng=FixedRng())
    assert res.outcome == "clarify" and _ids(res.options) == [swamp.id, forest.id]
    assert res.message.split("\n")[0] == "2 roll tables fit — which one?"


# --- a suggestion turn's roll -----------------------------------------------------------------
PLAN_STATUSES = {"ok", "gaps", "overlaps", "fragmented", "die_conflict", "unrollable"}
NOT_ROLLED = ("can't be rolled faithfully — ", "was extracted with its rows split at line breaks",
              "was flagged for review at extraction")


def test_every_plan_status_is_rolled_or_refused_with_one_of_three_reasons():
    rnd = random.Random(11)
    texts = ["Short.", "An invented line that runs on and on without any closing mark and then",
             "lowercase continuation here.", "Invented result."]
    seen = set()
    for k in range(400):
        faces = rnd.choice([3, 4, 6, 8, 10, 12, 20, 30, 100, 123])
        rows, v = [], rnd.choice([0, 1, 1, 1, 2, 5])
        while v <= rnd.choice([faces, faces, faces // 2, faces + 3]):
            hi = v + rnd.choice([0, 0, 0, 2])
            rows.append(TableRow(lo=v, hi=hi, text=rnd.choice(texts)))
            v = hi + rnd.choice([1, 1, 1, 0, 2])
        t = Entity(id=f"t{k}", name=f"Table {k}", kind="table", source_pdf="book.pdf",
                   pages=[3], die=rnd.choice([f"1d{faces}", f"2d{faces}", None]),
                   rows=rows if rnd.random() > 0.05 else [], needs_review=rnd.random() < 0.2)
        declared = rnd.choice([None, None, (1, faces), (2, 6), (1, 20)])
        plan = R.plan_rows([t], declared, 3 if declared else None)
        assert plan.status in PLAN_STATUSES
        seen.add(plan.status)
        why = R._not_auto_rolled(t, plan)
        clean = plan.status in ("ok", "gaps", "overlaps") and not t.needs_review
        assert (why == "") == clean
        assert not why or why.startswith(NOT_ROLLED)
    assert seen == PLAN_STATUSES


def test_a_top_table_with_overlapping_rows_is_rolled(make_con):
    rows = [(1, 10, "Low tide."), (8, 20, "High tide.")]
    t = _table("Tides", rows, "1d20")
    con = make_con([t])
    s = ChatSession(id="t", turns=[Turn(query="q", shown_ids=[t.id])])
    result = SuggestionResult("suggestion", "Here is 1 from your library:", "q",
                              [Suggestion(t, "", "", 1.0)])
    res = R.roll_after_suggest(Config(), con, s, "give me a random tide", result,
                               rng=FixedRng(15))
    assert (res.outcome, res.status, res.rows[0].text) == ("hit", "overlaps", "High tide.")
    assert s.last_rolled_id == t.id
    res = R.roll_after_suggest(Config(), con, s, "give me a random tide", result,
                               rng=FixedRng(9))
    assert res.outcome == "ambiguous" and [r.text for r in res.rows] == ["Low tide.",
                                                                         "High tide."]

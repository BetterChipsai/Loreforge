"""A suggestion turn that asks for a random result also rolls its top table card (S2/T1: 'give me
a random tavern rumor' showed table cards but no rumour). Offline: synthetic tables in a temp
SQLite index, a fixed RNG, the suggestion result built directly — no LLM, no embeddings.
"""
from __future__ import annotations

import json
from io import StringIO
from types import SimpleNamespace

import pytest

from src.answer import roll as R
from src.answer.suggest import ChatSession, Suggestion, SuggestionResult, Turn, route_intent
from src.config import Config
from src.index import db
from src.ingest.chunk import Passage
from src.ingest.entities import Entity
from tests.test_roll import FRAGMENTED, FixedRng, _creature, _table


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


def _rumours(pdf: str, suffix: str, name: str = "TAVERN RUMOURS") -> Entity:
    return _table(name, [(i, i, f"{pdf} rumour {i}.") for i in range(1, 101)], "1d100",
                  pages=(2,), pdf=pdf, suffix=suffix)


def _junk() -> Entity:
    """A contents list read as a d100 table (S2's third card, 'Location'): flagged for review."""
    keys = [46, 57, 61, 65, 71, 79, 87, 91]
    return _table("Location", [(k, k, f"Prose line {k} of a tavern description") for k in keys],
                  "1d100", pages=(5,), needs_review=True)


def _d20(name: str, page: int, **kw) -> Entity:
    return _table(name, [(i, i, f"{name} {i}.") for i in range(1, 21)], "1d20", pages=(page,),
                  **kw)


def _suggested(session: ChatSession, *cards: Entity, kind: str = "suggestion"):
    """What suggest_turn returns for `cards` (best first) — and records as the latest list."""
    session.turns.append(Turn(query="q", shown_ids=[e.id for e in cards]))
    return SuggestionResult(kind, f"Here are {len(cards)} from your library:", "q",
                            [Suggestion(e, "", "", 1.0) for e in cards])


TAVERN, JUNGLE = "D100 Rumors/Tavern_List.pdf", "D100 Rumors/Jungle_List.pdf"
S2 = "give me a random tavern rumor"


WANTS = [S2, "a random encounter for a forest", "randomly pick a dockyard rumour",
         "give me a random rumor from the tavern table", "a tavern rumour please, surprise me",
         "a tavern rumour — roll me one", "a rumour for the docks, roll us one",
         "a random encounter from one of the forest tables", "a random item off the loot list"]
TABLE_REQUESTS = [
    "suggest a tavern rumours table", "suggest a random encounter table",
    "give me some random tables", "random loot tables for goblins",
    "give me a d100 table to roll on for tavern rumours",
    "a table I can roll on for random rumours", "suggest a fey dragon", "a tavern rumour",
    # a table asked for, 'random' describing its contents (review round 2)
    "I need a table for random encounters in a swamp", "suggest a table of random NPC names",
    "give me a d100 table with random tavern names", "suggest a table for random loot",
    "give me tables for random tavern rumors", "suggest a random-encounter table",
    "any tables for randomly generating a dungeon?", "a table to randomly determine weather",
    "give me a list of random tavern names", "suggest a random name generator",
    "a random selection of tables for a swamp"]


@pytest.mark.parametrize("message", WANTS)
def test_wants_result_and_such_a_message_is_a_suggestion_turn(message):
    assert R.wants_result(message) is True
    assert route_intent(message) == "suggest"      # so roll_after_suggest does see it


@pytest.mark.parametrize("message", TABLE_REQUESTS)
def test_a_request_for_a_table_wants_no_result(message):
    assert R.wants_result(message) is False


@pytest.mark.parametrize("message,route", [
    (S2, "suggest"), ("surprise me with a tavern rumour", "suggest"),
    ("a tavern rumour — roll me one", "suggest"),
    # roll phrasing up front goes to the roll route, which finds the tables by name
    ("roll me a tavern rumour", "roll"), ("a tavern rumour, pick one at random", "roll"),
    ("a rumour, and roll one for me", "roll")])
def test_the_task_phrasings_route_as_documented(make_con, message, route):
    tavern, jungle = _rumours(TAVERN, "-a"), _rumours(JUNGLE, "-b")
    con = make_con([tavern, jungle])
    s = ChatSession(id="t")
    assert route_intent(message) == route
    if route == "suggest":                   # the top card is rolled, its namesake named
        res = R.roll_after_suggest(Config(), con, s, message, _suggested(s, tavern, jungle),
                                   rng=FixedRng(5))
        assert res.outcome == "hit" and res.rows[0].text == f"{TAVERN} rumour 5."
        assert [k for k, _ in res.alternatives] == [2] and f"[{JUNGLE} p.2]" in res.lead
    else:                                    # two tables share the name: asked, never picked
        rng = FixedRng()
        res = R.roll_turn(Config(), con, s, message, rng=rng)
        assert rng.calls == [] and res.outcome == "clarify"
        assert {e.id for e in res.options} == {tavern.id, jungle.id}
        assert f"[{TAVERN} p.2]" in res.message and f"[{JUNGLE} p.2]" in res.message


def test_random_request_rolls_the_top_table_and_names_its_namesake(make_con):
    # S2/T1: two TAVERN RUMOURS tables (two files) and a contents list read as a table
    tavern, jungle, junk = _rumours(TAVERN, "-a"), _rumours(JUNGLE, "-b"), _junk()
    con = make_con([tavern, jungle, junk])
    s = ChatSession(id="t")
    rng = FixedRng(37)
    res = R.roll_after_suggest(Config(), con, s, S2, _suggested(s, tavern, jungle, junk), rng=rng)
    assert rng.calls == [(1, 100)] and res.outcome == "hit" and res.value == 37
    assert [r.text for r in res.rows] == [f"{TAVERN} rumour 37."]          # verbatim
    assert res.citation == f"[{TAVERN} p.2]" and res.table.id == tavern.id
    assert res.message.startswith(f"🎲 1d100 → 37 on “TAVERN RUMOURS” [{TAVERN} p.2]")
    # the same-named table of the other file is named with its citation: no silent pick
    assert res.lead.startswith(f"You asked for a random result, so I rolled the top suggestion, "
                               f"“TAVERN RUMOURS” [{TAVERN} p.2].")
    assert (f"The 2nd card, “TAVERN RUMOURS” [{JUNGLE} p.2], has the same name but is a different "
            "table — say “roll the 2nd one” to roll it instead.") in res.lead
    assert "Location" not in res.lead
    assert res.to_dict()["alternatives"] == [{"card": 2, "id": jungle.id, "name": "TAVERN RUMOURS",
                                              "citation": f"[{JUNGLE} p.2]",
                                              "say": "roll the 2nd one"}]
    # the cards stay the conversation's list; the rolled table is the one to roll again
    assert s.last_rolled_id == tavern.id
    assert s.turns[-1].shown_ids == [tavern.id, jungle.id, junk.id]
    cfg = Config()
    assert R.roll_turn(cfg, con, s, "roll again", rng=FixedRng(3)).rows[0].text == \
        f"{TAVERN} rumour 3."
    res = R.roll_turn(cfg, con, s, "roll the 2nd one", rng=FixedRng(4))
    assert res.table.id == jungle.id and res.rows[0].text == f"{JUNGLE} rumour 4."


def test_no_namesake_line_for_a_duplicate_extraction_or_another_name(make_con):
    a = _rumours(TAVERN, "-a")
    dup = _table("Tavern Rumours", [(r.lo, r.hi, r.text) for r in a.rows], "1d100", pages=(2,),
                 pdf=TAVERN, suffix="-dup")                  # one table extracted twice
    other = _rumours(JUNGLE, "-b", name="JUNGLE RUMOURS")
    forest = _table("Forest (1d100)", [(i, i, f"F {i}.") for i in range(1, 101)], "1d100",
                    pages=(9,), pdf="Forest_D100.pdf")
    forest2 = _table("FOREST", [(i, i, f"G {i}.") for i in range(1, 101)], "1d100",
                     pages=(11,), pdf="Wilds.pdf")
    con = make_con([a, dup, other, forest, forest2])
    s = ChatSession(id="t")
    res = R.roll_after_suggest(Config(), con, s, S2, _suggested(s, a, dup, other), rng=FixedRng(1))
    assert res.outcome == "hit" and res.alternatives == [] and "same name" not in res.lead
    # a die suffix and case don't make two names different
    s = ChatSession(id="t")
    res = R.roll_after_suggest(Config(), con, s, "a random forest encounter",
                               _suggested(s, forest, forest2), rng=FixedRng(1))
    assert [k for k, _ in res.alternatives] == [2] and "[Wilds.pdf p.11]" in res.lead


def _hooks() -> tuple[Entity, Entity]:
    """One d100 table extracted as two same-named parts on one page: rows 1-14 (die sized 'd20'
    from them) and rows 15-100 — 'Adventure Hooks Character' in the D100 Intrigue books."""
    head = _table("Adventure Hooks", [(i, i, f"Hook {i}.") for i in range(1, 15)], "1d20",
                  pages=(3,))
    tail = _table("Adventure Hooks", [(i, i, f"Hook {i}.") for i in range(15, 101)], "1d100",
                  pages=(3,), suffix="-2")
    return head, tail


@pytest.mark.parametrize("order", ["head first", "tail first"])
def test_another_part_of_the_rolled_table_is_no_different_table(make_con, order):
    # review round 2: card 2 was the rest of the table just rolled, and the lead called it "a
    # different table — say 'roll the 2nd one' to roll it instead" (which rolled the same table)
    head, tail = _hooks()
    other = _table("Adventure Hooks", [(i, i, f"Other {i}.") for i in range(1, 21)], "1d20",
                   pages=(4,), pdf="Other.pdf")
    con = make_con([head, tail, other])
    first, second = (head, tail) if order == "head first" else (tail, head)
    s = ChatSession(id="t")
    res = R.roll_after_suggest(Config(), con, s, "give me a random adventure hook",
                               _suggested(s, first, second, other), rng=FixedRng(57))
    assert res.outcome == "hit" and res.dice == "1d100" and res.rows[0].text == "Hook 57."
    assert ("The 2nd card, “Adventure Hooks” [book.pdf p.3], is another part of the same table "
            "— its rows are part of this roll.") in res.lead
    assert "The 2nd card, “Adventure Hooks” [book.pdf p.3], has the same name" not in res.lead
    # the namesake in another file is still named, and is the only alternative
    assert [k for k, _ in res.alternatives] == [3]
    assert ("The 3rd card, “Adventure Hooks” [Other.pdf p.4], has the same name but is a "
            "different table") in res.lead
    # 'roll the 2nd one' is the same joined table, not something else
    nxt = R.roll_turn(Config(), con, s, "roll the 2nd one", rng=FixedRng(3))
    assert nxt.outcome == "hit" and nxt.dice == "1d100" and nxt.rows[0].text == "Hook 3."


@pytest.mark.parametrize("message", ["suggest a tavern rumours table", "a tavern rumour",
                                     "suggest a random encounter table",
                                     "suggest a table for random tavern rumours"])
def test_no_roll_unless_a_random_result_is_asked_for(make_con, message):
    t = _rumours(TAVERN, "-a")
    con = make_con([t])
    s = ChatSession(id="t")
    rng = FixedRng()
    assert R.roll_after_suggest(Config(), con, s, message, _suggested(s, t), rng=rng) is None
    assert rng.calls == [] and s.last_rolled_id is None


def test_a_table_request_rolls_nothing_and_roll_it_still_asks_which(make_con):
    # review round 2: 'suggest a table for random tavern rumours' rolled card 1 ("You asked for a
    # random result"), and the next 'roll it' rerolled it instead of asking which TAVERN RUMOURS
    tavern, jungle, junk = _rumours(TAVERN, "-a"), _rumours(JUNGLE, "-b"), _junk()
    con = make_con([tavern, jungle, junk])
    s = ChatSession(id="t")
    rng = FixedRng()
    assert R.roll_after_suggest(Config(), con, s, "suggest a table for random tavern rumours",
                                _suggested(s, tavern, jungle, junk), rng=rng) is None
    res = R.roll_turn(Config(), con, s, "roll it", rng=rng)
    assert rng.calls == [] and res.outcome == "clarify"
    assert res.message.startswith("The last list has 2 roll tables — which one?")


def test_no_roll_when_the_top_card_is_no_table_or_nothing_was_found(make_con):
    t, goblin = _rumours(TAVERN, "-a"), _creature("Goblin")
    con = make_con([t, goblin])
    rng = FixedRng()
    s = ChatSession(id="t")
    assert R.roll_after_suggest(Config(), con, s, S2, _suggested(s, goblin, t), rng=rng) is None
    assert R.roll_after_suggest(Config(), con, s, S2, _suggested(s, kind="not_found"),
                                rng=rng) is None
    assert R.roll_after_suggest(Config(), con, s, S2, _suggested(s), rng=rng) is None
    assert rng.calls == [] and s.last_rolled_id is None


def test_a_flagged_top_table_is_not_rolled_and_a_card_that_rolls_is_offered(make_con):
    flagged, clean, goblin = _d20("Boot Loot", 3, needs_review=True), _d20("Ogre Loot", 4), \
        _creature("Goblin")
    con = make_con([flagged, clean, goblin])
    s = ChatSession(id="t")
    rng = FixedRng()
    res = R.roll_after_suggest(Config(), con, s, "random loot for an ogre",
                               _suggested(s, flagged, goblin, clean), rng=rng)
    assert rng.calls == [] and res.outcome == "not_rolled"
    assert res.rows == [] and res.value is None and s.last_rolled_id is None
    assert res.message == ("Not rolled: the top suggestion, “Boot Loot” [book.pdf p.3], was "
                           "flagged for review at extraction, so it isn't rolled automatically. "
                           "Say “roll the 3rd one” to roll the 3rd card, “Ogre Loot” "
                           "[book.pdf p.4].")
    out = res.to_dict()
    assert out["alternatives"][0]["say"] == "roll the 3rd one" and out["table"]["id"] == \
        flagged.id
    res = R.roll_turn(Config(), con, s, "roll the 3rd one", rng=FixedRng(6))
    assert res.outcome == "hit" and res.rows[0].text == "Ogre Loot 6."
    # asked for by name it still rolls, with the review caveat
    res = R.roll_turn(Config(), con, s, "roll on the boot loot table", rng=FixedRng(2))
    assert res.outcome == "hit" and "flagged for review" in res.caveat


def test_unrollable_fragmented_or_conflicting_top_tables_are_not_rolled(make_con):
    junk = _junk()
    frag = _table("Bag of Squirms", FRAGMENTED, "1d6", pages=(7,))
    flaws = _table("Sadistic Artist Flaws", [(i, i, f"Flaw {i}.") for i in range(1, 9)], "1d8",
                   pages=(8,))
    con = make_con([junk, frag, flaws],
                   {("book.pdf", 8): "Sadistic Artist Flaws d6 Flaw 1 I hate light."})
    cfg = Config()
    rng = FixedRng()
    s = ChatSession(id="t")
    res = R.roll_after_suggest(cfg, con, s, S2, _suggested(s, junk), rng=rng)
    assert res.outcome == "not_rolled" and res.message == (
        "Not rolled: the top suggestion, “Location” [book.pdf p.5], can't be rolled faithfully "
        "— only 8% of the 1d100 results were recovered (rows 46–91).")
    res = R.roll_after_suggest(cfg, con, s, S2, _suggested(s, frag), rng=rng)
    assert res.outcome == "not_rolled" and "split at line breaks" in res.message
    assert res.message.endswith("Say “roll the 1st one” to roll it anyway.")
    res = R.roll_after_suggest(cfg, con, s, S2, _suggested(s, flaws), rng=rng)
    assert res.outcome == "not_rolled" and "p.8 declares d6" in res.message
    assert "anyway" not in res.message
    assert rng.calls == [] and s.last_rolled_id is None


def test_a_top_table_with_gaps_is_rolled_and_a_gap_says_so(make_con):
    t = _table("Gappy", [(i, i, f"Row {i}.") for i in range(1, 21) if i != 13], "1d20")
    con = make_con([t])
    s = ChatSession(id="t")
    res = R.roll_after_suggest(Config(), con, s, S2, _suggested(s, t), rng=FixedRng(13))
    assert res.outcome == "missing" and res.rows == [] and "row 13 is missing" in res.message
    res = R.roll_after_suggest(Config(), con, s, S2, _suggested(s, t), rng=FixedRng(12))
    assert res.outcome == "hit" and res.rows[0].text == "Row 12."


def test_api_chat_returns_the_cards_and_the_roll(make_con, monkeypatch):
    import src.answer.suggest as suggest
    import src.api.app as api

    tavern, jungle, junk = _rumours(TAVERN, "-a"), _rumours(JUNGLE, "-b"), _junk()
    con = make_con([tavern, jungle, junk])
    monkeypatch.setattr(api, "_index", lambda: (SimpleNamespace(con=con), None))
    monkeypatch.setattr(api, "_chats", {})
    monkeypatch.setattr(suggest, "suggest_turn",
                        lambda cfg, idx, session, message: _suggested(session, tavern, jungle,
                                                                      junk))
    monkeypatch.setattr(R.secrets, "SystemRandom", lambda: FixedRng(37))
    out = json.loads(api.api_chat(api.ChatReq(message=S2)).body)
    assert out["mode"] == "suggestion" and len(out["suggestions"]) == 3
    assert [x["needs_review"] for x in out["suggestions"]] == [False, False, True]
    roll = out["roll"]
    assert roll["outcome"] == "hit" and roll["rows"][0]["text"] == f"{TAVERN} rumour 37."
    assert roll["table"]["id"] == tavern.id and roll["alternatives"][0]["card"] == 2
    assert "has the same name" in roll["lead"]
    nxt = json.loads(api.api_chat(api.ChatReq(message="roll the 2nd one",
                                              session_id=out["session_id"])).body)
    assert nxt["mode"] == "roll" and nxt["rows"][0]["text"] == f"{JUNGLE} rumour 37."
    out = json.loads(api.api_chat(api.ChatReq(message="suggest a tavern rumours table")).body)
    assert out["mode"] == "suggestion" and out["roll"] is None
    # X3: a bare 'roll it' in a new chat is a question back, not an error
    out = json.loads(api.api_chat(api.ChatReq(message="roll it")).body)
    assert out["mode"] == "roll" and out["outcome"] == "clarify" and out["options"] == []


def test_cli_chat_prints_the_cards_then_the_roll(make_con, monkeypatch):
    from rich.console import Console
    from typer.testing import CliRunner

    import src.answer.suggest as suggest
    import src.cli as cli

    tavern, jungle = _rumours(TAVERN, "-a"), _rumours(JUNGLE, "-b")
    con = make_con([tavern, jungle])
    out = StringIO()
    monkeypatch.setattr(cli, "console", Console(file=out, width=400, color_system=None))
    monkeypatch.setattr(cli, "load_config", lambda: Config())
    monkeypatch.setattr("src.retrieve.search.Index",
                        lambda cfg: SimpleNamespace(con=con, close=lambda: None))
    monkeypatch.setattr(suggest, "suggest_turn",
                        lambda cfg, idx, session, message: _suggested(session, tavern, jungle))
    monkeypatch.setattr(R.secrets, "SystemRandom", lambda: FixedRng(37))
    res = CliRunner().invoke(cli.app, ["chat", S2])
    assert res.exit_code == 0, res.output
    text = out.getvalue()
    assert "1. TAVERN RUMOURS" in text and "2. TAVERN RUMOURS" in text
    assert text.index("2. TAVERN RUMOURS") < text.index("You asked for a random result")
    assert "say “roll the 2nd one” to roll it instead" in text
    assert f"37: {TAVERN} rumour 37." in text


def test_cli_prints_a_lowercase_citation_as_text_not_markup(monkeypatch):
    # Rich read '[book.pdf p.3]' as a style tag and dropped the citation from the card line
    from rich.console import Console

    import src.cli as cli

    out = StringIO()
    monkeypatch.setattr(cli, "console", Console(file=out, width=400, color_system=None))
    t = _d20("Forest [Night]", 3)
    cli._print_suggestions(_suggested(ChatSession(id="t"), t))
    line = out.getvalue().splitlines()[1]
    assert line.startswith("  1. Forest [Night] ") and line.endswith(" [book.pdf p.3]")

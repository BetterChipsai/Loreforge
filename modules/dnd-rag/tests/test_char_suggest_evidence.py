"""Characterization of suggest.py's text evidence, pinned before its whitespace handling and
name-word lookups were made cheaper: the requested type phrase is found across any whitespace
(and at the very edges of an entry's own text), the selector's snippet collapses whitespace
the same way, and a name's head / modifier words evidence a type. Offline — synthetic
entities, nothing indexed.
"""
from __future__ import annotations

import pytest

from src.answer import suggest as S
from src.ingest.entities import Entity

FEY_DRAGON = ("fey", "dragon")


def _span(name: str, span: str, type_: str | None = None) -> Entity:
    """A creature whose own text is its name and one verbatim span (no body, no features)."""
    return Entity(id="x", name=name, kind="creature", type=type_, source_pdf="Book.pdf",
                  pages=[1], raw_span=span)


def _both(name: str, span: str) -> list[tuple[str, str] | None]:
    e = _span(name, span)
    return [S._evidence(e, t, FEY_DRAGON) for t in FEY_DRAGON]


# --- the requested type phrase, whatever the whitespace ----------------------------------
def test_type_phrase_is_found_across_line_breaks_tabs_and_unicode_spaces():
    body = "  \n\tThe Mistglow Drake\n is a small,\tfey dragon. It naps.  \n"
    e = Entity(id="d", name="Mistglow Drake", kind="creature", type="beast",
               source_pdf="Book.pdf", pages=[1], raw_span=body, body_text=body)
    # the quoted evidence is the phrase with single spaces, whatever separated its words
    assert S._evidence(e, "fey", FEY_DRAGON) == ("strong", "text “is a small, fey dragon”")
    assert S._evidence(e, "dragon", FEY_DRAGON) == ("strong", "name")
    assert S._evidence(e, "fey") == ("weak", "text “fey”")      # no phrase asked: a mention
    assert S._matches_line(e, ["fey", "dragon"], True, FEY_DRAGON) == \
        "Matches: fey (text “is a small, fey dragon”), dragon (name)"
    assert S._tier(e, ["fey", "dragon"], FEY_DRAGON) == 0
    # separators str.split and the regex \s both treat as whitespace, a hyphen between the types
    strong = ("strong", "text “is a fey - dragon”")
    assert _both("Pond Thing", "   The thing\x1cis\x0ba\x0cfey　- dragon\x85") \
        == [strong, strong]


@pytest.mark.parametrize(("name", "span", "expected"), [
    # the own text starts with whitespace (a name the parser left padded)
    (" \tThese Fey Dragons", "x", [("strong", "text “These Fey Dragons”"), ("strong", "name")]),
    ("\n Is a fey dragon", "x", [("strong", "text “Is a fey dragon”"), ("strong", "name")]),
    # ... and the phrase's subject, right at that start, is something the creature has
    ("  Its mount", "is a fey dragon", [("weak", "text “fey”"), ("weak", "text “dragon”")]),
    ("Pond Thing", "Its mount\n\n is a fey dragon",
     [("weak", "text “fey”"), ("weak", "text “dragon”")]),
    # the own text ends with the phrase, with or without whitespace after it
    ("Pond Thing", "The thing is a fey dragon",
     [("strong", "text “is a fey dragon”")] * 2),
    ("Pond Thing", "The thing is a fey dragon\n", [("strong", "text “is a fey dragon”")] * 2),
    ("Pond Thing", "The thing is a fey dragon \t ",
     [("strong", "text “is a fey dragon”")] * 2),
    # a possessor: only when the 's follows directly
    ("Pond Thing", "It was a fey dragon's pet",
     [("weak", "text “fey”"), ("weak", "text “dragon”")]),
    ("Pond Thing", "It was a fey dragon\n's pet", [("strong", "text “was a fey dragon”")] * 2),
    ("Pond Thing", "The hag’s\tfamiliar was a fey\ndragon.",
     [("weak", "text “fey”"), ("weak", "text “dragon”")]),
    # negated first, then predicated of the creature
    ("Pond Thing", "It is\n not a fey dragon; this fey  dragon is.",
     [("strong", "text “this fey dragon”")] * 2),
    # the subject is looked for in the 80 characters before the phrase, within its sentence
    ("Pond Thing", "x" * 90 + ". Its mount\r\nis a fey dragon",
     [("weak", "text “fey”"), ("weak", "text “dragon”")]),
    ("Pond Thing", "Its " + "y" * 76 + " is a fey dragon",
     [("strong", "text “is a fey dragon”")] * 2),
])
def test_type_phrase_at_the_edges_of_the_own_text(name, span, expected):
    assert _both(name, span) == expected


# --- the snippet shown to the selector ---------------------------------------------------
_LONG = ("Mossy\tstones\n" * 12 + "ring the pond. Fey Ancestry\n\nkeeps it awake. "
         + "Reeds sway.\r\n" * 12 + " A wyrm\tsleeps below.\n" + "Mud. " * 30
         + "A ghost drifts by.  ")
_HEAD = "Mossy stones " * 10 + "Mossy ston"                    # the first 140 characters
_FEY = ("es Mossy stones ring the pond. Fey Ancestry keeps it awake. Reeds sway. Reeds sway. "
        "Reeds sway. Reeds sw")
_WYRM = ("s sway. Reeds sway. Reeds sway. Reeds sway. Reeds sway. Reeds sway. A wyrm sleeps "
         "below. Mud. Mud. Mud. Mud. Mud. Mud. Mud. Mud. Mud. Mud. Mud. ")
_GHOST = "d. " + "Mud. " * 13 + "A ghost drifts by."


def _warden() -> Entity:
    return Entity(id="w", name="Pond Warden", kind="creature", type="beast",
                  source_pdf="Book.pdf", pages=[1], raw_span="unused", body_text=_LONG)


def test_snippet_collapses_every_whitespace_run_and_trims_the_ends():
    body = "  \n\tThe Mistglow Drake\n is a small,\tfey dragon. It naps.  \n"
    e = Entity(id="d", name="Mistglow Drake", kind="creature", type="beast",
               source_pdf="Book.pdf", pages=[1], raw_span="unused", body_text=body)
    assert S._snippet(e, []) == "The Mistglow Drake is a small, fey dragon. It naps."
    assert S._snippet(e, ["fey"]) == "The Mistglow Drake is a small, fey dragon. It naps."
    # no body: the verbatim span; whitespace only: nothing to show
    assert S._snippet(_span("Pond Warden", "\tRaw\nspan  only "), []) == "Raw span only"
    blank = _span("Pond Warden", " \n\t  ")
    assert S._snippet(blank, []) == "" and S._snippet(blank, ["fey"]) == ""


def test_snippet_head_and_evidence_windows_are_cut_from_the_collapsed_body():
    e = _warden()
    assert S._snippet(e, []) == ("Mossy stones " * 12 + "ring the pond. Fey Ancestry keeps it "
                                 "awake. Reeds sway. Reeds sw")
    assert S._snippet(e, ["fey"]) == f"{_HEAD} … {_FEY}"
    assert S._snippet(e, ["fey", "dragon"]) == f"{_HEAD} … {_FEY} … {_WYRM}"
    # at most two windows; a type its name / type line shows needs none
    assert S._snippet(e, ["fey", "dragon", "undead"]) == f"{_HEAD} … {_FEY} … {_WYRM}"
    assert S._snippet(e, ["beast", "undead"]) == f"{_HEAD} … {_GHOST}"


def test_select_prompt_lists_the_collapsed_snippet_and_skips_an_empty_one():
    body = "  \n\tThe Mistglow Drake\n is a small,\tfey dragon. It naps.  \n"
    drake = Entity(id="d", name="Mistglow Drake", kind="creature", type="beast",
                   source_pdf="Book.pdf", pages=[1], raw_span=body, body_text=body)
    pool = [S.Suggestion(entity=e, reason="", summary="sum", score=0.6)
            for e in (drake, _span("Pond Warden", " \n\t  "))]
    assert S._select_prompt(pool, "a fey dragon", ["fey", "dragon"], True, FEY_DRAGON) == (
        "Request: a fey dragon\n\n"
        "Library entries (choose ONLY from these):\n"
        "[1] Mistglow Drake — creature; sum; [Book.pdf p.1]\n"
        "    Matches: fey (text “is a small, fey dragon”), dragon (name)\n"
        "    The Mistglow Drake is a small, fey dragon. It naps.\n"
        "[2] Pond Warden — creature; sum; [Book.pdf p.1]\n"
        '\nReturn JSON {"picks": [{"i": ..., "reason": ...}]}.')
    assert S._select_prompt(pool, "something for a pond", []) == (
        "Request: something for a pond\n\n"
        "Library entries (choose ONLY from these):\n"
        "[1] Mistglow Drake — creature; sum; [Book.pdf p.1]\n"
        "    The Mistglow Drake is a small, fey dragon. It naps.\n"
        "[2] Pond Warden — creature; sum; [Book.pdf p.1]\n"
        '\nReturn JSON {"picks": [{"i": ..., "reason": ...}]}.')


# --- a type word in the name -------------------------------------------------------------
_NAME_HITS = {
    None: {},
    "": {},
    "Field Giant": {"giant": "head"},
    "Giant Spider": {"giant": "mid"},
    "Stone Giant Skeleton": {"giant": "mid", "undead": "head"},
    "Cogdrake": {"dragon": "head"},
    "GLOWDRAKE Pup": {"dragon": "mid"},
    "Silver Dragon (CR 5)": {"dragon": "head"},
    "Dragon (Giant Form)": {"dragon": "head"},
    "Marsh Wyrm CR 1/2 (100 XP)": {"dragon": "head"},
    "Bog Lich 3": {"undead": "head"},
    "石灯籠": {},
    "Pixie's Giant": {"giant": "head"},
    "Half-Dragon Knight": {},
    "(Fey)": {},
    "Faerie-Dragon": {},
    "giants": {"giant": "head"},
    "Swarm of Ghosts": {"undead": "head", "swarm": "mid"},
    "Été Fée": {},
    "Ash Zombie\n": {"undead": "head"},
}


def test_name_hit_for_every_type_and_asked_again():
    for _ in range(2):                         # the same answer however often it is asked
        for name, hits in _NAME_HITS.items():
            assert {t: hit for t in S._FAMILY if (hit := S._name_hit(name, t))} == hits, name
    with pytest.raises(KeyError):
        S._name_hit("Field Giant", "gnome")    # not a creature type the module knows


def test_name_head_word_is_strong_evidence_a_modifier_is_medium():
    assert S._strong("Field Giant", None, "giant")
    assert S._strong("Field Giant", "humanoid", "giant")
    assert not S._strong("Giant Spider", "beast", "giant")
    assert S._strong("Giant Spider", "beast (giant kin)", "giant")      # the type field
    assert not S._strong(None, None, "giant")
    field = _span("Field Giant", "A tall farmhand.", "humanoid")
    assert S._evidence(field, "giant") == ("strong", "name")
    assert S._tier(field, ["giant", "humanoid"]) == 0
    spider = _span("Giant Spider", "It spins webs.", "beast")
    assert S._evidence(spider, "giant") == ("medium", "name")
    assert S._tier(spider, ["giant", "beast"]) == 1
    assert S._matches_line(spider, ["giant", "undead"]) == \
        "Matches: giant (name); no evidence for: undead"
    assert S._matches_line(spider, ["undead"]) == ""

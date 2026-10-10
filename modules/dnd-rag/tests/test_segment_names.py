"""Layered creature name recovery (adjacency -> PDF outline -> on-page heading) + dedup.

Synthetic ParseResult fixtures — no PDFs, no models, no network (offline-safe).
"""
from __future__ import annotations

import pytest

from src.ingest.blocks import Block, PageBlocks, ParseResult
from src.ingest.segment import _clean_name, segment_creatures


def _blk(text: str, y: float, size: float = 10.0, bold: bool = False,
         page: int = 1, col: int = 0, x: float = 50.0) -> Block:
    return Block(text=text, bbox=(x, y, x + 200, y + 12), page=page, spans=[],
                 max_size=size, is_bold=bold, column=col)


def _result(blocks: list[Block], toc: list | None = None) -> ParseResult:
    by_page: dict[int, list[Block]] = {}
    for b in blocks:
        by_page.setdefault(b.page, []).append(b)
    pages = [PageBlocks(page=p, width=400, height=800, blocks=bl, provenance="digital")
             for p, bl in sorted(by_page.items())]
    return ParseResult(pdf_path="t.pdf", sha256="x", parser="pymupdf",
                       parser_version="2", pages=pages, meta={"toc": toc or []})


# a minimal, parseable statblock body (AC keeps the entity; type line anchors it)
def _statblock(page: int, y0: float, type_line: str = "Medium humanoid, lawful evil") -> list[Block]:
    return [
        _blk(type_line, y0, size=10.0, page=page),
        _blk("Armor Class 15 (chain shirt)", y0 + 12, size=10.0, page=page),
        _blk("Hit Points 30 (4d8 + 12)", y0 + 24, size=10.0, page=page),
        _blk("Speed 30 ft.", y0 + 36, size=10.0, page=page),
    ]


def _only(ents):
    assert len(ents) == 1, [e.name for e in ents]
    return ents[0]


def test_bookmark_recovery_when_adjacent_is_loot():
    # name is NOT adjacent (a loot line sits above the type line); PDF outline supplies it.
    res = _result([_blk("+1 Longsword", 8, size=10.0, bold=True, page=5),
                   *_statblock(page=5, y0=20)],
                  toc=[[1, "Sir Testalot", 5]])
    ent = _only(segment_creatures(res, "t.pdf"))
    assert ent.name == "Sir Testalot"
    assert ent.ac == 15


def test_toc_ignored_when_ambiguous_or_section():
    # two bookmarks on the page (ambiguous) AND a section title -> outline not trusted
    res = _result([_blk("+1 Longsword", 8, size=10.0, bold=True, page=5),
                   *_statblock(page=5, y0=20)],
                  toc=[[1, "Table of Contents", 5], [1, "Alpha", 5], [1, "Beta", 5]])
    ent = _only(segment_creatures(res, "t.pdf"))
    assert ent.name == "Unnamed statblock p5"


def test_on_page_heading_recovery_non_adjacent():
    # no outline; the name is a big-font heading placed above flavor + loot, not adjacent
    blocks = [
        _blk("Grumbling Ogre", 20, size=16.0, bold=True, page=3),   # the name heading
        _blk("A tall lumbering brute of the hills that ...", 40, size=10.0, page=3),
        _blk("+2 Shield", 60, size=10.0, bold=True, page=3),        # loot, adjacent
        *_statblock(page=3, y0=80, type_line="Large giant, chaotic evil"),
    ]
    ent = _only(segment_creatures(_result(blocks), "t.pdf"))
    assert ent.name == "Grumbling Ogre"


def test_doubled_text_dedup_keeps_named():
    # a shadow-text page: the whole statblock appears twice; one copy names, keep one entity
    one = [_blk("Twin Beast", 20, size=16.0, bold=True, page=7), *_statblock(7, 40, "Small fey, neutral")]
    two = [_blk("Twin Beast", 200, size=16.0, bold=True, page=7), *_statblock(7, 220, "Small fey, neutral")]
    ent = _only(segment_creatures(_result(one + two), "t.pdf"))
    assert ent.name == "Twin Beast"


def test_dedup_prefers_more_specific_name():
    # 'Quillback' (bare heading) vs 'Quillback Dragon' (fuller) for the same statblock -> keep fuller
    blocks = [
        _blk("Quillback", 10, size=20.0, bold=True, page=9),
        _blk("Dragon", 30, size=16.0, bold=True, page=9),
        *_statblock(9, 50, "Medium dragon, any neutral alignment"),
        # doubled copy whose only heading above the 2nd type line is the bare 'Quillback'
        _blk("Quillback", 300, size=20.0, bold=True, page=9),
        *_statblock(9, 330, "Medium dragon, any neutral alignment"),
    ]
    ent = _only(segment_creatures(_result(blocks), "t.pdf"))
    assert ent.name == "Quillback Dragon"


def test_adjacent_name_still_works_and_generic_rejected():
    # regression: ordinary adjacent big-font name is recovered as before
    ok = [_blk("Cinderhorn Dragon", 20, size=18.0, bold=True, page=2),
          *_statblock(2, 40, "Large dragon, lawful good")]
    assert _only(segment_creatures(_result(ok), "t.pdf")).name == "Cinderhorn Dragon"
    # a lone generic type word is never a name -> Unnamed (no outline / heading to save it)
    bare = [_blk("Dragon", 20, size=18.0, bold=True, page=4),
            *_statblock(4, 40, "Large dragon, lawful good")]
    assert _only(segment_creatures(_result(bare), "t.pdf")).name == "Unnamed statblock p4"


@pytest.mark.parametrize("raw,clean", [
    ("Quillback Dragon Dragon", "Quillback Dragon"),
    ("Dragon Dragon", "Dragon"),
    ("Copyblob Sage", "Copyblob Sage"),
    # a doubled trailing phrase of up to 5 words
    ("Moss Sprite Moss Sprite", "Moss Sprite"),
    ("CR ½ Moss Sprite Moss Sprite", "CR ½ Moss Sprite"),
    ("Moon-Bound Wisp Moon-Bound Wisp", "Moon-Bound Wisp"),
    ("Mire Witch of the Mire", "Mire Witch of the Mire"),
    ("Gnoll Rotmonger", "Gnoll Rotmonger"),
])
def test_clean_name_collapses_repeats(raw, clean):
    assert _clean_name(raw) == clean


@pytest.mark.parametrize("name, lines, cr, cr_text", [
    ("Ogre Chief", ["Armor Class 11", "Hit Points 59 (7d10 + 21)", "Challenge 2 (450 XP)"],
     2.0, "2 (450 XP)"),
    ("Clockwarden", ["Armor Class 15", "CR: 5 (1800 XP)  Proficiency Bonus: +3"], 5.0, "5 (1800 XP)"),
    ("Captain Crowe (CR 7)", ["Armor Class 18 (Plate Armor)"], 7.0, "7"),
    ("Kobold CR 1/8 (25xp)", ["Small humanoid (kobold), lawful evil"], 0.125, "1/8"),
    # a CR mentioned inside an action is not the creature's own
    ("Shade Caller", ["Armor Class 12", "Summon. One shadow (CR 1/2 monster) rises."], None, None),
])
def test_cr_from_challenge_cr_line_or_heading(name, lines, cr, cr_text):
    from src.ingest.segment import parse_creature
    ent = parse_creature(name, lines, "B.pdf", [1], "pymupdf", None, "\n".join(lines))
    assert (ent.cr, ent.cr_text) == (cr, cr_text)

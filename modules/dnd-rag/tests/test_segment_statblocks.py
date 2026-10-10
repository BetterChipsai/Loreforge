"""Statblock anchoring + field parsing for layouts beyond the classic 5e box: 2024/abbreviated
'AC 15' / 'HP 30' blocks, alignment-less type lines, control-char tabs, late CR lines, label-aware
ability grids, CR from a heading or XP, type-less statblocks.

Synthetic ParseResult fixtures — no PDFs, no models, no network (offline-safe).
"""
from __future__ import annotations

import pytest

from src.ingest.blocks import Block, PageBlocks, ParseResult
from src.ingest.segment import (
    _AC,
    _HP,
    _bad_name,
    _clean,
    _grid_by_position,
    _grid_lenient,
    _match_type_line,
    _parse_ability_grid,
    _type_line_index,
    parse_creature,
    segment_creatures,
)


def _blk(text: str, y: float, size: float = 10.0, page: int = 1) -> Block:
    return Block(text=text, bbox=(50.0, y, 250.0, y + 12), page=page, spans=[],
                 max_size=size, is_bold=size > 10, column=0)


def _result(blocks: list[Block]) -> ParseResult:
    by_page: dict[int, list[Block]] = {}
    for b in blocks:
        by_page.setdefault(b.page, []).append(b)
    pages = [PageBlocks(page=p, width=400, height=800, blocks=bl, provenance="digital")
             for p, bl in sorted(by_page.items())]
    return ParseResult(pdf_path="t.pdf", sha256="x", parser="pymupdf",
                       parser_version="2", pages=pages, meta={"toc": []})


def _parse(lines: list[str], name: str = "Test Beast", heading: str = ""):
    return parse_creature(name, lines, "B.pdf", [1], "digital", None, "\n".join(lines),
                          heading=heading)


# --- AC / HP labels (F2 + F16) ---------------------------------------------------------
@pytest.mark.parametrize("text, ac, ac_text", [
    ("Armor Class 15 (chain shirt)", 15, "(chain shirt)"),
    ("Armor Class: 13", 13, ""),
    ("AC 15", 15, ""),
    ("AC: 13", 13, ""),
    ("AC\t 12", 12, ""),
    ("• AC 17 Initiative +2 (12)", 17, "Initiative +2 (12)"),
])
def test_ac_labels(text, ac, ac_text):
    m = _AC.search(text)
    assert (int(m.group(1)), m.group(2)) == (ac, ac_text)


def test_ac_abbreviation_only_at_a_line_start_and_no_bleed_into_next_line():
    assert _AC.search("The guard has AC 13 and 10 hp.") is None
    assert _AC.search("TRACKS 5 miles") is None
    m = _AC.search("Armor Class 15\nHit Points 30 (4d8 + 12)")
    assert m.group(2) == ""  # the HP line no longer bleeds into ac_text


@pytest.mark.parametrize("text, hp", [
    ("Hit Points 30 (4d8 + 12)", 30), ("HP 30", 30), ("HP: 7", 7), ("Hit Point: 464", 464),
])
def test_hp_labels(text, hp):
    assert int(_HP.search(text).group(1)) == hp


def test_abbreviated_2024_statblock_is_anchored_and_parsed():
    # regression: the anchor window was space-joined, so a block opening with 'AC' was never
    # at a line start; and 'AC'/'HP' were not accepted at all
    blocks = [_blk("Glimmer Wisp", 20, size=16), _blk("Tiny fey, neutral good", 40),
              _blk("AC 13  Initiative +3 (13)", 52), _blk("HP 22 (5d4 + 10)", 64),
              _blk("Speed 10 ft., fly 40 ft.", 76)]
    (ent,) = segment_creatures(_result(blocks), "t.pdf")
    assert (ent.name, ent.ac, ent.hp, ent.hp_text) == ("Glimmer Wisp", 13, 22, "22 (5d4 + 10)")
    assert ent.speeds == {"walk": "10 ft.", "fly": "40 ft."}


# --- type lines (F1 + F15) ------------------------------------------------------------
@pytest.mark.parametrize("line, expected", [
    ("Medium humanoid (elf), chaotic good", ("Medium", "humanoid (elf)", "chaotic good")),
    ("Medium Aberration", ("Medium", "Aberration", None)),
    ("Tiny Beast", ("Tiny", "Beast", None)),
    ("Traits: Small Plant (Leshy); Neutral", ("Small", "Plant (Leshy)", "Neutral")),
    ("Large swarm of Tiny beasts", ("Large", "swarm of Tiny beasts", None)),
    ("Medium or Small humanoid (any race), any alignment",
     ("Medium", "humanoid (any race)", "any alignment")),
    ("Large swarms of bats circle the tower", None),   # prose: no comma, no creature type end
    ("Large Dragon Turtle", None),
    ("Huge Treasure Hoard", None),
])
def test_match_type_line(line, expected):
    assert _match_type_line(line) == expected


def test_alignment_less_type_line_anchors_and_fills_type():
    blocks = [_blk("Gloom Crawler", 20, size=16), _blk("Medium Aberration", 40),
              _blk("Armor Class 14", 52), _blk("Hit Points 33 (6d8 + 6)", 64)]
    (ent,) = segment_creatures(_result(blocks), "t.pdf")
    assert (ent.name, ent.size, ent.type, ent.alignment) == (
        "Gloom Crawler", "Medium", "aberration", None)


def test_full_type_line_wins_over_an_earlier_alignment_less_one():
    ent = _parse(["Medium Beast", "Medium beast, unaligned", "Armor Class 12"])
    assert (ent.type, ent.alignment) == ("beast", "unaligned")


@pytest.mark.parametrize("lines, index", [
    (["Large Fire Elemental", "Large elemental, neutral"], 1),
    (["Gloom Crawler", "Medium Aberration"], 1),
    (["Medium Aberration", "Armor Class 14"], 0),
    (["BESTIARY", "Armor Class 14"], None),
])
def test_type_line_index(lines, index):
    assert _type_line_index(lines) == index


@pytest.mark.parametrize("name, type_line", [
    ("Large Fire Elemental", "Large elemental, neutral"),
    ("Huge Frost Giant", "Huge giant, neutral evil"),
    ("Ash Wraith", "Medium undead, chaotic evil"),
])
def test_name_shaped_like_an_alignment_less_type_line_stays_the_name(name, type_line):
    # regression: the anchor scan took the first line matching EITHER type-line form, so the
    # name line above the real type line became the type line and the creature went Unnamed
    blocks = [_blk("BESTIARY", 5), _blk(f"{name}\n{type_line}", 20, size=14),
              _blk("Armor Class 15", 40), _blk("Hit Points 90 (12d10 + 24)", 52)]
    (ent,) = segment_creatures(_result(blocks), "t.pdf")
    assert (ent.name, ent.alignment) == (name, type_line.split(", ")[1])


def test_two_size_type_line_keeps_the_type_clean():
    ent = _parse(["Medium or Small humanoid (any race), any alignment", "Armor Class 12"])
    assert (ent.size, ent.type) == ("Medium", "humanoid (any race)")  # was 'or small humanoid'


def test_alignment_less_type_line_is_never_a_name():
    assert _bad_name("Medium Aberration")
    assert not _bad_name("Gloom Crawler")


# --- glyph cleanup (F3 + F14) -----------------------------------------------------------
def test_control_char_tab_glyph_is_cleaned():
    ent = _parse(["Tiny fiend, lawful evil", "Armor Class\x0313", "Hit Points 10 (3d4 + 3)\x08"])
    assert (ent.ac, ent.hp_text) == (13, "10 (3d4 + 3)")


def test_fraction_glyphs():
    assert _clean("Challenge ½ (100 XP)") == "Challenge 1/2 (100 XP)"
    assert _clean("CR ¼ and ⅛") == "CR 1/4 and 1/8"
    assert _clean("weighs 1½ pounds") == "weighs 1½ pounds"   # a mixed number stays as printed


# --- CR sources, explicit before derived (F14, F11, F6) -----------------------------------
@pytest.mark.parametrize("lines, heading, cr, cr_text", [
    (["Armor Class 12", "Challenge ½ (100 XP)"], "", 0.5, "1/2 (100 XP)"),
    (["Armor Class 12", "XP 1,800"], "", 5.0, "5 (1,800 XP)"),
    (["Armor Class 12", "XP 123"], "", None, None),                       # off the 5e table
    (["Armor Class 12"], "Bramblecap Leshy\nCR 1 (200 XP)", 1.0, "1 (200 XP)"),
    # a printed CR beats one derived from XP (base XP 120,000 would read as CR 28)
    (["Armor Class 25", "Base XP 120,000"], "VORTHANAX\nCR 32", 32.0, "32"),
    # the block's own CR line beats a heading's
    (["Armor Class 12", "Challenge 3 (700 XP)"], "CR 5", 3.0, "3 (700 XP)"),
])
def test_cr_sources(lines, heading, cr, cr_text):
    ent = _parse(lines, heading=heading)
    assert (ent.cr, ent.cr_text) == (cr, cr_text)


def test_heading_cr_from_the_blocks_above_the_anchor():
    blocks = [_blk("Bramblecap Leshy", 20, size=16), _blk("CR 1 (200 XP)", 38),
              _blk("Small plant, neutral", 50), _blk("Armor Class 13", 62),
              _blk("Hit Points 9 (2d6 + 2)", 74)]
    (ent,) = segment_creatures(_result(blocks), "t.pdf")
    assert (ent.name, ent.cr, ent.cr_text) == ("Bramblecap Leshy", 1.0, "1 (200 XP)")


def _ash_wraith() -> list[Block]:
    """A statblock whose 'Challenge' line is printed at its foot, after its actions."""
    return [_blk("Ash Wraith\nMedium undead, chaotic evil", 20, size=14),
            _blk("Armor Class 13", 40), _blk("Hit Points 45 (10d8)", 52), _blk("ACTIONS", 64),
            _blk("Touch. Melee Weapon Attack: +5 to hit.", 76), _blk("Challenge 3 (700 XP)", 88)]


@pytest.mark.parametrize("mote", [
    [_blk("Ash Mote\nTiny undead, unaligned", 120, size=14)],
    [_blk("Ash Mote", 110, size=14), _blk("Tiny undead, unaligned", 124)],
])
def test_heading_cr_is_never_the_previous_statblocks_own_challenge_line(mote):
    # regression: a creature that prints no CR (a companion, a summon) took the 'Challenge'
    # line at the foot of the statblock above it, one of its 2 heading blocks, as its own
    blocks = _ash_wraith() + mote + [_blk("Armor Class 11", 140), _blk("Hit Points 3 (1d4)", 152)]
    wraith, ash_mote = segment_creatures(_result(blocks), "t.pdf")
    assert (wraith.name, wraith.cr) == ("Ash Wraith", 3.0)
    assert (ash_mote.name, ash_mote.cr, ash_mote.cr_text) == ("Ash Mote", None, None)


def test_cr_heading_above_the_next_creature_still_counts():
    # some books print each creature's 'CR n' above its name, right after the block before it
    blocks = [_blk("CR 14", 104), _blk("Oza\nLarge celestial, neutral good", 120, size=14),
              _blk("Armor Class 18", 140), _blk("Hit Points 200 (16d10 + 112)", 152)]
    oza = segment_creatures(_result(_ash_wraith() + blocks), "t.pdf")[-1]
    assert (oza.name, oza.cr) == ("Oza", 14.0)
    # ...and so does a 'Challenge' heading when no statblock precedes it
    blocks = [_blk("Challenge 2 (450 XP)", 8), _blk("Bog Hag", 20, size=16),
              _blk("Medium fey, neutral evil", 40), _blk("Armor Class 14", 52),
              _blk("Hit Points 52 (8d8 + 16)", 64)]
    (hag,) = segment_creatures(_result(blocks), "t.pdf")
    assert (hag.name, hag.cr_text) == ("Bog Hag", "2 (450 XP)")


@pytest.mark.parametrize("page", [1, 2])
def test_own_challenge_line_read_before_the_type_line_still_counts(page):
    # two-column statblocks: the right column (Skills ... Challenge) can come first in reading
    # order, so the creature's own CR line is one of its heading blocks. Whether the statblock
    # before sits on the same page (with a CR line of its own) or an earlier one, it keeps it.
    stats = [_blk("Rootkin Bear", 300, size=16, page=page),
             _blk("Skills Athletics +6\nChallenge 2 (450 XP)", 320, page=page),
             _blk("Large beast, unaligned\nArmor Class 14\nHit Points 47 (5d10 + 20)", 330,
                  page=page)]
    ents = segment_creatures(_result(_ash_wraith() + stats), "t.pdf")
    assert [(e.name, e.cr) for e in ents] == [("Ash Wraith", 3.0), ("Rootkin Bear", 2.0)]


# --- sections: a CR line after the ACTIONS header (SECT0b) ------------------------------
def test_late_cr_line_keeps_the_actions_above_it():
    # regression: the split began after the FIRST CR line, discarding every action above it
    ent = _parse(["Small beast, unaligned", "Armor Class 12", "Hit Points 11 (2d8 + 2)",
                  "Keen Smell. The rat has advantage on smell checks.", "ACTIONS",
                  "Bite. Melee Weapon Attack: +4 to hit.", "Claw. Melee Weapon Attack: +4 to hit.",
                  "Challenge 1/2 (100 XP)", "Pack Tactics. It fights with its allies."])
    assert [a.name for a in ent.actions] == ["Bite", "Claw"]
    assert [t.name for t in ent.traits] == ["Keen Smell", "Pack Tactics"]
    assert ent.cr == 0.5


def test_cr_line_before_actions_still_ends_the_stat_header():
    ent = _parse(["Medium humanoid, neutral", "Armor Class 12", "Speed 30 ft.",
                  "Challenge 1 (200 XP)", "Brave. It is brave.", "ACTIONS",
                  "Club. Melee Weapon Attack: +2 to hit."])
    assert [t.name for t in ent.traits] == ["Brave"]          # 'Speed 30 ft.' is not an entry
    assert [a.name for a in ent.actions] == ["Club"]


# --- body text fallback -------------------------------------------------------------------
def test_body_text_falls_back_to_the_statblock_text_when_no_entry_parses():
    lines = ["Small beast, unaligned", "Armor Class 11", "Hit Points 7 (2d6)",
             "Bite: Melee Weapon Attack: +3 to hit, 4 (1d6) piercing damage"]
    ent = _parse(lines, name="Mire Toad")
    assert not (ent.traits or ent.actions)
    assert ent.body_text.startswith("Mire Toad")
    assert "Bite: Melee Weapon Attack: +3 to hit" in ent.body_text


def test_body_text_is_the_entries_when_they_parse():
    ent = _parse(["Small beast, unaligned", "Armor Class 11", "ACTIONS",
                  "Bite. Melee Weapon Attack: +3 to hit."])
    assert "Bite. Melee Weapon Attack" in ent.body_text
    assert "Armor Class" not in ent.body_text


# --- ability grids (F8B + CUTLEG) ---------------------------------------------------------
_SCORES = {"STR": 18, "DEX": 10, "CON": 16, "INT": 6, "WIS": 9, "CHA": 7}


@pytest.mark.parametrize("lines", [
    ["STR 18 (+4) DEX 10 (+0) CON 16 (+3)", "INT 6 (-2) WIS 9 (-1) CHA 7 (-2)"],
    ["DEX 10 (+0) STR 18 (+4) CON 16 (+3) WIS 9 (-1) INT 6 (-2) CHA 7 (-2)"],  # any order
    ["Str 18 +4 +4", "Dex 10 +0 +0", "Con 16 +3 +3", "Int 6 -2 -2", "Wis 9 -1 -1",
     "Cha 7 -2 -2"],                                                          # 2024 grid
    ["Abilities STR18 (+4) DEX10 (+0) CON16 (+3) INT6 (-2) WIS9 (-1) CHA7 (-2)"],  # glued
    ["STR DEX CON INT WIS CHA", "18 (+4) 10 (+0) 16 (+3) 6 (-2) 9 (-1) 7 (-2)"],
    ["18 (+4) 10 (+0) 16 (+3) 6 (-2) 9 (-1) 7 (-2)", "STR DEX CON INT WIS CHA"],  # values above
    ["STR 18 (+4)", "INT 6 (-2)", "DEX 10 (+0)", "WIS 9 (-1)", "CON 16 (+3)", "CHA 7 (-2)"],
])
def test_ability_grid_layouts(lines):
    assert _parse_ability_grid(lines) == _SCORES


_FAMILIAR = "Familiar. STR 2 (-4) DEX 14 (+2) CON 8 (-1) INT 2 (-4) WIS 12 (+1) CHA 7 (-2)"


@pytest.mark.parametrize("lines", [
    # regression: CHA was read off the label run (with the value under STR), STR-WIS from the
    # familiar's grid further down
    ["STR DEX CON INT WIS CHA", "18 (+4) 10 (+0) 16 (+3) 6 (-2) 9 (-1) 7 (-2)", _FAMILIAR],
    # a label the first grid misprints ('C0N') is not borrowed from the second
    ["STR 18 (+4) DEX 10 (+0) C0N 16 (+3) INT 6 (-2) WIS 9 (-1) CHA 7 (-2)", _FAMILIAR],
    ["STR 18 (+4) DEX 10 (+0) CON 16 (+3) INT 6 (-2) WIS 9 (-1) CHA 7 (-2)", _FAMILIAR],
])
def test_label_reader_never_mixes_two_grids(lines):
    assert _parse_ability_grid(lines) == _SCORES


def test_lenient_reader_is_the_fallback():
    # a 'STR' line whose values are NOT 'NN (+N)' pairs on labelled positions
    assert _parse_ability_grid(["STRENGTH", "18 (+4) 10 (+0) 16 (+3) 6 (-2) 9 (-1) 7 (-2)"]) \
        == _SCORES
    assert _grid_lenient(["Str 18 +4 +4", "Dex 10 +0 +0"]) is None


def test_positional_grid_never_borrows_the_next_creatures_values():
    lines = ["STR DEX CON INT WIS CHA", "10 (+0) 12 (+1) 14 (+2)", "Trait. Text.",
             "STR DEX CON INT WIS CHA", "8 (-1) 9 (-1) 11 (+0) 13 (+1) 15 (+2) 17 (+3)"]
    assert _grid_by_position(lines) is None
    # ...but a doubled label run (side-by-side grids) is not the next grid
    assert _grid_by_position(["STR DEX CON", "STR DEX CON INT WIS CHA",
                              "18 (+4) 10 (+0) 16 (+3) 6 (-2) 9 (-1) 7 (-2)"]) == _SCORES


def test_cut_region_takes_its_continuation_page_despite_a_2024_grid():
    # the page-break test keeps the lenient reader: a 2024 grid (found only by the label
    # reader) must not stop the region before the next page that holds its ACTIONS
    page1 = [_blk("Stone Ox", 20, size=16), _blk("Large beast, unaligned", 40),
             _blk("AC 14", 52), _blk("HP 45 (6d10 + 12)", 64),
             _blk("Str 18 +4 +4\nDex 10 +0 +0\nCon 16 +3 +3", 76),
             _blk("Int 6 -2 -2\nWis 9 -1 -1\nCha 7 -2 -2", 120)]
    page2 = [_blk("ACTIONS", 20, page=2),
             _blk("Gore. Melee Weapon Attack: +6 to hit.", 32, page=2)]
    (ent,) = segment_creatures(_result(page1 + page2), "t.pdf")
    assert ent.abilities == _SCORES
    assert [a.name for a in ent.actions] == ["Gore"]
    assert ent.pages == [1, 2]


# --- secondary anchor: statblocks without a type line (F5) --------------------------------
@pytest.mark.parametrize("hp_line", [
    "HP 27 (5d8 + 5)", "Hit Points: 27 (5d8 + 5)", "Hit Point: 27 (5d8 + 5)",  # as `_HP` reads
])
def test_typeless_statblock_with_ac_hp_and_grid_is_anchored(hp_line):
    blocks = [_blk("Sir Bramble", 20, size=16), _blk("AC 15", 40), _blk(hp_line, 52),
              _blk("STR 14 (+2) DEX 12 (+1) CON 12 (+1)", 64),
              _blk("INT 10 (+0) WIS 11 (+0) CHA 13 (+1)", 76),
              _blk("Parry. Sir Bramble adds 2 to its AC.", 88)]
    (ent,) = segment_creatures(_result(blocks), "t.pdf")
    assert (ent.name, ent.ac, ent.hp, ent.type) == ("Sir Bramble", 15, 27, None)
    assert ent.abilities["CHA"] == 13
    assert [t.name for t in ent.traits] == ["Parry"]


def test_ac_and_hp_without_a_grid_is_not_a_statblock():
    blocks = [_blk("Portcullis", 20, size=16), _blk("AC 19", 40), _blk("HP 40", 52),
              _blk("The gate is heavy.", 64)]
    assert segment_creatures(_result(blocks), "t.pdf") == []


def test_typed_statblock_is_not_anchored_twice():
    blocks = [_blk("Grey Ogre", 20, size=16), _blk("Large giant, chaotic evil", 40),
              _blk("Armor Class 11", 52), _blk("Hit Points 59 (7d10 + 21)", 64),
              _blk("STR 19 (+4) DEX 8 (-1) CON 16 (+3)", 76),
              _blk("INT 5 (-3) WIS 7 (-2) CHA 7 (-2)", 88)]
    (ent,) = segment_creatures(_result(blocks), "t.pdf")
    assert (ent.name, ent.type) == ("Grey Ogre", "giant")


# --- names --------------------------------------------------------------------------------
def test_an_anchor_without_a_statblock_does_not_claim_the_name():
    # a doubled type-line block opens an empty region; the heading above belongs to the real
    # statblock at the next anchor (it used to go Unnamed, or take the previous heading)
    blocks = [_blk("Baron of Broken Bells", 20, size=16), _blk("Large construct, chaotic evil", 40),
              _blk("Large construct, chaotic evil", 40), _blk("Armor Class 16 (natural armor)", 52),
              _blk("Hit Points 82 (11d10 + 22)", 64)]
    (ent,) = segment_creatures(_result(blocks), "t.pdf")
    assert (ent.name, ent.ac, ent.hp) == ("Baron of Broken Bells", 16, 82)


def test_cr_versions_of_one_npc_stay_distinct():
    blocks = []
    for k, (cr, ac, hp) in enumerate(((7, 16, 90), (10, 17, 120), (13, 18, 150))):
        y = 20 + 200 * k
        blocks += [_blk(f"Captain Crowe (CR {cr})", y, size=16),
                   _blk("Medium humanoid (human), lawful evil", y + 20),
                   _blk(f"Armor Class {ac}", y + 32), _blk(f"Hit Points {hp}", y + 44)]
    ents = segment_creatures(_result(blocks), "t.pdf")
    assert [e.name for e in ents] == [f"Captain Crowe (CR {c})" for c in (7, 10, 13)]
    assert [e.cr for e in ents] == [7.0, 10.0, 13.0]
    assert len({e.id for e in ents}) == 3

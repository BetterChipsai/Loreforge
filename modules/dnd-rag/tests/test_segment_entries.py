"""Item/spell names and item text on interleaved pages, and the creature heading fallback across a
two-column spread (Loot the Body '85', Captain's Logbook cards '2024', Gashadokuro).

Synthetic ParseResult fixtures with explicit geometry — no PDFs, no models (offline-safe).
"""
from __future__ import annotations

import pytest

from src.ingest.blocks import Block, PageBlocks, ParseResult, Span
from src.ingest.segment import (
    _entry_region,
    _flatten,
    segment_creatures,
    segment_items,
    segment_spells,
)


def _b(text: str, x0: float, y0: float, x1: float, y1: float, size: float = 9.6,
       page: int = 1, col: int = 0, spans: list[Span] | None = None) -> Block:
    return Block(text=text, bbox=(x0, y0, x1, y1), page=page, spans=spans or [],
                 max_size=size, column=col)


def _res(blocks: list[Block], width: float = 612.0, y_major: bool = True) -> ParseResult:
    """Pages in the parser's reading order: by y then x (no detected columns), or by column."""
    by_page: dict[int, list[Block]] = {}
    for b in blocks:
        by_page.setdefault(b.page, []).append(b)
    order = ((lambda b: (b.bbox[1], b.bbox[0])) if y_major
             else (lambda b: (b.column, b.bbox[1], b.bbox[0])))
    pages = [PageBlocks(page=p, width=width, height=792, blocks=sorted(bl, key=order))
             for p, bl in sorted(by_page.items())]
    return ParseResult(pdf_path="t.pdf", sha256="x", parser="pymupdf", parser_version="2",
                       pages=pages, meta={"toc": []})


# --- items beside a numbered list on a page read row by row ----------------------------------
def _loot_page() -> list[Block]:
    """Loot the Body p.27: the item in the left column, a d100 trinket list (rows 84..90) in the
    right one; the parser found no columns, so blocks are read by y across both."""
    trinkets = [(84, 83, "A mechanical rebreather mask of brass."),
                (85, 117, "A gnomish headlamp which shines bright light."),
                (86, 145, "A set of painstakingly maintained fingerless gloves."),
                (87, 172, "A suitcase full of fashionable gnomish clothing."),
                (88, 206, "A set of masterwork alchemist's supplies."),
                (89, 240, "A purely decorative crystal ball."),
                (90, 268, "A length of basilisk hide.")]
    blocks = [_b("wizzy wazzy rockwazzle's\nbag of boom-stones", 63, 74, 294, 116, size=22.0),
              _b("Wondrous item, rare", 65, 119, 153, 134),
              _b("Wizzie was a little gnome with a big problem.", 64, 139, 297, 223),
              _b("The villagers were skeptical at first.", 64, 231, 298, 304),
              _b("Usage: The bag can be emptied to spread the stones.", 65, 449, 270, 499),
              _b("26", 301, 774, 311, 788, size=9.0),
              # the next page opens a new section: never part of this item
              _b("the succubus' bedside table", 61, 49, 299, 74, size=21.0, page=2),
              _b("So, you've made it to the inner sanctum.", 62, 79, 301, 164, page=2)]
    for key, y, text in trinkets:
        blocks += [_b(str(key), 336, y, 348, y + 17, size=10.6),
                   _b(text, 363, y - 4, 545, y + 22, size=8.9)]
    return blocks


def test_item_beside_a_numbered_list_takes_its_own_heading_and_text():
    # before: named '85' (the list's row number read just above the type line) and its text ran
    # through rows 86..90 of the trinket list
    items = segment_items(_res(_loot_page()), "Loot.pdf")
    assert len(items) == 1
    it = items[0]
    assert it.name == "wizzy wazzy rockwazzle's bag of boom-stones"
    assert it.id.endswith("-item-wizzy-wazzy-rockwazzle-s-bag-of-boom-sto-p1")
    for own in ("Wizzie was a little gnome", "The villagers", "Usage: The bag"):
        assert own in it.raw_span
    for foreign in ("fingerless gloves", "suitcase", "basilisk", "86", "succubus", "26"):
        assert foreign not in it.raw_span
    assert it.pages == [1]


def test_list_read_after_the_entry_is_left_as_read():
    # a column-major page: the list follows the item's whole column, so nothing is interleaved
    # and the region is the plain window (unchanged behaviour)
    blocks = _loot_page()
    for b in blocks:
        b.column = 1 if b.bbox[0] > 320 else 0
    flat = _flatten(_res(blocks, y_major=False))
    start = next(i for i, (b, _) in enumerate(flat) if b.text == "Wondrous item, rare")
    assert _entry_region(flat, start, len(flat), 25) == flat[start:start + 25]


def test_text_continuing_beside_the_entry_without_a_list_is_kept():
    # Fateforge: an item's text flows into the right column of a page read by y; no numbered list
    # beside it, so every block is kept as before
    blocks = [_b("Ring of Spell Storing", 92, 460, 218, 478, size=14.0),
              _b("Ring, rare (requires attunement)", 92, 483, 218, 495),
              _b("This ring stores spells cast into it.", 92, 497, 294, 600),
              _b("level of the slot used to cast the spell determines its space.", 304, 497,
                 505, 600),
              _b("Filler body words for the page.", 92, 610, 294, 640),
              _b("More filler body words here.", 304, 610, 505, 640)]
    it = segment_items(_res(blocks), "FF.pdf")[0]
    assert it.name == "Ring of Spell Storing"
    assert "level of the slot used to cast" in it.raw_span


# --- names: a word-less line above the type line ----------------------------------------------
def _card(page: int) -> list[Block]:
    """Captain's Logbook card: the title span sits ABOVE the type-line span in one block whose
    text reads the type line first; each card page ends with the footer '2024'."""
    spans = [Span("Wondrous Item, Uncommon", (49, 18, 112, 24), size=4.2),
             Span("Conch of the Mermaid", (30, 6, 131, 17), size=8.3)]
    out = [_b("Wondrous Item, Uncommon\nConch of the Mermaid", 30, 6, 131, 24, size=8.3,
              page=page, spans=spans),
           _b("2024", 75, 241, 86, 246, size=4.2, page=page)]
    if page == 2:
        out.append(_b("Once per day, you can blow this enchanted conch.", 16, 45, 146, 82,
                      size=7.0, page=page))
    return out


def test_card_title_printed_over_its_type_line_names_the_item():
    # before: page 2 was named '2024' (page 1's footer, the line above in reading order) and
    # page 1 'Unnamed item'
    items = segment_items(_res(_card(1) + _card(2), width=161.6), "Card.pdf")
    assert [(it.name, it.pages[0]) for it in items] == [("Conch of the Mermaid", 1),
                                                         ("Conch of the Mermaid", 2)]


def test_card_title_barely_above_body_size_still_beats_its_small_type_line():
    # Card p.63: title 7.2pt over a 4.2pt type line, body text 7.0pt
    spans = [Span(" Wondrous item, very rare", (51, 18, 111, 24), size=4.2),
             Span(" Dual Spyglass of the Tropical Island", (6, 6, 155, 16), size=7.2)]
    blocks = [_b("Wondrous item, very rare\n Dual Spyglass of the Tropical Island", 6, 6, 155, 24,
                 size=7.2, spans=spans),
              _b("You can see far.", 16, 45, 146, 82, size=7.0),
              _b("Through the lens.", 16, 85, 146, 100, size=7.0),
              _b("2024", 75, 241, 86, 246, size=4.2)]
    prev = [_b("Earlier card text.", 16, 45, 146, 82, size=7.0, page=1),
            _b("2024", 75, 241, 86, 246, size=4.2, page=1)]
    items = segment_items(_res(prev + [_b(x.text, *x.bbox, size=x.max_size, page=2,
                                          spans=x.spans) for x in blocks], width=161.6),
                          "Card.pdf")
    assert items[0].name == "Dual Spyglass of the Tropical Island"


def _heading_block(lines: list[tuple[str, tuple, float]], page: int = 1) -> Block:
    spans = [Span(t, bb, size=sz) for t, bb, sz in lines]
    return Block(text="\n".join(t for t, _, _ in lines),
                 bbox=(min(bb[0] for _, bb, _ in lines), min(bb[1] for _, bb, _ in lines),
                       max(bb[2] for _, bb, _ in lines), max(bb[3] for _, bb, _ in lines)),
                 page=page, spans=spans, max_size=max(sz for _, _, sz in lines))


def test_merged_heading_block_names_the_item_by_the_line_over_it():
    # Loot the Body p.124: one block holds the item's title 'vault's bane' (right column) and
    # the next section's 'the local extortionist's lockbox' (left column); spans of one line
    # are joined as the parser joins them
    head = _heading_block([("the local extortionist", (68, 496, 285, 523), 22.5),
                           ("'", (285, 501, 289, 521), 17.0), ("s", (289, 496, 297, 523), 22.5),
                           ("lockbox", (68, 512, 144, 539), 22.5),
                           ("vault", (333, 527, 383, 554), 22.5),
                           ("'", (383, 532, 387, 553), 17.0), ("s bane", (387, 527, 441, 554), 22.5)])
    blocks = [head,
              _b("A mundane looking steel key, actually Vault's Bane.", 361, 295, 546, 448,
                 col=1),
              _b("8", 338, 463, 345, 483, size=11.9, col=1),
              _b("Wondrous item, (requires attunement).", 334, 560, 484, 574, col=1),
              _b("A creature that attunes to this item can detect alarms.", 334, 581, 526, 734,
                 col=1)]
    it = segment_items(_res(blocks, y_major=False), "Loot.pdf")[0]
    assert it.name == "vault's bane"


def test_title_is_the_nearest_run_of_same_size_lines_not_the_decoration_above():
    # an OCR'd page: a garbled 52pt decoration line, then the 10.6pt title, in one block; the
    # title's words are separate spans with blank spans between them
    head = _heading_block([("treasure.", (54, 67, 91, 73), 6.8),
                           ("a", (48, 85, 300, 90), 52.7), ("SS eS", (165, 85, 267, 90), 16.4),
                           ("BOOTS", (56, 94, 90, 102), 10.6), (" ", (90, 94, 94, 102), 8.1),
                           ("OF THE WINTERLANDS", (94, 94, 230, 102), 10.3)])
    blocks = [_b("they will follow the classic route and will not find the", 54, 54, 277, 61,
                 size=8.3),
              head,
              _b("_ Source: Dungeon Master's Guide", 49, 110, 180, 117, size=9.3),
              _b("f", 49, 121, 49, 123, size=1.2),
              _b("Wondrous item, uncommon (requires attunement)", 56, 129, 234, 136, size=8.2),
              _b("These furred boots are snug and feel quite warm.", 55, 149, 277, 167,
                 size=7.9)]
    it = segment_items(_res(blocks), "Ice.pdf")[0]
    assert it.name == "BOOTS OF THE WINTERLANDS"


def test_prose_running_past_a_sentence_end_is_not_a_title():
    blocks = [_b("treasure. a hidden cache lies", 50, 40, 300, 70, size=16.0),
              _b("7", 50, 74, 58, 84),
              _b("Ring, rare", 50, 90, 120, 100),
              _b("You can see in the dark.", 50, 104, 300, 120)]
    it = segment_items(_res(blocks), "R.pdf")[0]
    assert it.name == "Unnamed item"


def test_wordless_name_without_a_heading_falls_back_to_unnamed():
    blocks = [_b("Body words before the entry.", 50, 40, 300, 60),
              _b("42", 50, 70, 60, 80),
              _b("Potion, uncommon", 50, 90, 140, 100),
              _b("You can drink it.", 50, 104, 300, 120)]
    it = segment_items(_res(blocks), "P.pdf")[0]
    assert it.name == "Unnamed item"


def test_adjacent_item_name_is_unchanged():
    blocks = [_b("Body words before the entry.", 50, 40, 300, 60),
              _b("Gloves of Swimming", 50, 70, 200, 86, size=14.0),
              _b("Wondrous item, uncommon", 50, 90, 160, 100),
              _b("You gain a swimming speed.", 50, 104, 300, 120)]
    it = segment_items(_res(blocks), "P.pdf")[0]
    assert it.name == "Gloves of Swimming"
    assert it.id.endswith("-item-gloves-of-swimming-p1")


def _filler(n: int = 20, size: float = 10.0) -> list[Block]:
    return [_b(f"Body line {k} of filler text.", 56, 400 + 12 * k, 276, 410 + 12 * k, size=size)
            for k in range(n)]


def test_heading_with_paragraphs_between_it_and_the_entry_is_not_its_name():
    # Loot the Body p.84: a d12 loot row 'Ring of the Parasite A cursed ring...' reads as an item
    # type line; above it in its column are other rows, then another item's paragraphs, then that
    # item's title 'ravenfeast shroud'. Before: named 'ravenfeast shroud' (wrong item); now the
    # honest 'Unnamed item'
    blocks = [_b("ravenfeast shroud", 332, 70, 506, 96, size=22.5),
              _b("Whispered to be sewn with the feathers of ravens\nthat were fed on the fallen\n"
                 "of a hundred battles.", 332, 101, 481, 174),
              _b("Once per long rest, you may temporarily bury the cloak\nin earth where the dead "
                 "lie.", 332, 181, 548, 324),
              _b("5", 340, 578, 350, 592),
              _b("Dagger Display A hidden display case filled\nwith 11 blood-drenched daggers\n"
                 "that hum with menace.", 362, 583, 541, 641),
              _b("6", 340, 640, 350, 654),
              _b("Ring of the Parasite A cursed ring that, once worn,\ncannot be removed.", 362,
                 646, 532, 747)] + _filler(size=9.6)
    it = segment_items(_res(blocks), "Loot.pdf")[0]
    assert it.name == "Unnamed item"
    assert it.id.endswith("-item--p1")


def test_body_size_title_right_over_the_type_line_names_the_item():
    # The Art of Taming p.167: the item's title is 10.5pt over 10pt text, under a creature's 26pt
    # heading and its lore; a statblock line '1 (200 XP)' of the other column is read just
    # before the type line. Before: named 'Georgie and Milo' (the creature's heading)
    blocks = [_b("Georgie and Milo", 56, 57, 212, 90, size=26.0),
              _b("Georgie and Milo are primordial twins\nunited by an eternal bond.", 56, 94, 276,
                 201, size=10.5),
              _b("Joyful Lions. Currently Georgie and Milo fly\naround Sam.", 56, 200, 263, 230,
                 size=10.5),
              _b("Bracelet of Leonine Defense", 109, 248, 219, 262, size=10.5),
              _b("1 (200 XP)", 330, 260, 372, 274, size=9.0),
              _b("Wondrous item (bracelet), uncommon", 79, 267, 250, 283, size=10.5),
              _b("This gold bracelet consists of two lions biting each other's tails.", 68, 286,
                 257, 314)] + _filler()
    it = segment_items(_res(blocks), "Taming.pdf")[0]
    assert it.name == "Bracelet of Leonine Defense"
    assert it.id.endswith("-item-bracelet-of-leonine-defense-p1")


def test_last_line_of_a_paragraph_over_the_type_line_is_not_a_title():
    blocks = [_b("The guards searched the old town\nwithout finding a single clue", 50, 40, 300,
                 70),
              _b("7", 320, 72, 330, 84),
              _b("Potion, uncommon", 50, 74, 140, 84),
              _b("You can drink it.", 50, 88, 300, 100)] + _filler()
    it = segment_items(_res(blocks), "P.pdf")[0]
    assert it.name == "Unnamed item"


def test_short_cjk_title_is_a_name():
    # one or two kana/CJK/Hangul characters are a word: '부채' keeps its name instead of the page
    # heading further up
    blocks = [_b("Chapter 3 Treasures", 50, 40, 300, 70, size=24.0),
              _b("Some intro prose about the treasures of the realm.", 50, 80, 300, 120),
              _b("부채", 50, 140, 120, 156, size=16.0),
              _b("Wondrous item, rare", 50, 158, 160, 170),
              _b("A folding fan that summons a gust of wind.", 50, 172, 300, 200)] + _filler()
    it = segment_items(_res(blocks), "K.pdf")[0]
    assert it.name == "부채"


def test_spell_title_beside_a_stray_capital_names_the_spell():
    # Obojima p.196: a drop-cap 'H' sits on the title line 'WHELM WEAPON' (10pt over 9pt text)
    # and is read just before the level line. Before: 'Unnamed spell'
    blocks = [_b("At Higher Levels. When you cast this spell using a spell slot\nof 2nd level or "
                 "higher, the damage increases.", 315, 87, 556, 123, size=9.0),
              _b("WHELM WEAPON", 315, 137, 414, 150, size=10.0),
              _b("H", 327, 137, 335, 150, size=10.0),
              _b("1st-level transmutation (Bard, Druid, Ranger, Sorcerer, Wizard)", 315, 163, 553,
                 174, size=9.0),
              _b("Casting Time: 1 action\nRange: 60 feet\nDuration: 1 minute", 315, 179, 486, 227,
                 size=9.0)] + _filler(size=9.0)
    sp = segment_spells(_res(blocks), "S.pdf")[0]
    assert sp.name == "WHELM WEAPON"


def test_spell_named_by_a_stray_capital_takes_its_heading():
    # Obojima p.196: 'H' (a stray capital) read just above the level line
    blocks = [_b("Hearthfire Ward", 50, 40, 200, 56, size=14.0),
              _b("Flavour words about the ward.", 50, 60, 300, 80),
              _b("H", 50, 84, 58, 94),
              _b("1st-level abjuration", 50, 96, 160, 106),
              _b("Casting Time: 1 action\nRange: Self\nDuration: 1 hour", 50, 108, 300, 140)]
    sp = segment_spells(_res(blocks), "S.pdf")[0]
    assert sp.name == "Hearthfire Ward"


# --- creatures: the heading fallback on a two-column spread -----------------------------------
def _statblock(type_line: str, x0: float, y0: float, col: int, ac: int, hp: int) -> list[Block]:
    return [_b(type_line, x0, y0, x0 + 130, y0 + 9, size=8.4, col=col),
            _b(f"Armor Class: {ac} (natural armor)\nHit Points: {hp} (28d12)\nSpeed: 40 ft.",
               x0, y0 + 24, x0 + 110, y0 + 58, size=8.8, col=col)]


def _spread() -> list[Block]:
    """Yokai Bestiary p.48: two statblocks side by side, each titled in its own half; the right
    title has a two-line subtitle whose wrapped tail 'cataclysm of bones.' sits nearest above."""
    return [
        _b("Gashadokuro, Titan", 27, 185, 482, 233, size=36.0, col=0),
        _b("his is a mightier form of Gashadokuro, bigger and more cunning in battle.", 40, 230,
           567, 249, size=15.0, col=0),
        _b("Skeletal Disassembly. It can detach part of its bone mass.", 244, 273, 405, 408,
           size=10.0, col=0),
        *_statblock("Huge undead (yokai), chaotic evil", 35, 277, 0, 19, 350),
        _b("Gashadokuro, Apocalypse", 649, 185, 1167, 233, size=36.0, col=1),
        _b("The apocalyptic version of Gashadokuro stands 30+ feet tall, literally a walking",
           669, 230, 1182, 249, size=15.0, col=1),
        _b("cataclysm of bones.", 864, 245, 983, 264, size=15.0, col=1),
        _b("Nightmarish Howl. The first time it is reduced below half HP, it moans.", 874, 273,
           1030, 408, size=10.0, col=1),
        *_statblock("Gargantuan undead (yokai), chaotic evil", 657, 278, 1, 22, 550),
        *[_b(f"Body words {k} of the lore.", 900, 420 + 20 * k, 1190, 436 + 20 * k, size=10.0,
             col=1) for k in range(4)],
    ]


@pytest.mark.parametrize("dy", [0.0, 0.5, -0.5])
def test_spread_statblocks_take_their_own_halfs_titles(dy):
    # before: the Titan block got 'cataclysm of bones.' (the other half's subtitle tail, nearest
    # above) and the Apocalypse block got 'Gashadokuro, Titan'. Titles level with each other
    # within a fraction of a point still go to the statblock under each one
    blocks = _spread()
    for i, b in enumerate(blocks):
        if b.text == "Gashadokuro, Apocalypse":
            blocks[i] = _b(b.text, 649, 185 + dy, 1167, 233 + dy, size=36.0, col=1)
    ents = segment_creatures(_res(blocks, width=1224.0, y_major=False), "Y.pdf")
    assert {e.hp: e.name for e in ents} == {350: "Gashadokuro, Titan",
                                            550: "Gashadokuro, Apocalypse"}


def test_full_width_title_of_the_other_column_still_names_the_statblock():
    blocks = [_b("Mighty Colossus", 27, 100, 1167, 140, size=36.0, col=0),
              _b("Lore words about the colossus and its long history.", 657, 200, 1000, 260,
                 size=10.0, col=1),
              *_statblock("Gargantuan construct, unaligned", 657, 278, 1, 20, 400),
              *[_b(f"Body words {k} of the lore.", 900, 420 + 20 * k, 1190, 436 + 20 * k,
                   size=10.0, col=1) for k in range(4)]]
    ent = segment_creatures(_res(blocks, width=1224.0, y_major=False), "C.pdf")[0]
    assert ent.name == "Mighty Colossus"

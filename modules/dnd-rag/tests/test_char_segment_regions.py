"""What a creature's region spans (the page-break test, the next anchor, the footer band), the
digits-only heading that is never a name, and the fields a spell or item takes from its own
anchor line.

Synthetic ParseResult fixtures with invented text — no PDFs, no models (offline-safe).
"""
from __future__ import annotations

from src.ingest.blocks import Block, PageBlocks, ParseResult
from src.ingest.segment import segment_creatures, segment_items, segment_spells


def _blk(text: str, y: float, size: float = 10.0, page: int = 1) -> Block:
    return Block(text=text, bbox=(50.0, y, 250.0, y + 12), page=page, spans=[],
                 max_size=size, column=0)


def _result(blocks: list[Block]) -> ParseResult:
    by_page: dict[int, list[Block]] = {}
    for b in blocks:
        by_page.setdefault(b.page, []).append(b)
    pages = [PageBlocks(page=p, width=400, height=800, blocks=bl, provenance="digital")
             for p, bl in sorted(by_page.items())]
    return ParseResult(pdf_path="t.pdf", sha256="x", parser="pymupdf",
                       parser_version="2", pages=pages, meta={"toc": []})


_GRID = "STR 14 (+2) DEX 12 (+1) CON 12 (+1)\nINT 10 (+0) WIS 11 (+0) CHA 13 (+1)"


def _head() -> list[Block]:
    return [_blk("Moss Hound", 20, size=16), _blk("Medium beast, unaligned", 40),
            _blk("Armor Class 13", 52), _blk("Hit Points 22 (4d8 + 4)", 64)]


def _next_page() -> list[Block]:
    return [_blk(_GRID, 20, page=2), _blk("ACTIONS", 50, page=2),
            _blk("Nip. Melee Weapon Attack: +4 to hit.", 62, page=2),
            _blk("17", 780, page=2)]                       # folio in the footer band


# --- creature regions ---------------------------------------------------------------------------
def test_page_without_grid_or_actions_takes_the_next_page_and_drops_both_footers():
    (ent,) = segment_creatures(_result(_head() + [_blk("16", 780)] + _next_page()), "t.pdf")
    assert ent.pages == [1, 2]
    assert ent.raw_span == ("Medium beast, unaligned\nArmor Class 13\nHit Points 22 (4d8 + 4)\n"
                            + _GRID + "\nACTIONS\nNip. Melee Weapon Attack: +4 to hit.")
    assert [a.name for a in ent.actions] == ["Nip"]


def test_actions_header_on_a_line_of_its_own_ends_the_region_with_its_page():
    # the header is one line among others in its block, mixed case, padded with blanks
    padded = _blk("Sniff. It smells rain.\n \t Actions \t \nLick. It licks.", 76)
    (ent,) = segment_creatures(_result(_head() + [padded] + _next_page()), "t.pdf")
    assert ent.pages == [1]
    assert ent.abilities is None
    assert ([t.name for t in ent.traits], [a.name for a in ent.actions]) == (["Sniff"], ["Lick"])


def test_actions_header_alone_in_its_block_ends_the_region_too():
    blocks = [_blk("Tiny fey, neutral\nArmor Class 12\nHit Points 5 (2d4)", 40),
              _blk(" ACTIONS ", 60), _blk("Zap. It zaps.", 72)]
    (ent,) = segment_creatures(_result(blocks + _next_page()), "t.pdf")
    assert (ent.pages, ent.abilities) == ([1], None)
    assert ent.raw_span.endswith("\n ACTIONS \nZap. It zaps.")


def test_ability_grid_on_the_start_page_ends_the_region_with_its_page():
    (ent,) = segment_creatures(_result(_head() + [_blk(_GRID, 76)] + _next_page()), "t.pdf")
    assert (ent.pages, ent.actions) == ([1], [])


def test_continuation_page_stops_at_the_next_statblock():
    second = [_blk("Fen Toad", 20, size=16, page=2), _blk("Small beast, unaligned", 40, page=2),
              _blk("Armor Class 11", 52, page=2), _blk("Hit Points 9 (2d6 + 2)", 64, page=2),
              _blk(_GRID, 76, page=2), _blk("ACTIONS", 110, page=2),
              _blk("Gulp. It gulps.", 122, page=2)]
    hound, toad = segment_creatures(_result(_head() + second), "t.pdf")
    assert (hound.name, hound.pages) == ("Moss Hound", [1, 2])
    # quirk, pinned for the cleanup; free to fix deliberately
    assert hound.raw_span == ("Medium beast, unaligned\nArmor Class 13\n"
                              "Hit Points 22 (4d8 + 4)\nFen Toad")     # the next one's heading
    assert (toad.name, toad.pages, [a.name for a in toad.actions]) == ("Fen Toad", [2], ["Gulp"])


# --- the on-page heading fallback ---------------------------------------------------------------
def _lurker(above: list[Block]) -> list[Block]:
    return above + [_blk("Loot: a wet boot and nothing else at all besides.", 50),
                    _blk("ration list", 62), _blk("Large aberration, neutral", 80),
                    _blk("Armor Class 14", 92), _blk("Hit Points 60 (8d10 + 16)", 104)]


def test_digits_only_heading_is_passed_over_for_the_heading_above_it():
    blocks = _lurker([_blk("Bog Lurker", 10, size=16), _blk("404 404", 30, size=20)])
    (ent,) = segment_creatures(_result(blocks), "t.pdf")
    assert ent.name == "Bog Lurker"


def test_digits_only_heading_alone_leaves_the_statblock_unnamed():
    (ent,) = segment_creatures(_result(_lurker([_blk("404 404", 30, size=20)])), "t.pdf")
    assert ent.name == "Unnamed statblock p1"


# --- spells -------------------------------------------------------------------------------------
def test_spell_fields_come_from_its_level_line_and_a_missing_casting_time_needs_review():
    # the cantrip's region ends at the next spell's level line, before any 'Casting Time'
    blocks = [_blk("Glow Mote", 20, size=14), _blk("Light cantrip", 40),
              _blk("Thistle Guard", 60, size=14), _blk("2nd-level abjuration (ritual)", 80),
              _blk("Casting Time: 1 bonus action\nRange: Touch\nComponents: V, S, M (a burr)\n"
                   "Duration: 1 hour", 92),
              _blk("A hedge of thistles rings the target.", 150)]
    mote, guard = segment_spells(_result(blocks), "Books/Hedge Spells.pdf")
    assert (mote.name, mote.spell_level, mote.school, mote.casting_time, mote.needs_review) == (
        "Glow Mote", 0, "light", None, True)
    # quirk, pinned for the cleanup; free to fix deliberately
    assert mote.raw_span == "Light cantrip\nThistle Guard"           # the next spell's heading
    assert (guard.name, guard.spell_level, guard.school, guard.needs_review) == (
        "Thistle Guard", 2, "abjuration", False)
    assert (guard.casting_time, guard.spell_range, guard.components, guard.duration) == (
        "1 bonus action", "Touch", "V, S, M (a burr)", "1 hour")
    assert guard.id == "books-hedge-spells-f824946b-spell-thistle-guard-p1"


# --- items --------------------------------------------------------------------------------------
def test_item_type_comes_from_its_type_line_and_is_never_flagged_for_review():
    blocks = [_blk("Tin Whistle of Rain", 20, size=14),
              _blk("Wondrous item, uncommon (requires attunement)", 40),
              _blk("It calls a drizzle.", 52),
              _blk("Brass Thimble", 80, size=14),
              _blk("Armour (shield), requires a steady hand", 100),
              _blk("It turns a needle.", 112),
              _blk("WEAPON (any), Legendary", 140)]
    items = segment_items(_result(blocks), "Books/Pocket Wonders.pdf")
    assert [(e.name, e.item_type, e.rarity, e.attunement, e.needs_review) for e in items] == [
        ("Tin Whistle of Rain", "wondrous item", "uncommon", True, False),
        ("Brass Thimble", "armour", None, False, False),
        ("It turns a needle.", "weapon", "legendary", False, False)]
    assert items[0].id == "books-pocket-wonders-cdae5ba2-item-tin-whistle-of-rain-p1"
    # quirk, pinned for the cleanup; free to fix deliberately
    assert items[0].raw_span == ("Wondrous item, uncommon (requires attunement)\n"
                                 "It calls a drizzle.\nBrass Thimble")   # the next item's heading

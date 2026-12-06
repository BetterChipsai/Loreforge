"""The parser bake-off's counters (`segment_anchors`): statblock labels, label-value adjacency
and big-font headings, as its report prints them.

Synthetic ParseResult fixtures with invented text — no PDFs, no models (offline-safe).
"""
from __future__ import annotations

from src.ingest.blocks import Block, PageBlocks, ParseResult
from src.ingest.segment_anchors import big_font_headings, count_intact_fields, count_statblocks


def _blk(text: str, y: float, size: float = 10.0, page: int = 1) -> Block:
    return Block(text=text, bbox=(50.0, y, 250.0, y + 12), page=page, spans=[],
                 max_size=size, column=0)


def _result(blocks: list[Block]) -> ParseResult:
    by_page: dict[int, list[Block]] = {}
    for b in blocks:
        by_page.setdefault(b.page, []).append(b)
    pages = [PageBlocks(page=p, width=400, height=800, blocks=bl)
             for p, bl in sorted(by_page.items())]
    return ParseResult(pdf_path="t.pdf", sha256="x", parser="pymupdf",
                       parser_version="2", pages=pages, meta={})


def _book() -> ParseResult:
    return _result([
        _blk("Moss Hound", 20, size=16.0),
        _blk("Medium beast, unaligned", 40),
        _blk("Armor Class 13", 52),
        _blk("Hit Points 22 (4d8 + 4)", 64),
        _blk("Speed 40 ft.\nChallenge 1/4 (50 XP)", 76),
        # a parser that split labels from values: counted as a statblock, not as intact fields
        _blk("armor class", 100), _blk("Hit Points:", 112), _blk("13", 124), _blk("7", 136),
        _blk("Speed\n30 ft.", 20, page=2),                 # adjacent across a line break
        _blk("Fen   Toad\nthe Lesser", 40, size=15.96, page=2),
        _blk("1 2 3", 60, size=30.0, page=2),               # letterless
        _blk("a b c d e f g", 80, size=30.0, page=2),       # too many words
    ])


def test_statblock_and_intact_field_counts():
    assert count_statblocks(_book()) == 2
    assert count_intact_fields(_book()) == 5      # ac 1, hp 1, speed 2, cr 1


def test_big_font_headings_are_the_short_worded_blocks_of_the_top_band():
    assert big_font_headings(_book()) == []       # the top 15% holds only the two rejected blocks
    assert big_font_headings(_book(), top_pct=0.3) == [
        (1, "Moss Hound", 16.0), (2, "Fen Toad the Lesser", 16.0)]
    assert big_font_headings(_book(), top_pct=0.3, max_words=2) == [(1, "Moss Hound", 16.0)]


def test_big_font_headings_without_font_sizes():
    assert big_font_headings(_result([_blk("Moss Hound", 20, size=0.0)])) == []

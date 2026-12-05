"""Roll tables: what a table reads like when the text of its spans is not in normal form (glyph
variants, tabs, runs of blanks, a non-breaking space), when a page has blocks without spans (the
layout-model parsers), and when two spans are equal. Every token read site is covered: the y-row
repair, the number bands, the band anchor, the key, the row text, the die header and the spans a
long line pushes into the next column.

Offline — synthetic ParseResult/Block/Span with explicit geometry (no PDF, no models). All
content is invented.
"""
from __future__ import annotations

from src.config import Config
from src.ingest.blocks import Block, PageBlocks, ParseResult, Span
from src.ingest.tables import segment_tables

_WORDS = ["Amber", "Birch", "Cedar", "Dusk", "Ember", "Fern", "Gale", "Heron", "Ivory", "Jade",
          "Kestrel", "Linden", "Moss", "Nettle", "Oak", "Pine", "Quartz", "Rowan", "Sage", "Thorn"]


def _span(text, x, y, w, h=8.0, size=10.0):
    return Span(text=text, bbox=(x, y, x + w, y + h), size=size)


def _block(spans, page=1):
    return Block(text=" ".join(s.text for s in spans),
                 bbox=(min(s.bbox[0] for s in spans), min(s.bbox[1] for s in spans),
                       max(s.bbox[2] for s in spans), max(s.bbox[3] for s in spans)),
                 page=page, spans=spans, max_size=max(s.size for s in spans))


def _run(pages, name="Forest.pdf"):
    res = ParseResult(pdf_path=name, sha256="x", parser="pymupdf", parser_version="2",
                      pages=pages)
    return segment_tables(res, name, set(), Config())


def _page(blocks, page=1):
    return PageBlocks(page=page, width=595.0, height=842.0, blocks=blocks)


def _rows(entity):
    return [(r.lo, r.hi, r.text) for r in entity.rows]


# --- blocks without spans ----------------------------------------------------------------------
_PLAIN = [f"{i} {_WORDS[i]} road" for i in range(1, 11)]
_PLAIN_ROWS = [(i, i, f"{_WORDS[i]} road") for i in range(1, 11)]
# ten rows as a parser hands them over: padded, tabbed, with typographic glyphs
_ODD = [
    "  1\u00a0Birch   road\t",
    "2\tCedar \u2018old\u2019 road",
    "3\u20134 Dusk \ufb01re \ufb02ame road",
    "5 Fern \u2014 road \u2212 3 ",
    "\t6  Gale\t\troad\n",
    "7 Heron road", "8 Ivory road", "9 Jade road", "10 Kestrel road", "11 Linden road",
]
_ODD_ROWS = [
    (1, 1, "Birch road"), (2, 2, "Cedar 'old' road"), (3, 4, "Dusk fire flame road"),
    (5, 5, "Fern - road - 3"), (6, 6, "Gale road"), (7, 7, "Heron road"), (8, 8, "Ivory road"),
    (9, 9, "Jade road"), (10, 10, "Kestrel road"), (11, 11, "Linden road"),
]


def _line_blocks(texts, with_spans):
    blocks = []
    for i, text in enumerate(texts):
        bbox = (40.0, 100.0 + 12.0 * i, 340.0, 108.0 + 12.0 * i)
        spans = [Span(text=text, bbox=bbox, size=10.0)] if with_spans else []
        blocks.append(Block(text=text, bbox=bbox, page=1, spans=spans, max_size=10.0))
    return blocks


def test_blocks_without_spans_are_read_as_one_token_each():
    t, = _run([_page(_line_blocks(_PLAIN, with_spans=False))])
    assert _rows(t) == _PLAIN_ROWS
    assert (t.name, t.die, t.id, t.needs_review) == (
        "Forest (1d10)", "1d10", "forest-65031eb4-table-forest-1d10-p1", False)
    assert t.raw_span.split("\n")[:2] == ["1  Birch road", "2  Cedar road"]
    assert t.body_text.startswith("Forest (1d10). Birch road Cedar road ")


def test_blocks_without_spans_read_like_their_one_span_twins():
    for texts in (_PLAIN, _ODD):
        bare = _run([_page(_line_blocks(texts, with_spans=False))])
        twin = _run([_page(_line_blocks(texts, with_spans=True))])
        assert len(bare) == 1
        assert [e.model_dump() for e in bare] == [e.model_dump() for e in twin]


def test_block_text_is_normalised_and_blank_blocks_are_skipped():
    blocks = _line_blocks(_ODD, with_spans=False)
    blocks.insert(3, Block(text=" \u00a0\t\n", bbox=(40.0, 130.0, 340.0, 138.0), page=1,
                           spans=[], max_size=10.0))
    t, = _run([_page(blocks)])
    assert _rows(t) == _ODD_ROWS
    assert t.die == "1d12" and t.needs_review is False
    assert t.raw_span.split("\n")[2:4] == ["3-4  Dusk fire flame road", "5  Fern - road - 3"]


# --- spans whose text is not in normal form ----------------------------------------------------
def _keyed(rows, key_x=40.0, text_x=62.0, y0=100.0, dy=12.0):
    """rows: (key|None, text...); None = a wrapped line under the previous key. More than one
    text = several spans side by side on the line."""
    spans, y = [], y0
    for key, *texts in rows:
        if key is not None:
            spans.append(_span(key, key_x, y, 10))
        x = text_x
        for text in texts:
            spans.append(_span(text, x, y, 100))
            x += 104
        y += dy
    return spans


def test_keys_and_results_are_read_in_normal_form():
    rows = [
        ("1\u20132 ", "\ufb01re  and\t\ufb02ame"),              # key range with an en dash
        (" 3\u2014\u20094", "the creature\u2019s  lair", " (3d6\u00a0gp) "),   # em dash, thin space
        ("5.", "\u2018Quoted\u2019 result"),
        ("6\u2010 7", "hyphen\u2010minus  key"),
        (None, "\ta wrapped\tline  "),
        ("8", " \u2212 3 to the roll", "\u00a0"),                  # a blank span is no token
        ("9:", "Heron"),
        ("10", "Ivory"),
        ("11", "Jade"),
        ("12", "Kestrel"),
    ]
    t, = _run([_page([_block(_keyed(rows))])])
    assert _rows(t) == [
        (1, 2, "fire and flame"),
        (3, 4, "the creature's lair (3d6 gp)"),
        (5, 5, "'Quoted' result"),
        (6, 7, "hyphen-minus key a wrapped line"),
        # quirk, pinned for the cleanup; free to fix deliberately
        (8, 8, "3 to the roll"),                 # the result's leading minus is gone
        (9, 9, "Heron"),
        (10, 10, "Ivory"),
        (11, 11, "Jade"),
        (12, 12, "Kestrel"),
    ]
    assert (t.name, t.die, t.needs_review) == ("Forest (1d12)", "1d12", False)
    assert t.raw_span.split("\n")[:4] == [
        "1-2  fire and flame", "3-4  the creature's lair (3d6 gp)", "5  'Quoted' result",
        "6-7  hyphen-minus key a wrapped line"]


def test_die_header_is_read_in_normal_form():
    spans = [_span(" D6\u2014Bonds\t", 40.0, 84.0, 60)]
    spans += _keyed([(str(i), f"Bond of {_WORDS[i]}") for i in range(1, 7)])
    t, = _run([_page([_block(spans)])])
    assert (t.die, len(t.rows), t.needs_review) == ("1d6", 6, False)
    assert _rows(t)[0] == (1, 1, "Bond of Birch")


def test_key_with_a_dash_glyph_takes_back_its_line_from_the_bucket_above():
    # row 2's key sits one y-bucket below its own text, as in the y-row repair; its key is a
    # range written with an en dash and padded
    spans = []
    for i in range(1, 11):
        y = 58.0 + 12.0 * (i - 1)
        ky, ty = (70.04, 69.15) if i == 2 else (y, y)
        key = " 2\u20132 " if i == 2 else str(i)
        text = "A baker\u2019s  secret" if i == 2 else f"Rumour {_WORDS[i]} is heard"
        spans += [_span(key, 40.0, ky, 10), _span(text, 62.0, ty, 300)]
    t, = _run([_page([_block(spans)])])
    assert [r.lo for r in t.rows] == list(range(1, 11))
    assert t.rows[0].text == "Rumour Birch is heard"
    assert t.rows[1].text == "A baker's secret"


# --- two key columns: spans of a long line that run into the next column --------------------------
def _two_columns(tail):
    """Ten rows left (keys at x=40), ten right (keys at x=320). Row 3's left result runs on past
    the midpoint between the key columns with the spans of `tail` (text, x, width), which then
    lead the right column's y-row."""
    spans = []
    for i in range(10):
        y = 100.0 + 12.0 * i
        spans.append(_span(str(i + 1), 40.0, y, 10))
        spans.append(_span(f"Left {_WORDS[i]}", 62.0, y, 110))
        if i == 2:
            spans += [_span(text, x, y, w) for text, x, w in tail]
        spans.append(_span(f"{i + 11}\u00a0", 320.0, y, 10))
        spans.append(_span(f"Right {_WORDS[i + 10]}", 342.0, y, 110))
    return _page([_block(spans)])


def _left_right(tail):
    t, = _run([_two_columns(tail)])
    assert [r.lo for r in t.rows] == list(range(1, 21)) and t.die == "1d20"
    return t.rows[2].text, t.rows[12].text


def test_run_on_spans_go_back_to_the_column_before():
    assert _left_right([("purple", 174.0, 30), ("or", 206.0, 10), ("violet)", 218.0, 100)]) == (
        "Left Cedar purple or violet)", "Right Moss")


def test_run_on_spans_are_matched_in_normal_form_and_one_at_a_time():
    # two equal spans (same text, same box) and a third that differs from them only by a dash
    # glyph: each is moved once, in reading order, and none is lost or doubled
    tail = [("purple", 174.0, 30), ("(a\u2013b)", 206.0, 100), ("(a\u2013b)", 206.0, 100),
            ("(a-b)", 206.0, 100)]
    assert _left_right(tail) == ("Left Cedar purple (a-b) (a-b) (a-b)", "Right Moss")


def test_span_that_continues_nothing_stays_in_its_column():
    # a gutter away from the left line's end: it is not run-on text, so it leads the right
    # column's y-row, and key 13 there is not read as a key
    left, right = None, None
    tabs = _run([_two_columns([("stray\u2014note", 250.0, 40)])])
    for t in tabs:
        for r in t.rows:
            if r.lo == 3:
                left = r.text
            if r.lo == 12:
                right = r.text
    assert left == "Left Cedar"
    # quirk, pinned for the cleanup; free to fix deliberately
    assert right == "Right Linden stray-note 13 Right Moss"

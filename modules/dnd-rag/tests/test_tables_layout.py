"""Roll-table layout regressions: key-row straddle (Fix B), keys centred on multi-line cells (G),
band anchor hijack (F1b), stray keys in wrapped lines (F3b), look-back stitch + die-header guard
(F2b), certified d4/d6 tables (S), pseudo-tables (F5b), column-aware and count-led headings (H, C2),
titles side by side resolved by the table's half of the page, the last row ending at the table's
end, the die read from the table's own 'd<n>' header, the spans of a long line that run past the
midpoint between two key columns, and a row holding the key of a missing row (flagged for review).

Offline — synthetic ParseResult/Block/Span with explicit geometry (no PDF, no models).
"""
from __future__ import annotations

from src.config import Config
from src.ingest import tables as T
from src.ingest.blocks import Block, PageBlocks, ParseResult, Span
from src.ingest.tables import segment_tables


def _span(text, x, y, h=8.0, size=10.0, w=None):
    return Span(text=text, bbox=(x, y, x + (w or 5.0 * len(text)), y + h), size=size)


def _block(spans, page=1):
    return Block(text=" ".join(s.text for s in spans),
                 bbox=(min(s.bbox[0] for s in spans), min(s.bbox[1] for s in spans),
                       max(s.bbox[2] for s in spans), max(s.bbox[3] for s in spans)),
                 page=page, spans=spans, max_size=max(s.size for s in spans))


def _pg(blocks, page=1, width=595.0, height=842.0):
    return PageBlocks(page=page, width=width, height=height, blocks=blocks)


def _keyed(rows, page=1, key_x=11.0, text_x=26.0, y0=100.0, dy=12.0):
    """rows: (key|None, text); None = a wrapped line under the previous key."""
    spans, y = [], y0
    for key, text in rows:
        if key is not None:
            spans.append(_span(key, key_x, y, w=10))
        spans.append(_span(text, text_x, y, w=300))
        y += dy
    return _block(spans, page)


def _run(pages, name="Forest.pdf", cfg=None):
    res = ParseResult(pdf_path=name, sha256="x", parser="pymupdf", parser_version="2",
                      pages=pages)
    return segment_tables(res, name, set(), cfg or Config())


_WORDS = ["Amber", "Birch", "Cedar", "Dusk", "Ember", "Fern", "Gale", "Heron", "Ivory", "Jade",
          "Kestrel", "Linden", "Moss", "Nettle", "Oak", "Pine", "Quartz", "Rowan", "Sage", "Thorn"]


# --- Fix B: a key reclaims its own visual line from the bucket above ---------------------------
def test_key_straddling_a_row_bucket_keeps_its_own_text():
    # a rumour list's row #2: key y0=70.04 -> bucket 18, its text y0=69.15 -> bucket 17. Before, the
    # text became a wrapped line of rumour #1 and the empty key #2 was dropped.
    spans = []
    for i in range(1, 11):
        y = 58.0 + 12.0 * (i - 1)
        ky, ty = (70.04, 69.15) if i == 2 else (y, y)
        text = "A baker boasts of a secret recipe" if i == 2 else f"Rumour {_WORDS[i]} is heard"
        spans += [_span(str(i), 11, ky, w=10), _span(text, 26, ty, w=300)]
    t = _run([_pg([_block(spans)])])[0]
    assert [r.lo for r in t.rows] == list(range(1, 11))
    assert t.rows[0].text == "Rumour Birch is heard"
    assert t.rows[1].text == "A baker boasts of a secret recipe"


def test_yrows_does_not_pull_a_previous_visual_line():
    prev = ("Earlier line of text", 26.0, 60.0, 326.0, 68.0)     # a full line above the key
    key = ("3", 11.0, 72.0, 21.0, 80.0)
    text = ("Third entry", 26.0, 72.0, 326.0, 80.0)
    rows = T._yrows([prev, key, text])
    assert rows == [[prev], [key, text]]


# --- G: keys vertically centred on multi-line cells -------------------------------------------
def _cells_page(n=8, pitch=10.0, gap=18.0, centred=True, header=True):
    """Each cell = 3 lines at `pitch`; cells `gap` apart. The key sits on the middle line
    (centred) or the first line (top-aligned)."""
    spans, y = [], 100.0
    if header:
        spans.append(_span("d8 Strange Things", 11, y - 20.0, w=120))
    for i in range(1, n + 1):
        lines = [f"{_WORDS[i]} opens the cell", f"{_WORDS[i]} middle words",
                 f"{_WORDS[i]} closing words"]
        for k, text in enumerate(lines):
            if k == (1 if centred else 0):
                spans.append(_span(str(i), 11, y + k * pitch, w=10))
            spans.append(_span(text, 26, y + k * pitch, w=300))
        y += 2 * pitch + gap
    return _pg([_block(spans)])


def test_centred_keys_take_their_whole_cell():
    t = _run([_cells_page(centred=True)])[0]
    assert len(t.rows) == 8
    for i, r in enumerate(t.rows, 1):
        w = _WORDS[i]
        assert r.text == f"{w} opens the cell {w} middle words {w} closing words"


def test_top_aligned_cells_are_untouched():
    t = _run([_cells_page(centred=False, header=False)])[0]
    for i, r in enumerate(t.rows, 1):
        w = _WORDS[i]
        assert r.text == f"{w} opens the cell {w} middle words {w} closing words"


def test_top_aligned_cell_with_paragraph_break_is_untouched():
    # cell = 2 lines, a paragraph gap, 2 more lines; then the cell gap. The second paragraph ends
    # far above the next key, so it is never moved down.
    spans, y = [], 100.0
    for i in range(1, 9):
        w = _WORDS[i]
        spans.append(_span(str(i), 11, y, w=10))
        for dy, text in ((0, f"{w} first"), (10, f"{w} second"), (26, f"{w} third"),
                         (36, f"{w} fourth")):
            spans.append(_span(text, 26, y + dy, w=300))
        y += 36 + 18
    t = _run([_pg([_block(spans)])])[0]
    assert [r.text for r in t.rows] == [f"{w} first {w} second {w} third {w} fourth"
                                        for w in _WORDS[1:9]]


# --- F1b: a stray number left of the key column does not hijack the band -----------------------
def test_folio_left_of_keys_does_not_hijack_the_key_band():
    # a loot book p66: page number '65' at x=300 sets min(x0); the 10 keys at x=332 fell out of
    # band and only a bogus '65-65' raw remained.
    rows = [(str(i), f"Loot item {_WORDS[i]} lies here") for i in range(1, 11)]
    folio = _block([_span("65", 300.3, 773.9, w=10)])
    t = _run([_pg([_keyed(rows, key_x=332.1, text_x=350.0), folio], height=792.0)])
    assert len(t) == 1 and [r.lo for r in t[0].rows] == list(range(1, 11))


def test_band_anchor_is_leftmost_sufficient_cluster():
    col = [("65", 300.0, 0, 0, 0)] + [(str(i), 332.0 + (i % 2), 0, 0, 0) for i in range(1, 11)]
    assert T._band_anchor(col) == 332.0
    assert T._band_anchor([("Words only", 10.0, 0, 0, 0)]) is None
    # too few keys anywhere for a cluster -> plain min()
    assert T._band_anchor([("1", 50.0, 0, 0, 0), ("2", 90.0, 0, 0, 0)]) == 50.0


# --- F3b: a number starting a wrapped line is text, not a key ----------------------------------
def test_number_at_start_of_wrapped_line_is_not_a_key():
    spans, y = [], 100.0
    for i in range(1, 11):
        spans += [_span(str(i), 11, y, w=10), _span(f"Event {_WORDS[i]} happens", 26, y, w=300)]
        if i == 3:
            spans.append(_span("30 feet below a cave opens", 26, y + 10, w=300))
            y += 10
        y += 14
    t = _run([_pg([_block(spans)])])
    assert len(t) == 1 and [r.lo for r in t[0].rows] == list(range(1, 11))
    assert t[0].rows[2].text == "Event Dusk happens 30 feet below a cave opens"


def test_restart_keyed_at_another_indent_in_the_same_column():
    # a gods sourcebook p393: a '1st d12 Aspect' header line splits into spans '1' 'st' 'd12' ..., so
    # its '1' reads as a key. The real key '1' below sits 9pt right of the column's median key x
    # (the column's other table is keyed further left) and was swallowed as wrapped text: row 1
    # became 'st d12 Aspect The Hollow'. It is at the x of the key '2' below it: a restart.
    spans, y = [], 100.0
    for i in range(1, 21):
        spans += [_span(str(i), 55, y, w=5), _span(f"Spell {_WORDS[i - 1]} component", 70, y,
                                                       w=200)]
        y += 12
    spans += [_span("1", 55.0, y + 8, w=4), _span("st", 59.0, y + 8, w=8),
              _span("d12", 70, y + 8, w=15), _span("Aspect", 90, y + 8, w=50)]
    y += 20
    for i in range(1, 13):
        text = "The Hollow" if i == 1 else f"The {_WORDS[i]} omen"
        spans += [_span(str(i), 63.9, y, w=5), _span(text, 80, y, w=200)]
        y += 12
    t = _run([_pg([_block(spans)])], name="Gods.pdf")
    d12 = next(tb for tb in t if len(tb.rows) == 12)
    assert [r.lo for r in d12.rows] == list(range(1, 13)) and d12.die == "1d12"
    assert d12.rows[0].text == "The Hollow"


# --- F2b: look-back stitch over fragments, with the die-header guard ---------------------------
def _price_column():
    return _block([_span("250", 450, 100, w=15), _span("300", 450, 112, w=15)])


def test_lookback_stitch_skips_a_price_column():
    p1 = _pg([_keyed([(str(i), f"First half {_WORDS[i]} entry") for i in range(1, 11)]),
              _price_column()], page=1)
    p2 = _pg([_keyed([(str(i), f"Second half {_WORDS[i - 10]} entry") for i in range(11, 21)],
                     page=2)], page=2)
    t = _run([p1, p2], name="Big.pdf")
    assert len(t) == 1
    assert [r.lo for r in t[0].rows] == list(range(1, 21)) and t[0].pages == [1, 2]


def test_lookback_stitch_does_not_extend_a_table_its_die_header_completes():
    head = _block([_span("d6 Bonds", 11, 85, w=50)])
    p1 = _pg([head, _keyed([(str(i), f"Bond {_WORDS[i]} holds") for i in range(1, 7)]),
              _price_column()], page=1)
    p2 = _pg([_keyed([(str(i), f"Other list {_WORDS[i]} item") for i in range(7, 15)], page=2)],
             page=2)
    t = _run([p1, p2], name="Bonds.pdf")
    spans = sorted((r.rows[0].lo, r.rows[-1].hi) for r in t)
    assert spans == [(1, 6), (7, 14)]


# --- S: small tables certified by their own die header ----------------------------------------
def _small(n, header, n_rows=None, cfg=None):
    blocks = [_keyed([(str(i), f"Ideal {_WORDS[i]} guides me") for i in range(1, (n_rows or n) + 1)])]
    if header:
        blocks.insert(0, _block([_span(header, 11, 80, w=50)]))
    return _run([_pg(blocks)], name="Ideals.pdf", cfg=cfg)


def test_d6_table_with_its_own_header_is_kept():
    t = _small(6, "d6 Ideals")
    assert len(t) == 1 and t[0].die == "1d6" and len(t[0].rows) == 6


def test_small_table_without_matching_header_is_dropped():
    assert _small(6, None) == []
    assert _small(6, "d8 Ideals") == []           # header die != row count
    cfg = Config()
    cfg.tables.small_with_die_header = False
    assert _small(6, "d6 Ideals", cfg=cfg) == []


def test_table_completed_by_its_die_header_is_not_extended_by_a_stray():
    # a d6 run 1..6 followed by a stray '10 feet ...' line in the next column: the immediate
    # stitch used to append it (1..6, 10), which also voided the d6 certification
    head = _block([_span("d6 Ideals", 11, 80, w=50)])
    left = _keyed([(str(i), f"Ideal {_WORDS[i]} guides me") for i in range(1, 7)])
    right = _keyed([("10", "feet of the original target")], key_x=320.0, text_x=335.0)
    t = _run([_pg([head, left, right])], name="Ideals.pdf")
    assert len(t) == 1 and [r.lo for r in t[0].rows] == list(range(1, 7)) and t[0].die == "1d6"


def test_certified_odd_die_keeps_its_own_die():
    # a gods sourcebook's d3 lair table: snapping 1..3 to 1d4 rolled a face with no result
    t = _small(3, "d3 Moods")
    assert len(t) == 1 and t[0].die == "1d3" and t[0].name == "Ideals (1d3)"
    assert _small(5, "d5 Moods")[0].die == "1d5"


def test_contiguous_table_under_its_own_header_takes_that_die():
    rows = [(str(i), f"Trinket {i} of {_WORDS[i % 20]}") for i in range(1, 61)]
    head = _block([_span("d60 Trinkets", 11, 80, w=60)])
    assert [tb.die for tb in _run([_pg([head, _keyed(rows)])], name="Loot.pdf")] == ["1d60"]
    # no header, or a gap in the keys: the smallest standard die covering the highest key
    assert [tb.die for tb in _run([_pg([_keyed(rows)])], name="Loot.pdf")] == ["1d100"]
    gapped = _keyed([r for r in rows if r[0] != "30"])
    assert [tb.die for tb in _run([_pg([head, gapped])], name="Loot.pdf")] == ["1d100"]


# --- the last row ends where the table ends -------------------------------------------------
def test_last_row_stops_at_the_next_heading_and_prose():
    # a seed-magic book's drawback table: the walk chained the next seed's heading and lore onto
    # row 6 ('... the last result. The next seed's heading, its description, its lore ...')
    spans, y = [_span("d6 Drawback", 11, 80, w=60)], 100.0
    for i in range(1, 7):
        spans += [_span(str(i), 11, y, w=10), _span(f"{_WORDS[i]} drawback begins", 26, y, w=300),
                  _span(f"{_WORDS[i]} drawback ends", 26, y + 12, w=300)]
        y += 24
    spans.append(_span(f"{_WORDS[6]} third line", 26, y, w=300))     # row 6 wraps twice
    spans.append(_span("The Duskroot Seed", 11, y + 24, h=14, size=14.0, w=150))
    spans += [_span(f"Lore line {w} of the next seed", 11, y + 42 + 12 * k, w=300)
              for k, w in enumerate(_WORDS[10:14])]
    t = _run([_pg([_block(spans)])], name="Seeds.pdf")
    assert len(t) == 1 and [r.lo for r in t[0].rows] == list(range(1, 7))
    w = _WORDS[6]
    assert t[0].rows[-1].text == f"{w} drawback begins {w} drawback ends {w} third line"


def test_last_row_gap_counts_lines_the_walk_passed_over():
    # an intrigue hooks list: a cell line led by a separate '“' span is not attached as text, but it is
    # still a line: the cell's next line is no paragraph gap and stays in the last row
    spans, y = [_span("d6 Hooks", 11, 80, w=60)], 100.0
    for i in range(1, 7):
        spans += [_span(str(i), 11, y, w=10), _span(f"{_WORDS[i]} Shrine:", 26, y, w=100)]
        if i < 6:
            spans.append(_span(f"{_WORDS[i]} hook line", 26, y + 12, w=300))
        y += 24
    y -= 24
    spans += [_span("“", 26, y + 12, w=4), _span("A sunken chapel beneath the moor", 31, y + 12,
                                                    w=300),
              _span("a lantern of uncommon brightness", 26, y + 24, w=300)]
    t = _run([_pg([_block(spans)])], name="Hooks.pdf")[0]
    assert t.rows[-1].text.endswith("a lantern of uncommon brightness")


def test_last_key_with_its_result_below_it_keeps_the_result():
    # the final key stands alone on its line and its result starts a gap below it: that gap is
    # the cell's layout, not the table's end
    spans, y = [_span("d6 Signs", 11, 80, w=60)], 100.0
    for i in range(1, 6):
        spans += [_span(str(i), 11, y, w=10), _span(f"{_WORDS[i]} sign begins", 26, y, w=300),
                  _span(f"{_WORDS[i]} sign ends", 26, y + 12, w=300)]
        y += 24
    spans += [_span("6", 11, y, w=10), _span("Gale sign begins", 26, y + 20, w=300),
              _span("Gale sign ends", 26, y + 32, w=300)]
    t = _run([_pg([_block(spans)])], name="Signs.pdf")
    assert len(t) == 1 and t[0].rows[-1].text == "Gale sign begins Gale sign ends"


def test_last_row_keeps_a_paragraph_break_its_table_has_in_every_row():
    # cells = 2 lines, a 16pt paragraph gap, 2 lines (pitch 10); prose follows 28pt below
    spans, y = [], 100.0
    for i in range(1, 9):
        w = _WORDS[i]
        spans.append(_span(str(i), 11, y, w=10))
        for dy, text in ((0, f"{w} first"), (10, f"{w} second"), (26, f"{w} third"),
                         (36, f"{w} fourth")):
            spans.append(_span(text, 26, y + dy, w=300))
        y += 36 + 18
    spans.append(_span("Unrelated prose after the table", 11, y - 18 + 28, w=300))
    t = _run([_pg([_block(spans)])])[0]
    w = _WORDS[8]
    assert t.rows[-1].text == f"{w} first {w} second {w} third {w} fourth"


def test_small_table_is_certified_on_its_final_rows():
    raw = T._Raw(11.0)
    raw.dice = {6}
    raw.rows = [T.TableRow(lo=i, hi=i, text=f"Ideal {_WORDS[i]}") for i in (1, 2, 3, 4, 5, 6)]
    assert T._looks_like_table(raw, 8)
    raw.rows.append(T.TableRow(lo=8, hi=8, text="A stitched stray line"))
    assert not T._looks_like_table(raw, 8)


# --- F5b: numbered lists that are not roll tables ---------------------------------------------
def test_open_game_license_clauses_are_not_a_table():
    rows = [(str(i), f"Clause {_WORDS[i]} of this License applies") for i in range(1, 11)]
    rows[0] = ("1", "Definitions: Open Game Content means the game mechanic")
    rows[1] = ("2", "The License: This License applies to any Open Game Content")
    rows[2] = ("3", "Offer and Acceptance: by using the Open Game License you agree")
    assert _run([_pg([_keyed(rows)])], name="Book.pdf") == []


def test_repeated_text_list_is_not_a_table():
    rows = [(str(i), "Nothing happens here" if i % 2 else f"Event {_WORDS[i]} occurs")
            for i in range(1, 11)]
    assert _run([_pg([_keyed(rows)])], name="Book.pdf") == []


def test_running_header_with_folio_is_not_a_table():
    pages = [_pg([_keyed([(str(p), f"Chronicle of {_WORDS[p - 4]} road")], page=p, y0=30.0)],
                 page=p) for p in range(5, 15)]
    assert _run(pages, name="Book.pdf") == []


# --- H + C2: table names ----------------------------------------------------------------------
def _two_column_page():
    """Right-hand table under its own heading at the top of the right column; a lower heading in
    the left column belongs to the left table."""
    body = _block([_span("Some introduction words for the chapter", 30, 20, w=200)])
    head_r = _block([_span("THE STARWRIGHT", 320, 100, h=14, size=14.0, w=150)])
    head_l = _block([_span("THE TINKER'S SATCHEL", 30, 300, h=14, size=14.0, w=150)])
    left = _keyed([(str(i), f"Satchel {_WORDS[i]} item") for i in range(1, 11)],
                  key_x=30.0, text_x=45.0, y0=330.0, dy=12.0)
    right = _keyed([(str(i), f"Starry {_WORDS[i]} wonder") for i in range(1, 11)],
                   key_x=320.0, text_x=335.0, y0=400.0, dy=12.0)
    return _pg([body, head_r, head_l, left, right])


def test_heading_comes_from_the_tables_own_column():
    t = _run([_two_column_page()], name="Loot.pdf")
    names = {tb.rows[0].text.split()[0]: tb.name for tb in t}
    assert names == {"Satchel": "THE TINKER'S SATCHEL", "Starry": "THE STARWRIGHT"}


def test_heading_falls_back_to_page_wide_when_column_has_none():
    page = _two_column_page()
    page.blocks = [b for b in page.blocks if b.text != "THE STARWRIGHT"]
    t = _run([page], name="Loot.pdf")
    assert {tb.name for tb in t} == {"THE TINKER'S SATCHEL"}


def _titled(title, x, w, y=49.0):
    return _block([_span(title, x, y, h=20, size=16.0, w=w)])


def test_side_by_side_card_titles_name_each_card_by_its_half():
    # a loot-card deck p.7: two cards side by side, titles on one line. A stray '1/day' (x=475) in
    # the right card makes a third key band, so the right column's heading range (327..408) misses
    # its title (427..489). Before: both tables were named 'ANCIENT OAKHEART' (the first of the
    # two level titles), the Cinderfiend loot under the wrong card's name
    left = _keyed([(str(i), f"Oakheart {_WORDS[i]} bark") for i in range(1, 11)],
                  key_x=40.0, text_x=57.0, y0=80.0)
    right = _keyed([(str(i), f"Cinderfiend {_WORDS[i]} ash") for i in range(1, 11)],
                   key_x=342.0, text_x=361.0, y0=80.0)
    stray = _block([_span("1/day, area fills with choking smoke", 475, 220, w=100)])
    page = _pg([_titled("ANCIENT OAKHEART", 75, 158), _titled("CINDERFIEND", 427, 62), left, right,
                stray], width=612.0)
    names = {tb.rows[0].text.split()[0]: tb.name for tb in _run([page], name="Cards.pdf")}
    assert names == {"Oakheart": "ANCIENT OAKHEART", "Cinderfiend": "CINDERFIEND"}


def test_spread_title_on_the_tables_half_beats_a_nearer_one_across_the_fold():
    # a romance supplement p.81 (a two-page spread, 1224pt wide): the left page's right-hand
    # column has no title over it. Its page's title 'Wedding Bells' (left edge) names it, not
    # 'Love Letters' across the fold, though that one is nearer (137pt vs 154pt) and listed first
    blocks = [_titled("Love Letters", 621, 130), _titled("Wedding Bells", 27, 136)]
    for key_x, word in ((40.0, "Vow"), (332.0, "Bond"), (636.0, "Letter")):
        blocks.append(_keyed([(str(i), f"{word} {_WORDS[i]} kept") for i in range(1, 11)],
                             key_x=key_x, text_x=key_x + 15.0, y0=120.0))
    names = {tb.rows[0].text.split()[0]: tb.name
             for tb in _run([_pg(blocks, width=1224.0)], name="Vows.pdf")}
    assert names == {"Vow": "Wedding Bells", "Bond": "Wedding Bells", "Letter": "Love Letters"}


def _counted(title):
    blocks = [_block([_span("Some body words here", 11, 30, w=150)]),
              _block([_span(title, 11, 60, h=14, size=14.0, w=150)]),
              _keyed([(str(i), f"Portent {_WORDS[i]} appears") for i in range(1, 13)])]
    return _run([_pg(blocks)], name="Portents_v1.1.pdf")


def test_count_led_heading_matching_the_die_names_the_table():
    t = _counted("12 STRANGE PORTENTS")
    assert len(t) == 1 and t[0].name == "STRANGE PORTENTS"
    assert t[0].aliases == ["Portents (1d12)"]        # single-table file keeps its file title


def test_count_led_heading_not_matching_the_table_is_rejected():
    t = _counted("3 STRANGE PORTENTS")
    assert t[0].name == "Portents (1d12)" and t[0].aliases == []


# --- run-on spans: a long line's tail past the midpoint between two key columns ---------------
def _side_by_side(tails=True, n=10):
    """A loot-card deck's p.5 geometry: two d10 tables side by side, keys at x=40 and x=342. Each left
    result ends with a price span starting past the band midpoint (x=191) on its key's line."""
    spans = []
    for i in range(1, n + 1):
        y = 100.0 + 12.0 * (i - 1)
        spans += [_span(str(i), 40, y, w=8), _span(f"Left loot {_WORDS[i]} lies here", 57, y,
                                                   w=150)]
        if tails:
            spans.append(_span("(3d6 gp)", 207, y, w=24))          # 207..231, right of x=191
        spans += [_span(str(i), 342, y, w=8), _span(f"Right loot {_WORDS[i]} found", 361, y,
                                                    w=150)]
    return _pg([_block(spans)], width=612.0)


def test_run_on_span_past_the_midpoint_does_not_hide_the_next_columns_key():
    # before: '(3d6 gp)' fell into the right column, led each y-row there and hid the right key on
    # that line -> the right table lost those rows (three cards' loot rows dropped)
    t = _run([_side_by_side()], name="Loot.pdf")
    assert len(t) == 2
    left, right = sorted(t, key=lambda tb: tb.rows[0].text)
    assert [r.lo for r in right.rows] == list(range(1, 11))
    assert right.rows[0].text == "Right loot Birch found"
    # ...and the left results keep their own tail, verbatim
    assert [r.text for r in left.rows] == [f"Left loot {w} lies here (3d6 gp)"
                                           for w in _WORDS[1:11]]


def test_side_by_side_tables_without_run_on_spans_are_unchanged():
    t = _run([_side_by_side(tails=False)], name="Loot.pdf")
    assert sorted(len(tb.rows) for tb in t) == [10, 10]
    assert all("(3d6 gp)" not in r.text for tb in t for r in tb.rows)


def test_reclaim_moves_only_a_run_on_hiding_a_key():
    left_text = ("Left words", 57.0, 100.0, 150.0, 108.0)
    run_on = ("(3d6 gp)", 150.0, 100.0, 174.0, 108.0)        # starts where the left line ends
    key = ("1", 342.0, 100.0, 350.0, 108.0)
    left_wrap = ("wrapped words", 57.0, 120.0, 150.0, 128.0)
    no_key = ("tail", 150.0, 120.0, 170.0, 128.0)             # continues a line holding no key
    detached = ("Aside", 260.0, 140.0, 290.0, 148.0)          # no left-column line beside it
    key2 = ("2", 342.0, 140.0, 350.0, 148.0)
    cols = [[left_text, left_wrap], [run_on, key, no_key, detached, key2]]
    T._reclaim_overflow(cols, [57.0, 342.0])
    assert cols == [[left_text, left_wrap, run_on], [key, no_key, detached, key2]]


def test_reclaim_leaves_a_span_continuing_nothing_where_it_was_read():
    # '(3d6 gp)' continues the left line and goes back to it; 'Gap' (a gutter away) continues
    # nothing and stays (key 1 stays hidden, as it was before any reclaim)
    left_text = ("Left words", 57.0, 100.0, 150.0, 108.0)
    run_on = ("(3d6 gp)", 150.0, 100.0, 174.0, 108.0)
    far = ("Gap", 260.0, 100.0, 290.0, 108.0)
    key = ("1", 342.0, 100.0, 350.0, 108.0)
    cols = [[left_text], [run_on, far, key]]
    T._reclaim_overflow(cols, [57.0, 342.0])
    assert cols == [[left_text, run_on], [far, key]]


def test_reclaim_never_moves_a_span_reaching_past_the_key():
    left_text = ("Left words", 57.0, 100.0, 150.0, 108.0)
    over = ("overlapping", 150.0, 100.0, 346.0, 108.0)        # runs on past key 1's left edge
    key = ("1", 342.0, 100.0, 350.0, 108.0)
    cols = [[left_text], [over, key]]
    T._reclaim_overflow(cols, [57.0, 342.0])
    assert cols == [[left_text], [over, key]]


def test_reclaim_moves_a_run_on_reaching_into_the_key_band():
    # a core rulebook p.134 (OCR word spans): 'or' then 'black)' continue a gemstone line; 'black)'
    # ends within the key band's tolerance (x1 144 > 167 - 24) but left of key 7. Before: only
    # 'or' moved, 'black)' still hid key 7 and rows 6-7 were merged in a new table
    left = ("Duskstone (cloudy smoke grey", 57.0, 100.0, 124.0, 108.0)
    w1 = ("or", 126.9, 100.0, 131.0, 108.0)
    w2 = ("black)", 132.2, 100.0, 144.3, 108.0)
    key = ("7", 166.8, 100.0, 172.0, 108.0)
    res = ("Carved jade hair comb", 178.0, 100.0, 280.0, 108.0)
    cols = [[left], [w1, w2, key, res]]
    T._reclaim_overflow(cols, [40.0, 166.8])
    assert cols == [[left, w1, w2], [key, res]]


# --- a row holding a missing row's key: two results merged ------------------------------------
def _merged(texts):
    return _run([_pg([_keyed([(str(i), t) for i, t in texts])])], name="Rooms.pdf")[0]


def test_row_holding_the_next_missing_key_flags_the_table_for_review():
    # a core rulebook p.295 (OCR): key '63-64' read inside row 62 ('Guard post 63-64 Larder'), so
    # a roll of 62 or 63 returns both rooms
    rows = [(i, f"Room {_WORDS[i]} hall") for i in range(1, 11) if i != 7]
    rows[5] = (6, "Room Gale hall 7 Kitchen")
    t = _merged(rows)
    assert [r.lo for r in t.rows] == [1, 2, 3, 4, 5, 6, 8, 9, 10]
    assert t.needs_review is True


def test_numbers_in_row_text_do_not_flag_a_table():
    rows = [(i, f"Room {_WORDS[i]} hall") for i in range(1, 11)]
    rows[5] = (6, "A trap deals 7 damage")             # key 7 is present: nothing is merged
    rows[2] = (3, "Roll 1d4 and add 4 gold")            # key 4 is present too
    t = _merged(rows)
    assert len(t.rows) == 10 and t.needs_review is False
    gap = [r for r in rows if r[0] != 8]               # key 8 missing, but no row reads '8 ...'
    gap[5] = (6, "A trap deals 12 damage")
    t = _merged(gap)
    assert [r.lo for r in t.rows] == [1, 2, 3, 4, 5, 6, 7, 9, 10] and t.needs_review is False

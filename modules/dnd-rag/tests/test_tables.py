"""Roll-table extraction: geometric row reconstruction, guards, catalogue linking.

Offline — synthetic ParseResult/Block/Span (no PDF, no models). Verbatim rows only.
"""
from __future__ import annotations

from src.config import Config
from src.ingest.blocks import Block, PageBlocks, ParseResult, Span
from src.ingest.entities import Entity
from src.ingest.tables import segment_tables, synthesize_catalogue_tables


def _page(rows, page=1, num_x=11.0, text_x=26.0, y0=100.0, dy=12.0, width=595.0):
    """rows: list of (key_text|None, result_text). key None => a wrapped continuation line."""
    spans, y = [], y0
    for key, text in rows:
        if key is not None:
            spans.append(Span(text=key, bbox=(num_x, y, num_x + 10, y + 8), size=10.0))
        spans.append(Span(text=text, bbox=(text_x, y, text_x + 300, y + 8), size=10.0))
        y += dy
    blk = Block(text=" ".join(s.text for s in spans), bbox=(0, y0, width, y),
                page=page, spans=spans, max_size=10.0)
    return PageBlocks(page=page, width=width, height=842.0, blocks=[blk])


def _result(pages, name="Marsh_D100_v1.1.pdf"):
    return ParseResult(pdf_path=name, sha256="x", parser="pymupdf", parser_version="2",
                       pages=pages)


def _cfg():
    return Config()


def test_single_column_reconstruction_and_continuation():
    rows = [(str(i), f"Event number {i} happens in the reeds.") for i in range(1, 13)]
    rows.insert(2, (None, "and it continues onto a second line."))  # wraps row #2
    res = _result([_page(rows)])
    tables = segment_tables(res, "Marsh_D100_v1.1.pdf", set(), _cfg())
    assert len(tables) == 1
    t = tables[0]
    assert t.kind == "table" and t.die == "1d12" and len(t.rows) == 12
    assert t.rows[0].lo == 1 and t.rows[0].hi == 1
    assert t.rows[1].text.endswith("second line")            # continuation appended
    assert "Event number 5" in t.body_text                   # results are searchable
    assert t.name == "Marsh (1d12)"                       # filename-derived (D100/version stripped)


def test_range_keys():
    rows = [(f"{a}-{a + 4}", f"Something rare occurs {a}.") for a in range(1, 45, 5)]  # 9 rows
    res = _result([_page(rows)], name="Loot.pdf")
    t = segment_tables(res, "Loot.pdf", set(), _cfg())[0]
    assert t.rows[0].lo == 1 and t.rows[0].hi == 5
    assert t.rows[1].lo == 6 and t.rows[1].hi == 10


def test_two_columns_merge():
    left = [(str(i), f"Left entry {i} description here.") for i in range(1, 7)]
    right = [(str(i), f"Right entry {i} description here.") for i in range(7, 13)]
    spans, y = [], 100.0
    for (kl, tl), (kr, tr) in zip(left, right, strict=False):
        spans.append(Span(text=kl, bbox=(11, y, 21, y + 8), size=10.0))
        spans.append(Span(text=tl, bbox=(26, y, 280, y + 8), size=10.0))
        spans.append(Span(text=kr, bbox=(300, y, 310, y + 8), size=10.0))
        spans.append(Span(text=tr, bbox=(315, y, 560, y + 8), size=10.0))
        y += 12
    blk = Block(text="x", bbox=(0, 100, 595, y), page=1, spans=spans, max_size=10.0)
    res = _result([PageBlocks(page=1, width=595.0, height=842.0, blocks=[blk])], name="Two.pdf")
    tables = segment_tables(res, "Two.pdf", set(), _cfg())
    assert len(tables) == 1 and len(tables[0].rows) == 12
    assert [r.lo for r in tables[0].rows] == list(range(1, 13))   # columns stitched in order


def test_multipage_stitch():
    p1 = _page([(str(i), f"First page event {i} here.") for i in range(1, 7)], page=1)
    p2 = _page([(str(i), f"Second page event {i} here.") for i in range(7, 13)], page=2)
    t = segment_tables(_result([p1, p2], name="Big.pdf"), "Big.pdf", set(), _cfg())[0]
    assert len(t.rows) == 12 and t.pages == [1, 2]


def test_ability_grid_is_not_a_table():
    # numeric "results" (a stat line) must not be mistaken for a roll table
    rows = [("20", "15"), ("17", "3"), ("14", "8"), ("12", "10"),
            ("9", "11"), ("13", "2"), ("16", "4"), ("18", "6")]
    res = _result([_page(rows)], name="Stat.pdf")
    assert segment_tables(res, "Stat.pdf", set(), _cfg()) == []


def test_embedded_flagged_needs_review_and_can_be_disabled():
    rows = [(str(i), f"Arcane backlash effect {i} occurs.") for i in range(1, 11)]
    res = _result([_page(rows)], name="Guide.pdf")
    t = segment_tables(res, "Guide.pdf", claimed_pages={1}, cfg=_cfg())[0]
    assert t.needs_review is True                             # embedded in a statblock page

    cfg = _cfg()
    cfg.tables.emit_embedded = False
    assert segment_tables(res, "Guide.pdf", claimed_pages={1}, cfg=cfg) == []


def test_catalogue_links_numbered_items():
    items = [Entity(id=f"charm-{i}", name=f"{i}. Item {i}", kind="item",
                    source_pdf="100 Charms for Familiars.pdf", pages=[i]) for i in range(1, 11)]
    tables = synthesize_catalogue_tables("100 Charms for Familiars.pdf", items, _cfg())
    assert len(tables) == 1
    t = tables[0]
    assert t.kind == "table" and t.die == "1d10" and len(t.rows) == 10
    assert t.rows[0].lo == 1 and t.rows[0].link == "charm-1"
    assert t.extra.get("catalogue") is True


def test_bestiary_is_not_a_catalogue():
    creats = [Entity(id=f"c{i}", name=f"Beast {i}", kind="creature",
                     source_pdf="Bestiary.pdf", pages=[i]) for i in range(1, 20)]
    assert synthesize_catalogue_tables("Bestiary.pdf", creats, _cfg()) == []


def test_suggest_detects_table_kind():
    from src.answer.suggest import _local_facets
    assert _local_facets("a random loot table")["kind"] == "table"
    assert _local_facets("give me a rumor for the tavern")["kind"] == "table"
    assert _local_facets("magic items for a rogue")["kind"] == "item"

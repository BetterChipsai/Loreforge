"""Page-text chunking: page-accurate passages, overlap, hard-wrap. Offline, no models."""
from __future__ import annotations

import types

from src.ingest.chunk import _split, chunk_pages


def _page(text: str, page: int):
    return types.SimpleNamespace(page=page, text=lambda t=text: t)


def _result(pages):
    return types.SimpleNamespace(pages=pages)


def test_split_packs_paragraphs_with_overlap():
    paras = "\n\n".join(f"Paragraph {i} " + "word " * 25 for i in range(6))
    chunks = _split(paras, max_chars=200, overlap=40)
    assert len(chunks) >= 3                         # packed into multiple windows
    assert all(len(c) <= 260 for c in chunks)       # ~max_chars (+overlap tail)
    assert "Paragraph 0" in chunks[0] and "Paragraph 5" in chunks[-1]


def test_split_hardwraps_oversize_paragraph():
    chunks = _split("x" * 500, max_chars=200, overlap=20)
    assert len(chunks) >= 3 and all(len(c) <= 200 for c in chunks)


def test_chunk_pages_is_page_accurate():
    res = _result([_page("The exhaustion rule works like this. " * 30, 4),
                   _page("Grappling uses an Athletics check. " * 30, 5),
                   _page("tiny", 6)])                # near-empty page skipped
    ps = chunk_pages(res, "Homebrew Rules.pdf", max_chars=300, overlap=50)
    assert ps and all(p.source_pdf == "Homebrew Rules.pdf" for p in ps)
    pages = {p.page for p in ps}
    assert pages == {4, 5}                            # page 6 skipped (too short)
    p4 = next(p for p in ps if p.page == 4)
    assert p4.citation() == "[Homebrew Rules.pdf p.4]"
    assert "exhaustion" in p4.text
    assert len({p.id for p in ps}) == len(ps)         # ids unique


def test_repeated_page_number_still_gets_unique_ids():
    text = "Rules text long enough to be kept as a passage. " * 3
    ps = chunk_pages(_result([_page(text, 5), _page(text, 5)]), "Book.pdf")
    assert len(ps) == 2 and ps[0].id != ps[1].id


def test_sibling_files_get_distinct_passage_ids():
    # a 40-char slug alone collides for sibling files that differ only near the end
    # (e.g. a folder of numbered Beastdex_vol1-NNN.pdf sheets) — the path hash keeps them apart
    res = _result([_page("Some monster sheet text that is long enough. " * 5, 1)])
    a = chunk_pages(res, "Critterdex/Creature Sheets D&D/Beastdex_vol1-001.pdf")
    b = chunk_pages(res, "Critterdex/Creature Sheets D&D/Beastdex_vol1-002.pdf")
    assert a and b and {p.id for p in a}.isdisjoint({p.id for p in b})

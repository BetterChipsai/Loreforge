"""Lightweight 5e statblock anchors + heading detection (used by the parser bake-off)."""
from __future__ import annotations

import re

from src.ingest.blocks import ParseResult

AC_RE = re.compile(r"Armor Class", re.IGNORECASE)


def count_statblocks(result: ParseResult) -> int:
    return len(AC_RE.findall(result.text()))


# label-VALUE adjacency: distinguishes a usable statblock ("Armor Class 16") from a
# parser that fragments the stat box into separate cells ("Armor Class" ... "16").
_INTACT = {
    "ac": re.compile(r"Armor Class\s+\d", re.IGNORECASE),
    "hp": re.compile(r"Hit Points\s+\d", re.IGNORECASE),
    "speed": re.compile(r"Speed\s+\d", re.IGNORECASE),
    "cr": re.compile(r"Challenge\s+[\d/]", re.IGNORECASE),
}


def count_intact_fields(result: ParseResult) -> int:
    """Number of statblock stat-lines whose label and value are adjacent (parseable)."""
    text = result.text()
    return sum(len(rx.findall(text)) for rx in _INTACT.values())


def big_font_headings(
    result: ParseResult, top_pct: float = 0.15, max_words: int = 6
) -> list[tuple[int, str, float]]:
    """Return (page, text, size) for blocks whose font size is in the top band —
    candidate entity names (stylized statblock titles)."""
    sizes = [b.max_size for p in result.pages for b in p.blocks if b.max_size > 0]
    if not sizes:
        return []
    sizes.sort()
    thresh = sizes[min(int(len(sizes) * (1 - top_pct)), len(sizes) - 1)]
    out = []
    for p in result.pages:
        for b in p.blocks:
            words = b.text.split()
            if b.max_size >= thresh and 1 <= len(words) <= max_words and any(
                c.isalpha() for c in b.text
            ):
                out.append((p.page, " ".join(b.text.split()), round(b.max_size, 1)))
    return out

"""Table-of-contents / index pages. Their lines are topic names next to page numbers, so they
match almost any question (lexically and semantically) while answering none; retrieval keeps
them out of the answer context. Purely structural, no per-book rules.
"""
from __future__ import annotations

import re

from src.ingest.entities import Entity

_PAGENUM = r"\d{1,4}(?:\s*[-–]\s*\d{1,4})?"                  # 12 / 10-12
# a line ending in a page number ('Grappling .... 365', 'Cover, 12') or a bare number
_ENDS_IN_PAGE = re.compile(
    r"^(\d{1,4}(\s*[-–]\s*\d{1,4})?|.*?(\.{2,}|,|\s)\s*\d{1,4}(\s*[-–]\s*\d{1,4})?[.,]?)$")
# ... or starting with one ('2-4  Gradford Primwell')
_TOC_LINE = re.compile(
    rf"^(?:{_PAGENUM}|{_PAGENUM}[\t .]+\S.{{0,60}}|.{{1,70}}?(?:\.{{2,}}|\t|\s)\s*{_PAGENUM}[.,]?)$")
_TOC_HEAD = re.compile(r"(?im)^\s*(table of contents|contents|index)\s*$")
_DIE_HEAD = re.compile(r"(?im)^\s*d(4|6|8|10|12|20|100)\s*$")    # a roll table's 'd100' column
_TOC_NAME = re.compile(r"(?i)\s*(table of contents|contents|index)\s*")


def is_toc_page(text: str, page: int, last_page: int) -> bool:
    """True for a contents/index page: most lines are short and end in a page number, either
    at the book's front/back edge or under a Contents/Index heading; or, under such a heading,
    lines start with a page (range). Leading numbers are only trusted under the heading, and a
    page with a die column header ('d100') needs the heading too — roll tables, menus and
    class progression tables also number their rows."""
    lines = [ln.strip() for ln in text.split("\n") if ln.strip()]
    if len(lines) < 6:
        return False
    headed = bool(_TOC_HEAD.search("\n".join(lines[:4])))
    if _DIE_HEAD.search(text) and not headed:
        return False
    ends = sum(1 for ln in lines if _ENDS_IN_PAGE.match(ln)) / len(lines)
    if headed and ends >= 0.25:
        return True
    short = sum(1 for ln in lines if len(ln) <= 45) / len(lines)
    edge = page <= max(8, 0.06 * last_page) or page >= last_page - max(4, 0.04 * last_page)
    if edge and ends >= 0.35 and short >= 0.7:
        return True
    return headed and sum(1 for ln in lines if _TOC_LINE.match(ln)) / len(lines) >= 0.25


def is_toc_entity(e: Entity, last_page: int) -> bool:
    """An entity that is a contents/index page (by name, or a 'table' parsed from one)."""
    if _TOC_NAME.fullmatch(e.name or ""):
        return True
    return e.kind == "table" and is_toc_page(e.raw_span or "", (e.pages or [0])[0], last_page)

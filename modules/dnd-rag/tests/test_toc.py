"""Table-of-contents / index page detection (kept out of the Q&A context). Synthetic pages."""
from __future__ import annotations

from src.ingest.entities import Entity
from src.retrieve.toc import is_toc_entity, is_toc_page

_CONTENTS = "\n".join(["Contents", "Introduction 4", "Grappling ....... 12", "Exhaustion ..... 14",
                       "Madness ......... 21", "Chases .......... 30", "Index ........... 95"])


def test_contents_page_with_heading_is_toc_anywhere():
    assert is_toc_page(_CONTENTS, page=50, last_page=100)


def test_page_list_at_the_front_or_back_of_a_book_is_toc():
    lines = "\n".join(["Grappling 12", "Exhaustion 14", "Madness 21", "Chases 30",
                       "Cover 33", "Traps 41", "Poison 47"])
    assert is_toc_page(lines, page=2, last_page=300)            # front matter
    assert is_toc_page(lines, page=299, last_page=300)          # back-of-book index
    assert not is_toc_page(lines, page=150, last_page=300)      # mid-book: needs a heading


def test_page_range_first_lines_under_a_heading_are_toc():
    text = "\n".join(["Table of Contents", "2-4 Gradford Primwell, the Underking",
                      "5-7 Commander Brannigan Thorne", "8-10 Lavinia the Pale",
                      "11-13 The Grey Seer", "14-16 Appendix"])
    assert is_toc_page(text, page=2, last_page=40)


def test_roll_table_with_die_header_is_not_toc():
    # regression: d100 name tables, menus and class tables at a book's front were flagged
    rows = "\n".join(["d100", "01-05 The Rusty Nail 3", "06-10 The Golden Goose 4",
                      "11-15 The Drunken Dragon 2", "16-20 The Prancing Pony 5",
                      "21-25 The Gilded Lily 6", "26-30 The Sleeping Giant 7"])
    assert not is_toc_page(rows, page=3, last_page=200)
    assert is_toc_page("Contents\n" + rows, page=3, last_page=200)   # a real TOC heading wins


def test_rules_prose_is_not_toc():
    prose = "\n".join(["Grappling", "When you want to grab a creature or wrestle with it, you "
                       "can use the Attack action to make a special melee attack.",
                       "If you're able to make multiple attacks, this attack replaces one.",
                       "The target must be no more than one size larger than you.",
                       "Using at least one free hand, you try to seize the target.",
                       "You succeed automatically if the target is incapacitated."])
    assert not is_toc_page(prose, page=2, last_page=300)
    assert not is_toc_page("Contents\nshort", page=1, last_page=10)    # too few lines


def test_toc_entities():
    toc = Entity(id="t", name="Table of Contents", kind="unknown", source_pdf="B.pdf", pages=[2])
    table = Entity(id="u", name="Statblocks", kind="table", source_pdf="B.pdf", pages=[2],
                   raw_span=_CONTENTS)
    npc = Entity(id="n", name="Commander Thorne", kind="creature", source_pdf="B.pdf", pages=[6],
                 raw_span=_CONTENTS)                     # only tables are judged by their text
    assert is_toc_entity(toc, 40) and is_toc_entity(table, 40)
    assert not is_toc_entity(npc, 40)

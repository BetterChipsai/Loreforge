"""How context assembly joins, cuts and extends book text (src/answer/context.py): every span
shown is verbatim, two spans that are not contiguous in the book are joined with an explicit
gap marker, the chunker overlap is stripped exactly, a source that stops mid-sentence says so,
and a chunk that finishes a cut sentence ranks with its start. Chunks come from the real
chunker (src.ingest.chunk._split). Offline — no model, no LLM."""
from __future__ import annotations

import re

from src.answer import context
from src.answer.context import CUT, GAP, _pack, _Piece, _pieces, _Section, _sources
from src.ingest.chunk import Passage, _split
from src.retrieve.topic import Topic
from tests._library import build_index

_OVERLAP = 200


class _Book:
    """A one-file corpus in reading order, chunked by the real chunker (max_chars, 200 overlap),
    with the production overlap rule. Same interface as context._Corpus where packing reads it."""
    overlap = _OVERLAP

    def __init__(self, pages: dict[int, str], max_chars: int = 600, cos: dict | None = None):
        self.ids: list[str] = []
        self.p: dict[str, Passage] = {}
        for page, text in pages.items():
            for k, t in enumerate(_split(text, max_chars, _OVERLAP)):
                pid = f"a-p{page}-c{k}"
                self.ids.append(pid)
                self.p[pid] = Passage(pid, "A.pdf", page, t.strip())
        self._cos = cos or {}

    def chunks(self, page: int) -> list[str]:
        return [i for i in self.ids if self.p[i].page == page]

    def text(self, pid):
        return self.p[pid].text

    def _step(self, pid, d):
        k = self.ids.index(pid) + d
        if 0 <= k < len(self.ids) and abs(self.p[self.ids[k]].page - self.p[pid].page) <= 1:
            return self.ids[k]
        return None

    def prev(self, pid):
        return self._step(pid, -1)

    def next(self, pid):
        return self._step(pid, 1)

    def order(self, pid):
        return self.ids.index(pid)

    def cos(self, pid):
        return self._cos.get(pid, 0.6)

    def vec(self, pid):
        return None

    def preload(self, seeds):
        pass

    def overlap_len(self, a, b):
        return context._Corpus.overlap_len(self, a, b)


def _ws(t: str) -> str:
    return re.sub(r"\s+", " ", t).strip()


def _spans(text: str) -> list[str]:
    """The verbatim spans of a source: its text between markers."""
    return [s for s in re.split(r"\s*\[…\]\s*", text) if s.strip()]


def _piece(b: _Book, pid: str, text: str | None = None, pri: float = 0.8, unit: str = "S0",
           start: int = 0) -> _Piece:
    return _Piece(unit, b.text(pid) if text is None else text, b.cos(pid), True, pid=pid,
                  pdf=b.p[pid].source_pdf, page=b.p[pid].page, pri=pri, start=start)


def _lines(prefix: str, n: int) -> str:
    """n prose lines that wrap mid-sentence (end in a lower-case word), like PDF text."""
    return "\n".join(f"{prefix} rule {i:02d} says the party keeps moving and then" for i in range(n))


_PAGE = ("Strange Comet Sightings\n" + _lines("Sky", 6) + "\nOn a failure, the warding\n"
         "runes flare and each sailor takes cold damage.\nChase Event table\n"
         "1 Sudden Squall drives the boats toward a sandbar.\n2 Kraken Sighted! A tentacle "
         "breaks the surface.\n"
         "3 Dead Calm makes it difficult to keep up\nspeed.\nChase Scenes\n"
         + _lines("Chase", 8) + "\nThe party fails the chase after 3 failures.")


def test_a_cut_chunk_joined_to_a_later_one_shows_the_gap(monkeypatch):
    # regression (R1, a sea-adventure book p.83): chunk c0 was cut to fit ('... On a failure,
    # the warding') and joined to c1 as if contiguous: 'On a failure, the warding to keep up
    # speed.' — a sentence that is not in the book
    b = _Book({83: _PAGE})
    c0, c1 = b.chunks(83)[:2]
    cut = b.text(c0)[: b.text(c0).index("On a failure, the warding") + 25]
    srcs = _sources([_piece(b, c1), _piece(b, c0, cut, pri=0.6)], b, 10_000)
    assert [s.ids for s in srcs] == [[c0, c1]]
    text = srcs[0].text
    assert "the warding" + GAP in text                         # the gap is explicit
    page = _ws(_PAGE)
    assert all(_ws(s) in page for s in _spans(text))            # every span is verbatim
    assert _ws(text.replace(GAP, " ")) not in page              # ... the whole is not


def test_overlap_is_stripped_exactly_and_chunks_rejoin_to_the_page():
    b = _Book({5: _PAGE})
    ids = b.chunks(5)
    assert len(ids) >= 3
    srcs = _sources([_piece(b, i) for i in ids], b, 10_000)
    assert srcs[0].text == _PAGE                                # byte-exact, nothing lost/doubled


def test_a_periodic_tail_is_never_stripped_beyond_the_chunker_overlap():
    # 'only strip text that truly repeats': in a run of identical table rows a longer suffix of
    # the previous chunk also matches the next chunk's start; stripping it would drop rows
    rows = "Rows\n" + "\n".join("ab" for _ in range(600))
    b = _Book({7: rows})
    srcs = _sources([_piece(b, i) for i in b.chunks(7)], b, 10_000)
    assert srcs[0].text == rows and srcs[0].text.count("ab") == 600


def test_a_cut_into_the_repeated_tail_still_joins_exactly():
    b = _Book({5: _PAGE})
    c0, c1 = b.chunks(5)[:2]
    full = b.text(c0)
    cut = full[: len(full) - 60]                    # ends inside the 200 chars c1 repeats
    srcs = _sources([_piece(b, c0, cut), _piece(b, c1)], b, 10_000)
    assert GAP not in srcs[0].text and _PAGE.startswith(srcs[0].text.removesuffix(CUT))


def test_a_cut_at_the_line_break_before_the_repeated_tail_is_no_gap():
    # a chunk cut at the newline right before the text the next chunk repeats is contiguous
    # with that chunk in the book: joined with the newline, not with a gap marker
    for pad in range(60):
        page = "Intro\n" + "\n".join(f"Line {i:02d} of the chase rule tells the party "
                                     f"{'very ' * (pad % 9)}{'a' * (pad // 9)} what to do and"
                                     for i in range(40))
        b = _Book({5: page})
        c0, c1 = b.chunks(5)[:2]
        full = b.text(c0)
        o = b.overlap_len(full, b.text(c1))
        if o and full[len(full) - o - 1] == "\n":
            break
    else:
        raise AssertionError("no layout where the overlap starts a line")
    cut = full[: len(full) - o - 1]
    text = _sources([_piece(b, c0, cut), _piece(b, c1)], b, 10_000)[0].text
    assert GAP not in text and page.startswith(text.removesuffix(CUT))
    # cut a word earlier, the text between is not whitespace: a real gap
    text = _sources([_piece(b, c0, cut[:-3]), _piece(b, c1)], b, 10_000)[0].text
    assert GAP in text


def test_a_cut_never_ends_mid_word():
    text = ("abcdefghij " * 100)[:705]               # no line or sentence end; ends mid-word
    cut = context._cut(text, 300)
    assert cut.endswith("abcdefghij") and text.startswith(cut) and len(cut) >= 300


def test_the_final_budget_cut_marks_the_sentence_it_stops_in():
    # the packer's estimate can be short of the exact cost (headers, markers): the final cut
    # in _sources keeps the budget and still says the sentence goes on
    b = _Book({5: _lines("Rule", 40) + "\nThe chase ends here."}, max_chars=2000)
    first = b.chunks(5)[0]
    budget = context._header("[A.pdf p.5]", 1) + 900
    srcs = _sources([_piece(b, first)], b, budget)
    text = srcs[0].text
    assert text.endswith(CUT) and b.text(first).startswith(text.removesuffix(CUT))
    assert len(text) + context._header(srcs[0].citation, 1) <= budget


def test_packing_charges_the_gap_and_the_end_marker():
    # c0 and c2 of one page, without c1: shown as one source with a GAP; the packer's cost
    # counts the header, the room for an end marker and the GAP, so an exact budget fits both
    # and one char less does not
    b = _Book({5: _lines("Rule", 40)}, max_chars=600)
    c0, _, c2 = b.chunks(5)[:3]
    hdr = context._header("[A.pdf p.5]", 1)
    exact = hdr + len(CUT) + len(b.text(c0)) + len(GAP) + len(b.text(c2))
    for budget, whole in ((exact, True), (exact - 1, False)):
        chosen = _pack([_piece(b, c0, pri=0.8), _piece(b, c2, pri=0.7)], b, budget, 0.5)
        assert [p.pid for p in chosen] == [c0, c2]
        assert (chosen[1].text == b.text(c2)) is whole, budget
    one = hdr + len(CUT) + len(b.text(c0))              # the end marker is charged up front
    assert _pack([_piece(b, c0)], b, one, 0.5)[0].text == b.text(c0)
    assert _pack([_piece(b, c0)], b, one - 1, 0.5)[0].text != b.text(c0)


def test_a_front_cut_keeps_at_least_300_chars():
    # a chunk leading into chosen text is cut from the front only when that keeps >= 300
    # chars from a line start; else it is cut at its end like any other piece
    long_line = " ".join(f"word{i:03d}" for i in range(120))          # one 959-char line
    b = _Book({5: "Intro line of the rule.\n" + long_line + "\nShort closing line here.\n"
               + _lines("Next", 12)}, max_chars=1030)
    c0, c1 = b.chunks(5)[:2]
    assert b.text(c0).endswith("Short closing line here.")
    hdr = context._header("[A.pdf p.5]", 1) + len(CUT)
    budget = hdr + len(b.text(c1)) + 450
    chosen = _pack([_piece(b, c1, pri=0.8), _piece(b, c0, pri=0.6)], b, budget, 0.5)
    assert [p.pid for p in chosen] == [c1, c0]
    assert chosen[1].start == 0 and len(chosen[1].text) >= 300


def test_a_source_that_stops_mid_sentence_says_so():
    b = _Book({5: _lines("Rule", 30) + "\nThe chase ends here."})
    first, last = b.chunks(5)[0], b.chunks(5)[-1]
    assert context._runs_on(b.text(first)) and not context._runs_on(b.text(last))
    assert _sources([_piece(b, first)], b, 10_000)[0].text == b.text(first) + CUT
    assert _sources([_piece(b, last)], b, 10_000)[0].text.endswith("The chase ends here.")
    # nothing goes on: the book ends, or the next page opens a new section with a heading
    for nxt in ({}, {6: "MOUNTED COMBAT\n" + _lines("Mount", 2)}):
        b = _Book({5: _lines("Rule", 3), **nxt})
        assert not _sources([_piece(b, b.chunks(5)[0])], b, 10_000)[0].text.endswith(CUT)
    b = _Book({5: _lines("Rule", 3), 6: "keeps going.\n" + _lines("Mount", 2)})
    assert _sources([_piece(b, b.chunks(5)[0])], b, 10_000)[0].text.endswith(CUT)


def test_no_marker_when_the_next_page_source_goes_on():
    b = _Book({5: _PAGE.rsplit("\n", 1)[0], 6: "speed and the chase goes on.\n" + _lines("N", 2)})
    last5, first6 = b.chunks(5)[-1], b.chunks(6)[0]
    assert context._runs_on(b.text(last5))
    srcs = _sources([_piece(b, last5), _piece(b, first6)], b, 10_000)
    assert [s.page for s in srcs] == [5, 6] and not srcs[0].text.endswith(CUT)


def test_a_source_never_starts_with_a_partial_line():
    # a chunk starts with the last 200 chars of the previous one, cut mid-word ('ny of the
    # loot tables'); shown without that chunk it starts at its first whole line
    b = _Book({9: _PAGE})
    c1 = b.chunks(9)[1]
    assert not _PAGE.split(b.text(c1)[:30])[0].endswith("\n")    # c1 starts mid-line
    text = _sources([_piece(b, c1)], b, 10_000)[0].text
    assert _PAGE.split(text[:40])[0].endswith("\n") and b.text(c1).endswith(
        text.removesuffix(CUT))


def test_a_cut_chunk_that_leads_into_chosen_text_keeps_its_end():
    # regression (R1): the cut kept the off-topic start of c0 and lost the part right before c1
    # (the Chase Event rows). A chunk whose next chunk is in, but not its previous one, is cut
    # from the front so it still joins that text
    b = _Book({83: _PAGE})
    c0, c1 = b.chunks(83)[:2]
    pieces = [_piece(b, c1, pri=0.8), _piece(b, c0, pri=0.6)]
    hdr = context._header("[A.pdf p.83]", 1) + len(CUT)
    budget = hdr + len(b.text(c1)) + 300           # c0 (net of the overlap) does not fit
    chosen = _pack(pieces, b, budget, 0.5)
    assert [p.pid for p in chosen] == [c1, c0]
    part = chosen[1]
    full = b.text(c0)
    assert full.endswith(part.text) and part.start == len(full) - len(part.text) > 0
    assert full[part.start - 1] in "\n " and len(part.text) >= 300
    srcs = _sources(chosen, b, budget)
    assert GAP not in srcs[0].text and _PAGE.find(srcs[0].text.removesuffix(CUT)) > 0


def test_assembled_text_is_always_verbatim(tmp_path, monkeypatch):
    # property: whatever the budget cuts, every span between markers is book text
    pages = {p: _PAGE.replace("Chase", "Grapple" if p % 2 else "Chase") for p in range(1, 6)}
    book = [Passage(f"g-p{p}-c{k}", "G.pdf", p, t.strip())
            for p, text in pages.items() for k, t in enumerate(_split(text, 600, _OVERLAP))]
    for budget in (700, 1100, 1600, 2300, 3100, 4000):
        idx = build_index(tmp_path / str(budget), monkeypatch, ["grappl", "chase", "rule"], book,
                          max_context_chars=budget)
        for q in ("How does grappling work?", "How do chases work?"):
            srcs = context.assemble(idx.cfg, idx, q)
            assert srcs
            assert sum(len(s.text) + context._header(s.citation, k)
                       for k, s in enumerate(srcs, 1)) <= budget
            for s in srcs:
                assert all(_ws(x) in _ws(pages[s.page]) for x in _spans(s.text)), (budget, q)


# --- a chunk that finishes a cut sentence -------------------------------------------------
def _two_pages(end: str, start: str) -> _Book:
    return _Book({128: "Crafting\n" + _lines("Craft", 4) + "\n" + end,
                  129: start + "\n" + _lines("Cost", 4) + "\nIt takes 20 days."}, max_chars=2000)


def test_a_continuation_ranks_with_the_chunk_it_finishes():
    # regression (R4 p.128 -> 129, R7 p.120 -> 121, R2 p.373 c0 -> c1): the section stopped
    # mid-sentence ('... has spell slots and can') because its continuation decayed below a
    # weaker new section
    for end, start, finishes in (("as long as the character can", "cast the spell.", True),
                                 ("as long as the character can.", "cast the spell.", False),
                                 ("as long as the character can", "CRAFTING ITEMS", False)):
        b = _two_pages(end, start)
        s, n = b.chunks(128)[0], b.chunks(129)[0]
        ps = _pieces([_Section("S0", "A.pdf", [s, n], {s}, {})], b, Topic("crafting"), {s: 0.8})
        assert round(ps[1].pri, 4) == (0.8 if finishes else 0.77), (end, start)


def test_chunk_boundaries_inside_sentences_are_no_distance():
    # regression (review of R7 p.121): with a one-step bonus 'If the chest is opened' (c0)
    # stayed cut — c1, which finishes it, decayed below a weaker section. A run of chunks that
    # each stop mid-sentence keeps the seed's priority; chunks that end sentences decay
    for end, want in ((" goes on and", [0.8, 0.8, 0.8, 0.8]), (" ends here.", [0.8, 0.77, 0.74, 0.71])):
        b = _Book({1: "\n".join(f"Line {i} of the rule{end}" for i in range(90))}, max_chars=600)
        run = b.chunks(1)[:4]
        ps = _pieces([_Section("S0", "A.pdf", run, {run[0]}, {})], b, Topic("rule"),
                     {run[0]: 0.8})
        assert [round(p.pri, 4) for p in ps] == want, end


def test_finishing_a_cut_sentence_beats_opening_a_weaker_section():
    for end, want in (("as long as the character can", "S0"), ("as long as it can.", "S1")):
        b = _two_pages(end, "cast the spell.")
        b.ids.append("b-p1-c0")
        b.p["b-p1-c0"] = Passage("b-p1-c0", "B.pdf", 400, "Another book's version. " * 12)
        s, n = b.chunks(128)[0], b.chunks(129)[0]
        ps = _pieces([_Section("S0", "A.pdf", [s, n], {s}, {})], b, Topic("crafting"), {s: 0.8})
        other = _piece(b, "b-p1-c0", pri=0.78, unit="S1")
        hdr = context._header("[A.pdf p.128]", 1) + len(CUT)
        budget = len(b.text(s)) + max(len(b.text(n)), len(other.text)) + 2 * hdr + 50
        chosen = _pack(ps + [other], b, budget, 0.5)
        assert [p.unit for p in chosen] == ["S0", want], end


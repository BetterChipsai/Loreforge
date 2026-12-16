"""Context assembly for grounded Q&A: which book text the LLM sees, within a char and a token
budget.

1. Candidates: BM25 top-k ∪ dense top-k passages, minus table-of-contents/index pages, scored
   score = cosine + a small BM25-rank bonus + a heading bonus (a heading line names the topic;
   more when one IS the topic). Cosines come from the stored vectors; nothing is re-encoded.
   The relevance floor stays on plain cosine.
2. Entities: statblocks among the top hybrid hits (contents/index entities dropped). CR/level
   versions of one creature are grouped: the best version verbatim, the others as compact stat
   lines. A statblock entity replaces its page's statblock chunk; that chunk comes back only if
   the entity does not fit the budget.
3. Sections: each top passage (seed) grows in reading order — the previous chunk when it holds
   the section heading (chunks ignore headings, so a heading often ends the previous chunk),
   and following chunks while they stay on topic. Seeds that touch share a section. A
   contents/index chunk never joins one.
4. Greedy packing of chunk-level pieces. A seed's priority is its score; any other piece rides
   on the best seed above it in its section, minus a decay per chunk, and is eligible only once
   its predecessor is in. A chunk that finishes the sentence its predecessor stops in (same
   page or the next, no heading opens it) is no step away: it takes its predecessor's priority,
   so a section read through mid-sentence chunk boundaries does not decay. Penalties, for every
   piece: other open sections of the same book (diversity) and high cosine to text already
   chosen from another section (MMR). A piece costs its chars and estimated tokens, plus the
   'Source k — [cite]:' header (and room for an end marker) of a new source or a GAP, minus the
   chunker overlap with a chosen neighbour; both the char budget and the token budget (what
   leaves num_predict room in the LLM window) must hold. What does not fit is skipped; the last
   piece may be cut at a line end (or, when it leads into chosen text, cut from the front so it
   still joins that text).
5. Output: one Source per section and page, sections in selection order, reading order inside.
   All text is verbatim; only the markers below are not. Chunks join exactly (only the text the
   chunker repeated is dropped); two spans that are not contiguous in the book are joined with
   GAP, and a source that stops mid-sentence while the book goes on ends with CUT. Compact stat
   lines are taken whole from their statblock (attacks as name, to-hit, damage).
"""
from __future__ import annotations

import itertools
import math
import re
from collections import defaultdict
from dataclasses import dataclass, field, replace

import numpy as np

from src.answer import llm
from src.config import Config
from src.ingest.chunk import Passage
from src.ingest.entities import Entity
from src.retrieve.toc import is_toc_entity, is_toc_page
from src.retrieve.topic import Topic, headings, is_heading

# The only non-book text in a passage source: GAP stands between two verbatim spans of a page
# that are not contiguous in the book; CUT ends a span that stops mid-sentence while the book
# goes on (the rest of the sentence is not in the context).
GAP = " […] "
CUT = " […]"

# Weights, tuned on 12 probe questions over a 336-book library and checked on 8 held-out ones
# (reports/verify/final_retrieval.md); differences of 0.01-0.02 are within that noise.
_W_LEX = 0.03            # BM25 rank r of k: + w * (1 - ln r / ln(k + 1))
_W_HEAD = 0.04           # a heading line names >= half the question's content words
_W_EXACT = 0.10          # ... and one heading line IS the topic
_DELTA = 0.07            # a following chunk joins its seed's section within this cosine ...
_LEX_RELAX = 0.05        # ... or within DELTA + this when it names the topic
_SECTION_CAP = 0.6       # a section grows to at most this share of the budget
_DECAY = 0.03            # priority lost per chunk away from the section's best seed
_DIV = 0.03              # per other open section of the same book
_RED, _RED_LO, _RED_HI = 0.10, 0.80, 0.97   # MMR on cosine to other sections' chosen text
_MIN_PARTIAL = 400       # a cut last piece keeps at least this many chars
_COMPACT_CHARS = 420     # a non-best CR/level version as compact stat lines
_ENTITY_CHARS = 1500

# Budget guard: the whole prompt (system + sources + question) must leave num_predict free in
# num_ctx, so the context is packed against a token budget as well as the char budget. Chars
# per token range from ~4.5 (prose) to ~2.3 (price/stat tables: every digit is a token), so
# tokens are estimated per pre-token (_tokens) and the estimate scaled by TOKEN_SAFETY. Exact
# Qwen2.5 counts / estimate over 150 assembled contexts (reports/verify/r2_context/tokest.py):
# median 0.97, worst 1.17 (a list of creature names: rare words split most); 1.28 for a list of
# invented names (tests/test_context_budget.py). Measured at 1.3: no prompt over num_ctx -
# num_predict (max 2838 of 3296 tokens), prose keeps the full char budget.
# The fit is Qwen2.5's; Inkling 2 Mini (the default model since Loreforge's ADR-159) has its own
# tokenizer, not refitted. At its num_ctx of 16384 with num_predict 4096 (room for thinking) the
# token budget (~9k) sits above what ask.max_context_chars fills with prose (~4-5k tokens); only
# dense tables reach it.
_TOKEN_SAFETY = 1.3
_FRAME_TOKENS = 60       # chat template, "Sources:", the question line, the answer instruction
_MIN_TOKENS = 300
# Qwen2.5's pre-token split (a word with its leading space or sign, one digit, a punctuation
# run, line breaks, spaces); BPE then splits a long, capitalised or unspaced word further
_PRETOKEN = re.compile(r"(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\r\n\w]?([^\W\d_]+)|\d"
                       r"| ?([^\s\w]+)[\r\n]*|\s*[\r\n]+|\s+(?!\S)|\s+")

_STATBLOCK = re.compile(r"Armor Class|Hit Points|\bSTR\b.*\bDEX\b", re.S)
_VERSION = re.compile(r"\s*[\(\[][^)\]]*\b(CR|Level|Lvl|Tier|Rank|Version)\b[^)\]]*[\)\]]\s*"
                      r"|\s*\bCR\s*\d+(/\d+)?\b", re.I)
_STAT_LINE = re.compile(r"^(Armor Class|Hit Points|Speed|Challenge|Saving Throws|Damage "
                        r"(Resistances?|Immunit(y|ies)|Vulnerabilit(y|ies))|Condition "
                        r"Immunit(y|ies)|Legendary Resistance)\b", re.I)
# a stat line that goes on in the next physical line ('Bludgeoning, Piercing, and')
_WRAPS = re.compile(r"(,|;|\+|\(|\b(and|or|but|from|with|not|of|to|by))\s*$", re.I)
_ATTACK = re.compile(r"([A-Z][\w' ]{2,30}?)\.?\s*(?:Melee|Ranged)[^.:]*?(?:Attack)?[:.]?\s*"
                     r"\+(\d+) to hit[^.]*?Hit: (\d+ \([^)]*\)[^.]*?damage)")


@dataclass
class Source:
    """One block of the LLM's context: verbatim book text and the citation it carries."""
    citation: str
    text: str
    source_pdf: str
    page: int
    score: float                                   # packing priority (cosine + bonuses)
    kind: str = "passage"                          # "passage" | "entity"
    ids: list[str] = field(default_factory=list)   # passage ids, or the entity id


def assemble(cfg: Config, index, question: str) -> list[Source]:
    """The answer context for a question: cited, verbatim sources within the char and token
    budgets, best section first. Empty when nothing clears the relevance floor."""
    ask = cfg.ask
    (budget, tokens), floor, k = _budget(cfg, question), ask.min_score, ask.candidate_k
    cands = index.passage_candidates(question, k)
    c = _Corpus(index, cands.qv, cands.passages, cfg.index.body_chunk_overlap)
    topic = Topic(question, df=index.term_df)

    ranked = [p for p in cands.passages if not c.is_toc(p.id)]
    score = {p.id: p.score + _lex_bonus(cands.lex_rank.get(p.id), k)
             + topic.heading_bonus(p.text, _W_HEAD, _W_EXACT) for p in ranked}
    ranked = sorted((p for p in ranked if p.score >= floor), key=lambda p: -score[p.id])

    ents = [_Piece(f"E{n}", s.text, cos, True, pdf=s.source_pdf, page=s.page, pri=s.score, src=s)
            for n, (s, cos) in enumerate(_entity_sources(cfg, index, question, topic, ranked,
                                                         score, c))]
    covered: dict[tuple[str, int], list[_Piece]] = defaultdict(list)
    for e in ents:
        covered[(e.pdf, e.page)].append(e)

    def superseded(pid: str) -> bool:            # the entity replaces its page's statblock chunk
        p = c.p[pid]
        return (p.source_pdf, p.page) in covered and _is_statblock(p.text)

    def skip(pid: str) -> bool:
        return superseded(pid) or c.is_toc(pid)

    top = [p.id for p in ranked[: ask.passage_k]]
    sections = _sections([i for i in top if not skip(i)], c, topic, skip, floor,
                         _SECTION_CAP * budget)
    pieces = _pieces(sections, c, topic, score) + ents
    for n, p in enumerate(c.p[i] for i in top if superseded(i)):   # in if its entity is not
        pieces.append(_Piece(f"F{n}", p.text, c.cos(p.id), True, pid=p.id, pdf=p.source_pdf,
                             page=p.page, pri=score[p.id],
                             instead_of=covered[(p.source_pdf, p.page)]))
    return _sources(_pack(pieces, c, budget, floor, tokens), c, budget, tokens)


def _budget(cfg: Config, question: str) -> tuple[int, float]:
    """(chars, tokens) the sources may fill: ask.max_context_chars, and the estimated tokens
    (_tokens) that leave the system prompt, the question and num_predict room in num_ctx."""
    m = cfg.models.llm
    room = (m.num_ctx - m.num_predict - _FRAME_TOKENS) / _TOKEN_SAFETY \
        - _tokens(llm._QA_SYSTEM) - _tokens(question)
    return cfg.ask.max_context_chars, max(float(_MIN_TOKENS), room)


def _tokens(text: str) -> float:
    """Estimated Qwen2.5 tokens of text, without its tokenizer: one per pre-token (a digit, a
    punctuation run, a line break, a word with its leading space), a word costing more by
    length — most when all-caps, non-ASCII or unspaced (a line start), which BPE splits more.
    Fitted to mean exact counts over the library (reports/verify/r2_context/tokfit2.py)."""
    n = 0.0
    for m in _PRETOKEN.finditer(text):
        w, p = m.group(1), m.group(2)
        if w is None:
            n += 0.85 * len(p) if p is not None and len(p) > 2 else 1
        elif not w.isascii():
            n += 1.8 + 0.28 * len(w)
        elif len(w) == 1:
            n += 1
        elif not (w.islower() or w[1:].islower()):           # all-caps or mIxEd
            n += 0.5 + 0.28 * len(w) + (0.7 if not w.isupper() else 0)
        elif w.islower() and m.group()[0] == " ":
            n += 1 + 0.1 * max(0, len(w) - 5)
        else:                                                # Capitalised, or no leading space
            n += 1 + 0.2 * max(0, len(w) - 3) + (0.4 if m.group()[0] not in (" ", w[0]) else 0)
    return n


def _lex_bonus(rank: int | None, k: int) -> float:
    return _W_LEX * (1 - math.log(rank) / math.log(k + 1)) if rank else 0.0


def _header(citation: str, n: int) -> int:
    """Prompt chars of 'Source n — [cite]:' plus the blank line between sources."""
    return len(f"Source {n} — {citation}:\n") + 2


def _header_tokens(citation: str, n: int) -> float:
    return _tokens(f"Source {n} — {citation}:\n\n\n")


def _cite(pdf: str, page: int) -> str:
    return Passage("", pdf, page, "").citation()


def _cut(text: str, min_chars: int) -> str:
    """text shortened to its last line or sentence end, else word end (at least min_chars)."""
    end = max(text.rfind("\n"), text.rfind(". ") + 1)
    if end < min_chars:
        end = max(text.rfind(" "), min_chars)
    return text[:end]


def _cut_head(text: str, room: int, min_chars: int) -> str:
    """The end of text in at most `room` chars, from its first line or sentence start in reach;
    '' if that keeps fewer than min_chars."""
    lo = len(text) - room
    if lo <= 0:
        return text
    nl, stop = text.find("\n", lo - 1), text.find(". ", lo - 2)
    start = min([i + 1 for i in (nl,) if i >= 0] + [i + 2 for i in (stop,) if i >= 0],
                default=len(text))
    return text[start:] if len(text) - start >= min_chars else ""


def _runs_on(text: str) -> bool:
    """The text stops mid-sentence: its last line ends in a lower-case letter, a comma, colon,
    semicolon or dash, and is no heading (a digit — page number, table cell — does not count)."""
    last = text.rstrip().rsplit("\n", 1)[-1].strip()
    return bool(last) and (last[-1].islower() or last[-1] in ",;:-–—") and not is_heading(last)


def _is_statblock(text: str) -> bool:
    return len(_STATBLOCK.findall(text[:900])) >= 2


# --- the passage corpus, as seen by one question ------------------------------------------
class _Corpus:
    """Passage text, reading-order neighbours and stored vectors for one question, fetched from
    the index on demand and memoised. Reading order: a page's chunks, then the next page's; a
    page without text breaks the chain (chunks never cross pages)."""

    def __init__(self, index, qv: np.ndarray, passages: list[Passage], overlap: int):
        self.index, self.qv, self.overlap = index, qv, overlap
        self.p: dict[str, Passage] = {p.id: p for p in passages}
        self._cos = {p.id: p.score for p in passages}
        self._vec: dict[str, np.ndarray | None] = {}
        self._pos: dict[str, int] = {}                # reading-order position within its file
        self._prev: dict[str, str | None] = {}
        self._next: dict[str, str | None] = {}
        self._last: dict[str, int] = {}
        self._toc: dict[str, bool] = {}

    def last_page(self, pdf: str) -> int:
        if pdf not in self._last:
            self._last[pdf] = self.index.last_page(pdf)
        return self._last[pdf]

    def is_toc(self, pid: str) -> bool:
        """A contents/index chunk: it never takes a slot, as a seed or inside a section."""
        if pid not in self._toc:
            p = self.p[pid]
            self._toc[pid] = is_toc_page(p.text, p.page, self.last_page(p.source_pdf))
        return self._toc[pid]

    def around(self, pid: str, before: int, after: int) -> list[str]:
        """Learn pid's reading-order neighbourhood; returns its ids."""
        window = self.index.reading_order(pid, before, after)
        ids = [p.id for _, p in window]
        for pos, p in window:
            self.p.setdefault(p.id, p)
            self._pos[p.id] = pos
        for a, b in zip(ids, ids[1:], strict=False):
            linked = 0 <= self.p[b].page - self.p[a].page <= 1
            self._next[a], self._prev[b] = (b, a) if linked else (None, None)
        k = ids.index(pid) if pid in ids else -1
        if k < 0:                                     # gone from the index
            self._prev[pid] = self._next[pid] = None
        else:                                         # the window hit the file's start / end
            if k < before:
                self._prev[ids[0]] = None
            if len(ids) - 1 - k < after:
                self._next[ids[-1]] = None
        return ids

    def preload(self, seeds: list[str]) -> None:
        """Each seed's neighbourhood (expansion reads a chunk back and a few forward) and the
        vectors of all of it, in a few calls."""
        ids = [i for s in seeds for i in self.around(s, 2, 6)]
        self.vectors(ids)

    def prev(self, pid: str) -> str | None:
        if pid not in self._prev:
            self.around(pid, 1, 0)
        return self._prev[pid]

    def next(self, pid: str) -> str | None:
        if pid not in self._next:
            self.around(pid, 0, 1)
        return self._next[pid]

    def order(self, pid: str) -> int:
        if pid not in self._pos:
            self.around(pid, 0, 0)
        return self._pos.get(pid, 0)

    def vectors(self, ids: list[str]) -> None:
        need = [i for i in dict.fromkeys(ids) if i not in self._vec]
        if need:
            got = self.index.passage_vectors(need)
            self._vec.update((i, got.get(i)) for i in need)

    def vec(self, pid: str) -> np.ndarray | None:
        self.vectors([pid])
        return self._vec[pid]

    def cos(self, pid: str) -> float:
        if pid not in self._cos:
            v = self.vec(pid)
            self._cos[pid] = float(v @ self.qv) if v is not None else 0.0
        return self._cos[pid]

    def text(self, pid: str) -> str:
        return self.p[pid].text

    def overlap_len(self, a: str, b: str) -> int:
        """Chars of a's tail that the chunker repeated at the start of b: the longest suffix of
        a within the overlap window that b starts with — the configured window first, so a
        periodic tail (repeated table rows) never strips more than the chunker repeated."""
        probe = b[:50]
        if len(probe) < 20:
            return 0
        for lo in (len(a) - self.overlap, len(a) - self.overlap - 120):
            j = a.find(probe, max(0, lo))
            while j >= 0 and not b.startswith(a[j:]):
                j = a.find(probe, j + 1)
            if j >= 0:
                return len(a) - j
        return 0


# --- entities -----------------------------------------------------------------------------
def base_name(name: str) -> str:
    """A creature's name without its CR/level/tier tag: 'Thorne (CR 7)' -> 'thorne'."""
    return re.sub(r"\s+", " ", _VERSION.sub(" ", name or "")).strip().lower()


def _stat_lines(raw: str) -> list[str]:
    """A statblock's stat lines (AC, HP, speed, saves, resistances, CR, ...), each rejoined
    with the physical lines it wrapped onto — while it ends mid-phrase or the next line starts
    in lower case — so a qualifier is never lost ('Damage Immunities Bludgeoning, Piercing,
    and' + 'Slashing from nonmagical attacks')."""
    def label(ln: str) -> bool:      # capitalised: a trait wrapping onto 'hit points but...' isn't
        return ln[:1].isupper() and bool(_STAT_LINE.match(ln))

    lines = [ln.strip() for ln in raw.split("\n")]
    out, i = [], 0
    while i < len(lines):
        ln, i = lines[i], i + 1
        if not label(ln):
            continue
        for _ in range(3):
            nxt = lines[i] if i < len(lines) else ""
            if not nxt or label(nxt) or not (_WRAPS.search(ln) or nxt[0].islower()):
                break
            ln, i = f"{ln} {nxt}", i + 1
        out.append(ln)
    return out


def compact_statblock(e: Entity) -> str:
    """A non-best CR/level version in a few lines from its statblock: its stat lines as printed
    (wrapped ones rejoined), the ability scores, up to three attacks as name, to-hit and damage,
    and the CR. Whole lines only, up to COMPACT_CHARS; a line that does not fit is left out."""
    raw = e.raw_span or ""
    keep = _stat_lines(raw)
    if e.abilities:
        keep.append(" ".join(f"{k} {v}" for k, v in e.abilities.items()))
    for name, to_hit, dmg in _ATTACK.findall(raw)[:3]:
        keep.append(f"{name.strip()}: +{to_hit} to hit, {dmg}")
    if e.cr_text and not any(ln.lower().startswith("challenge") for ln in keep):
        keep.append(f"Challenge {e.cr_text}")
    out = e.name
    for ln in keep:
        if len(out) + 1 + len(ln) <= _COMPACT_CHARS:
            out += "\n" + ln
    return out


def _entity_text(e: Entity) -> str:
    t = e.raw_span or e.body_text or e.name
    if e.name and e.name.lower()[:25] not in t[:200].lower():
        t = e.name + "\n" + t
    return t[:_ENTITY_CHARS]


def _entity_sources(cfg: Config, index, question: str, topic: Topic, ranked: list[Passage],
                    score: dict[str, float], c: _Corpus) -> list[tuple[Source, float]]:
    """[(source, cosine)] for the statblock entities worth a slot: the top entity_k of the
    entity_pool hybrid hits by score (cosine + BM25-rank bonus + name bonus), with cosine above
    the floor. An entity whose page's statblock chunk scored higher inherits that chunk's
    cosine/score (bge embeds a bare statblock poorly). The other CR/level versions of a chosen
    creature come along as compact stat lines."""
    floor = cfg.ask.min_score
    page_best: dict[tuple[str, int], tuple[float, float]] = {}
    for p in ranked:
        if _is_statblock(p.text):
            key = (p.source_pdf, p.page)
            page_best[key] = max(page_best.get(key, (0.0, 0.0)), (p.score, score[p.id]))
    ents = []                                    # (entity, cosine, score)
    for h, cos in index.entity_hits(question, cfg.ask.entity_pool):
        e = h.entity
        if is_toc_entity(e, c.last_page(e.source_pdf)):
            continue
        nc = topic.name_cover(e.name)
        s = cos + _lex_bonus(h.retrievers.get("fts"), cfg.retrieve.top_k) \
            + (_W_HEAD * nc if nc >= 0.5 else 0.0)
        pc, ps = page_best.get((e.source_pdf, (e.pages or [0])[0]), (0.0, 0.0))
        ents.append((e, max(cos, pc), max(s, ps)))
    ents.sort(key=lambda x: -x[2])
    top = {e.id for e, cos, _ in ents[: cfg.ask.entity_k] if cos >= floor}
    groups: dict[tuple[str, str, str], list] = {}
    for x in ents:
        groups.setdefault((x[0].source_pdf, x[0].kind, base_name(x[0].name)), []).append(x)
    out = []
    for (_, _, base), xs in groups.items():
        if not any(e.id in top for e, _, _ in xs):
            continue
        if len(xs) > 1 and any(e.name.lower() != base for e, _, _ in xs):   # versions
            best = max(xs, key=lambda x: x[2])
            cos = max(x[1] for x in xs)           # the group clears the floor if any version does
            for x in sorted(xs, key=lambda x: x[0].cr or 0):
                full = x is best
                out.append((_entity_source(x[0], _entity_text(x[0]) if full else
                                           compact_statblock(x[0]), best[2] - (0 if full else 1e-4)),
                            cos))
        else:
            out += [(_entity_source(e, _entity_text(e), s), cos) for e, cos, s in xs if e.id in top]
    return out


def _entity_source(e: Entity, text: str, score: float) -> Source:
    return Source(e.citation(), text, e.source_pdf, e.pages[0] if e.pages else 0, score,
                  "entity", [e.id])


# --- sections ----------------------------------------------------------------------------
@dataclass(eq=False)
class _Section:
    uid: str
    pdf: str
    run: list[str]                     # passage ids, reading order
    seeds: set[str]
    leads: dict[str, str]              # seed -> the chunk before it that holds its heading


def _sections(seeds: list[str], c: _Corpus, topic: Topic, skip, floor: float,
              cap: float) -> list[_Section]:
    """Grow each seed into a reading-order section: the previous chunk when it holds the topic
    heading (or is as relevant), then following chunks while they stay within DELTA of the
    seed's cosine (DELTA + LEX_RELAX if they name the topic), bridging one off-topic chunk
    (table rows), up to `cap` chars. A seed already inside a section is skipped; a section
    touching an earlier one in reading order merges into it."""
    c.preload(seeds)
    seedset, taken, units = set(seeds), set(), []
    for s in seeds:
        if s in taken:
            continue
        thr = max(floor, c.cos(s) - _DELTA)

        def joins(n: str, thr: float = thr) -> bool:
            return n in seedset or c.cos(n) >= thr or \
                (c.cos(n) >= thr - _LEX_RELAX and topic.mentioned_in(c.text(n)))

        run, lead = [s], None
        t = c.text(s)
        starts_here = any(pos < 0.25 * len(t) and topic.mentioned_in(h) for pos, h in headings(t))
        p = c.prev(s)
        if p is not None and p not in taken and not starts_here and not skip(p) and \
                (topic.heading_cover(c.text(p)) >= 0.5 or c.cos(p) >= thr):
            run.insert(0, p)
            lead = p
        cur, size = s, sum(len(c.text(i)) for i in run)
        while size < cap:
            n1 = c.next(cur)
            if n1 is None or n1 in taken or skip(n1):
                break
            if joins(n1):
                run.append(n1)
                cur, size = n1, size + len(c.text(n1)) - c.overlap
                continue
            n2 = c.next(n1)
            if n2 is not None and n2 not in taken and not skip(n2) and joins(n2) and \
                    size + len(c.text(n1)) < cap:
                run += [n1, n2]
                cur, size = n2, size + len(c.text(n1)) + len(c.text(n2)) - 2 * c.overlap
                continue
            break
        taken.update(run)
        run.sort(key=c.order)
        host = next((u for u in units if u.pdf == c.p[s].source_pdf and
                     (c.next(u.run[-1]) == run[0] or c.prev(u.run[0]) == run[-1])), None)
        if host:
            host.run = sorted(host.run + run, key=c.order)
            host.seeds.add(s)
            if lead:
                host.leads[s] = lead
        else:
            units.append(_Section(f"S{len(units)}", c.p[s].source_pdf, run, {s},
                                  {s: lead} if lead else {}))
    return units


def _trim(run: list[str], c: _Corpus, topic: Topic) -> dict[str, tuple[int, str]]:
    """Each chunk's shown span, as (offset in the chunk, text): a section starts at its topic
    heading when the text before it is off topic, and ends before a trailing off-topic
    heading."""
    span = {i: (0, c.text(i)) for i in run}
    first = span[run[0]][1]
    cut = [pos for pos, h in headings(first) if pos > 150 and topic.heading_cover(h) > 0]
    if cut and not topic.mentioned_in(first[: cut[0]]):
        span[run[0]] = (cut[0], first[cut[0]:])
    start, last = span[run[-1]]
    cut = [pos for pos, h in headings(last) if pos > 0.3 * len(last) and topic.heading_cover(h) == 0]
    if cut and not topic.mentioned_in(last[cut[-1]:]) and len(last) - cut[-1] > 120:
        span[run[-1]] = (start, last[: cut[-1]].rstrip())
    return span


def _opens_section(a: str, b: str, c: _Corpus) -> bool:
    """Chunk b, which follows chunk a, opens with a heading (in its own text, after the
    chunker overlap)."""
    own = c.text(b)
    if c.p[b].page == c.p[a].page:
        own = own[c.overlap_len(c.text(a), own):]
    return is_heading(own.lstrip().split("\n", 1)[0])


def _continues(a: _Piece, b: _Piece, c: _Corpus) -> bool:
    """Chunk b finishes the sentence chunk a stops in: b follows a in reading order (same page
    or the next), a runs on, and b opens with no heading."""
    return b.pid is not None and c.next(a.pid) == b.pid and _runs_on(a.text) and \
        not _opens_section(a.pid, b.pid, c)


# --- greedy packing ----------------------------------------------------------------------
@dataclass(eq=False)
class _Piece:
    """A chunk of a section, or a whole entity, that the packer can choose."""
    unit: str                          # section uid, "E<n>" for an entity, or "F<n>" for the
                                       # statblock chunk standing in for its page's entities
    text: str
    cos: float
    seed: bool
    pid: str | None = None             # passage id (None: entity)
    pdf: str = ""
    page: int = 0
    pri: float = 0.0
    prev: _Piece | None = None         # previous piece of the same section
    lead_for: str | None = None        # a lead-in chunk: the seed it introduces
    lead: _Piece | None = None         # a seed's lead-in piece
    src: Source | None = None          # an entity's prepared source
    start: int = 0                     # offset of text in its chunk (trimmed / cut at the front)
    near: float = 0.0                  # max cosine to chosen pieces of other sections
    # a statblock chunk standing in for its page's entities: eligible once none can be packed
    instead_of: list[_Piece] | None = None


def _pieces(sections: list[_Section], c: _Corpus, topic: Topic,
            score: dict[str, float]) -> list[_Piece]:
    out: list[_Piece] = []
    for u in sections:
        span = _trim(u.run, c, topic)
        lead_of = {ld: s for s, ld in u.leads.items()}
        ps: list[_Piece] = []
        for i in u.run:
            ps.append(_Piece(u.uid, span[i][1], c.cos(i), i in u.seeds, pid=i, pdf=u.pdf,
                             page=c.p[i].page, prev=ps[-1] if ps else None,
                             lead_for=lead_of.get(i), start=span[i][0]))
        for k, pc in enumerate(ps):       # the best seed at or above, minus DECAY per chunk
            above = [score[q.pid] - _DECAY * (k - j) for j, q in enumerate(ps[: k + 1])
                     if q.seed and q.lead_for is None]
            pc.pri = max(above) if above else pc.cos - _DECAY
        for k in range(1, len(ps)):        # a chunk boundary inside a sentence is no distance
            if _continues(ps[k - 1], ps[k], c):
                ps[k].pri = max(ps[k].pri, ps[k - 1].pri)
        for pc in ps:                      # a lead-in is taken with, and ranks as, its seed
            if pc.lead_for is not None:
                seed = next(q for q in ps if q.pid == pc.lead_for)
                pc.pri, seed.lead = seed.pri, pc
        out += ps
    return out


def _pack(pieces: list[_Piece], c: _Corpus, budget: int, floor: float,
          tokens: float = math.inf) -> list[_Piece]:
    """Greedy choice of pieces within `budget` chars and `tokens` estimated tokens."""
    chosen: list[_Piece] = []
    taken: set[_Piece] = set()
    skipped: set[_Piece] = set()
    open_units: dict[str, set[str]] = defaultdict(set)     # pdf -> sections with a chosen piece
    total, used, n_src = 0, 0.0, 0                          # chars, tokens, sources so far

    def cost(group: list[_Piece]) -> tuple[int, float, int, float]:
        """(chars, tokens) of the group's text net of the chunker overlap with chosen
        neighbours, and (chars, tokens) of the headers and markers it adds."""
        chars, toks, fc, ft = 0, 0.0, 0, 0.0
        for k, pc in enumerate(group):
            lo, hi = 0, len(pc.text)
            if pc.pid is None:
                fc += _header(pc.src.citation, n_src + 1)
                ft += _header_tokens(pc.src.citation, n_src + 1)
            else:
                before, after = c.prev(pc.pid), c.next(pc.pid)
                mates = [q for q in chosen + group
                         if q is not pc and q.unit == pc.unit and q.pid is not None]
                if any(q.pid == before and q.page == pc.page for q in mates):
                    lo = c.overlap_len(c.text(before), pc.text)
                nxt = [q for q in mates if q.pid == after and q.page == pc.page]
                if nxt and nxt[0] not in group:
                    hi -= c.overlap_len(pc.text, nxt[0].text)
                # a new source (header, room for an end marker) unless the section already has
                # one for this page (chosen, or earlier here); joined away from a neighbour: GAP
                page = [q for q in chosen + group[:k] if q.unit == pc.unit and q.page == pc.page]
                if not page:
                    cite = _cite(pc.pdf, pc.page)
                    fc += _header(cite, n_src + 1) + len(CUT)
                    ft += _header_tokens(cite, n_src + 1) + _tokens(CUT)
                elif not any(q.pid in (before, after) for q in page):
                    fc, ft = fc + len(GAP), ft + _tokens(GAP)
            text = pc.text[lo:max(lo, hi)]
            chars, toks = chars + len(text), toks + _tokens(text)
        return chars, toks, fc, ft

    def leads_into_chosen(pc: _Piece) -> bool:   # its next chunk is in, its previous is not
        mine = {q.pid for q in chosen if q.unit == pc.unit and q.page == pc.page}
        return c.next(pc.pid) in mine and c.prev(pc.pid) not in mine

    def take(group: list[_Piece]) -> None:
        for q in group:
            chosen.append(q)
            taken.add(q)
            v = c.vec(q.pid) if q.pid else None
            if v is None:
                continue
            for pc in pieces:              # MMR: closeness to other sections' chosen text
                if pc.pid and pc.unit != q.unit and (w := c.vec(pc.pid)) is not None:
                    pc.near = max(pc.near, float(v @ w))

    def eff(pc: _Piece) -> float:
        red = 0.0 if pc.pid is None else \
            _RED * min(1.0, max(0.0, (pc.near - _RED_LO) / (_RED_HI - _RED_LO)))
        return pc.pri - _DIV * len(open_units[pc.pdf] - {pc.unit}) - red

    def entity_in_play(pc: _Piece) -> bool:      # a stand-in waits while its entity may be packed
        return any(e in taken or (e not in skipped and e.cos >= floor)
                   for e in pc.instead_of or ())

    while True:
        ready = [pc for pc in pieces if pc not in taken and pc not in skipped
                 and pc.lead_for is None and not (pc.seed and pc.cos < floor)
                 and (pc.seed or (pc.prev is not None and pc.prev in taken))
                 and not entity_in_play(pc)]
        if not ready:
            break
        best = max(ready, key=eff)
        group = [best.lead, best] if best.lead is not None and best.lead not in taken else [best]
        chars, toks, fc, ft = cost(group)
        if total + chars + fc <= budget and used + toks + ft <= tokens:
            take(group)
            open_units[best.pdf].add(best.unit)
            total, used = total + chars + fc, used + toks + ft
            n_src = len({(q.unit, q.page) for q in chosen})
            continue
        # room for text (the overlap it would drop is free); tokens as chars at its density
        text_c, text_t = sum(len(q.text) for q in group), sum(_tokens(q.text) for q in group)
        room = int(min(budget - total - fc + text_c - chars,
                       (tokens - used - ft + text_t - toks) * text_c / max(text_t, 1.0)))
        if best.pid is not None and room >= _MIN_PARTIAL:      # one cut piece, then stop
            if len(group) == 2 and len(group[0].text) + _MIN_PARTIAL > room:
                group = [best]                                  # never a lead-in alone
            tail = _cut_head(best.text, room, 300) if len(group) == 1 and \
                leads_into_chosen(best) else ""
            if tail:                       # keep the end that joins the chosen text after it
                group = [replace(best, text=tail, start=best.start + len(best.text) - len(tail))]
            else:
                cut = _cut("\n".join(q.text for q in group)[:room], 300)
                if len(group) == 2 and len(cut) > len(group[0].text) + 1:
                    group = [group[0], replace(best, text=cut[len(group[0].text) + 1:])]
                else:                      # the seed's own text (a cut that ends inside the
                    group = [replace(best, text=_cut(best.text[:room], 300))]   # lead-in)
            take(group)
            break
        skipped.add(best)
    return chosen


def _end(pc: _Piece) -> int:
    """Where the piece's text ends in its chunk."""
    return pc.start + len(pc.text)


def _clean_start(pc: _Piece, c: _Corpus) -> str:
    """The piece's text from its first whole line when it opens with a partial one: a chunk
    starts with the overlap the chunker cut off the previous chunk at a fixed length, often
    mid-word ('ny of the Magic Item Tables'). Only for a piece that starts its chunk."""
    p = None if pc.start else c.prev(pc.pid)
    if p is None or c.p[p].page != pc.page:
        return pc.text
    prev = c.text(p)
    o, nl = c.overlap_len(prev, c.text(pc.pid)), pc.text.find("\n")
    return pc.text[nl + 1:] if 0 < o < len(prev) and prev[-o - 1] != "\n" and 0 <= nl < o \
        else pc.text


def _join(g: list[_Piece], c: _Corpus) -> str:
    """One page's pieces of a section (reading order) as one text. A chunk right after a piece
    shown up to the tail the chunker repeats (or into it, or up to whitespace before it)
    continues it exactly — only that repeated text is dropped; any other join is a GAP."""
    text = _clean_start(g[0], c)
    for a, b in zip(g, g[1:], strict=False):
        full, end = c.text(a.pid), _end(a)
        o = c.overlap_len(full, c.text(b.pid)) if c.next(a.pid) == b.pid and not b.start else -1
        if o > 0 and not full[end:len(full) - o].strip():      # contiguous in the book
            text += full[end:len(full) - o] + b.text[max(0, end - (len(full) - o)):]
        elif o == 0 and end == len(full):                       # no overlap: next line
            text += "\n" + b.text
        else:
            text = text.rstrip() + GAP + _clean_start(b, c).lstrip()
    return text


def _sources(chosen: list[_Piece], c: _Corpus, budget: int,
             tokens: float = math.inf) -> list[Source]:
    out: list[Source] = []
    for uid in dict.fromkeys(pc.unit for pc in chosen):      # sections in selection order
        ps = [pc for pc in chosen if pc.unit == uid]
        if ps[0].pid is None:
            out.append(ps[0].src)
            continue
        ps.sort(key=lambda pc: c.order(pc.pid))
        pages = [list(g) for _, g in itertools.groupby(ps, key=lambda pc: pc.page)]
        for k, g in enumerate(pages):
            text, last = _join(g, c), g[-1]
            after, whole = c.next(last.pid), _end(last) == len(c.text(last.pid))
            goes_on = not whole or (after is not None and not _opens_section(last.pid, after, c))
            nxt = pages[k + 1][0] if k + 1 < len(pages) else None
            flows = whole and nxt is not None and after == nxt.pid and nxt.start == 0
            if _runs_on(text) and goes_on and not flows:    # the sentence goes on, unseen
                text = text.rstrip() + CUT
            out.append(Source(_cite(g[0].pdf, g[0].page), text, g[0].pdf, g[0].page,
                              max(pc.pri for pc in g), "passage", [pc.pid for pc in g]))

    while out:                                   # exact accounting: cut or drop the weakest
        oc = sum(len(s.text) + _header(s.citation, n) for n, s in enumerate(out, 1)) - budget
        ot = sum(_tokens(s.text) + _header_tokens(s.citation, n)
                 for n, s in enumerate(out, 1)) - tokens
        if oc <= 0 and ot <= 0:
            break
        x = min((s for s in out if s.kind == "passage"), key=lambda s: s.score, default=out[-1])
        if ot > 0:                                         # the tokens over, as chars of x
            oc = max(oc, math.ceil(ot * len(x.text) / max(_tokens(x.text), 1.0)))
        keep = len(x.text) - oc - len(CUT)
        if x.kind == "passage" and keep >= 300:
            cut = _cut(x.text[:keep], 250)
            x.text = cut + CUT if _runs_on(cut) else cut
        else:
            out.remove(x)
    return out

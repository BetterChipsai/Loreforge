"""Grounded Q&A over the full text of the library (rules / lore / character / NPC).

Assembles a context of page-text sections plus the most relevant statblock entities (so
"what's this NPC's AC?" is answered from its statblock) — see `context.assemble` — then the
local LLM synthesizes an answer USING ONLY those sources, citing each `[file.pdf p.N]`.
Grounding (`llm.ground_qa`) keeps only sentences a retrieved source supports, cited (an uncited
sentence may inherit its paragraph's or list's citation when that source supports it). If two
books cover the same rule, both surface and the answer presents each. Nothing relevant →
refusal, which says where the question's distinctive words do occur (cited) instead of hinting
at a typo. No LLM reachable → the top passages are returned (still cited) — never fabricated.
"""
from __future__ import annotations

import re
import sqlite3
from dataclasses import dataclass, field

from src.answer import llm
from src.answer.context import Source, assemble
from src.config import Config
from src.retrieve import topic
from src.retrieve.search import Index

_REFUSAL = "Not in your library."
# A question word in at most this share of the library's passages (or this many) is specific to
# something — a name, a place — and worth pointing to where it occurs when nothing answers.
_RARE_SHARE, _RARE_MIN = 0.002, 25
_MENTIONS = 5                                      # pages listed for it
_WORD = re.compile(r"[^\W\d_](?:[^\W\d_]|['’-])+")   # the question's words, as topic reads them


@dataclass
class QAResult:
    kind: str                       # "answer" | "not_found"
    text: str
    sources: list[Source] = field(default_factory=list)


def answer_question(cfg: Config, index: Index, query: str) -> QAResult:
    sources = assemble(cfg, index, query)    # empty when nothing clears the relevance floor
    if not sources:
        return QAResult("not_found", _not_found(index, query))

    pairs = [(s.citation, s.text) for s in sources]
    answer = llm.answer_from_passages(cfg, query, pairs)
    if answer is None:                       # no LLM -> return the passages verbatim, cited
        return _verbatim(sources, query, no_llm=True)
    if _refused(answer):
        return QAResult("not_found", _REFUSAL, sources)
    grounded = llm.ground_qa(answer, pairs)
    if not grounded:                         # nothing survived grounding -> safe fallback
        return _verbatim(sources, query, no_llm=False)
    text = grounded + "\n\nSources:\n" + _sources_block(grounded, sources)
    if also := _uncited_books(grounded, sources, query):
        text += "\n\nAlso in your library (not covered above):\n" + also
    return QAResult("answer", text, sources)


# --- refusal ---------------------------------------------------------------------------------
def _not_found(index: Index, query: str) -> str:
    """The refusal when nothing clears the relevance floor. It never hints at a typo for words
    the library has: a question word no book contains is named as such, and when the question's
    distinctive words (rare in the library — a name, a place) occur together in some passages,
    those pages are cited. All of it is read from the full-text index; nothing is guessed."""
    q = query.strip()
    text = f"Nothing in your library answers “{q}”."
    words = topic.query_words(q)
    try:
        df = {w: _df(index, w) for w in words}
        total = index.con.execute("SELECT count(*) FROM passages").fetchone()[0]
    except (sqlite3.Error, AttributeError):
        return text + " Try rephrasing."
    if not words or any(v is None for v in df.values()):
        return text + " Try rephrasing."
    notes = []
    if missing := [re.sub(r"['’]s$", "", w) for w in words if df[w] == 0]:
        notes.append(f"{_quoted(missing)} {'does' if len(missing) == 1 else 'do'} not appear in "
                     "any book in your library.")
    rare = [w for w in words if 0 < df[w] <= max(_RARE_MIN, _RARE_SHARE * total)]
    if rare and (found := _mentions(index, rare)):
        cites, more = found
        phrases = _phrases(q, set(rare))
        verb = "is mentioned in" if len(phrases) == 1 else "are mentioned together in"
        more = f" and {more} more page{'s' if more > 1 else ''}" if more else ""
        notes.append(f"{_quoted(phrases)} {verb}: {', '.join(cites)}{more} — but none of those "
                     "passages answer it.")
    return " ".join([text, *notes]) if notes else text + " Try rephrasing."


def _df(index: Index, word: str) -> int | None:
    """How many passages hold a question word. A plain word counts every inflection of its stem
    (`Index.term_df`). The full-text index splits words at '-' and apostrophes and drops accents,
    so a word like 'half-orc', "can't" or 'Mélusine' is no single indexed term: it is counted as
    the tokenizer reads it, a phrase whose last part is a prefix ("half orc"*)."""
    s = topic.stem(word)
    if re.fullmatch(r"[a-z]+", s):
        return index.term_df(s)
    return index.con.execute("SELECT count(*) FROM passages_fts WHERE passages_fts MATCH ?",
                             ('"' + s.replace('"', '""') + '"*',)).fetchone()[0]


def _mentions(index: Index, words: list[str]) -> tuple[list[str], int] | None:
    """Pages whose text holds every one of `words` (best BM25 first): up to MENTIONS citations,
    and how many more pages there are. None if there are none."""
    terms = [f'"{s}"*' if len(s) >= 5 else f'"{s}"' for s in (topic.stem(w) for w in words)]
    try:
        rows = index.con.execute(
            "SELECT p.source_pdf, p.page FROM passages_fts JOIN passages p "
            "ON p.id = passages_fts.passage_id WHERE passages_fts MATCH ? "
            "ORDER BY bm25(passages_fts) LIMIT 500", (" AND ".join(terms),)).fetchall()
    except sqlite3.Error:
        return None
    pages = list(dict.fromkeys((r[0], r[1]) for r in rows))
    if not pages:
        return None
    return [f"[{pdf} p.{pg}]" for pdf, pg in pages[:_MENTIONS]], max(0, len(pages) - _MENTIONS)


def _phrases(query: str, rare: set[str]) -> list[str]:
    """The rare words as the question writes them, consecutive ones as one phrase:
    'Strahd von Zarovich's stats' -> ['Strahd von Zarovich']."""
    out, run = [], []
    for w in [*_WORD.findall(query), ""]:
        if w in rare:
            run.append(w)
        elif run:
            out.append(re.sub(r"['’]s$", "", " ".join(run)))
            run = []
    return out


def _quoted(items: list[str]) -> str:
    q = [f"“{x}”" for x in items]
    return q[0] if len(q) == 1 else ", ".join(q[:-1]) + " and " + q[-1]


# --- no-LLM fallback / helpers --------------------------------------------
_NO_LLM = "From your library (no LLM running — showing the sources verbatim):"
_UNVERIFIED = ("The model's answer could not be verified against your books, so here are the "
               "most relevant passages verbatim:")
# a statblock source is its stat lines, or a compact summary of a CR/level version: not verbatim
_NO_LLM_STATS = ("From your library (no LLM running — showing the sources; statblocks may be "
                 "condensed to their stat lines):")
_UNVERIFIED_STATS = ("The model's answer could not be verified against your books, so here are "
                     "the most relevant sources (statblocks may be condensed to their stat "
                     "lines):")


def _verbatim(sources: list[Source], query: str, no_llm: bool, width: int = 500) -> QAResult:
    shown = sources[:3]
    stats = any(s.kind == "entity" for s in shown)
    lead = (_NO_LLM_STATS if stats else _NO_LLM) if no_llm else \
        (_UNVERIFIED_STATS if stats else _UNVERIFIED)
    parts = [f"{s.citation} {_best_window(s.text, query, width)}" for s in shown]
    return QAResult("answer", lead + "\n\n" + "\n\n".join(parts), sources)


def _best_window(text: str, query: str, width: int) -> str:
    """The part of a passage that is most about the question (a passage often starts mid-way
    through an unrelated rule): the window covering the most of the question's topic words,
    then mentioning them most often, then mentioning them soonest — so it shows the topic's
    text, not text that merely ends at the topic word. Starts at a sentence start where
    possible, ends at a word end."""
    text = re.sub(r"\s+", " ", text).strip()
    if len(text) <= width:
        return text
    # in the question's order, not a set: a text word that matches several question words
    # ('grappled' for 'grapple' and 'grappling') counts for the one asked first, so the
    # excerpt is the same in every run of the service
    qs = list(dict.fromkeys(topic.stem(w) for w in topic.query_words(query)))
    starts = [0] + [m.end() for m in re.finditer(r"[.!?]\s+", text)]
    asked: dict[str, str | None] = {}                # word -> the question word it matches

    def score(i: int) -> tuple[int, int, int, int]:
        hits = []                                    # (offset in the window, question word)
        for m in _WORD.finditer(text, i, i + width):
            w = m.group()
            if w not in asked:                       # windows overlap: stem each word once
                s = topic.stem(w)
                asked[w] = next((q for q in qs if topic.stem_match(q, s)), None)
            if q := asked[w]:
                hits.append((m.start() - i, q))
        return len({q for _, q in hits}), len(hits), -(hits[0][0] if hits else width), -i

    best = max(starts, key=score)
    win = text[best:best + width]
    if best + width < len(text):
        cut = win.rfind(" ")
        win = (win[:cut] if cut > width // 2 else win).rstrip() + "…"
    return ("…" if best else "") + win


def _refused(answer: str) -> bool:
    return "not in your library" in answer.lower() and len(answer.strip()) < 60


def _uncited_books(grounded: str, sources: list[Source], query: str) -> str:
    """Retrieved books the answer never cites — the model may skip a second book's version of
    a rule, so the user still sees that it exists (citation + the relevant excerpt)."""
    cited = {s.source_pdf for s in sources if s.citation in grounded}
    lines, seen = [], set(cited)
    for s in sources:                                    # best-scored passage per book
        if s.source_pdf not in seen:
            seen.add(s.source_pdf)
            lines.append(f"- {s.citation} {_best_window(s.text, query, 200)}")
    return "\n".join(lines)


def _sources_block(grounded: str, sources: list[Source]) -> str:
    used, seen = [], set()
    gl = re.sub(r"\s+", "", grounded.lower())
    for s in sources:
        key = re.sub(r"\s+", "", s.citation.lower())
        if key in seen:
            continue
        if key in gl:                        # only list citations the answer actually used
            seen.add(key)
            used.append(s.citation)
    if not used:                             # defensive: list the top sources
        used = list(dict.fromkeys(s.citation for s in sources[:3]))
    return "\n".join(f"- {c}" for c in used)

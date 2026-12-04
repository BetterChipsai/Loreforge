"""Question-topic signals for ranking book text: the question's content-word stems, heading
lines, and whether a heading names (or IS) the topic.

All matching is lexical and deterministic. Headings of OCR'd books carry misreads ('CRAFTING
A Macic ITEM'), so a heading word one edit away from a question word also matches, but only
when that heading word is rare in the library relative to the question word: an OCR slip is a
sliver of the real word's occurrences, while a different real word (coven/cover, prison/poison,
phase/chase, night/light) is common in its own right.
"""
from __future__ import annotations

import re
from collections.abc import Callable

from src.answer.llm import _STOP  # the stopword list the answer grounding uses

# words that carry no topic in a question ("how does X work?", "tell me the rules for X")
_QSTOP = _STOP | {"rule", "rules", "work", "works", "happen", "happens", "tell", "explain", "get",
                  "getting", "use", "using", "much", "many", "am", "me", "my"}
_HSTOP = _STOP | {"chapter", "part", "section", "appendix"}
_TOK = re.compile(r"[^\W\d_](?:[^\W\d_]|['’-])+")      # words: letters, inner ' and -
_POSSESSIVE = re.compile(r"'s$")
_FOLD = str.maketrans({"ı": "i", "ſ": "s", "ﬁ": "fi", "ﬂ": "fl", "’": "'"})

# An edit-distance-1 heading word counts as an OCR misread of a question word only if its
# library document frequency is at most this share of the question word's ('macic' 44 vs
# 'magic' 10,269 passes; 'coven' 373 vs 'cover' 3,454 does not).
OCR_RARITY = 0.01


def stem(word: str) -> str:
    """Light English stem: possessive, -ies/-ing/-ed/-sses and plural -s come off, so
    'grappling' -> 'grappl', 'injuries' -> 'injury', 'chases' -> 'chase'."""
    w = word.lower().replace("’", "'")
    w = _POSSESSIVE.sub("", w).strip("'")
    for suf, rep in (("ies", "y"), ("ing", ""), ("edly", ""), ("ed", ""), ("sses", "ss")):
        if w.endswith(suf) and len(w) - len(suf) >= 4:
            return w[: -len(suf)] + rep
    if w.endswith("s") and not w.endswith(("ss", "us", "is")) and len(w) >= 5:
        w = w[:-1]
    return w


def stem_match(a: str, b: str) -> bool:
    """Same stem, or one a prefix of the other sharing >= 4 chars (chase/chases, grappl/grapple)."""
    if a == b:
        return True
    return min(len(a), len(b)) >= 4 and (a.startswith(b) or b.startswith(a))


def _is_stop(word: str) -> bool:
    w = word.lower().replace("’", "'")
    return w.strip("'") in _QSTOP or _POSSESSIVE.sub("", w) in _QSTOP


def query_words(question: str) -> list[str]:
    """The question's content words (all its words if every one is a stopword)."""
    words = _TOK.findall(question)
    return [w for w in words if not _is_stop(w)] or words


def fts_query(question: str) -> str:
    """FTS5 query: the question's content words, light-stemmed, OR-ed; stems of 5+ chars are
    prefix terms ('grappling' -> "grappl"*). A word its stem term would not match is kept as
    typed too — a short stem stays exact ('ranged' -> "rang" OR "ranged", 'items' -> "item" OR
    "items") and -ies leaves the prefix ('injuries' -> "injury"* OR "injuries"). Every term is
    quoted, so the user's text can never inject FTS syntax."""
    parts = []
    for w in query_words(question):
        s, typed = stem(w), w.lower().replace("’", "'")
        prefix = len(s) >= 5
        parts.append(f'"{s}"*' if prefix else f'"{s}"')
        if not (typed.startswith(s) if prefix else typed == s):
            parts.append(f'"{typed}"')
    return " OR ".join(dict.fromkeys(parts)) or '""'


# --- heading lines ------------------------------------------------------------------------
def is_heading(line: str) -> bool:
    """A short Title/UPPER-case line with no terminal punctuation that is not a table row."""
    s = line.strip()
    if not (3 <= len(s) <= 60) or s[-1] in ".,;:!?)”\"'-–" or not s[0].isupper():
        return False
    words = s.split()
    if len(words) > 7 or sum(ch.isdigit() for ch in s) > 2:
        return False
    letters = [ch for ch in s if ch.isalpha()]
    if len(letters) < 3:
        return False
    upper = sum(ch.isupper() for ch in letters) / len(letters)
    caps = sum(1 for w in words if w[0].isupper() or len(w) <= 3) / len(words)
    return upper >= 0.6 or (caps >= 0.99 and len(words) <= 5)


def headings(text: str) -> list[tuple[int, str]]:
    """(char offset, line) of each heading line. A heading follows a finished sentence,
    another heading, a number or the start of the text."""
    out, pos, after_break = [], 0, True
    for ln in text.split("\n"):
        s = ln.strip()
        if after_break and is_heading(s):
            out.append((pos, s))
        after_break = not s or s[-1] in ".!?:”\"')" or s[-1].isdigit() or is_heading(s)
        pos += len(ln) + 1
    return out


def _lev1(a: str, b: str) -> bool:
    """Edit distance <= 1."""
    if abs(len(a) - len(b)) > 1:
        return False
    if len(a) == len(b):
        return sum(x != y for x, y in zip(a, b, strict=True)) <= 1
    if len(a) > len(b):
        a, b = b, a
    i = 0
    while i < len(a) and a[i] == b[i]:
        i += 1
    return a[i:] == b[i + 1:]


class Topic:
    """A question's topic: its content-word stems, matched against text and heading lines.

    `df(stem)` -> how many library passages contain the stem (None if unknown); it gates the
    OCR-tolerant heading match. Without it, heading words must match exactly (up to stem)."""

    def __init__(self, question: str, df: Callable[[str], int | None] | None = None):
        self.stems = {stem(w) for w in query_words(question)}
        self._df = df
        self._ocr: dict[tuple[str, str], bool] = {}

    def _ocr_misread(self, q: str, h: str) -> bool:
        """Heading word h is one edit from question word q and rare relative to it."""
        if min(len(q), len(h)) < 5 or not _lev1(q, h):
            return False
        if (q, h) not in self._ocr:
            dq = self._df(q) if self._df else None
            dh = self._df(h) if self._df else None
            self._ocr[(q, h)] = dq is not None and dh is not None and \
                dh <= OCR_RARITY * max(1, dq)
        return self._ocr[(q, h)]

    def _loose(self, q: str, h: str) -> bool:
        return stem_match(q, h) or self._ocr_misread(q, h)

    def _strict(self, q: str, h: str) -> bool:
        """Same word up to inflection or an OCR misread; not a prefix (crafter != craft)."""
        return q == h or stem(q) == stem(h) or self._ocr_misread(q, h)

    @staticmethod
    def _heading_words(line: str) -> list[str]:
        return [stem(w) for w in _TOK.findall(line.translate(_FOLD).lower()) if w not in _HSTOP]

    def mentioned_in(self, text: str) -> bool:
        """Any of the question's content words appears in the text (up to stem/prefix)."""
        words = {stem(w) for w in _TOK.findall(text)}
        return any(stem_match(a, b) for a in self.stems for b in words)

    def name_cover(self, name: str) -> float:
        """Share of the question's content words found in a name."""
        words = {stem(w) for w in _TOK.findall(name or "")}
        return sum(any(stem_match(a, b) for b in words) for a in self.stems) / \
            max(1, len(self.stems))

    def heading_cover(self, text: str) -> float:
        """Best share of the question's content words named by ONE heading line of the text."""
        best = 0.0
        for _, h in headings(text):
            hw = self._heading_words(h)
            if hw:
                cov = sum(any(self._loose(a, b) for b in hw) for a in self.stems)
                best = max(best, cov / max(1, len(self.stems)))
        return best

    def exact_heading(self, text: str) -> str | None:
        """A heading line that IS the topic: every heading content word is a question word and
        every question content word is in the heading ('CRAFTING A Macic ITEM' for 'How does
        crafting magic items work?', 'Exhaustion', 'CHASES')."""
        for _, h in headings(text):
            hw = self._heading_words(h)
            if hw and all(any(self._strict(a, b) for a in self.stems) for b in hw) and \
                    all(any(self._strict(a, b) for b in hw) for a in self.stems):
                return h
        return None

    def heading_bonus(self, text: str, w_head: float, w_exact: float) -> float:
        """w_head when a heading line covers >= half the topic, + w_exact when one IS it."""
        if self.heading_cover(text) < 0.5:
            return 0.0
        return w_head + (w_exact if self.exact_heading(text) else 0.0)

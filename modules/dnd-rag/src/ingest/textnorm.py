"""Text normalization + a wordlist-free text-quality heuristic.

`normalize_name` powers the exact/alias/fuzzy matching stages.
`text_quality_ratio` distinguishes a trustworthy text layer from a *corrupt* one
(text drawn over art with scrambled reading order, e.g. `100 Cursed Items`).
"""
from __future__ import annotations

import re
import unicodedata

_UMLAUT_MAP = {
    "ä": "ae", "ö": "oe", "ü": "ue", "ß": "ss",
    "Ä": "ae", "Ö": "oe", "Ü": "ue",
    "à": "a", "á": "a", "â": "a", "é": "e", "è": "e", "ê": "e",
    "î": "i", "ï": "i", "ô": "o", "û": "u", "ç": "c", "ñ": "n",
}

_PUNCT_RE = re.compile(r"[^\w\s]", flags=re.UNICODE)
_WS_RE = re.compile(r"\s+")
_CONSONANT_RUN_RE = re.compile(r"[bcdfghjklmnpqrstvwxzßBCDFGHJKLMNPQRSTVWXZ]{6,}")
_VOWEL_RE = re.compile(r"[aeiouyäöüàáâéèêîïôûAEIOUY]")
_ALPHA_TOKEN_RE = re.compile(r"[A-Za-zÄÖÜäöüß]+")


def expand_umlauts(s: str) -> str:
    return "".join(_UMLAUT_MAP.get(ch, ch) for ch in s)


def normalize_name(
    s: str,
    *,
    casefold: bool = True,
    strip_punct: bool = True,
    nfkd: bool = True,
    umlaut_expand: bool = True,
    collapse_ws: bool = True,
) -> str:
    """Normalize a name for matching. Order matters: expand umlauts before NFKD
    so 'ä' -> 'ae' (not 'a')."""
    if umlaut_expand:
        s = expand_umlauts(s)
    if nfkd:
        s = unicodedata.normalize("NFKD", s)
        s = "".join(ch for ch in s if not unicodedata.combining(ch))
    if casefold:
        s = s.casefold()
    if strip_punct:
        s = _PUNCT_RE.sub(" ", s)
    if collapse_ws:
        s = _WS_RE.sub(" ", s).strip()
    return s


def _token_plausible(tok: str, max_len: int = 25) -> bool:
    """A heuristic 'is this a real word' check (no wordlist needed)."""
    if len(tok) > max_len:
        return False
    if not _VOWEL_RE.search(tok):
        return False
    if _CONSONANT_RUN_RE.search(tok):
        return False
    return True


def text_quality_ratio(text: str, sample_tokens: int = 400) -> float:
    """Fraction of alpha tokens that look like real words. 1.0 = clean, ~0 = scrambled.

    Returns 1.0 for empty/near-empty text (routing uses char count for that case).
    """
    tokens = _ALPHA_TOKEN_RE.findall(text)
    tokens = [t for t in tokens if len(t) >= 2]
    if not tokens:
        return 1.0
    tokens = tokens[:sample_tokens]
    good = sum(1 for t in tokens if _token_plausible(t))
    return good / len(tokens)

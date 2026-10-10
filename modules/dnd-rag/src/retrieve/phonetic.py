"""Phonetic keys: Double Metaphone (English) + Kölner Phonetik (German).

Both are small, inspectable algorithms so typos/misspellings resolve across
spelling systems (e.g. 'aple dragn' -> Apple Dragon; German umlaut variants).
"""
from __future__ import annotations

from src.ingest.textnorm import expand_umlauts


def double_metaphone(word: str) -> tuple[str, str]:
    try:
        from metaphone import doublemetaphone

        return doublemetaphone(word)
    except Exception:
        return ("", "")


# --- Kölner Phonetik (German) -------------------------------------------------
def koelner(word: str) -> str:
    """Kölner Phonetik code for a word. Digits 0-8; adjacent duplicates and 0s
    (except a leading 0) removed."""
    w = expand_umlauts(word).lower()
    w = "".join(c for c in w if c.isalpha())
    if not w:
        return ""
    codes: list[str] = []
    prev = ""
    for i, c in enumerate(w):
        nxt = w[i + 1] if i + 1 < len(w) else ""
        code = _koelner_char(c, prev, nxt, i == 0)
        codes.append(code)
        prev = c
    # collapse duplicates, drop 0s except leading
    out = []
    last = None
    for i, code in enumerate(codes):
        if code == last:
            continue
        if code == "0" and i != 0:
            last = code
            continue
        out.append(code)
        last = code
    return "".join(out)


def _koelner_char(c: str, prev: str, nxt: str, first: bool) -> str:
    if c in "aeijouy":
        return "0"
    if c == "b":
        return "1"
    if c == "p":
        return "3" if nxt == "h" else "1"
    if c in "dt":
        return "8" if nxt in "csz" else "2"
    if c in "fvw":
        return "3"
    if c in "gkq":
        return "4"
    if c == "c":
        if first and nxt in "ahkloqrux":
            return "4"
        if nxt in "ahkoqux":
            return "4"
        if prev in "sz":
            return "8"
        return "8" if not first else "4"
    if c == "x":
        return "48" if prev not in "ckq" else "8"
    if c == "l":
        return "5"
    if c in "mn":
        return "6"
    if c == "r":
        return "7"
    if c in "sz":
        return "8"
    return ""


def phonetic_keys(word: str) -> set[str]:
    dm = double_metaphone(word)
    keys = {k for k in dm if k}
    k = koelner(word)
    if k:
        keys.add("K" + k)  # namespace German codes so they don't collide with DM
    return keys

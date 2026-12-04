"""Phonetic keys pinned on invented words: every branch of the Kölner Phonetik letter rules
(the 'c' rules in each position above all), the Double Metaphone pair, and the key set the
name cascade compares. Keys decide which names match, so each value here is frozen."""
from __future__ import annotations

import itertools

import pytest

from src.retrieve.phonetic import double_metaphone, koelner, phonetic_keys

_KOELNER = {
    # 'c': first letter before a/h/k/l/o/q/r/u/x or at the word's end -> 4; otherwise 8
    "c": "4", "ca": "4", "ch": "4", "ck": "4", "cl": "45", "co": "4", "cq": "4", "cr": "47",
    "cu": "4", "cx": "48", "ce": "8", "ci": "8", "cy": "8", "cs": "8", "cz": "8", "cc": "84",
    "cn": "86", "cm": "86", "ct": "8", "cb": "81",
    # 'c' inside a word: before a/h/k/o/q/u/x or at the end -> 4; otherwise 8, also after s/z
    "aca": "04", "ach": "04", "ack": "04", "aco": "04", "acu": "04", "acx": "048", "ac": "04",
    "ace": "08", "aci": "08", "acl": "085", "acr": "087", "acn": "086", "act": "08", "sca": "84",
    "sco": "84", "sce": "8", "scl": "85", "scr": "87", "sc": "84", "zce": "8", "zca": "84",
    "tc": "84", "tce": "8", "lce": "58", "nci": "68", "rcl": "785", "ecce": "08", "acce": "08",
    "acca": "084", "scc": "84", "chc": "44", "cech": "84",
    # the other letters (a leading x is 8, a final d/t is 8, h separates equal codes)
    "x": "8", "ax": "048", "kx": "48", "qx": "48", "gx": "448", "xx": "848", "xc": "84",
    "phon": "36", "pan": "16", "pf": "13", "b": "1", "dt": "28", "td": "28", "ds": "8", "tz": "8",
    "dc": "84", "d": "8", "t": "8", "da": "2", "ahha": "0", "aha": "0", "haha": "", "fvw": "3",
    "glq": "454", "gkq": "4", "mnr": "67", "lsz": "58", "ohne": "06", "ll": "5", "aeijouy": "0",
    "bab": "11", "baab": "11", "bhb": "11",
    # umlauts expand first; anything that is not a letter is ignored
    "Müller": "657", "Jäger": "047", "Straße": "8278", "MÜLLER": "657", "Mül-ler 7": "657",
    "": "", "123": "", "?!": "", " ": "",
    # whole names: the code runs across the space
    "Thornback Schreiter": "2761484727", "Fysh Knight": "384648", "Cinderhorn": "862776",
    "Cinder Horn": "862776", "Marsh Warden": "6783726", "Gloomcap Owlbear": "456413517",
}


@pytest.mark.parametrize("word", sorted(_KOELNER))
def test_koelner_codes(word):
    assert koelner(word) == _KOELNER[word]


def test_koelner_c_rules_over_every_short_word():
    """Every word of up to 4 letters over the letters the 'c' rules name (and a few more), against
    the rule in one sentence: 'c' is 4 before a/h/k/o/q/u/x or at the word's end, and as the
    first letter also before l/r; otherwise it is 8."""
    def code(c, prev, nxt, first):          # the letter table, 'c' by the sentence above
        if c == "c":
            return "4" if nxt in "ahkoqux" or (first and nxt in "lr") else "8"
        return {"a": "0", "e": "0", "o": "0", "u": "0", "h": "", "k": "4", "q": "4", "l": "5",
                "r": "7", "s": "8", "z": "8", "t": "8" if nxt in "csz" else "2",
                "x": "8" if prev in "ckq" else "48"}[c]         # a leading x is 8 too

    def reference(w):
        codes = [code(c, w[i - 1] if i else "", w[i + 1] if i + 1 < len(w) else "", i == 0)
                 for i, c in enumerate(w)]
        out, last = [], None
        for i, cd in enumerate(codes):
            if cd == last:
                continue
            last = cd
            if cd != "0" or i == 0:
                out.append(cd)
        return "".join(out)

    n = 0
    for size in (1, 2, 3, 4):
        for letters in itertools.product("acehkloqrsuxzt", repeat=size):
            w = "".join(letters)
            if "c" in w:
                assert koelner(w) == reference(w), w
                n += 1
    assert n > 10000


def test_double_metaphone_pairs_and_its_fallback(monkeypatch):
    assert double_metaphone("Jäger") == ("JKR", "AJR")
    assert double_metaphone("lsz") == ("LS", "LX")
    assert double_metaphone("Thornback Schreiter") == ("0RNPKXRTR", "TRNPKXRTR")
    assert double_metaphone("") == ("", "") and double_metaphone("123") == ("", "")
    import metaphone

    def broken(word):
        raise ValueError(word)

    monkeypatch.setattr(metaphone, "doublemetaphone", broken)
    assert double_metaphone("Cinderhorn") == ("", "")
    assert phonetic_keys("Cinderhorn") == {"K862776"}            # Kölner key alone


def test_phonetic_keys_are_the_metaphone_codes_plus_a_prefixed_koelner_code():
    assert phonetic_keys("Jäger") == {"JKR", "AJR", "K047"}
    assert phonetic_keys("Fysh Knight") == {"FXKNT", "K384648"}
    assert phonetic_keys("ce") == {"S", "K8"} and phonetic_keys("c") == {"K", "K4"}
    assert phonetic_keys("haha") == {"HH"}                       # an empty Kölner code adds no key
    assert phonetic_keys("") == set() and phonetic_keys("?! 42") == set()

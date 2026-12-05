"""`_clean`, the glyph normalisation every segmenter regex runs behind: the glyph table, the
control characters, NFC, the fraction glyphs and the order they apply in.

Invented text only — no PDFs, no models (offline-safe).
"""
from __future__ import annotations

import random
from unicodedata import normalize

import pytest

from src.ingest.segment import _CTRL, _FRACTION, _FRACTIONS, _GLYPHS, _clean, parse_creature


@pytest.mark.parametrize("raw, clean", [
    ("", ""),
    ("plain words, 12 (+1) and a tab\there\nnext line", "plain words, 12 (+1) and a tab\there\nnext line"),
    ("8 (−1)", "8 (-1)"),                      # U+2212 minus
    ("rows 1–4", "rows 1-4"),                  # en dash
    ("moss — and more moss", "moss - and more moss"),   # em dash
    ("the hound’s nose", "the hound's nose"),
    ("‘ware the fen", "'ware the fen"),
    ("Armor\u00a0Class\u00a013", "Armor Class 13"),  # no-break space
    ("Nip\uf0d7. It nips.", "Nip. It nips."),       # a private-use bullet is dropped
    ("ﬁreﬂy ﬂask", "firefly flask"),  # fi / fl ligatures
    ("cafe\u0301", "café"),                    # NFC: e + combining acute -> one letter
    ("거울 mirror", "거울 mirror"),                   # other scripts pass through
])
def test_glyph_table(raw, clean):
    assert _clean(raw) == clean


@pytest.mark.parametrize("raw, clean", [
    ("a\x00b\x08c\x0bd\x1fe\x7ff", "a b c d e f"),   # C0 controls and DEL become a space
    ("tab\tand\nnewline stay", "tab\tand\nnewline stay"),
    ("Armor Class\x0313", "Armor Class 13"),
    ("−1\x03−2", "-1 -2"),                 # controls beside non-ASCII text too
])
def test_control_characters(raw, clean):
    assert _clean(raw) == clean


@pytest.mark.parametrize("raw, clean", [
    ("Challenge ½ (100 XP)", "Challenge 1/2 (100 XP)"),
    ("¼", "1/4"),
    ("⅛ of a pound", "1/8 of a pound"),
    ("½¼", "1/21/4"),                      # each glyph is judged by what stood before it
    ("weighs 2½ pounds", "weighs 2½ pounds"),   # after a digit: a mixed number, kept
    ("2\x03½", "2 1/2"),                        # the control is a space by the time fractions are read
    ("2\uf0d7½", "2½"),                    # ... and a dropped glyph has left the digit beside it
    ("−½", "-1/2"),
    ("no fraction, only café", "no fraction, only café"),
])
def test_fractions_apply_after_the_other_cleanups(raw, clean):
    assert _clean(raw) == clean


# --- the shortcuts ------------------------------------------------------------------------------
# `_clean` skips NFC, the glyph table and the fractions for ASCII text, and the fraction pattern
# for text holding no fraction glyph. Both are only right while the tables stay as they are here.
def _clean_in_full(s: str) -> str:
    """Every step of the cleanup, run whatever the text holds."""
    s = normalize("NFC", _CTRL.sub(" ", s))
    for glyph, plain in _GLYPHS.items():
        s = s.replace(glyph, plain)
    return _FRACTION.sub(lambda m: _FRACTIONS[m.group(1)], s)


# new with the cleanup (not a pin of older behaviour): guards the fast path
def test_no_glyph_or_fraction_can_be_found_in_ascii_text():
    # a key the ASCII shortcut may skip holds at least one non-ASCII character, so no ASCII text
    # contains it (an empty key, found in every text, is ASCII as well)
    for key in (*_GLYPHS, *_FRACTIONS):
        assert not key.isascii(), ascii(key)
    # ... and the fraction pattern finds nothing in ASCII text either, whatever stands before
    ascii_chars = [chr(c) for c in range(128)]
    assert not [a + b for a in ascii_chars for b in ascii_chars if _FRACTION.search(a + b)]
    assert all(normalize("NFC", c) == c for c in ascii_chars)


# new with the cleanup (not a pin of older behaviour): guards the fast path
def test_fraction_pattern_accepts_exactly_the_keys_of_the_fraction_table():
    # the pattern is skipped for text holding none of the table's keys: every character it
    # accepts has to be one (each stands after a letter here, so nothing hides behind a digit)
    every_char = "x".join(chr(c) for c in range(0x110000))
    assert set(_FRACTION.findall(every_char)) == set(_FRACTIONS)


# new with the cleanup (not a pin of older behaviour): guards the fast path
def test_cleanup_with_and_without_its_shortcuts_agrees_on_generated_text():
    rng = random.Random(5206)
    plain = ["", " ", "\t", "\n", "Armor Class", "12", "7", "(+1)", "1/2", "-", "--", "'", "fi",
             "fl", "e", "a", ".", "x", "\x00", "\x03", "\x1f", "\x7f"]
    odd = [*_GLYPHS, *_FRACTIONS, "\u0301", "\u0308", "\u00e9", "\u00c5", "\u212b", "\u00df",
           "\u2153", "\u00be", "\uac70", "\u2003", "\u200b", "\uf0b7", "\U0001f409"]
    texts = ["".join(chr(c) for c in range(128)), *plain, *odd]
    for _ in range(4000):
        pieces = plain if rng.random() < 0.4 else plain + odd * 2
        texts.append("".join(rng.choice(pieces) for _ in range(rng.randrange(1, 14))))
    for _ in range(1000):
        texts.append("".join(chr(rng.randrange(128)) for _ in range(rng.randrange(1, 40))))
    for text in texts:
        assert _clean(text) == _clean_in_full(text), ascii(text)
    # the generator reaches each branch: ASCII text, text with a fraction glyph and text without
    ascii_texts = [t for t in texts if t.isascii()]
    with_fraction = [t for t in texts if any(f in t for f in _FRACTIONS)]
    assert len(ascii_texts) > 1500 and len(with_fraction) > 1000
    assert len(texts) - len(ascii_texts) - len(with_fraction) > 300
    assert sum(_clean(t) != t for t in ascii_texts) > 500      # the control characters
    assert sum(_clean(t) != t for t in texts if not t.isascii()) > 1500


def test_statblock_printed_with_typographic_glyphs_parses_like_plain_text():
    lines = ["Small fey, chaotic good",
             "Armor\u00a0Class\u00a013 (bark)",
             "Hit Points 18 (4d6\u00a0+\u00a04)",
             "STR", "DEX", "CON", "INT", "WIS", "CHA",
             "8 (−1)", "16 (+3)", "12 (+1)", "7 (−2)", "14 (+2)", "10 (+0)",
             "Challenge ¼ (50 XP)",
             "Briar’s Kiss. The sprite’s touch stings — brieﬂy."]
    ent = parse_creature("Briar Sprite", lines, "B.pdf", [3], "digital", None, "\n".join(lines))
    assert (ent.ac, ent.ac_text, ent.hp, ent.hp_text) == (13, "13 (bark)", 18, "18 (4d6 + 4)")
    assert ent.abilities == {"STR": 8, "DEX": 16, "CON": 12, "INT": 7, "WIS": 14, "CHA": 10}
    assert (ent.cr, ent.cr_text) == (0.25, "1/4 (50 XP)")
    assert [(t.name, t.text) for t in ent.traits] == [
        ("Briar's Kiss", "The sprite's touch stings - briefly.")]

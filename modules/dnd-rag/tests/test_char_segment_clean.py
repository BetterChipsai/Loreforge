"""`_clean`, the glyph normalisation every segmenter regex runs behind: the glyph table, the
control characters, NFC, the fraction glyphs and the order they apply in.

Invented text only — no PDFs, no models (offline-safe).
"""
from __future__ import annotations

import pytest

from src.ingest.segment import _clean, parse_creature


@pytest.mark.parametrize("raw, clean", [
    ("", ""),
    ("plain words, 12 (+1) and a tab\there\nnext line", "plain words, 12 (+1) and a tab\there\nnext line"),
    ("8 (−1)", "8 (-1)"),                      # U+2212 minus
    ("rows 1–4", "rows 1-4"),                  # en dash
    ("moss — and more moss", "moss - and more moss"),   # em dash
    ("the hound’s nose", "the hound's nose"),
    ("‘ware the fen", "'ware the fen"),
    ("Armor Class 13", "Armor Class 13"),  # no-break space
    ("Nip. It nips.", "Nip. It nips."),       # a private-use bullet is dropped
    ("ﬁreﬂy ﬂask", "firefly flask"),  # fi / fl ligatures
    ("café", "café"),                    # NFC: e + combining acute -> one letter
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
    ("2½", "2½"),                    # ... and a dropped glyph has left the digit beside it
    ("−½", "-1/2"),
    ("no fraction, only café", "no fraction, only café"),
])
def test_fractions_apply_after_the_other_cleanups(raw, clean):
    assert _clean(raw) == clean


def test_statblock_printed_with_typographic_glyphs_parses_like_plain_text():
    lines = ["Small fey, chaotic good",
             "Armor Class 13 (bark)",
             "Hit Points 18 (4d6 + 4)",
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

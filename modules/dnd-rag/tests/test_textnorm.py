"""Normalization + text-quality heuristic tests."""
from __future__ import annotations

from src.ingest.textnorm import expand_umlauts, normalize_name, text_quality_ratio


def test_umlaut_expand():
    # expand_umlauts only expands diacritics; casefolding is done in normalize_name
    assert expand_umlauts("Talgdrache") == "Talgdrache"
    assert expand_umlauts("Ähre") == "aehre"
    assert expand_umlauts("Größe") == "Groesse"
    assert normalize_name("Größe") == "groesse"


def test_normalize_name_case_punct_ws():
    assert normalize_name("  Dragon, Tallow!! ") == "dragon tallow"
    assert normalize_name("Cinderhorn   Dragon") == "cinderhorn dragon"


def test_normalize_cross_lingual_umlaut():
    # Talgdrache normalizes stably; umlaut names expand deterministically
    assert normalize_name("Rüstungsdrache") == "ruestungsdrache"


def test_text_quality_clean_prose_high():
    prose = ("The lantern drake is a docile creature that tends old mills and "
             "protects the millstones from rust throughout the seasons.")
    assert text_quality_ratio(prose) > 0.8


def test_text_quality_scrambled_low():
    # an invented sentence with its letters shuffled, like text drawn over art in a scan
    scrambled = ("flwphdmmesaanedsotkotnraeeeellaeLsldhtDeeaienwxlbTarrenhh"
                 "heolulnucurnituulehrmlsaleresbabylsetehivtdcluytmlbEina")
    assert text_quality_ratio(scrambled) < 0.55

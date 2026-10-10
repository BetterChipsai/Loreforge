"""Normalization + text-quality heuristic tests."""
from __future__ import annotations

from src.ingest.textnorm import expand_umlauts, normalize_name, text_quality_ratio


def test_umlaut_expand():
    # expand_umlauts only expands diacritics; casefolding is done in normalize_name
    assert expand_umlauts("Apfeldrache") == "Apfeldrache"
    assert expand_umlauts("Äpfel") == "aepfel"
    assert expand_umlauts("Größe") == "Groesse"
    assert normalize_name("Größe") == "groesse"


def test_normalize_name_case_punct_ws():
    assert normalize_name("  Dragon, Apple!! ") == "dragon apple"
    assert normalize_name("Aconite   Dragon") == "aconite dragon"


def test_normalize_cross_lingual_umlaut():
    # Apfeldrache normalizes stably; umlaut names expand deterministically
    assert normalize_name("Rüstungsdrache") == "ruestungsdrache"


def test_text_quality_clean_prose_high():
    prose = ("The apple dragon is a docile creature that tends orchards and "
             "protects the trees from blight throughout the seasons.")
    assert text_quality_ratio(prose) > 0.8


def test_text_quality_scrambled_low():
    # the real corrupt-text sample from 100 Cursed Items p.line 60
    scrambled = ("rGibshTmeeeahoseesbiriksnsueatsfepcejetoarhhaeagwreikfsgsteepeeowrruddmaeAl"
                 "bneabxoypdlebofoaagiotnsthlmdtoewlhsreaitybiadgatlxhohionnenloteyehidtcdshel")
    assert text_quality_ratio(scrambled) < 0.55

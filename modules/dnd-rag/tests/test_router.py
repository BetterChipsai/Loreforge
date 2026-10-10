"""Text-quality router tests."""
from __future__ import annotations

from src.config import Router as RouterCfg
from src.ingest.router import CORRUPT, IMAGE_ONLY, TRUSTED, classify_page

CFG = RouterCfg()


def test_image_only_when_no_text():
    r = classify_page(1, "   ", CFG)
    assert r.verdict == IMAGE_ONLY
    assert r.needs_vlm


def test_trusted_when_clean_and_dense():
    text = "The lantern drake guards its old mill. " * 20
    r = classify_page(2, text, CFG)
    assert r.verdict == TRUSTED
    assert not r.needs_vlm


def test_corrupt_when_dense_but_scrambled():
    # an invented sentence with its letters shuffled (as text drawn over art can extract)
    scrambled = ("flwphdmmesaanedsotkotnraeeeellaeLsldhtDeeaienwxlbTarrenhh "
                 "heolulnucurnituulehrmlsaleresbabylsetehivtdcluytmlbEina ") * 6
    r = classify_page(3, scrambled, CFG)
    assert r.verdict == CORRUPT
    assert r.needs_vlm

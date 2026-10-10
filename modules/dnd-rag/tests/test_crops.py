"""Source-crop rendering test (PyMuPDF; no models needed)."""
from __future__ import annotations

import pytest

from src.answer.crops import render_crop_png
from src.config import load_config

FLORAL = "Field Guide to Floral Dragons.pdf"


@pytest.mark.skipif(
    not (load_config().pdf_dir / FLORAL).exists(), reason="sample PDF not present"
)
def test_render_crop_is_png():
    cfg = load_config()
    png = render_crop_png(cfg.pdf_dir / FLORAL, page=10, bbox=(40, 60, 300, 260), dpi=100)
    assert png[:8] == b"\x89PNG\r\n\x1a\n"  # PNG magic
    assert len(png) > 1000

"""Text-quality router: classify each page as digital-trusted, digital-corrupt,
or image-only — deciding whether the text layer can be trusted for verbatim/
verification or whether a VLM/OCR pass is needed.

Operates on the PyMuPDF reference extraction (char count + dict-word ratio).
"""
from __future__ import annotations

from dataclasses import dataclass

from src.config import Router as RouterCfg
from src.ingest.textnorm import text_quality_ratio

TRUSTED = "digital_trusted"
CORRUPT = "digital_corrupt"
IMAGE_ONLY = "image_only"


@dataclass
class PageRoute:
    page: int
    verdict: str  # TRUSTED | CORRUPT | IMAGE_ONLY
    char_count: int
    dict_word_ratio: float

    @property
    def needs_vlm(self) -> bool:
        return self.verdict in (CORRUPT, IMAGE_ONLY)


def classify_page(page: int, text: str, cfg: RouterCfg) -> PageRoute:
    chars = len(text)
    if chars < cfg.min_chars_per_page:
        return PageRoute(page, IMAGE_ONLY, chars, 0.0)
    ratio = text_quality_ratio(text, cfg.dict_sample_tokens)
    verdict = TRUSTED if ratio >= cfg.min_dict_word_ratio else CORRUPT
    return PageRoute(page, verdict, chars, ratio)

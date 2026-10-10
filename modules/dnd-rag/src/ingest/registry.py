"""Parser factory. Backends are imported lazily so an optional backend (marker)
being absent never breaks importing the registry."""
from __future__ import annotations

from src.config import Config
from src.ingest.parser_base import Parser

KNOWN = {"pymupdf", "docling", "docling_vlm", "marker", "ocr"}


def get_parser(name: str, cfg: Config) -> Parser:
    name = name.lower()
    if name == "pymupdf":
        from src.ingest.parser_pymupdf import PyMuPDFParser
        return PyMuPDFParser()
    if name in ("docling", "docling_vlm"):
        from src.ingest.parser_docling import DoclingParser
        return DoclingParser(cfg=cfg, vlm=(name == "docling_vlm"))
    if name == "marker":
        from src.ingest.parser_marker import MarkerParser
        return MarkerParser(cfg=cfg)
    if name == "ocr":
        from src.ingest.parser_ocr import OcrParser
        return OcrParser(cfg=cfg)
    raise ValueError(f"Unknown parser backend: {name!r}. Known: {sorted(KNOWN)}")


def parser_for_file(filename: str, cfg: Config) -> str:
    """Resolve which backend to use for a given PDF (per-file override wins)."""
    return cfg.ingest.per_file.get(filename, cfg.ingest.default_parser)

"""Parse orchestration: resolve backend -> cache -> parse -> route pages -> re-parse the
image-only / corrupt-text ones (`assemble_document`).

Segmentation into entities happens afterwards, in src/ingest/segment.py.
"""
from __future__ import annotations

import time
from dataclasses import dataclass
from pathlib import Path

from src.config import Config
from src.ingest import cache
from src.ingest.blocks import ParseResult
from src.ingest.hashing import sha256_file
from src.ingest.registry import get_parser, parser_for_file
from src.ingest.router import CORRUPT, IMAGE_ONLY, PageRoute, classify_page
from src.logging_setup import get_logger

log = get_logger(__name__)


@dataclass
class ParseOutcome:
    result: ParseResult
    seconds: float      # the parse itself; 0.0 when the result came from the cache


def _range_tag(page_range: tuple[int, int] | None) -> str:
    return f"p{page_range[0]}-{page_range[1]}" if page_range else ""


def parse_pdf(
    cfg: Config,
    pdf_path: Path,
    parser_name: str | None = None,
    page_range: tuple[int, int] | None = None,
) -> ParseOutcome:
    pdf_path = Path(pdf_path)
    name = parser_name or parser_for_file(pdf_path.name, cfg)
    parser = get_parser(name, cfg)
    sha = sha256_file(pdf_path)
    tag = _range_tag(page_range)
    cached = cache.load(cfg.cache_dir, sha, parser.name, parser.version, tag)
    if cached is not None:
        log.info("cache hit: %s [%s v%s%s]", pdf_path.name, parser.name, parser.version,
                 f" {tag}" if tag else "")
        return ParseOutcome(cached, 0.0)
    t0 = time.perf_counter()
    result = parser.parse(pdf_path, page_range=page_range)
    dt = time.perf_counter() - t0
    cache.store(cfg.cache_dir, result, tag)
    log.info("parsed %s [%s] %d pages in %.1fs", pdf_path.name, parser.name, result.n_pages, dt)
    return ParseOutcome(result, dt)


def reference_parse(cfg: Config, pdf_path: Path) -> ParseResult:
    """Always the PyMuPDF reference layer (cached)."""
    return parse_pdf(cfg, pdf_path, parser_name="pymupdf").result


def route_document(cfg: Config, ref: ParseResult) -> list[PageRoute]:
    return [classify_page(p.page, p.text(), cfg.ingest.router) for p in ref.pages]


def assemble_document(cfg: Config, pdf_path: Path, image_parser: str | None = None) -> ParseResult:
    """Hybrid parse (PyMuPDF-primary): use the PyMuPDF text layer everywhere, and
    re-parse image-only / corrupt-text pages with cfg.ingest.image_page_parser (the VLM or
    OCR; on failure cfg.ingest.image_page_fallback).

    A digital book with a few full-page ART pages is NOT re-parsed (those pages hold
    no entities). Only predominantly-scanned files (>half image-only) get the VLM/OCR
    pass, and individual corrupt-text pages are always re-read. `image_parser` overrides
    cfg.ingest.image_page_parser for this one file (e.g. VLM-re-read a scanned book).
    """
    ref = reference_parse(cfg, pdf_path)
    routes = route_document(cfg, ref)
    n_image = sum(1 for r in routes if r.verdict == IMAGE_ONLY)
    scanned = ref.n_pages > 0 and (n_image / ref.n_pages) > 0.5

    to_reparse = [
        r.page for r in routes
        if r.verdict == CORRUPT or (r.verdict == IMAGE_ONLY and scanned)
    ]
    if not to_reparse:
        return ref

    replacement = _reparse_pages(cfg, pdf_path, to_reparse, image_parser)
    by_page = {p.page: p for p in ref.pages}
    for pg in replacement.pages:
        if pg.blocks:  # only replace if the re-parse actually recovered content
            by_page[pg.page] = pg
    ref.pages = [by_page[k] for k in sorted(by_page)]
    ref.meta["reparsed_pages"] = to_reparse
    return ref


def _reparse_pages(cfg: Config, pdf_path: Path, pages: list[int],
                   image_parser: str | None = None) -> ParseResult:
    """Re-parse the given pages with the configured image-page parser, falling back
    to the configured fallback (OCR by default) on error. One pass (cached) over the window
    from the first to the last of them, not one per page — cheapest for scanned books."""
    lo, hi = min(pages), max(pages)
    primary = image_parser or cfg.ingest.image_page_parser
    fallback = cfg.ingest.image_page_fallback
    try:
        return parse_pdf(cfg, pdf_path, parser_name=primary, page_range=(lo, hi)).result
    except Exception as exc:  # primary unavailable/failed -> fallback
        log.warning("%s failed on %s (%s); falling back to %s",
                    primary, pdf_path.name, exc, fallback)
        return parse_pdf(cfg, pdf_path, parser_name=fallback, page_range=(lo, hi)).result

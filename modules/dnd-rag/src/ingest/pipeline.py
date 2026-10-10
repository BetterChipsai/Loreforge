"""Ingest orchestration for parsing (Phase 1): resolve backend -> cache -> parse
-> route pages -> (optional) fidelity gate vs the PyMuPDF reference.

Segmentation into entities + metadata extraction is layered on in Phase 2.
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
from src.ingest.router import PageRoute, classify_page
from src.logging_setup import get_logger

log = get_logger(__name__)


@dataclass
class ParseOutcome:
    result: ParseResult
    parser: str
    from_cache: bool
    seconds: float


def _range_tag(page_range: tuple[int, int] | None) -> str:
    return f"p{page_range[0]}-{page_range[1]}" if page_range else ""


def parse_pdf(
    cfg: Config,
    pdf_path: Path,
    parser_name: str | None = None,
    use_cache: bool = True,
    page_range: tuple[int, int] | None = None,
) -> ParseOutcome:
    pdf_path = Path(pdf_path)
    name = parser_name or parser_for_file(pdf_path.name, cfg)
    parser = get_parser(name, cfg)
    sha = sha256_file(pdf_path)
    tag = _range_tag(page_range)
    if use_cache:
        cached = cache.load(cfg.cache_dir, sha, parser.name, parser.version, tag)
        if cached is not None:
            log.info("cache hit: %s [%s v%s%s]", pdf_path.name, parser.name, parser.version,
                     f" {tag}" if tag else "")
            return ParseOutcome(cached, parser.name, True, 0.0)
    t0 = time.perf_counter()
    result = parser.parse(pdf_path, page_range=page_range)
    dt = time.perf_counter() - t0
    if use_cache:
        cache.store(cfg.cache_dir, result, tag)
    log.info("parsed %s [%s] %d pages in %.1fs", pdf_path.name, parser.name, result.n_pages, dt)
    return ParseOutcome(result, parser.name, False, dt)


def reference_parse(cfg: Config, pdf_path: Path, use_cache: bool = True) -> ParseResult:
    """Always the PyMuPDF reference layer (cached)."""
    return parse_pdf(cfg, pdf_path, parser_name="pymupdf", use_cache=use_cache).result


def route_document(cfg: Config, ref: ParseResult) -> list[PageRoute]:
    return [classify_page(p.page, p.text(), cfg.ingest.router) for p in ref.pages]


def assemble_document(cfg: Config, pdf_path: Path, use_cache: bool = True,
                      image_parser: str | None = None) -> ParseResult:
    """Hybrid parse (PyMuPDF-primary): use the PyMuPDF text layer everywhere, and
    re-parse image-only / corrupt-text pages with the VLM (fallback OCR).

    A digital book with a few full-page ART pages is NOT re-parsed (those pages hold
    no entities). Only predominantly-scanned files (>half image-only) get the VLM/OCR
    pass, and individual corrupt-text pages are always re-read. `image_parser` overrides
    cfg.ingest.image_page_parser for this one file (e.g. VLM-re-read a scanned book).
    """
    from src.ingest.router import CORRUPT, IMAGE_ONLY

    ref = reference_parse(cfg, pdf_path, use_cache)
    routes = route_document(cfg, ref)
    n_image = sum(1 for r in routes if r.verdict == IMAGE_ONLY)
    scanned = ref.n_pages > 0 and (n_image / ref.n_pages) > 0.5

    to_reparse = [
        r.page for r in routes
        if r.verdict == CORRUPT or (r.verdict == IMAGE_ONLY and scanned)
    ]
    if not to_reparse:
        return ref

    replacement = _reparse_pages(cfg, pdf_path, to_reparse, use_cache, image_parser)
    by_page = {p.page: p for p in ref.pages}
    for pg in replacement.pages:
        if pg.blocks:  # only replace if the re-parse actually recovered content
            by_page[pg.page] = pg
    ref.pages = [by_page[k] for k in sorted(by_page)]
    ref.meta["reparsed_pages"] = to_reparse
    return ref


def _reparse_pages(cfg: Config, pdf_path: Path, pages: list[int], use_cache: bool,
                   image_parser: str | None = None) -> ParseResult:
    """Re-parse the given pages with the configured image-page parser, falling back
    to OCR on error. Uses one whole-file pass (cached) — cheapest for scanned books."""
    lo, hi = min(pages), max(pages)
    primary = image_parser or cfg.ingest.image_page_parser
    fallback = cfg.ingest.image_page_fallback
    try:
        return parse_pdf(cfg, pdf_path, parser_name=primary, use_cache=use_cache,
                         page_range=(lo, hi)).result
    except Exception as exc:  # VLM unavailable/failed -> OCR
        log.warning("%s failed on %s (%s); falling back to %s",
                    primary, pdf_path.name, exc, fallback)
        return parse_pdf(cfg, pdf_path, parser_name=fallback, use_cache=use_cache,
                         page_range=(lo, hi)).result

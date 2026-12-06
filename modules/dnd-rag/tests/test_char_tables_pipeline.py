"""The parse pipeline around the backends: the cache in front of every parse, page routing, and
the re-parse of corrupt-text and scanned pages (which pages are asked for, which are replaced,
the fallback backend).

Offline: the backends are fakes handed out in place of the registry's; all content is invented.
"""
from __future__ import annotations

import logging
from pathlib import Path

import pytest

from src.config import Config
from src.ingest import pipeline
from src.ingest.blocks import Block, PageBlocks, ParseResult
from src.ingest.hashing import sha256_file
from src.ingest.parser_base import Parser

GOOD = "The lantern keeper walks the marsh road at dusk and counts the moths. " * 3
SCRAMBLED = "xkcdq zzrtv bcdfg hjklm npqrs tvwxz qwrtp sdfgh jklzx cvbnm wrtyp " * 3


def _page(n: int, text: str, provenance: str = "digital") -> PageBlocks:
    blocks = [Block(text=text, bbox=(10.0, 10.0, 200.0, 30.0), page=n)] if text else []
    return PageBlocks(page=n, width=300.0, height=400.0, blocks=blocks, provenance=provenance)


class _Fake(Parser):
    """Returns `pages` (page -> text) inside the asked window, or raises `error`."""

    def __init__(self, name: str, version: str, pages: dict[int, str], error: str = ""):
        self.name, self.version, self.pages, self.error = name, version, pages, error
        self.calls: list[tuple[str, tuple[int, int] | None]] = []

    def parse(self, pdf_path: Path, page_range: tuple[int, int] | None = None) -> ParseResult:
        self.calls.append((Path(pdf_path).name, page_range))
        if self.error:
            raise RuntimeError(self.error)
        lo, hi = page_range or (1, 10 ** 6)
        prov = "digital" if self.name == "pymupdf" else "ocr_derived"
        return ParseResult(
            pdf_path=str(pdf_path), sha256=sha256_file(pdf_path), parser=self.name,
            parser_version=self.version,
            pages=[_page(n, t, prov) for n, t in sorted(self.pages.items()) if lo <= n <= hi],
            meta={"page_count": len(self.pages)})


@pytest.fixture
def world(tmp_path, monkeypatch):
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.cache_dir = "cache"
    cfg.ingest.image_page_parser, cfg.ingest.image_page_fallback = "docling_vlm", "ocr"
    pdf = tmp_path / "Marsh Book.pdf"
    pdf.write_bytes(b"%PDF-1.4 an invented book")
    fakes: dict[str, _Fake] = {}
    asked: list[str] = []

    def get_parser(name, cfg_):
        assert cfg_ is cfg
        asked.append(name)
        return fakes[name]

    monkeypatch.setattr(pipeline, "get_parser", get_parser)
    return cfg, pdf, fakes, asked


def _cache_files(cfg) -> list[str]:
    return sorted(p.name for p in cfg.cache_dir.iterdir())


def _texts(result: ParseResult) -> dict[int, tuple[str, str]]:
    return {p.page: (p.provenance, p.text()) for p in result.pages}


def test_parse_pdf_stores_the_result_and_serves_the_next_call_from_the_cache(world, caplog):
    cfg, pdf, fakes, asked = world
    fakes["pymupdf"] = _Fake("pymupdf", "2", {1: GOOD, 2: GOOD})
    sha = sha256_file(pdf)
    caplog.set_level(logging.INFO, logger="src.ingest.pipeline")

    first = pipeline.parse_pdf(cfg, pdf, parser_name="pymupdf")
    assert first.result.n_pages == 2 and first.seconds > 0
    assert _cache_files(cfg) == [f"{sha}.pymupdf.v2.json.gz"]
    second = pipeline.parse_pdf(cfg, str(pdf), parser_name="pymupdf")      # a str path works too
    assert second.result == first.result and second.seconds == 0.0
    assert fakes["pymupdf"].calls == [("Marsh Book.pdf", None)]             # parsed once
    assert asked == ["pymupdf", "pymupdf"]

    windowed = pipeline.parse_pdf(cfg, pdf, parser_name="pymupdf", page_range=(2, 2))
    assert [p.page for p in windowed.result.pages] == [2]                   # its own cache entry
    assert _cache_files(cfg) == [f"{sha}.pymupdf.v2.json.gz", f"{sha}.pymupdf.v2.p2-2.json.gz"]
    again = pipeline.parse_pdf(cfg, pdf, parser_name="pymupdf", page_range=(2, 2))
    assert again.result == windowed.result and again.seconds == 0.0
    assert fakes["pymupdf"].calls == [("Marsh Book.pdf", None), ("Marsh Book.pdf", (2, 2))]

    lines = [r.getMessage() for r in caplog.records if r.name == "src.ingest.pipeline"]
    assert len(lines) == 4
    assert lines[0].startswith("parsed Marsh Book.pdf [pymupdf] 2 pages in ")
    assert lines[0].endswith("s")
    assert lines[1] == "cache hit: Marsh Book.pdf [pymupdf v2]"
    assert lines[2].startswith("parsed Marsh Book.pdf [pymupdf] 1 pages in ")
    assert lines[3] == "cache hit: Marsh Book.pdf [pymupdf v2 p2-2]"


def test_parse_pdf_resolves_the_backend_per_file_then_by_default(world):
    cfg, pdf, fakes, asked = world
    fakes["pymupdf"] = _Fake("pymupdf", "2", {1: GOOD})
    fakes["docling"] = _Fake("docling", "1", {1: GOOD})
    assert pipeline.parse_pdf(cfg, pdf).result.parser == "pymupdf"          # ingest.default_parser
    cfg.ingest.per_file = {"Marsh Book.pdf": "docling"}
    assert pipeline.parse_pdf(cfg, pdf).result.parser == "docling"
    assert asked == ["pymupdf", "docling"]
    assert pipeline.reference_parse(cfg, pdf).parser == "pymupdf"           # always the reference


def test_a_book_of_trusted_text_is_the_reference_parse_alone(world):
    cfg, pdf, fakes, asked = world
    fakes["pymupdf"] = _Fake("pymupdf", "2", {1: GOOD, 2: GOOD, 3: ""})     # one art page of three
    doc = pipeline.assemble_document(cfg, pdf)
    assert _texts(doc) == {1: ("digital", GOOD), 2: ("digital", GOOD), 3: ("digital", "")}
    assert doc.meta == {"page_count": 3}
    assert asked == ["pymupdf"]
    assert [r.verdict for r in pipeline.route_document(cfg, doc)] == [
        "digital_trusted", "digital_trusted", "image_only"]


def test_corrupt_pages_are_reread_in_one_window_and_only_recovered_pages_replaced(world):
    cfg, pdf, fakes, asked = world
    # 2 and 5 are corrupt; 3 is art (1 image-only page of 6: not a scanned book)
    fakes["pymupdf"] = _Fake("pymupdf", "2", {1: GOOD, 2: SCRAMBLED, 3: "", 4: GOOD,
                                              5: SCRAMBLED, 6: GOOD})
    # the window 2..5 comes back whole: 2 recovered, 3 recovered, 4 re-read too, 5 empty
    fakes["docling_vlm"] = _Fake("docling_vlm", "1", {1: "never asked for", 2: "Two, re-read.",
                                                      3: "Three, re-read.", 4: "Four, re-read.",
                                                      5: "", 6: "never asked for"})
    doc = pipeline.assemble_document(cfg, pdf)
    assert fakes["docling_vlm"].calls == [("Marsh Book.pdf", (2, 5))]
    assert asked == ["pymupdf", "docling_vlm"]
    assert _texts(doc) == {
        1: ("digital", GOOD),
        2: ("ocr_derived", "Two, re-read."),
        3: ("ocr_derived", "Three, re-read."),
        # quirk, pinned for the cleanup; free to fix deliberately
        4: ("ocr_derived", "Four, re-read."),        # inside the window: replaced as well
        5: ("digital", SCRAMBLED),                   # nothing recovered: the reference stays
        6: ("digital", GOOD),
    }
    assert doc.meta == {"page_count": 6, "reparsed_pages": [2, 5]}
    assert doc.parser == "pymupdf" and doc.parser_version == "2"
    sha = sha256_file(pdf)
    assert _cache_files(cfg) == [f"{sha}.docling_vlm.v1.p2-5.json.gz", f"{sha}.pymupdf.v2.json.gz"]

    # the second run reads both passes from the cache and assembles the same document
    again = pipeline.assemble_document(cfg, pdf)
    assert again == doc
    assert fakes["pymupdf"].calls == [("Marsh Book.pdf", None)]
    assert fakes["docling_vlm"].calls == [("Marsh Book.pdf", (2, 5))]


def test_image_only_pages_are_reread_only_in_a_mostly_scanned_book(world):
    cfg, pdf, fakes, asked = world
    fakes["pymupdf"] = _Fake("pymupdf", "2", {1: "", 2: GOOD, 3: "", 4: GOOD})   # exactly half
    fakes["docling_vlm"] = _Fake("docling_vlm", "1", {})
    assert pipeline.assemble_document(cfg, pdf).meta == {"page_count": 4}
    assert asked == ["pymupdf"]


def test_a_scanned_book_is_reread_and_a_page_the_reference_lacks_is_added(world):
    cfg, pdf, fakes, asked = world
    fakes["pymupdf"] = _Fake("pymupdf", "2", {1: "", 2: "", 3: GOOD, 5: ""})     # 3 of 4 scanned
    fakes["docling_vlm"] = _Fake("docling_vlm", "1", {1: "One.", 2: "Two.", 3: "", 4: "Four.",
                                                      5: "Five."})
    doc = pipeline.assemble_document(cfg, pdf)
    assert fakes["docling_vlm"].calls == [("Marsh Book.pdf", (1, 5))]
    assert _texts(doc) == {1: ("ocr_derived", "One."), 2: ("ocr_derived", "Two."),
                           3: ("digital", GOOD), 4: ("ocr_derived", "Four."),
                           5: ("ocr_derived", "Five.")}
    assert [p.page for p in doc.pages] == [1, 2, 3, 4, 5]
    assert doc.meta == {"page_count": 4, "reparsed_pages": [1, 2, 5]}


def test_image_parser_overrides_the_configured_backend_for_one_file(world):
    cfg, pdf, fakes, asked = world
    fakes["pymupdf"] = _Fake("pymupdf", "2", {1: SCRAMBLED})
    fakes["ocr"] = _Fake("ocr", "1", {1: "One, by OCR."})
    doc = pipeline.assemble_document(cfg, pdf, image_parser="ocr")
    assert asked == ["pymupdf", "ocr"]
    assert _texts(doc) == {1: ("ocr_derived", "One, by OCR.")}
    assert _cache_files(cfg) == sorted([f"{sha256_file(pdf)}.ocr.v1.p1-1.json.gz",
                                        f"{sha256_file(pdf)}.pymupdf.v2.json.gz"])


def test_a_failing_backend_falls_back_and_a_failing_fallback_raises(world, caplog):
    cfg, pdf, fakes, asked = world
    fakes["pymupdf"] = _Fake("pymupdf", "2", {1: GOOD, 2: SCRAMBLED, 3: SCRAMBLED})
    fakes["docling_vlm"] = _Fake("docling_vlm", "1", {}, error="no model here")
    fakes["ocr"] = _Fake("ocr", "1", {2: "Two, by OCR.", 3: "Three, by OCR."})
    caplog.set_level(logging.WARNING, logger="src.ingest.pipeline")
    doc = pipeline.assemble_document(cfg, pdf)
    assert asked == ["pymupdf", "docling_vlm", "ocr"]
    assert fakes["docling_vlm"].calls == fakes["ocr"].calls == [("Marsh Book.pdf", (2, 3))]
    assert _texts(doc) == {1: ("digital", GOOD), 2: ("ocr_derived", "Two, by OCR."),
                           3: ("ocr_derived", "Three, by OCR.")}
    assert [r.getMessage() for r in caplog.records if r.name == "src.ingest.pipeline"] == [
        "docling_vlm failed on Marsh Book.pdf (no model here); falling back to ocr"]
    # the failed pass left no cache entry; the fallback's is kept
    sha = sha256_file(pdf)
    assert _cache_files(cfg) == [f"{sha}.ocr.v1.p2-3.json.gz", f"{sha}.pymupdf.v2.json.gz"]

    fakes["ocr"] = _Fake("ocr", "1", {}, error="no tesseract either")
    (cfg.cache_dir / f"{sha}.ocr.v1.p2-3.json.gz").unlink()
    with pytest.raises(RuntimeError, match="^no tesseract either$"):
        pipeline.assemble_document(cfg, pdf)

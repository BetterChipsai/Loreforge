"""The parser bake-off: which backends run on which file, how a failure is recorded, and the two
report files, character for character (the time columns are taken from the returned cells).

Offline: PDFs drawn with PyMuPDF and read by the real PyMuPDF backend; every other backend is a
fake handed out in place of the registry's. All content is invented.
"""
from __future__ import annotations

from pathlib import Path

import pymupdf
import pytest

from src.config import Config
from src.ingest import bakeoff, pipeline, registry
from src.ingest.blocks import Block, PageBlocks, ParseResult
from src.ingest.hashing import sha256_file
from src.ingest.parser_base import Parser

PROSE = ["The warden walks the marsh road at dusk and counts the moths,",
         "then lights the lantern over the gate and waits for the ferry",
         "that comes in from the far shore when the water is low."]
STATS = ["Armor Class 15 (reed mail)", "Hit Points 22 (4d8 + 4)", "Speed 30 ft.",
         "Challenge 1/2 (100 XP)"]
SCRAMBLED = ["xkcdq zzrtv bcdfg hjklm npqrs tvwxz qwrtp sdfgh jklzx cvbnm",
             "wrtyp mnbvc lkjhg fdsqz xcvbn zzxcv bnmlk jhgfd sqwrt ypsdf",
             "ghjkl zxcvb nmqwr typsd fghjk lzxcv bnmqw rtyps dfghj klzxc"]


def _draw(path: Path, pages: list[list[tuple[float, float, str]]]) -> None:
    """pages: per page, (y, font size, text) lines; an empty page stays blank."""
    doc = pymupdf.open()
    for lines in pages:
        page = doc.new_page(width=400, height=600)
        for y, size, text in lines:
            page.insert_text((36, y), text, fontsize=size)
    doc.save(str(path))
    doc.close()


def _lines(texts: list[str], y0: float = 120.0) -> list[tuple[float, float, str]]:
    return [(y0 + 14.0 * i, 10.0, t) for i, t in enumerate(texts)]


class _Fake(Parser):
    version = "1"

    def __init__(self, name: str, text: str = "", error: Exception | None = None):
        self.name, self.text, self.error = name, text, error
        self.calls: list[tuple[str, tuple[int, int] | None]] = []

    def parse(self, pdf_path: Path, page_range: tuple[int, int] | None = None) -> ParseResult:
        self.calls.append((Path(pdf_path).name, page_range))
        if self.error:
            raise self.error
        block = Block(text=self.text, bbox=(36.0, 100.0, 300.0, 200.0), page=1)
        return ParseResult(pdf_path=str(pdf_path), sha256=sha256_file(pdf_path), parser=self.name,
                           parser_version=self.version,
                           pages=[PageBlocks(page=1, width=400.0, height=600.0, blocks=[block],
                                             provenance="ocr_derived")])


@pytest.fixture
def world(tmp_path, monkeypatch):
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.pdf_dir, cfg.paths.cache_dir, cfg.paths.reports_dir = "pdfs", "cache", "out/reports"
    cfg.pdf_dir.mkdir()
    _draw(cfg.pdf_dir / "Marsh.pdf", [
        [(60.0, 20.0, "Marsh Warden")] + _lines(STATS) + _lines(PROSE, 220.0),
        _lines(SCRAMBLED),
        [],
    ])
    _draw(cfg.pdf_dir / "Plain.pdf", [_lines(PROSE), _lines(PROSE)])
    fakes = {
        "docling": _Fake("docling", error=RuntimeError("no models here")),
        "ocr": _Fake("ocr", "Marsh Warden\nArmor Class 99\nZorblat walks the marsh road."),
        "docling_vlm": _Fake("docling_vlm", "Marsh Warden\nArmor Class 15\nHit Points 22"),
        "marker": _Fake("marker", error=ValueError("marker: bad layout")),
    }
    monkeypatch.setattr(pipeline, "get_parser",
                        lambda name, cfg_: fakes.get(name) or registry.get_parser(name, cfg_))
    return cfg, fakes


def _cell(file, parser, **kw):
    cell = {"file": file, "parser": parser, "status": "ok", "pages": 0, "chars": 0,
            "statblocks": 0, "fields_intact": 0, "columns_2": 0, "seconds": 0.0, "vram_mb": 0.0,
            "numeric_errors": 0, "noun_warnings": 0, "error": ""}
    cell.update(kw)
    return cell


def _row(c: dict) -> str:
    row = (f"| {c['file']} | {c['parser']} | {c['status']} | {c['pages']} | {c['chars']} "
           f"| {c['statblocks']} | {c['fields_intact']} | {c['columns_2']} | {c['seconds']} "
           f"| {c['vram_mb']} | {c['numeric_errors']} | {c['noun_warnings']} |")
    return row + (f"  _{c['error']}_" if c["error"] else "")


_HEAD = ("| File | Parser | Status | Pages | Chars | Statblocks | Fields intact | 2-col pgs | Sec "
         "| VRAM MB | Num errs | Noun warns |\n|---|---|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|")
_FINDING = (
    "\n**Recommended default: PyMuPDF for statblock text + Docling for tables/structure "
    "+ Docling-VLM/OCR for image-only pages.**\n\n"
    "Key finding: Docling's layout model *fragments* the stylized stat box \u2014 it emits "
    "`Armor Class` and `16` as separate cells, so label\u2194value adjacency (needed to parse "
    "AC/HP/CR) is lost (see 'Fields intact'). PyMuPDF preserves adjacency and is ~60x faster, "
    "so verbatim statblock values come from PyMuPDF (also the fidelity-gate reference). Docling "
    "earns its keep on tables and on image-only pages (granite VLM), where PyMuPDF has no text. "
    "Every Docling/VLM number is still verified against the PyMuPDF reference before it is trusted."
)


def test_bakeoff_runs_each_backend_where_it_applies_and_writes_both_reports(world):
    cfg, fakes = world
    out = bakeoff.run_bakeoff(cfg, subset=["Marsh.pdf", "Missing.pdf", "Plain.pdf"],
                              with_marker=True)
    assert list(out) == ["bakeoff", "ingest_report", "cells", "missing"]
    assert out["bakeoff"] == str(cfg.reports_dir / "parser_bakeoff.md")
    assert out["ingest_report"] == str(cfg.reports_dir / "ingest_report.md")
    assert out["missing"] == ["Missing.pdf"]

    cells = out["cells"]
    secs = [c["seconds"] for c in cells]
    assert all(type(s) is float and s >= 0.0 for s in secs)
    assert secs[1] == secs[4] == secs[6] == secs[7] == 0.0       # a failed backend has no time
    marsh = (len("\n".join(["Marsh Warden", *STATS, *PROSE])) + len("\n\f\n")
             + len("\n".join(SCRAMBLED)) + len("\n\f\n"))            # the third page is blank
    plain = len("\n".join(PROSE)) * 2 + len("\n\f\n")
    ocr_text, vlm_text = fakes["ocr"].text, fakes["docling_vlm"].text
    assert [dict(c, seconds=0.0) for c in cells] == [
        _cell("Marsh.pdf", "pymupdf", pages=3, chars=marsh, statblocks=1, fields_intact=4),
        _cell("Marsh.pdf", "docling", status="failed", error="RuntimeError: no models here"),
        _cell("Marsh.pdf", "ocr", pages=1, chars=len(ocr_text), statblocks=1, fields_intact=1,
              numeric_errors=1, noun_warnings=1),
        _cell("Marsh.pdf", "docling_vlm", pages=1, chars=len(vlm_text), statblocks=1,
              fields_intact=2),
        _cell("Marsh.pdf", "marker", status="failed", error="ValueError: marker: bad layout"),
        _cell("Plain.pdf", "pymupdf", pages=2, chars=plain),
        _cell("Plain.pdf", "docling", status="failed", error="RuntimeError: no models here"),
        _cell("Plain.pdf", "marker", status="failed", error="ValueError: marker: bad layout"),
    ]
    # every backend was asked for the same bounded window; OCR and the VLM only for the file
    # with an image-only page
    assert fakes["docling"].calls == [("Marsh.pdf", (1, 3)), ("Plain.pdf", (1, 2))]
    assert fakes["marker"].calls == [("Marsh.pdf", (1, 3)), ("Plain.pdf", (1, 2))]
    assert fakes["ocr"].calls == fakes["docling_vlm"].calls == [("Marsh.pdf", (1, 3))]

    def total(parser):
        return sum(c["seconds"] for c in cells if c["parser"] == parser and c["status"] == "ok")

    report = (cfg.reports_dir / "parser_bakeoff.md").read_text(encoding="utf-8")
    assert report == "\n".join([
        "# Parser bake-off\n",
        "> Missing from `pdfs`: Missing.pdf\n",
        _HEAD,
        *(_row(c) for c in cells),
        "\n## Recommendation\n",
        f"- **pymupdf**: 2/2 ok \u00b7 1 statblocks \u00b7 4 intact stat-lines \u00b7 "
        f"0 numeric fidelity errors \u00b7 {total('pymupdf'):.1f}s total",
        "- **docling**: 0/2 ok \u00b7 0 statblocks \u00b7 0 intact stat-lines \u00b7 "
        "0 numeric fidelity errors \u00b7 0.0s total",
        f"- **ocr**: 1/1 ok \u00b7 1 statblocks \u00b7 1 intact stat-lines \u00b7 "
        f"1 numeric fidelity errors \u00b7 {total('ocr'):.1f}s total",
        f"- **docling_vlm**: 1/1 ok \u00b7 1 statblocks \u00b7 2 intact stat-lines \u00b7 "
        f"0 numeric fidelity errors \u00b7 {total('docling_vlm'):.1f}s total",
        "- **marker**: 0/2 ok \u00b7 0 statblocks \u00b7 0 intact stat-lines \u00b7 "
        "0 numeric fidelity errors \u00b7 0.0s total",
        _FINDING,
    ])
    ingest = (cfg.reports_dir / "ingest_report.md").read_text(encoding="utf-8")
    assert ingest == "\n".join([
        "# Ingest report (reference parse)\n",
        "## Marsh.pdf",
        "- pages: 3 \u00b7 statblock anchors: 1 \u00b7 image-only pages: 1 \u00b7 corrupt-text pages: 1",
        "- candidate headings (page \u00b7 size \u00b7 text):",
        "    - p1 \u00b7 20.0 \u00b7 Marsh Warden",
        "",
        "## Plain.pdf",
        "- pages: 2 \u00b7 statblock anchors: 0 \u00b7 image-only pages: 0 \u00b7 corrupt-text pages: 0",
        "",
    ])


def test_bakeoff_page_cap_bounds_the_window_and_the_vlm_can_be_left_out(world):
    cfg, fakes = world
    fakes["ocr"].error = OSError("ocr gave up")
    out = bakeoff.run_bakeoff(cfg, subset=["Marsh.pdf"], with_vlm=False, page_cap=3)
    assert [(c["parser"], c["status"], c["error"]) for c in out["cells"]] == [
        ("pymupdf", "ok", ""), ("docling", "failed", "RuntimeError: no models here"),
        ("ocr", "failed", "OSError: ocr gave up")]
    assert out["missing"] == []
    assert not (cfg.reports_dir / "parser_bakeoff.md").read_text(
        encoding="utf-8").startswith("# Parser bake-off\n\n> Missing")

    # one page of three: the reference window has no image-only page, so no OCR row at all
    out = bakeoff.run_bakeoff(cfg, subset=["Marsh.pdf"], page_cap=1)
    assert [(c["parser"], c["pages"]) for c in out["cells"]] == [("pymupdf", 1), ("docling", 0)]
    assert fakes["docling"].calls[-1] == ("Marsh.pdf", (1, 1))
    sha = sha256_file(cfg.pdf_dir / "Marsh.pdf")
    assert sorted(p.name for p in cfg.cache_dir.iterdir()) == [
        f"{sha}.pymupdf.v2.p1-1.json.gz", f"{sha}.pymupdf.v2.p1-3.json.gz"]
    ingest = (cfg.reports_dir / "ingest_report.md").read_text(encoding="utf-8")
    assert "- pages: 1 \u00b7 statblock anchors: 1 \u00b7 image-only pages: 0 \u00b7 corrupt-text pages: 0" in ingest

    # no cap: the whole file, cached under the plain key
    bakeoff.run_bakeoff(cfg, subset=["Marsh.pdf"], page_cap=0)
    assert fakes["docling"].calls[-1] == ("Marsh.pdf", None)
    assert f"{sha}.pymupdf.v2.json.gz" in [p.name for p in cfg.cache_dir.iterdir()]


def test_default_subset_is_used_when_none_is_given(world):
    cfg, _ = world
    out = bakeoff.run_bakeoff(cfg)
    assert out["cells"] == [] and out["missing"] == bakeoff.DEFAULT_SUBSET

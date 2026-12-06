"""The parts of the optional parser backends that run without their engines: the OCR backend
around a faked `ocrmypdf` run, the Marker adapter's guard, tag stripping and block mapping, the
Docling backend's construction, and the registry that hands them out.

Offline: no Tesseract, no Marker, no models. PDFs are drawn with PyMuPDF; all content is invented.
"""
from __future__ import annotations

import shutil
import sys
from pathlib import Path
from types import SimpleNamespace

import pymupdf
import pytest

from src.config import Config
from src.ingest import parser_marker, parser_ocr, registry
from src.ingest.blocks import Block, PageBlocks
from src.ingest.hashing import sha256_file
from src.ingest.parser_base import Parser
from src.ingest.parser_pymupdf import PyMuPDFParser

LINES = ["The lantern keeper walks the marsh road at dusk.", "Armor Class 15 (reed mail)"]


def _pdf(path: Path, pages: int = 3) -> Path:
    doc = pymupdf.open()
    for n in range(1, pages + 1):
        page = doc.new_page(width=300, height=400)
        for i, line in enumerate(LINES):
            page.insert_text((36, 60 + 14 * i), f"{line} Page {n}.", fontsize=10)
    doc.save(str(path))
    doc.close()
    return path


# --- registry ----------------------------------------------------------------------------------
def test_registry_hands_out_the_backends_by_name(tmp_path):
    cfg = Config()
    cfg.root = tmp_path
    pym = registry.get_parser("PyMuPDF", cfg)                     # names are case-insensitive
    assert type(pym) is PyMuPDFParser and (pym.name, pym.version) == ("pymupdf", "2")
    ocr = registry.get_parser("ocr", cfg)
    assert type(ocr) is parser_ocr.OcrParser and (ocr.name, ocr.version) == ("ocr", "1")
    assert ocr.langs == "eng+deu"
    with pytest.raises(ValueError) as err:
        registry.get_parser("tesseract", cfg)
    assert str(err.value) == ("Unknown parser backend: 'tesseract'. Known: "
                              "['docling', 'docling_vlm', 'marker', 'ocr', 'pymupdf']")
    assert registry.parser_for_file("Any.pdf", cfg) == "pymupdf"
    cfg.ingest.per_file = {"Scan.pdf": "ocr"}
    assert registry.parser_for_file("Scan.pdf", cfg) == "ocr"
    assert registry.parser_for_file("scan.pdf", cfg) == "pymupdf"


def test_parser_base_is_abstract_with_a_name_and_a_version():
    assert (Parser.name, Parser.version) == ("base", "0")
    with pytest.raises(TypeError):
        Parser()


# --- OCR backend -------------------------------------------------------------------------------
def _fake_ocrmypdf(monkeypatch, returncode=0, stderr="", write=True):
    runs = []

    def run(cmd, capture_output, text):
        runs.append((list(cmd), capture_output, text))
        if write:
            shutil.copyfile(cmd[-2], cmd[-1])       # the "OCRed" file: the input, unchanged
        return SimpleNamespace(returncode=returncode, stderr=stderr, stdout="")

    monkeypatch.setattr(parser_ocr.subprocess, "run", run)
    return runs


def test_ocr_backend_runs_ocrmypdf_and_relabels_the_reread_result(tmp_path, monkeypatch):
    pdf = _pdf(tmp_path / "Scanned Book.pdf")
    runs = _fake_ocrmypdf(monkeypatch)
    cfg = Config()
    cfg.ingest.ocr.languages = ["eng", "deu", "fra"]
    result = parser_ocr.OcrParser(cfg).parse(str(pdf))

    (cmd, capture_output, text), = runs
    assert (capture_output, text) == (True, True)
    assert cmd[:-1] == ["ocrmypdf", "--force-ocr", "-l", "eng+deu+fra", "--optimize", "0",
                        "--output-type", "pdf", str(pdf)]
    out = Path(cmd[-1])
    assert out.name == "ocr.pdf" and not out.parent.exists()      # the temp dir is gone again

    reference = PyMuPDFParser().parse(pdf)
    assert result.pdf_path == str(pdf)                            # the source, not the temp file
    assert result.sha256 == sha256_file(pdf)
    assert (result.parser, result.parser_version) == ("ocr", "1")
    assert result.meta == {"page_count": 3, "toc": []}
    assert [p.provenance for p in result.pages] == ["ocr_derived"] * 3
    for p in reference.pages:
        p.provenance = "ocr_derived"
    assert result.pages == reference.pages                        # otherwise the PyMuPDF read


def test_ocr_backend_reads_back_only_the_asked_window(tmp_path, monkeypatch):
    pdf = _pdf(tmp_path / "Scanned Book.pdf")
    runs = _fake_ocrmypdf(monkeypatch)
    result = parser_ocr.OcrParser(Config()).parse(pdf, page_range=(2, 3))
    assert [p.page for p in result.pages] == [2, 3]
    assert result.meta == {"page_count": 2, "toc": []}
    assert runs[0][0][3] == "eng+deu" and "--pages" not in runs[0][0]   # the whole file is OCRed


def test_ocr_backend_fails_with_the_tool_s_first_500_characters(tmp_path, monkeypatch):
    pdf = _pdf(tmp_path / "Scanned Book.pdf", pages=1)
    _fake_ocrmypdf(monkeypatch, returncode=2, stderr="E" * 600)
    with pytest.raises(RuntimeError) as err:
        parser_ocr.OcrParser(Config()).parse(pdf)
    assert str(err.value) == "ocrmypdf failed for Scanned Book.pdf: " + "E" * 500
    _fake_ocrmypdf(monkeypatch, returncode=0, stderr="wrote nothing", write=False)
    with pytest.raises(RuntimeError) as err:
        parser_ocr.OcrParser(Config()).parse(pdf)
    assert str(err.value) == "ocrmypdf failed for Scanned Book.pdf: wrote nothing"


# --- Marker adapter ----------------------------------------------------------------------------
_CLOUD = ["GOOGLE_API_KEY", "GEMINI_API_KEY", "OPENAI_API_KEY", "ANTHROPIC_API_KEY"]


@pytest.fixture
def no_cloud_env(monkeypatch):
    for var in _CLOUD:
        monkeypatch.delenv(var, raising=False)


def test_marker_backend_refuses_to_exist_next_to_a_cloud_llm_key(no_cloud_env, monkeypatch):
    cfg = Config()
    marker = registry.get_parser("marker", cfg)
    assert type(marker) is parser_marker.MarkerParser
    assert (marker.name, marker.version) == ("marker", "1")
    monkeypatch.setenv("GOOGLE_API_KEY", "")                      # empty counts as unset
    parser_marker.MarkerParser(cfg)
    for var in _CLOUD:
        monkeypatch.setenv(var, "k")
        with pytest.raises(RuntimeError) as err:
            parser_marker.MarkerParser(cfg)
        assert str(err.value) == (
            f"Marker backend refused: cloud LLM env var {var} is set. "
            "This system is offline-only (constraint 1). Unset it or pin Marker's "
            "LLM service to the local Ollama backend.")
        monkeypatch.delenv(var)
    monkeypatch.setenv("OPENAI_API_KEY", "k")
    monkeypatch.setenv("GEMINI_API_KEY", "k")
    with pytest.raises(RuntimeError, match="env var GEMINI_API_KEY is set"):   # first in order
        registry.get_parser("marker", cfg)


def test_marker_backend_says_so_when_marker_is_not_installed(no_cloud_env, monkeypatch, tmp_path):
    monkeypatch.setitem(sys.modules, "marker.converters.pdf", None)     # the import fails
    with pytest.raises(RuntimeError) as err:
        parser_marker.MarkerParser(Config()).parse(tmp_path / "never read.pdf")
    assert str(err.value).startswith(
        "Marker is not installed. Rebuild with EXTRAS='--extra marker' "
        "(`docker compose build --build-arg EXTRAS='--extra marker'`). (")
    assert isinstance(err.value.__cause__, ImportError)


def test_marker_tags_are_stripped():
    strip = parser_marker._strip_html
    assert strip("<p>Marsh <b>Warden</b></p>") == "Marsh Warden"
    assert strip("  <h2 class=\"t\">A title</h2>\n") == "A title"
    # quirk, pinned for the cleanup; free to fix deliberately
    assert strip("a < b and c > d") == "a  d"                     # anything between < and >
    assert strip("<br/>") == "" and strip("") == ""
    assert strip("2 <\n3> 4") == "2  4"                           # a tag may span lines
    assert strip("no tags, 1 > 0") == "no tags, 1 > 0"
    # quirk, pinned for the cleanup; free to fix deliberately
    assert strip("<<i>>") == ">"


def test_marker_pages_and_leaf_blocks_are_mapped(no_cloud_env):
    def node(**kw):
        return SimpleNamespace(**kw)

    rendered = node(children=[
        node(bbox=[0, 0, 300, 400], children=[
            node(html="<h1>Marsh Warden</h1>", bbox=[10, 20, 110, 40]),
            node(children=[                                        # a group: its leaves count
                node(html="<p>Armor Class <b>15</b></p>", bbox=[10.5, 50, 200, 60]),
                node(html="<p>  </p>", bbox=[10, 70, 200, 80]),   # nothing left: skipped
                node(text="plain text leaf", bbox=None),
            ]),
            node(html="", text=" fallback text ", bbox=[1, 2, 3]),  # not a box of four
        ]),
        node(bbox=None, children=None),                            # a page without blocks
    ])
    pages = parser_marker.MarkerParser(Config())._blocks_from_json(rendered)
    assert pages == [
        PageBlocks(page=1, width=300.0, height=400.0, provenance="ocr_derived", char_count=57,
                   dict_word_ratio=1.0, blocks=[
                       Block(text="Marsh Warden", bbox=(10.0, 20.0, 110.0, 40.0), page=1, order=0),
                       Block(text="Armor Class 15", bbox=(10.5, 50.0, 200.0, 60.0), page=1,
                             order=1),
                       Block(text="plain text leaf", bbox=(0.0, 0.0, 0.0, 0.0), page=1, order=3),
                       Block(text="fallback text", bbox=(0, 0, 0, 0), page=1, order=4)]),
        PageBlocks(page=2, width=0.0, height=0.0, provenance="ocr_derived", char_count=0,
                   dict_word_ratio=1.0, blocks=[]),
    ]
    assert parser_marker.MarkerParser(Config())._blocks_from_json(node()) == []


# --- Docling backend ---------------------------------------------------------------------------
def test_docling_backend_is_built_without_loading_a_model(tmp_path, monkeypatch):
    settings = pytest.importorskip("docling.datamodel.settings").settings
    from src.ingest.parser_docling import DoclingParser, configure_docling_cache

    monkeypatch.setattr(settings, "cache_dir", settings.cache_dir)   # restored after the test
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.models_dir = "models"

    plain = registry.get_parser("docling", cfg)
    assert type(plain) is DoclingParser
    assert (plain.name, plain.version, plain.vlm) == ("docling", "1", False)
    assert settings.cache_dir == tmp_path / "models" / "docling"
    assert plain._artifacts_path() is None                        # nothing fetched yet
    (tmp_path / "models" / "docling" / "models").mkdir(parents=True)
    assert plain._artifacts_path() == str(tmp_path / "models" / "docling" / "models")

    vlm = registry.get_parser("DOCLING_VLM", cfg)
    assert (vlm.name, vlm.version, vlm.vlm) == ("docling_vlm", "1", True)
    assert (DoclingParser.name, DoclingParser.version) == ("base", "1")
    assert configure_docling_cache(tmp_path / "other") == tmp_path / "other" / "docling"
    assert settings.cache_dir == tmp_path / "other" / "docling"

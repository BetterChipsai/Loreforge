"""OCR fallback (OCRmyPDF + Tesseract eng+deu) for scanned/image-only pages.

Runs OCR to add a text layer, then re-parses with PyMuPDF. Entities from OCR pages
are marked provenance='ocr_derived' (weaker, surfaced in the UI). No reference text
layer exists for these, so the fidelity gate cannot fully verify them.
"""
from __future__ import annotations

import subprocess
import tempfile
from pathlib import Path

from src.config import Config
from src.ingest.blocks import ParseResult
from src.ingest.parser_base import Parser
from src.ingest.parser_pymupdf import PyMuPDFParser
from src.logging_setup import get_logger

log = get_logger(__name__)


class OcrParser(Parser):
    name = "ocr"
    version = "1"

    def __init__(self, cfg: Config):
        self.langs = "+".join(cfg.ingest.ocr.languages)

    def parse(self, pdf_path: Path, page_range: tuple[int, int] | None = None) -> ParseResult:
        pdf_path = Path(pdf_path)
        with tempfile.TemporaryDirectory() as td:
            out = Path(td) / "ocr.pdf"
            cmd = [
                "ocrmypdf", "--force-ocr", "-l", self.langs,
                "--optimize", "0", "--output-type", "pdf",
                str(pdf_path), str(out),
            ]
            log.info("OCR: %s (lang=%s)", pdf_path.name, self.langs)
            proc = subprocess.run(cmd, capture_output=True, text=True)
            if proc.returncode != 0 or not out.exists():
                raise RuntimeError(f"ocrmypdf failed for {pdf_path.name}: {proc.stderr[:500]}")
            result = PyMuPDFParser().parse(out, page_range=page_range)
        # relabel provenance + parser identity; keep original sha (of the source PDF)
        from src.ingest.hashing import sha256_file
        result.pdf_path = str(pdf_path)
        result.sha256 = sha256_file(pdf_path)
        result.parser = self.name
        result.parser_version = self.version
        for p in result.pages:
            p.provenance = "ocr_derived"
        return result

"""PyMuPDF reference parser.

The deterministic text layer used for (a) verbatim spans, (b) the fidelity gate
that verifies VLM output, and (c) --show-source crops. Extracts per-block text
with bbox + font size/weight, detects page columns, and emits reading-order blocks.
"""
from __future__ import annotations

from pathlib import Path

import pymupdf as fitz  # PyMuPDF (>=1.24 exposes the top-level `pymupdf` module)

from src.ingest.blocks import Block, PageBlocks, ParseResult, Span
from src.ingest.hashing import sha256_file
from src.ingest.parser_base import Parser
from src.ingest.textnorm import text_quality_ratio

_BOLD_FLAG = 1 << 4  # PyMuPDF span flag bit 4 = bold


def _span_bold(span: dict) -> bool:
    if span.get("flags", 0) & _BOLD_FLAG:
        return True
    return "bold" in span.get("font", "").lower() or "black" in span.get("font", "").lower()


def _detect_columns(blocks: list[Block], page_width: float) -> int:
    n = len(blocks)
    if n < 6:
        return 1
    mid = page_width / 2.0
    eps = page_width * 0.04
    left = [b for b in blocks if (b.bbox[0] + b.bbox[2]) / 2 < mid]
    right = [b for b in blocks if (b.bbox[0] + b.bbox[2]) / 2 >= mid]
    crossing = [b for b in blocks if b.bbox[0] < mid - eps and b.bbox[2] > mid + eps]
    if len(left) >= n * 0.25 and len(right) >= n * 0.25 and len(crossing) <= n * 0.15:
        return 2
    return 1


def _order_blocks(blocks: list[Block], n_columns: int, page_width: float) -> list[Block]:
    if n_columns == 2:
        mid = page_width / 2.0
        for b in blocks:
            b.column = 0 if (b.bbox[0] + b.bbox[2]) / 2 < mid else 1
        ordered = sorted(blocks, key=lambda b: (b.column, round(b.bbox[1], 1), b.bbox[0]))
    else:
        for b in blocks:
            b.column = 0
        ordered = sorted(blocks, key=lambda b: (round(b.bbox[1], 1), b.bbox[0]))
    for i, b in enumerate(ordered):
        b.order = i
    return ordered


class PyMuPDFParser(Parser):
    name = "pymupdf"
    version = "2"  # v2: capture the PDF outline (get_toc) into meta for name recovery

    def parse(self, pdf_path: Path, page_range: tuple[int, int] | None = None) -> ParseResult:
        pdf_path = Path(pdf_path)
        sha = sha256_file(pdf_path)
        doc = fitz.open(pdf_path)
        pages: list[PageBlocks] = []
        first = (page_range[0] - 1) if page_range else 0
        last = (page_range[1] - 1) if page_range else (doc.page_count - 1)
        first = max(0, first)
        last = min(doc.page_count - 1, last)
        try:
            for pno in range(first, last + 1):
                page = doc[pno]
                rect = page.rect
                data = page.get_text("dict")
                raw_blocks: list[Block] = []
                for blk in data.get("blocks", []):
                    if blk.get("type", 0) != 0:  # 0 = text, 1 = image
                        continue
                    spans: list[Span] = []
                    parts: list[str] = []
                    for line in blk.get("lines", []):
                        line_txt = "".join(s.get("text", "") for s in line.get("spans", []))
                        parts.append(line_txt)
                        for s in line.get("spans", []):
                            spans.append(Span(
                                text=s.get("text", ""),
                                bbox=tuple(s.get("bbox", (0, 0, 0, 0))),
                                size=float(s.get("size", 0.0)),
                                bold=_span_bold(s),
                                font=s.get("font", ""),
                            ))
                    text = "\n".join(parts).strip()
                    if not text:
                        continue
                    max_size = max((s.size for s in spans), default=0.0)
                    is_bold = bool(spans) and all(s.bold for s in spans)
                    raw_blocks.append(Block(
                        text=text, bbox=tuple(blk.get("bbox", (0, 0, 0, 0))),
                        page=pno + 1, spans=spans, max_size=max_size, is_bold=is_bold,
                    ))
                n_columns = _detect_columns(raw_blocks, rect.width)
                ordered = _order_blocks(raw_blocks, n_columns, rect.width)
                page_text = "\n".join(b.text for b in ordered)
                pages.append(PageBlocks(
                    page=pno + 1, width=rect.width, height=rect.height, blocks=ordered,
                    provenance="digital", char_count=len(page_text),
                    dict_word_ratio=text_quality_ratio(page_text), n_columns=n_columns,
                ))
            # PDF outline (bookmarks): [[level, title, page], ...] with 1-based pages.
            # Reliable page->name source for books that ship one (see segment._toc_title).
            try:
                toc = doc.get_toc(simple=True)
            except Exception:
                toc = []
        finally:
            doc.close()
        return ParseResult(
            pdf_path=str(pdf_path), sha256=sha, parser=self.name,
            parser_version=self.version, pages=pages,
            meta={"page_count": len(pages), "toc": toc},
        )

"""Backend-agnostic parse data model.

Every parser backend (pymupdf, docling, marker, ocr) maps its output into these
structures so the rest of the pipeline is parser-independent. Coordinates are PDF
points, origin top-left, 1-based page numbers.
"""
from __future__ import annotations

from dataclasses import dataclass, field

BBox = tuple[float, float, float, float]  # x0, y0, x1, y1


@dataclass
class Span:
    text: str
    bbox: BBox
    size: float = 0.0
    bold: bool = False
    font: str = ""


@dataclass
class Block:
    """A layout block (a paragraph, heading, or table cell run)."""
    text: str
    bbox: BBox
    page: int  # 1-based
    spans: list[Span] = field(default_factory=list)
    max_size: float = 0.0  # largest font size in the block (heading detection)
    is_bold: bool = False
    kind: str = "text"  # text | heading | table | figure | caption
    column: int = 0  # assigned by the column detector (0 = left / single)
    order: int = 0  # reading order within the page

    @property
    def x0(self) -> float:
        return self.bbox[0]

    @property
    def y0(self) -> float:
        return self.bbox[1]


@dataclass
class PageBlocks:
    page: int  # 1-based
    width: float
    height: float
    blocks: list[Block] = field(default_factory=list)
    provenance: str = "digital"  # digital | ocr_derived
    char_count: int = 0
    dict_word_ratio: float = 1.0
    n_columns: int = 1

    def text(self) -> str:
        """Reading-order text of the page (blocks already ordered)."""
        return "\n".join(b.text for b in self.blocks if b.text.strip())


@dataclass
class ParseResult:
    pdf_path: str
    sha256: str
    parser: str
    parser_version: str
    pages: list[PageBlocks] = field(default_factory=list)
    meta: dict = field(default_factory=dict)

    def text(self) -> str:
        return "\n\f\n".join(p.text() for p in self.pages)

    def page_text(self, page: int) -> str:
        for p in self.pages:
            if p.page == page:
                return p.text()
        return ""

    @property
    def n_pages(self) -> int:
        return len(self.pages)

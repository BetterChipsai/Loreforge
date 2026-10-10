"""Render a PNG crop of a source region (for `--show-source` and the web preview).

Uses PyMuPDF to rasterize the exact bbox on the source page so you can eyeball the
provenance of any answer. Coordinates are top-left origin PDF points (our convention).
"""
from __future__ import annotations

import base64
from pathlib import Path

import pymupdf


class PageNotFound(LookupError):
    """The PDF has no such page."""


def render_crop_png(
    pdf_path: Path,
    page: int,
    bbox: tuple[float, float, float, float] | None = None,
    dpi: int = 150,
    pad: float = 6.0,
) -> bytes:
    """Return PNG bytes of `page` (1-based), cropped to `bbox` (+padding) if given. Raises
    PageNotFound for a page the PDF doesn't have."""
    doc = pymupdf.open(pdf_path)
    try:
        if not 1 <= page <= doc.page_count:
            raise PageNotFound(f"{Path(pdf_path).name} has no page {page}")
        pg = doc[page - 1]
        zoom = dpi / 72.0
        matrix = pymupdf.Matrix(zoom, zoom)
        clip = None
        if bbox is not None:
            x0, y0, x1, y1 = bbox
            clip = pymupdf.Rect(
                max(0, x0 - pad), max(0, y0 - pad),
                min(pg.rect.width, x1 + pad), min(pg.rect.height, y1 + pad),
            )
        pix = pg.get_pixmap(matrix=matrix, clip=clip)
        return pix.tobytes("png")
    finally:
        doc.close()


def render_crop_data_uri(pdf_path: Path, page: int, bbox=None, dpi: int = 150) -> str:
    png = render_crop_png(pdf_path, page, bbox, dpi)
    return "data:image/png;base64," + base64.b64encode(png).decode("ascii")


def save_crop(pdf_path: Path, page: int, out_path: Path, bbox=None, dpi: int = 150) -> Path:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(render_crop_png(pdf_path, page, bbox, dpi))
    return out_path

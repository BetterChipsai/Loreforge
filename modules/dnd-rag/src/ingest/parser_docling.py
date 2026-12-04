"""Docling parser backend (opt-in: `ingest.default_parser` / `per_file` for `docling`,
`ingest.image_page_parser` for `docling_vlm`).

Two modes:
  - standard  : layout model + TableFormer keep tables/columns intact. Uses the
                embedded text layer for text (low hallucination risk). provenance='digital'.
  - vlm       : granite-docling VLM reads the page pixels (for image-only pages /
                in-image content). provenance='ocr_derived' (weaker; fidelity-gated).

Model artifacts live under models/docling (settings.cache_dir) + HF_HOME so the
system loads them fully offline after `scripts/fetch_models.py`.
"""
from __future__ import annotations

from pathlib import Path

from src.config import Config
from src.ingest.blocks import Block, PageBlocks, ParseResult
from src.ingest.hashing import sha256_file
from src.ingest.parser_base import Parser
from src.ingest.textnorm import text_quality_ratio
from src.logging_setup import get_logger

log = get_logger(__name__)

# labels docling assigns to heading-like items (their blocks get kind "heading")
_HEADING_LABELS = {"title", "section_header", "page_header"}


def configure_docling_cache(models_dir: Path) -> Path:
    """Point docling's artifact cache at the mounted models volume (persist offline)."""
    from docling.datamodel.settings import settings

    cache = Path(models_dir) / "docling"
    settings.cache_dir = cache
    return cache


class DoclingParser(Parser):
    version = "1"

    def __init__(self, cfg: Config, vlm: bool = False):
        self.vlm = vlm
        self.name = "docling_vlm" if vlm else "docling"
        self._cache_dir = configure_docling_cache(cfg.models_dir)

    def _artifacts_path(self) -> str | None:
        p = self._cache_dir / "models"
        return str(p) if p.exists() else None

    def _build_converter(self):
        from docling.datamodel.base_models import InputFormat
        from docling.document_converter import DocumentConverter, PdfFormatOption

        artifacts = self._artifacts_path()
        if self.vlm:
            from docling.datamodel import vlm_model_specs
            from docling.datamodel.pipeline_options import VlmPipelineOptions
            from docling.pipeline.vlm_pipeline import VlmPipeline

            opts = VlmPipelineOptions(vlm_options=vlm_model_specs.GRANITEDOCLING_TRANSFORMERS)
            if artifacts:
                opts.artifacts_path = artifacts
            fmt = PdfFormatOption(pipeline_cls=VlmPipeline, pipeline_options=opts)
        else:
            from docling.datamodel.pipeline_options import PdfPipelineOptions

            opts = PdfPipelineOptions(
                do_ocr=False,               # digital text layer; OCR handled by the ocr backend
                do_table_structure=True,    # TableFormer keeps tables intact
                generate_page_images=False,
                images_scale=1.0,           # keep page rasters small (memory)
                layout_batch_size=1,        # process a page at a time -> bounded peak memory
                table_batch_size=1,
            )
            if artifacts:
                opts.artifacts_path = artifacts
            fmt = PdfFormatOption(pipeline_options=opts)
        return DocumentConverter(format_options={InputFormat.PDF: fmt})

    def parse(self, pdf_path: Path, page_range: tuple[int, int] | None = None) -> ParseResult:
        from docling_core.types.doc.document import TableItem, TextItem

        pdf_path = Path(pdf_path)
        sha = sha256_file(pdf_path)
        converter = self._build_converter()
        convert_kwargs = {"page_range": page_range} if page_range else {}
        res = converter.convert(str(pdf_path), **convert_kwargs)
        doc = res.document

        # page dimensions (for bbox origin conversion + PageBlocks size)
        page_dims: dict[int, tuple[float, float]] = {}
        for pno, page in getattr(doc, "pages", {}).items():
            size = getattr(page, "size", None)
            if size is not None:
                page_dims[int(pno)] = (float(size.width), float(size.height))

        blocks_by_page: dict[int, list[Block]] = {}
        order_counter: dict[int, int] = {}

        for item, _level in doc.iterate_items(with_groups=False):
            text = ""
            if isinstance(item, TextItem):
                text = item.text or ""
            elif isinstance(item, TableItem):
                try:
                    text = item.export_to_markdown(doc)
                except Exception:
                    try:
                        text = item.export_to_dataframe().to_string()
                    except Exception:
                        text = ""
            else:
                continue
            if not text.strip():
                continue
            prov = getattr(item, "prov", None)
            if not prov:
                continue
            p0 = prov[0]
            page_no = int(p0.page_no)
            H = page_dims.get(page_no, (0.0, 0.0))[1]
            bbox = self._bbox_top_left(p0.bbox, H)
            label = str(getattr(item, "label", "") or "")
            kind = "table" if isinstance(item, TableItem) else (
                "heading" if label in _HEADING_LABELS else "text"
            )
            order = order_counter.get(page_no, 0)
            order_counter[page_no] = order + 1
            blocks_by_page.setdefault(page_no, []).append(
                Block(text=text.strip(), bbox=bbox, page=page_no, spans=[],
                      max_size=0.0, is_bold=(kind == "heading"), kind=kind, order=order)
            )

        provenance = "ocr_derived" if self.vlm else "digital"
        pages: list[PageBlocks] = []
        for page_no in sorted(set(list(page_dims) + list(blocks_by_page))):
            w, h = page_dims.get(page_no, (0.0, 0.0))
            blks = blocks_by_page.get(page_no, [])
            page_text = "\n".join(b.text for b in blks)
            pages.append(PageBlocks(
                page=page_no, width=w, height=h, blocks=blks, provenance=provenance,
                char_count=len(page_text), dict_word_ratio=text_quality_ratio(page_text),
                n_columns=1,
            ))

        return ParseResult(
            pdf_path=str(pdf_path), sha256=sha, parser=self.name,
            parser_version=self.version, pages=pages,
            meta={"page_count": len(pages), "docling_status": str(res.status)},
        )

    @staticmethod
    def _bbox_top_left(bbox, page_height: float):
        try:
            from docling_core.types.doc.base import CoordOrigin

            if getattr(bbox, "coord_origin", None) == CoordOrigin.BOTTOMLEFT and page_height:
                b2 = bbox.to_top_left_origin(page_height=page_height)
                return (float(b2.l), float(b2.t), float(b2.r), float(b2.b))
        except Exception:
            pass
        return (float(bbox.l), float(bbox.t), float(bbox.r), float(bbox.b))

"""Marker parser backend (optional, opt-in via the `marker` extra).

Marker is excellent on complex magazine-style layouts. Constraint 1 (no cloud):
its `--use_llm` mode defaults to a hosted Gemini model, so this adapter runs Marker
WITHOUT any LLM service by default, and FAILS LOUDLY if a cloud LLM service is
configured — a missing-API-key error must never be the thing that tells you it
tried to phone home.

Blocks carry page + bbox from Marker's JSON renderer. provenance='ocr_derived'
(Marker transcribes; the PyMuPDF reference still verifies every number).
"""
from __future__ import annotations

import os
from pathlib import Path

from src.config import Config
from src.ingest.blocks import Block, PageBlocks, ParseResult
from src.ingest.hashing import sha256_file
from src.ingest.parser_base import Parser
from src.ingest.textnorm import text_quality_ratio

# env vars that would indicate a cloud LLM service — refuse if any is set.
_CLOUD_ENV = ["GOOGLE_API_KEY", "GEMINI_API_KEY", "OPENAI_API_KEY", "ANTHROPIC_API_KEY"]


def _assert_no_cloud_llm(cfg: Config) -> None:
    for var in _CLOUD_ENV:
        if os.environ.get(var):
            raise RuntimeError(
                f"Marker backend refused: cloud LLM env var {var} is set. "
                "This system is offline-only (constraint 1). Unset it or pin Marker's "
                "LLM service to the local Ollama backend."
            )


class MarkerParser(Parser):
    name = "marker"
    version = "1"

    def __init__(self, cfg: Config):
        self.cfg = cfg
        _assert_no_cloud_llm(cfg)

    def parse(self, pdf_path: Path, page_range: tuple[int, int] | None = None) -> ParseResult:
        try:
            from marker.converters.pdf import PdfConverter
            from marker.models import create_model_dict
        except Exception as exc:  # marker not installed
            raise RuntimeError(
                "Marker is not installed. Rebuild with EXTRAS='--extra marker' "
                f"(`docker compose build --build-arg EXTRAS='--extra marker'`). ({exc})"
            ) from exc

        pdf_path = Path(pdf_path)
        sha = sha256_file(pdf_path)
        config = {"output_format": "json", "paginate_output": True}
        if page_range:  # marker uses 0-based inclusive page range strings
            config["page_range"] = f"{page_range[0] - 1}-{page_range[1] - 1}"
        # use_llm intentionally omitted -> no cloud service is ever contacted.
        converter = PdfConverter(artifact_dict=create_model_dict(), config=config)
        rendered = converter(str(pdf_path))
        pages = self._blocks_from_json(rendered)
        return ParseResult(
            pdf_path=str(pdf_path), sha256=sha, parser=self.name,
            parser_version=self.version, pages=pages, meta={"page_count": len(pages)},
        )

    def _blocks_from_json(self, rendered) -> list[PageBlocks]:
        pages: list[PageBlocks] = []
        # Marker JSON: rendered.children = page nodes; each has .bbox, .children (blocks).
        page_nodes = getattr(rendered, "children", None) or []
        for i, page_node in enumerate(page_nodes, start=1):
            pbox = getattr(page_node, "bbox", [0, 0, 0, 0]) or [0, 0, 0, 0]
            width = float(pbox[2] - pbox[0]) if len(pbox) == 4 else 0.0
            height = float(pbox[3] - pbox[1]) if len(pbox) == 4 else 0.0
            blocks: list[Block] = []
            for order, node in enumerate(_iter_leaf_blocks(page_node)):
                text = (getattr(node, "html", None) or getattr(node, "text", "") or "").strip()
                text = _strip_html(text)
                if not text:
                    continue
                bb = getattr(node, "bbox", [0, 0, 0, 0]) or [0, 0, 0, 0]
                bbox = (float(bb[0]), float(bb[1]), float(bb[2]), float(bb[3])) if len(bb) == 4 else (0, 0, 0, 0)
                blocks.append(Block(text=text, bbox=bbox, page=i, order=order, kind="text"))
            page_text = "\n".join(b.text for b in blocks)
            pages.append(PageBlocks(
                page=i, width=width, height=height, blocks=blocks, provenance="ocr_derived",
                char_count=len(page_text), dict_word_ratio=text_quality_ratio(page_text),
            ))
        return pages


def _iter_leaf_blocks(node):
    children = getattr(node, "children", None)
    if not children:
        yield node
        return
    for child in children:
        yield from _iter_leaf_blocks(child)


def _strip_html(s: str) -> str:
    import re

    return re.sub(r"<[^>]+>", "", s).strip()

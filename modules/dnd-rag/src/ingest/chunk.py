"""Page-text chunking for the passage corpus.

The entity segmenters only capture structured entries (statblocks, spells, items, feats,
subclass features, roll tables); general rules/lore/NPC prose is otherwise dropped. To answer
questions grounded in the books, chunk each page's reading-order text into overlapping
passages, each keeping its exact source_pdf + page for citation. Chunks never cross a page
boundary, so every citation is page-accurate.
"""
from __future__ import annotations

import re
from dataclasses import dataclass

from src.ingest.ids import file_slug


@dataclass
class Passage:
    id: str
    source_pdf: str
    page: int
    text: str
    score: float = 0.0            # set by retrieval (cosine), 0 at ingest time

    def citation(self) -> str:
        return f"[{self.source_pdf} p.{self.page}]"


def _split(text: str, max_chars: int, overlap: int) -> list[str]:
    """Greedy paragraph packing into ~max_chars windows with a char overlap tail.
    A single paragraph longer than max_chars is hard-wrapped."""
    paras = [p.strip() for p in re.split(r"\n{1,}", text) if p.strip()]
    chunks: list[str] = []
    cur = ""
    for p in paras:
        # hard-wrap an oversize paragraph on its own
        while len(p) > max_chars:
            if cur:
                chunks.append(cur)
                cur = ""
            head, p = p[:max_chars], p[max_chars - overlap:] if overlap else p[max_chars:]
            chunks.append(head)
        if cur and len(cur) + 1 + len(p) > max_chars:
            chunks.append(cur)
            tail = cur[-overlap:] if overlap else ""      # carry context into the next window
            cur = (tail + "\n" + p).strip() if tail else p
        else:
            cur = (cur + "\n" + p) if cur else p
    if cur.strip():
        chunks.append(cur.strip())
    return chunks


def chunk_pages(result, source_pdf: str, max_chars: int = 1800,
                overlap: int = 200) -> list[Passage]:
    """Split every page's reading-order text into overlapping Passages (page-accurate)."""
    slug = file_slug(source_pdf)
    out: list[Passage] = []
    n_chunks: dict[int, int] = {}                         # per-page counter; stays unique even
    for pg in result.pages:                               # if a page number appears twice
        txt = (pg.text() or "").strip()
        if len(txt) < 40:                                 # skip near-empty / image-only pages
            continue
        for chunk in _split(txt, max_chars, overlap):
            if len(chunk.strip()) < 40:
                continue
            i = n_chunks.get(pg.page, 0)
            n_chunks[pg.page] = i + 1
            out.append(Passage(id=f"{slug}-p{pg.page}-c{i}", source_pdf=source_pdf,
                               page=pg.page, text=chunk.strip()))
    return out

"""Stable, collision-free ids for everything derived from a PDF (entities, tables, passages)."""
from __future__ import annotations

import hashlib

from slugify import slugify


def file_slug(source_pdf: str) -> str:
    """Readable slug of the file's relative path plus a hash of the full path. The hash keeps
    sibling files apart whose slug prefixes match (every `Fateforge/Adventures/…` book, the
    `Pokedex_vol1-NNN` sheets): with a truncated slug alone their ids collided, and one book's
    entities silently overwrote another's."""
    stem = slugify(source_pdf.rsplit(".", 1)[0])[:32] or "book"
    return f"{stem}-{hashlib.sha1(source_pdf.encode('utf-8')).hexdigest()[:8]}"

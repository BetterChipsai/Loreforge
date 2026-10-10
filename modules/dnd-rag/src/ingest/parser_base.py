"""Parser backend interface: `Parser.parse(pdf) -> ParseResult`."""
from __future__ import annotations

import abc
from pathlib import Path

from src.ingest.blocks import ParseResult


class Parser(abc.ABC):
    #: stable backend id used in the cache key and per_file config
    name: str = "base"
    #: bump when parsing logic changes so cached output is invalidated
    version: str = "0"

    @abc.abstractmethod
    def parse(self, pdf_path: Path, page_range: tuple[int, int] | None = None) -> ParseResult:
        """Parse a PDF into page blocks. Must set provenance per page.

        page_range: optional (first, last) 1-based inclusive page window. None = all
        pages. Used by the bake-off (bounded runs) and page previews.
        """
        raise NotImplementedError

    def cache_key_parts(self) -> tuple[str, str]:
        return (self.name, self.version)

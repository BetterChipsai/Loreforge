"""Parser output cache, keyed on (file_sha256, parser, parser_version) and, for a parse of
a page window, that window.

Switching parser backends never re-runs a long VLM pass over unchanged files.
Stored as gzipped JSON under paths.cache_dir.
"""
from __future__ import annotations

import gzip
import json
from pathlib import Path

from src.ingest.blocks import Block, PageBlocks, ParseResult, Span


def _key(sha: str, parser: str, version: str, tag: str = "") -> str:
    suffix = f".{tag}" if tag else ""
    return f"{sha}.{parser}.v{version}{suffix}.json.gz"


def cache_path(cache_dir: Path, sha: str, parser: str, version: str, tag: str = "") -> Path:
    return cache_dir / _key(sha, parser, version, tag)


def _result_to_dict(r: ParseResult) -> dict:
    return {
        "pdf_path": r.pdf_path,
        "sha256": r.sha256,
        "parser": r.parser,
        "parser_version": r.parser_version,
        "meta": r.meta,
        "pages": [
            {
                "page": p.page,
                "width": p.width,
                "height": p.height,
                "provenance": p.provenance,
                "char_count": p.char_count,
                "dict_word_ratio": p.dict_word_ratio,
                "n_columns": p.n_columns,
                "blocks": [
                    {
                        "text": b.text,
                        "bbox": list(b.bbox),
                        "page": b.page,
                        "max_size": b.max_size,
                        "is_bold": b.is_bold,
                        "kind": b.kind,
                        "column": b.column,
                        "order": b.order,
                        "spans": [
                            {"text": s.text, "bbox": list(s.bbox), "size": s.size,
                             "bold": s.bold, "font": s.font}
                            for s in b.spans
                        ],
                    }
                    for b in p.blocks
                ],
            }
            for p in r.pages
        ],
    }


def _dict_to_result(d: dict) -> ParseResult:
    pages = []
    for pd in d["pages"]:
        blocks = []
        for bd in pd["blocks"]:
            spans = [
                Span(text=s["text"], bbox=tuple(s["bbox"]), size=s["size"],
                     bold=s["bold"], font=s["font"])
                for s in bd.get("spans", [])
            ]
            blocks.append(Block(
                text=bd["text"], bbox=tuple(bd["bbox"]), page=bd["page"], spans=spans,
                max_size=bd["max_size"], is_bold=bd["is_bold"], kind=bd["kind"],
                column=bd["column"], order=bd["order"],
            ))
        pages.append(PageBlocks(
            page=pd["page"], width=pd["width"], height=pd["height"], blocks=blocks,
            provenance=pd["provenance"], char_count=pd["char_count"],
            dict_word_ratio=pd["dict_word_ratio"], n_columns=pd["n_columns"],
        ))
    return ParseResult(
        pdf_path=d["pdf_path"], sha256=d["sha256"], parser=d["parser"],
        parser_version=d["parser_version"], pages=pages, meta=d.get("meta", {}),
    )


def load(cache_dir: Path, sha: str, parser: str, version: str, tag: str = "") -> ParseResult | None:
    path = cache_path(cache_dir, sha, parser, version, tag)
    if not path.exists():
        return None
    try:
        with gzip.open(path, "rt", encoding="utf-8") as fh:
            return _dict_to_result(json.load(fh))
    except Exception:
        return None


def store(cache_dir: Path, result: ParseResult, tag: str = "") -> Path:
    cache_dir.mkdir(parents=True, exist_ok=True)
    path = cache_path(cache_dir, result.sha256, result.parser, result.parser_version, tag)
    tmp = path.with_suffix(".tmp")
    with gzip.open(tmp, "wt", encoding="utf-8") as fh:
        doc = _result_to_dict(result)
        try:
            # the whole text in one write: json.dump() runs the pure-Python encoder and hands
            # the stream one token at a time (same text, same bytes, more time)
            fh.write(json.dumps(doc, ensure_ascii=False))
        except (TypeError, ValueError):
            # not JSON, or not UTF-8 (a lone surrogate from an undecodable path). Nothing has
            # been written yet: the streamed write fails exactly as it always did
            json.dump(doc, fh, ensure_ascii=False)
    tmp.replace(path)
    return path

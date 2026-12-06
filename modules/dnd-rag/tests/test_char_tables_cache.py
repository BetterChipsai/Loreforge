"""The parse cache file: its name, the JSON text inside it, and what `load` hands back.

Offline; the ParseResult is built by hand and all content is invented.
"""
from __future__ import annotations

import gzip
import json

import pytest

from src.ingest import cache
from src.ingest.blocks import Block, PageBlocks, ParseResult, Span

_SHA = "ab" * 32


def _result() -> ParseResult:
    spans = [
        Span(text="Gl\u00fchwurm \u2013 \ufb01re", bbox=(36.0, 51.5, 120.25, 60.0), size=9.5,
             bold=True, font="Invented-Bold"),
        Span(text="1\u00a0", bbox=(36.0, 62.0, 41.0, 71.0)),
    ]
    blocks = [
        Block(text="Gl\u00fchwurm \u2013 \ufb01re\n1\u00a0", bbox=(36.0, 51.5, 120.25, 71.0), page=3,
              spans=spans, max_size=9.5, is_bold=False, kind="heading", column=1, order=0),
        Block(text="\"quoted\" \\ back\tslash", bbox=(0, 1, 2, 3), page=3),
    ]
    pages = [
        PageBlocks(page=3, width=300.0, height=400.5, blocks=blocks, provenance="digital",
                   char_count=22, dict_word_ratio=0.75, n_columns=2),
        PageBlocks(page=4, width=300.0, height=400.5, provenance="ocr_derived"),
    ]
    return ParseResult(pdf_path="/books/Sub Dir/Gl\u00fchwurm.pdf", sha256=_SHA, parser="pymupdf",
                       parser_version="2", pages=pages,
                       meta={"page_count": 2, "toc": [[1, "Kapitel \u00dc \u2014 eins", 3]]})


# the file's content, character for character: key order, separators, floats, unescaped unicode
_TEXT = (
    '{"pdf_path": "/books/Sub Dir/Gl\u00fchwurm.pdf", "sha256": "' + _SHA + '", '
    '"parser": "pymupdf", "parser_version": "2", '
    '"meta": {"page_count": 2, "toc": [[1, "Kapitel \u00dc \u2014 eins", 3]]}, '
    '"pages": [{"page": 3, "width": 300.0, "height": 400.5, "provenance": "digital", '
    '"char_count": 22, "dict_word_ratio": 0.75, "n_columns": 2, "blocks": ['
    '{"text": "Gl\u00fchwurm \u2013 \ufb01re\\n1\u00a0", "bbox": [36.0, 51.5, 120.25, 71.0], '
    '"page": 3, "max_size": 9.5, "is_bold": false, "kind": "heading", "column": 1, "order": 0, '
    '"spans": [{"text": "Gl\u00fchwurm \u2013 \ufb01re", "bbox": [36.0, 51.5, 120.25, 60.0], '
    '"size": 9.5, "bold": true, "font": "Invented-Bold"}, '
    '{"text": "1\u00a0", "bbox": [36.0, 62.0, 41.0, 71.0], "size": 0.0, "bold": false, '
    '"font": ""}]}, '
    '{"text": "\\"quoted\\" \\\\ back\\tslash", "bbox": [0, 1, 2, 3], "page": 3, '
    '"max_size": 0.0, "is_bold": false, "kind": "text", "column": 0, "order": 0, "spans": []}]}, '
    '{"page": 4, "width": 300.0, "height": 400.5, "provenance": "ocr_derived", "char_count": 0, '
    '"dict_word_ratio": 1.0, "n_columns": 1, "blocks": []}]}'
)


def test_store_writes_one_gzip_file_named_by_sha_parser_version_and_tag(tmp_path):
    cache_dir = tmp_path / "index" / "cache"          # created on the first store
    path = cache.store(cache_dir, _result(), "p3-4")
    assert path == cache_dir / f"{_SHA}.pymupdf.v2.p3-4.json.gz"
    assert path == cache.cache_path(cache_dir, _SHA, "pymupdf", "2", "p3-4")
    assert [p.name for p in cache_dir.iterdir()] == [path.name]      # no temp file left behind
    whole = cache.store(cache_dir, _result())
    assert whole.name == f"{_SHA}.pymupdf.v2.json.gz"
    assert whole == cache.cache_path(cache_dir, _SHA, "pymupdf", "2")


def test_stored_file_is_gzip_at_best_compression_holding_this_json_text(tmp_path):
    path = cache.store(tmp_path, _result(), "p3-4")
    raw = path.read_bytes()
    assert raw[:3] == b"\x1f\x8b\x08"       # gzip, deflate
    assert raw[8] == 2                      # XFL: written at the highest compression level
    assert gzip.decompress(raw).decode("utf-8") == _TEXT
    assert json.loads(_TEXT)["pages"][0]["blocks"][0]["spans"][1]["text"] == "1\u00a0"


def test_store_replaces_an_existing_file(tmp_path):
    first = cache.store(tmp_path, _result())
    changed = _result()
    changed.pages = changed.pages[:1]
    assert cache.store(tmp_path, changed) == first
    assert [p.name for p in tmp_path.iterdir()] == [first.name]
    assert len(cache.load(tmp_path, _SHA, "pymupdf", "2").pages) == 1


def test_load_returns_what_was_stored_with_tuple_boxes(tmp_path):
    cache.store(tmp_path, _result(), "p3-4")
    back = cache.load(tmp_path, _SHA, "pymupdf", "2", "p3-4")
    assert back == _result()
    block = back.pages[0].blocks[0]
    assert type(block.bbox) is tuple and type(block.spans[0].bbox) is tuple
    assert block.spans[0] == Span(text="Gl\u00fchwurm \u2013 \ufb01re",
                                  bbox=(36.0, 51.5, 120.25, 60.0), size=9.5, bold=True,
                                  font="Invented-Bold")
    assert back.meta == {"page_count": 2, "toc": [[1, "Kapitel \u00dc \u2014 eins", 3]]}
    assert back.pages[1] == PageBlocks(page=4, width=300.0, height=400.5,
                                       provenance="ocr_derived")


def test_load_misses_on_another_key(tmp_path):
    cache.store(tmp_path, _result(), "p3-4")
    assert cache.load(tmp_path, _SHA, "pymupdf", "2") is None            # other page window
    assert cache.load(tmp_path, _SHA, "pymupdf", "1", "p3-4") is None    # other parser version
    assert cache.load(tmp_path, _SHA, "ocr", "2", "p3-4") is None
    assert cache.load(tmp_path, "cd" * 32, "pymupdf", "2", "p3-4") is None
    assert cache.load(tmp_path / "nowhere", _SHA, "pymupdf", "2") is None


def test_load_treats_an_unreadable_file_as_a_miss(tmp_path):
    path = cache.store(tmp_path, _result())
    good = path.read_bytes()
    path.write_bytes(good[: len(good) // 2])                             # cut short
    assert cache.load(tmp_path, _SHA, "pymupdf", "2") is None
    path.write_bytes(b"not gzip at all")
    assert cache.load(tmp_path, _SHA, "pymupdf", "2") is None
    path.write_bytes(gzip.compress(b'{"pages": [{"page": 1}]}'))         # a page without its keys
    assert cache.load(tmp_path, _SHA, "pymupdf", "2") is None


def test_load_accepts_a_file_without_spans_or_meta(tmp_path):
    doc = json.loads(_TEXT)
    del doc["meta"]
    for page in doc["pages"]:
        for block in page["blocks"]:
            del block["spans"]
    path = cache.cache_path(tmp_path, _SHA, "pymupdf", "2")
    path.write_bytes(gzip.compress(json.dumps(doc).encode("utf-8")))
    back = cache.load(tmp_path, _SHA, "pymupdf", "2")
    assert back.meta == {}
    assert [b.spans for b in back.pages[0].blocks] == [[], []]
    assert back.pages[0].blocks[0].text == "Gl\u00fchwurm \u2013 \ufb01re\n1\u00a0"


def test_store_fails_on_text_utf8_cannot_hold_and_keeps_the_old_file(tmp_path):
    # a path with undecodable bytes reaches Python with lone surrogates; the error names the
    # character's place in the JSON string it sits in, not in the whole document
    path = cache.store(tmp_path, _result())
    good = path.read_bytes()
    for field, position in (("pdf_path", 8), ("block", 3)):
        bad = _result()
        if field == "pdf_path":
            bad.pdf_path = "/books/\udcff.pdf"
        else:
            bad.pages[0].blocks[1].text = "ab\udcff"
        with pytest.raises(UnicodeEncodeError) as err:
            cache.store(tmp_path, bad)
        assert str(err.value) == ("'utf-8' codec can't encode character '\\udcff' in position "
                                  f"{position}: surrogates not allowed")
        assert path.read_bytes() == good                                 # the entry is untouched
    assert cache.load(tmp_path, _SHA, "pymupdf", "2") == _result()
    # the failed write's temp file stays, cut off before the string that could not be encoded
    tmp = tmp_path / f"{_SHA}.pymupdf.v2.json.tmp"
    # quirk, pinned for the cleanup; free to fix deliberately
    assert sorted(p.name for p in tmp_path.iterdir()) == sorted([path.name, tmp.name])
    assert gzip.decompress(tmp.read_bytes()).decode("utf-8") == _TEXT[:_TEXT.index('"\\"quoted')]


def test_store_fails_on_a_value_json_cannot_hold(tmp_path):
    bad = _result()
    bad.meta["toc"] = {1, 2}
    with pytest.raises(TypeError) as err:
        cache.store(tmp_path, bad)
    assert str(err.value) == "Object of type set is not JSON serializable"
    assert cache.load(tmp_path, _SHA, "pymupdf", "2") is None
    tmp = tmp_path / f"{_SHA}.pymupdf.v2.json.tmp"
    # quirk, pinned for the cleanup; free to fix deliberately
    assert [p.name for p in tmp_path.iterdir()] == [tmp.name]
    assert gzip.decompress(tmp.read_bytes()).decode("utf-8") == _TEXT[:_TEXT.index("[[1, ")]

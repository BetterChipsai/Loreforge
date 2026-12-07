"""The ingest job when the run fails although the index has a row for the book's name. The
PDF stays in the library, and the job's error has no "moved" suffix, only when the row is of
this very file (the run failed after the file was committed: the closing pass). A row an
earlier ingest left for other bytes does not keep a failed upload in the library."""
from __future__ import annotations

import time

from src.index import db
from tests._api import library, make_app, pdf_bytes, serve

_PROSE = "\n".join([
    "The bell wardens of the salt quay ring the tide in.",
    "Each warden keeps a brass bell on a braided rope and",
    "counts the boats that pass the quay before the fog.",
    "When a boat is late, the wardens ring twice and wait,",
    "and the harbour cooks keep a pot of broth warm for it.",
])
INDEX_FAILED = "Indexing the book failed."
MOVED = "It was moved out of the library, so it can be uploaded again."


def _real_ingest(tmp_path, monkeypatch):
    from src.index import ingest

    lib = library(tmp_path, monkeypatch)
    lib.cfg.ingest.image_page_parser = lib.cfg.ingest.image_page_fallback = "ocr"
    monkeypatch.setattr(ingest, "embedder", lambda _cfg: lib.emb)
    return lib


def _finished(client, job_id: str) -> dict:
    end = time.monotonic() + 15.0
    while client.get(f"/api/jobs/{job_id}").json()["status"] not in ("done", "error"):
        assert time.monotonic() < end, "timed out"
        time.sleep(0.01)
    return client.get(f"/api/jobs/{job_id}").json()


def _file_row(cfg, key: str):
    con = db.connect(cfg.index_dir)
    try:
        return con.execute("SELECT n_entities, duplicate_of FROM files WHERE path=?",
                           (key,)).fetchone()
    finally:
        con.close()


def test_a_run_that_fails_after_the_book_was_committed_leaves_it_in_the_library(
        tmp_path, monkeypatch):
    from src.index import ingest

    lib = _real_ingest(tmp_path, monkeypatch)

    def broken_finish(cfg, con, vs, summary):
        con.close()
        raise RuntimeError("compaction failed in " + str(cfg.index_dir))

    monkeypatch.setattr(ingest, "_finish", broken_finish)
    data = pdf_bytes(pages=2, text=_PROSE)
    with serve(make_app(lib)) as client:
        job = client.put("/api/books/Bell%20Wardens.pdf", content=data).json()
        failed = _finished(client, job["id"])
        assert failed["status"] == "error" and failed["entities"] is None
        assert failed["error"] == INDEX_FAILED                  # no "moved" suffix
        assert (lib.cfg.pdf_dir / "Bell Wardens.pdf").read_bytes() == data
        assert not (lib.cfg.pdf_dir / ".failed").exists()
        assert _file_row(lib.cfg, "Bell Wardens.pdf") is not None
        # the name stays taken: the book is in the library and in the index
        again = client.put("/api/books/Bell%20Wardens.pdf", content=data)
        assert again.status_code == 409 and again.json()["error"] == "exists"


def test_a_run_that_fails_before_the_file_moves_it_aside_and_keeps_the_earlier_row(
        tmp_path, monkeypatch):
    from src.index import ingest

    lib = _real_ingest(tmp_path, monkeypatch)
    # the index knows the name from an earlier ingest, but its PDF was removed by hand
    con = db.connect(lib.cfg.index_dir)
    db.record_file(con, "Bell Wardens.pdf", "d" * 64, "pymupdf", 3, "earlier")
    con.commit()
    con.close()

    def no_model(_cfg):
        raise RuntimeError("the embedding model is missing")

    monkeypatch.setattr(ingest, "embedder", no_model)
    data = pdf_bytes(pages=2, text=_PROSE)
    with serve(make_app(lib)) as client:
        job = client.put("/api/books/Bell%20Wardens.pdf", content=data).json()
        failed = _finished(client, job["id"])
        # the row is of another file's bytes, so this upload is not in the index
        assert failed["status"] == "error" and failed["error"] == f"{INDEX_FAILED} {MOVED}"
        assert not (lib.cfg.pdf_dir / "Bell Wardens.pdf").exists()
        assert (lib.cfg.pdf_dir / ".failed" / job["id"] / "Bell Wardens.pdf").read_bytes() == data
        row = _file_row(lib.cfg, "Bell Wardens.pdf")
        assert row is not None and row["n_entities"] == 3       # the earlier row, untouched


def test_the_same_failure_without_a_row_moves_the_pdf_aside(tmp_path, monkeypatch):
    from src.index import ingest

    lib = _real_ingest(tmp_path, monkeypatch)

    def no_model(_cfg):
        raise RuntimeError("the embedding model is missing")

    monkeypatch.setattr(ingest, "embedder", no_model)
    data = pdf_bytes(pages=2, text=_PROSE)
    with serve(make_app(lib)) as client:
        job = client.put("/api/books/Bell%20Wardens.pdf", content=data).json()
        failed = _finished(client, job["id"])
        assert failed["error"] == f"{INDEX_FAILED} {MOVED}"
        assert not (lib.cfg.pdf_dir / "Bell Wardens.pdf").exists()
        assert (lib.cfg.pdf_dir / ".failed" / job["id"] / "Bell Wardens.pdf").read_bytes() == data
        assert _file_row(lib.cfg, "Bell Wardens.pdf") is None

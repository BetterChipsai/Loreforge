"""Startup recovery (src/api/recovery.py): a PDF in the library that the index doesn't know — an
upload whose job a restart lost — is queued and ingested; indexed books, suppressed duplicates
and dot-folders are not; an upload made while the index loads gets exactly one job; a backlog
larger than the queue trickles in and leaves uploads room."""
from __future__ import annotations

import threading
import time
from types import SimpleNamespace

from src.api.app import create_app
from src.api.recovery import RECOVER_MAX_WAITING
from src.api.state import Snapshot
from src.index import db
from tests._api import BESTIARY, api_config, library, make_app, pdf_bytes, serve


def _wait(pred, timeout: float = 15.0) -> None:
    end = time.monotonic() + timeout
    while not pred():
        assert time.monotonic() < end, "timed out"
        time.sleep(0.01)


_PROSE = "\n".join([
    "The lantern keepers of the marsh road walk out at night.",
    "They carry a lantern on a long pole and sing to the",
    "travellers on the road. When a cart is stuck in the mud,",
    "the keepers help to pull it out, and they ask for a song.",
])


def test_an_unindexed_pdf_is_ingested_after_a_restart(tmp_path, monkeypatch):
    from src.index import ingest

    lib = library(tmp_path, monkeypatch)
    lib.cfg.ingest.image_page_parser = lib.cfg.ingest.image_page_fallback = "ocr"
    monkeypatch.setattr(ingest, "embedder", lambda _cfg: lib.emb)
    pdfs = lib.cfg.pdf_dir
    # published by an upload whose job the restart lost: on disk, no `files` row
    (pdfs / "Lantern Keepers.pdf").write_bytes(pdf_bytes(pages=2, text=_PROSE))
    # a suppressed duplicate has a row (duplicate_of set): never re-queued
    (pdfs / "Example Bestiary (1).pdf").write_bytes(pdf_bytes())
    con = db.connect(lib.cfg.index_dir)
    db.record_file(con, "Example Bestiary (1).pdf", "d" * 64, "pymupdf", 0, "now",
                   duplicate_of=BESTIARY)
    con.commit()
    con.close()
    # dot-folders are never library books
    (pdfs / ".failed" / "0123456789ab").mkdir(parents=True)
    (pdfs / ".failed" / "0123456789ab" / "Old Failure.pdf").write_bytes(pdf_bytes())
    (pdfs / ".incoming").mkdir()
    (pdfs / ".incoming" / "Stray.pdf").write_bytes(pdf_bytes())

    app = make_app(lib)
    with serve(app) as client:
        assert app.state.rag.recovery.finished.wait(15)
        assert app.state.rag.recovery.queued == ["Lantern Keepers.pdf"]
        jobs = client.get("/api/jobs").json()["jobs"]
        assert [j["files"] for j in jobs] == [["Lantern Keepers.pdf"]]
        _wait(lambda: client.get(f"/api/jobs/{jobs[0]['id']}").json()["status"]
              in ("done", "error"))
        done = client.get(f"/api/jobs/{jobs[0]['id']}").json()
        assert done["status"] == "done" and done["error"] is None, done
        # the two books, the suppressed duplicate and now the recovered one (new snapshot)
        assert client.get("/api/status").json()["stats"]["files"] == 4
    con = db.connect(lib.cfg.index_dir)
    assert db.file_sha(con, "Lantern Keepers.pdf") is not None
    con.close()

    app = make_app(lib)                                  # the next start: nothing to recover
    with serve(app) as client:
        assert app.state.rag.recovery.finished.wait(15)
        assert app.state.rag.recovery.queued == []
        assert client.get("/api/jobs").json() == {"jobs": []}


def _con_app(tmp_path, runner, gate: threading.Event | None = None):
    """An app over a bare SQLite index (a `files` table and nothing else)."""
    con = db.connect(tmp_path / "idx")
    cfg = api_config(tmp_path)

    def factory():
        if gate is not None:
            gate.wait(10)
        return Snapshot(index=SimpleNamespace(con=con), resolver=None, books={})

    app = create_app(cfg, snapshot_factory=factory, job_runner=runner, llm_probe=lambda: False)
    return app, cfg, con


def test_an_upload_while_the_index_loads_gets_exactly_one_job(tmp_path):
    gate = threading.Event()
    app, cfg, con = _con_app(tmp_path, lambda job: {"entities": 0}, gate)
    cfg.pdf_dir.mkdir(parents=True)
    (cfg.pdf_dir / "Waiting.pdf").write_bytes(pdf_bytes())       # lost by a restart
    with serve(app, wait=False) as client:
        r = client.put("/api/books/Early.pdf", content=pdf_bytes())
        assert r.status_code == 202                  # uploads work before the index is ready
        gate.set()
        assert app.state.rag.holder.wait_ready(10)
        assert app.state.rag.recovery.finished.wait(10)
        assert app.state.rag.recovery.queued == ["Waiting.pdf"]
        files = sorted(j["files"][0] for j in client.get("/api/jobs").json()["jobs"])
        assert files == ["Early.pdf", "Waiting.pdf"]
    con.close()


def test_a_backlog_trickles_in_and_leaves_uploads_room(tmp_path):
    release = threading.Event()
    app, cfg, con = _con_app(tmp_path, lambda job: release.wait(10) and {"entities": 1})
    names = [f"Book {n}.pdf" for n in range(9)] + ["Sub/Deep Book.pdf"]
    for name in [*names, "Indexed.pdf"]:
        (cfg.pdf_dir / name).parent.mkdir(parents=True, exist_ok=True)
        (cfg.pdf_dir / name).write_bytes(pdf_bytes())
    db.record_file(con, "Indexed.pdf", "e" * 64, "pymupdf", 3, "now")
    con.commit()
    jobs, recovery = app.state.rag.jobs, app.state.rag.recovery
    with serve(app) as client:
        try:
            # one running, RECOVER_MAX_WAITING waiting, and no more while nothing drains
            _wait(lambda: len(recovery.queued) == 1 + RECOVER_MAX_WAITING)
            time.sleep(0.3)
            assert len(recovery.queued) == 1 + RECOVER_MAX_WAITING
            assert jobs.running_id() is not None and jobs.queued() == RECOVER_MAX_WAITING
            # the rest of the queue is the uploads'
            assert client.post("/api/books/preflight",
                               json={"name": "Upload.pdf", "size": 100}).status_code == 204
            assert client.put("/api/books/Upload.pdf", content=pdf_bytes()).status_code == 202
        finally:
            release.set()
        assert recovery.finished.wait(15)
        assert recovery.queued == names                  # all of them, in order; not Indexed
        _wait(lambda: all(j["status"] == "done" for j in client.get("/api/jobs").json()["jobs"]))
        listed = client.get("/api/jobs").json()["jobs"]
        assert sorted(j["files"][0] for j in listed) == sorted([*names, "Upload.pdf"])
    con.close()

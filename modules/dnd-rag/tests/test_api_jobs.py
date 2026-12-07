"""Ingest jobs: the queue (FIFO, 8 waiting, last 50 kept, statuses and times), the job API, and
the real job — an incremental ingest of the uploaded file followed by a snapshot swap — on a
PDF drawn in the test (fake embedder, no models)."""
from __future__ import annotations

import hashlib
import threading
import time

import pytest

from src.api.jobs import JOB_ID, KEEP, MAX_QUEUED, JobFailed, JobQueue, QueueFull
from src.index import db
from tests._api import api_config, con_app, library, make_app, pdf_bytes, serve


def _wait(pred, timeout: float = 15.0) -> None:
    end = time.monotonic() + timeout
    while not pred():
        assert time.monotonic() < end, "timed out"
        time.sleep(0.01)


def _done(q: JobQueue, jid: str) -> bool:
    return q.get(jid)["status"] in ("done", "error")


def test_the_contract_limits():
    assert (MAX_QUEUED, KEEP) == (8, 50)


def test_jobs_run_one_at_a_time_in_order():
    order, gate = [], threading.Event()
    running = []

    def runner(job):
        running.append(job.id)
        assert len(running) - len(order) == 1          # never two at once
        gate.wait(5)
        order.append(job.files[0])
        return {"entities": len(order)}

    q = JobQueue(runner)
    q.start()
    try:
        ids = [q.submit(q.reserve(), [f"b{n}.pdf"])["id"] for n in range(4)]
        _wait(lambda: q.running_id() == ids[0])
        assert q.queued() == 3
        gate.set()
        _wait(lambda: all(_done(q, i) for i in ids))
        assert order == ["b0.pdf", "b1.pdf", "b2.pdf", "b3.pdf"]
        assert [q.get(i)["entities"] for i in ids] == [1, 2, 3, 4]
        assert q.running_id() is None and q.queued() == 0
    finally:
        gate.set()
        q.stop()


def test_at_most_eight_wait():
    q = JobQueue(lambda job: {})                       # not started: nothing leaves the queue
    for n in range(MAX_QUEUED):
        q.submit(q.reserve(), [f"{n}.pdf"])
    assert not q.has_room()
    with pytest.raises(QueueFull):
        q.reserve()


def test_a_released_reservation_frees_its_slot_once():
    q = JobQueue(lambda job: {}, max_queued=1)
    res = q.reserve()
    with pytest.raises(QueueFull):
        q.reserve()
    q.release(res)
    q.release(res)                                     # idempotent
    q.release(q.reserve())
    assert q.has_room()
    with pytest.raises(RuntimeError):
        q.submit(res, ["x.pdf"])                       # a used reservation can't be submitted


def test_reserve_when_waits_below_its_limit_and_gives_up_on_stop():
    q = JobQueue(lambda job: {})
    held = [q.reserve(), q.reserve()]
    stop, got = threading.Event(), []
    t = threading.Thread(target=lambda: got.append(q.reserve_when(2, stop, poll_s=5)))
    t.start()
    time.sleep(0.1)
    assert got == [] and q.has_room()                  # the queue has room, the limit not
    q.release(held.pop())                              # wakes the waiter at once
    t.join(2)
    assert len(got) == 1 and got[0] is not None
    t = threading.Thread(target=lambda: got.append(q.reserve_when(2, stop, poll_s=0.01)))
    t.start()
    stop.set()
    t.join(2)
    assert got[1] is None and not t.is_alive()


def test_statuses_times_and_errors():
    clock = [1_000]

    def tick() -> int:
        clock[0] += 1000
        return clock[0]

    def runner(job):
        if job.files[0] == "broken.pdf":
            raise JobFailed("The PDF could not be opened.")
        if job.files[0] == "crash.pdf":
            raise KeyError("internal detail")
        return {"entities": 7, "duplicate_of": "Original.pdf"}

    q = JobQueue(runner, clock_ms=tick)
    queued = q.submit(q.reserve(), ["good.pdf"])
    assert queued["status"] == "queued" and queued["created_at"] == 2000
    assert queued["entities"] is None and queued["error"] is None and queued["finished_at"] is None
    bad = q.submit(q.reserve(), ["broken.pdf"])["id"]
    crash = q.submit(q.reserve(), ["crash.pdf"])["id"]
    q.start()
    try:
        _wait(lambda: all(_done(q, i) for i in (queued["id"], bad, crash)))
    finally:
        q.stop()
    good = q.get(queued["id"])
    assert good["status"] == "done" and good["entities"] == 7 and good["error"] is None
    assert good["finished_at"] > good["created_at"] and good["duplicate_of"] == "Original.pdf"
    assert q.get(bad) | {"finished_at": 0} == {
        "id": bad, "status": "error", "files": ["broken.pdf"], "entities": None,
        "error": "The PDF could not be opened.", "created_at": 3000, "finished_at": 0,
        "duplicate_of": None}
    assert q.get(crash)["error"] == "The ingest failed unexpectedly."     # no internals leak
    assert JOB_ID.fullmatch(good["id"])


def test_the_last_50_are_kept_newest_first():
    q = JobQueue(lambda job: {"entities": 1}, max_queued=100)
    q.start()
    try:
        ids = []
        for n in range(60):
            ids.append(q.submit(q.reserve(), [f"{n}.pdf"])["id"])
        _wait(lambda: _done(q, ids[-1]))
    finally:
        q.stop()
    listed = q.recent()
    assert len(listed) == KEEP
    assert [j["id"] for j in listed] == list(reversed(ids))[:KEEP]
    assert q.get(ids[0]) is None


# --- the job API --------------------------------------------------------------------------
def test_job_endpoints(tmp_path):
    con = db.connect(tmp_path / "idx")
    gate = threading.Event()
    app = con_app(api_config(tmp_path), con, job_runner=lambda job: gate.wait(10) and {
        "entities": 3})
    with serve(app) as client:
        assert client.get("/api/jobs").json() == {"jobs": []}
        job = client.put("/api/books/One.pdf", content=pdf_bytes()).json()
        _wait(lambda: client.get("/api/status").json()["ingest"]["running"] == job["id"])
        second = client.put("/api/books/Two.pdf", content=pdf_bytes()).json()
        status = client.get("/api/status").json()["ingest"]
        assert status == {"running": job["id"], "queued": 1}
        assert [j["id"] for j in client.get("/api/jobs").json()["jobs"]] == [second["id"],
                                                                            job["id"]]
        assert client.get(f"/api/jobs/{job['id']}").json()["status"] == "running"
        gate.set()
        _wait(lambda: client.get(f"/api/jobs/{second['id']}").json()["status"] == "done")
        assert client.get(f"/api/jobs/{job['id']}").json()["entities"] == 3
        r = client.get("/api/jobs/0123456789abcdef")
        assert r.status_code == 404 and r.json()["error"] == "not_found"
        for bad in ("XYZ", "0123", "0123456789abcdefg", "../etc"):
            r = client.get(f"/api/jobs/{bad}")
            assert r.status_code in (400, 404) and r.json()["error"] in ("invalid", "not_found")
        assert client.get("/api/jobs/0123456789ABCDEF").json()["error"] == "invalid"
    con.close()


# --- the real job: ingest the upload, then swap the snapshot ---------------------------------
_PROSE = "\n".join([
    "The lantern keepers of the marsh road walk out at night.",
    "They carry a lantern on a long pole and sing to the",
    "travellers on the road. When a cart is stuck in the mud,",
    "the keepers help to pull it out, and they ask for a song",
    "in return. Nobody knows where the keepers sleep by day,",
    "but every inn along the road keeps a bowl of soup for them.",
])


def test_an_uploaded_book_is_ingested_and_becomes_searchable(tmp_path, monkeypatch):
    from src.index import ingest

    lib = library(tmp_path, monkeypatch)
    lib.cfg.ingest.image_page_parser = lib.cfg.ingest.image_page_fallback = "ocr"
    monkeypatch.setattr(ingest, "embedder", lambda _cfg: lib.emb)
    app = make_app(lib)
    holder = app.state.rag.holder
    with serve(app) as client:
        first = holder._current
        before = client.get("/api/status").json()["stats"]
        job = client.put("/api/books/Lantern%20Keepers.pdf",
                         content=pdf_bytes(pages=2, text=_PROSE)).json()
        _wait(lambda: client.get(f"/api/jobs/{job['id']}").json()["status"] in ("done",
                                                                                   "error"))
        done = client.get(f"/api/jobs/{job['id']}").json()
        assert done["status"] == "done", done
        assert isinstance(done["entities"], int) and done["finished_at"] >= done["created_at"]
        after = client.get("/api/status").json()["stats"]
        assert after["files"] == before["files"] + 1         # served from the new snapshot
        assert holder._current is not first and first._closed   # the old one is released
        con = db.connect(lib.cfg.index_dir)
        assert db.file_sha(con, "Lantern Keepers.pdf") is not None
        con.close()


def _finished(client, job_id: str) -> dict:
    _wait(lambda: client.get(f"/api/jobs/{job_id}").json()["status"] in ("done", "error"))
    return client.get(f"/api/jobs/{job_id}").json()


def _real_ingest(tmp_path, monkeypatch):
    from src.index import ingest

    lib = library(tmp_path, monkeypatch)
    lib.cfg.ingest.image_page_parser = lib.cfg.ingest.image_page_fallback = "ocr"
    monkeypatch.setattr(ingest, "embedder", lambda _cfg: lib.emb)
    return lib


MOVED = "It was moved out of the library, so it can be uploaded again."


def test_a_pdf_that_fails_to_ingest_is_moved_aside_and_its_name_freed(tmp_path, monkeypatch):
    lib = _real_ingest(tmp_path, monkeypatch)
    app = make_app(lib)
    with serve(app) as client:
        job = client.put("/api/books/Broken%20Scan.pdf",
                         content=b"%PDF-1.4\nthis is not really a pdf\n").json()
        failed = _finished(client, job["id"])
        assert failed["status"] == "error" and failed["entities"] is None
        # a fixed sentence: PyMuPDF's own message names the file's absolute path
        assert failed["error"] == f"The PDF could not be opened. {MOVED}"
        pdfs = lib.cfg.pdf_dir
        assert not (pdfs / "Broken Scan.pdf").exists()
        assert (pdfs / ".failed" / job["id"] / "Broken Scan.pdf").read_bytes().startswith(
            b"%PDF-1.4\nthis is not")
        assert client.get("/api/status").json()["ready"] is True    # still serving
        # the name is free again: a good PDF under it is ingested
        again = client.put("/api/books/Broken%20Scan.pdf",
                           content=pdf_bytes(pages=2, text=_PROSE))
        assert again.status_code == 202, again.text
        assert _finished(client, again.json()["id"])["status"] == "done"
        con = db.connect(lib.cfg.index_dir)
        assert db.file_sha(con, "Broken Scan.pdf") is not None
        assert db.file_sha(con, f".failed/{job['id']}/Broken Scan.pdf") is None
        con.close()


@pytest.mark.parametrize("where,sentence", [
    ("_segment", "The PDF could not be read."),             # opened, but parsing failed
    ("_store_entities", "Indexing the book failed."),       # storing / embedding failed
    ("embedder", "Indexing the book failed."),              # before the file: the model
])
def test_a_failed_job_says_what_failed_never_the_exception(tmp_path, monkeypatch, where,
                                                           sentence):
    from src.index import ingest

    lib = _real_ingest(tmp_path, monkeypatch)
    secret = str(lib.cfg.index_dir / "lancedb" / "passage.lance")

    def broken(*_a, **_kw):
        raise RuntimeError(f"internal failure at {secret} (exit status 2)")

    monkeypatch.setattr(ingest, where, broken)
    app = make_app(lib)
    with serve(app) as client:
        job = client.put("/api/books/Lantern%20Keepers.pdf",
                         content=pdf_bytes(pages=2, text=_PROSE)).json()
        failed = _finished(client, job["id"])
    assert failed["status"] == "error" and failed["error"] == f"{sentence} {MOVED}"
    for internal in (str(lib.cfg.pdf_dir), str(lib.cfg.index_dir), "lancedb", "exit status"):
        assert internal not in failed["error"]
    assert (lib.cfg.pdf_dir / ".failed" / job["id"] / "Lantern Keepers.pdf").is_file()


def test_an_indexed_book_whose_reload_failed_stays_in_the_library(tmp_path, monkeypatch):
    lib = _real_ingest(tmp_path, monkeypatch)
    app = make_app(lib)
    holder = app.state.rag.holder
    with serve(app) as client:
        monkeypatch.setattr(holder, "rebuild", lambda: (_ for _ in ()).throw(
            RuntimeError("model gone")))
        job = client.put("/api/books/Lantern%20Keepers.pdf",
                         content=pdf_bytes(pages=2, text=_PROSE)).json()
        failed = _finished(client, job["id"])
    assert failed["error"] == "The book was ingested, but reloading the index failed."
    assert (lib.cfg.pdf_dir / "Lantern Keepers.pdf").is_file()      # indexed: never moved
    assert not (lib.cfg.pdf_dir / ".failed").exists()


_OTHER_PROSE = "\n".join([
    "The reed cutters of the low fen work from flat boats.",
    "They bundle the reeds at dusk and float them to the",
    "thatchers, who pay in salt fish and lamp oil.",
])


def _fails(*_a, **_kw):
    raise RuntimeError("the model could not be loaded")


@pytest.mark.parametrize("where", ["embedder", "VectorStore"])       # both before the file
def test_a_failed_upload_under_the_name_of_a_removed_book_is_moved_aside(tmp_path, monkeypatch,
                                                                         where):
    """The index still holds a book whose PDF was removed by hand. Another PDF uploaded under
    its name is not that book: when its ingest fails before reaching the file, it moves aside
    like any failed upload instead of blocking the name for good."""
    from src.index import ingest

    lib = _real_ingest(tmp_path, monkeypatch)
    pdfs, name = lib.cfg.pdf_dir, "Lantern Keepers.pdf"
    old, new = pdf_bytes(pages=2, text=_PROSE), pdf_bytes(pages=3, text=_OTHER_PROSE)

    def indexed_sha() -> str | None:
        con = db.connect(lib.cfg.index_dir)
        try:
            return db.file_sha(con, name)
        finally:
            con.close()

    with serve(make_app(lib)) as client:
        first = client.put("/api/books/Lantern%20Keepers.pdf", content=old).json()
        assert _finished(client, first["id"])["status"] == "done"
        (pdfs / name).unlink()                       # removed by hand, the index not pruned
        assert indexed_sha() == hashlib.sha256(old).hexdigest()

        with monkeypatch.context() as broken:
            broken.setattr(ingest, where, _fails)
            job = client.put("/api/books/Lantern%20Keepers.pdf", content=new).json()
            failed = _finished(client, job["id"])
        assert failed["status"] == "error"
        assert failed["error"] == f"Indexing the book failed. {MOVED}"
        assert not (pdfs / name).exists()
        assert (pdfs / ".failed" / job["id"] / name).read_bytes() == new
        assert indexed_sha() == hashlib.sha256(old).hexdigest()     # the index is as it was

        # the name is free: the upload can be repeated, and now replaces the removed book
        again = client.put("/api/books/Lantern%20Keepers.pdf", content=new)
        assert again.status_code == 202, again.text
        assert _finished(client, again.json()["id"])["status"] == "done"
        assert indexed_sha() == hashlib.sha256(new).hexdigest()
        assert (pdfs / name).read_bytes() == new


def test_a_failed_upload_of_the_very_file_the_index_holds_stays_in_the_library(tmp_path,
                                                                               monkeypatch):
    """The same bytes as the removed book's: the index describes this PDF, so it stays."""
    from src.index import ingest
    from src.ingest.ids import file_slug

    lib = _real_ingest(tmp_path, monkeypatch)
    pdfs, name = lib.cfg.pdf_dir, "Lantern Keepers.pdf"
    data = pdf_bytes(pages=2, text=_PROSE)
    with serve(make_app(lib)) as client:
        first = client.put("/api/books/Lantern%20Keepers.pdf", content=data).json()
        assert _finished(client, first["id"])["status"] == "done"
        (pdfs / name).unlink()

        with monkeypatch.context() as broken:
            broken.setattr(ingest, "embedder", _fails)
            job = client.put("/api/books/Lantern%20Keepers.pdf", content=data).json()
            failed = _finished(client, job["id"])
        assert failed["status"] == "error" and failed["error"] == "Indexing the book failed."
        assert (pdfs / name).read_bytes() == data
        assert not (pdfs / ".failed").exists()
        # the book the index holds has its PDF back: its pages render again
        page = client.get(f"/api/books/{file_slug(name)}/pages/2")
        assert page.status_code == 200 and page.headers["content-type"] == "image/png"

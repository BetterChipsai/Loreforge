"""The serving snapshot is swapped atomically: requests during swaps never fail, a retired
snapshot is closed only after its last request, an older build never replaces a newer one, a
write by another process (a CLI ingest) is picked up without a restart, the endpoints that need
the index answer 503 until it is loaded. (That the vector store reads on while an ingest
compacts it: test_vectors_concurrent.py.)"""
from __future__ import annotations

import threading
import time
from types import SimpleNamespace

import pytest

from src.api.state import NotReady, Snapshot, SnapshotHolder, build_snapshot
from tests._api import LLM, library, make_app, serve


class _Index:
    def __init__(self, name: str):
        self.name, self.closed = name, False
        self.con = SimpleNamespace()

    def close(self) -> None:
        self.closed = True


def _snap(name: str) -> Snapshot:
    return Snapshot(index=_Index(name), resolver=None, books={})


def test_nothing_is_served_before_the_first_snapshot():
    holder = SnapshotHolder(lambda: _snap("a"))
    assert not holder.ready
    with pytest.raises(NotReady):
        with holder.use():
            pass
    with pytest.raises(NotReady):
        holder.require_ready()
    assert holder.rebuild() and holder.ready
    with holder.use() as snap:
        assert snap.index.name == "a"


def test_a_retired_snapshot_closes_after_its_last_request():
    names = iter("abc")
    holder = SnapshotHolder(lambda: _snap(next(names)))
    holder.rebuild()
    with holder.use() as a:
        holder.rebuild()                       # b replaces a while a request still uses a
        assert not a.index.closed
        with holder.use() as b:
            assert b.index.name == "b"
    assert a.index.closed and not b.index.closed
    holder.rebuild()                           # nobody uses b: closed at once
    assert b.index.closed
    with holder.use() as c:
        holder.close()                         # shutdown: the request in flight finishes
        assert not c.index.closed and not holder.ready
    assert c.index.closed
    with pytest.raises(NotReady):
        with holder.use():
            pass


def test_an_older_build_never_replaces_a_newer_one():
    started, release = threading.Event(), threading.Event()
    calls = []

    def factory():
        calls.append(1)
        if len(calls) == 1:                    # the slow startup load
            started.set()
            release.wait(10)
            return _snap("startup")
        return _snap("after-ingest")

    holder = SnapshotHolder(factory)
    t = threading.Thread(target=holder.rebuild)
    t.start()
    assert started.wait(10)
    assert holder.rebuild()                    # an ingest finished first
    release.set()
    t.join(10)
    with holder.use() as snap:
        assert snap.index.name == "after-ingest"


def test_the_startup_load_retries_until_it_works():
    attempts = []

    def factory():
        attempts.append(1)
        if len(attempts) < 3:
            raise RuntimeError("model not fetched yet")
        return _snap("ok")

    holder = SnapshotHolder(factory)
    holder.load_until_ready(retry_s=0.01)
    assert holder.ready and len(attempts) == 3


def test_requests_during_swaps_never_fail(tmp_path, monkeypatch):
    lib = library(tmp_path, monkeypatch)
    app = make_app(lib)
    holder = app.state.rag.holder
    w = lib.ents["Ash Wyrmling"]
    statuses: list[int] = []
    stop = threading.Event()
    with serve(app, raise_server_exceptions=False) as client:
        def hammer(path: str, params=None):
            while not stop.is_set():
                statuses.append(client.get(path, params=params).status_code)

        threads = [threading.Thread(target=hammer, args=a) for a in (
            ("/api/ask", {"q": "ash wyrmling"}), ("/api/ask", {"q": "ash"}),
            (f"/api/entities/{w.id}", None), ("/api/status", None),
            (f"/api/entities/{w.id}/source", None))]
        for t in threads:
            t.start()
        swapped = 0
        for _ in range(15):
            swapped += holder.rebuild()
        stop.set()
        for t in threads:
            t.join(20)
    assert swapped == 15
    assert statuses and set(statuses) == {200}, sorted(set(statuses))


def test_build_snapshot_warms_the_resolver_and_maps_the_books(tmp_path, monkeypatch):
    lib = library(tmp_path, monkeypatch)
    snap = build_snapshot(lib.cfg)
    try:
        assert snap.resolver._names is not None            # no lazy load racing on a request
        assert snap.books == {"example-bestiary-a34e3167": "Example Bestiary.pdf",
                              "tables-road-encounters-78c20092": "Tables/Road Encounters.pdf"}
    finally:
        snap.close()


def test_a_write_by_another_process_is_picked_up_without_a_restart(tmp_path, monkeypatch):
    # what a CLI `rag ingest` does while the service runs: commit through its own connection
    from src.index import db
    from src.ingest.ids import file_slug
    from tests._api import make_pdf

    lib = library(tmp_path, monkeypatch)
    app = make_app(lib, reload_check_s=0.05)
    holder = app.state.rag.holder
    book = "Later Addition.pdf"
    with serve(app) as client:
        first = holder._current
        r = client.get(f"/api/books/{file_slug(book)}/pages/1")
        assert r.status_code == 404 and r.json()["message"] == "No book with this id."
        make_pdf(lib.cfg.pdf_dir / book, 3)
        con = db.connect(lib.cfg.index_dir)
        db.record_file(con, book, "f" * 64, "pymupdf", 0, "now")
        con.commit()
        con.close()
        deadline = time.monotonic() + 10
        while client.get(f"/api/books/{file_slug(book)}/pages/1").status_code != 200:
            assert time.monotonic() < deadline, "the new book never appeared"
            time.sleep(0.02)
        assert holder._current is not first and holder._current.seq > first.seq
        assert first._closed                              # the stale one was retired


def test_an_unchanged_index_is_not_reloaded(tmp_path, monkeypatch):
    lib = library(tmp_path, monkeypatch)
    app = make_app(lib, reload_check_s=0.02)
    holder = app.state.rag.holder
    with serve(app) as client:
        first = holder._current
        for _ in range(10):                               # reads, even many, are no change
            assert client.get("/api/ask", params={"q": "ash wyrmling"}).status_code == 200
        time.sleep(0.3)
        assert holder._current is first and not holder.changed()


def test_change_detection_needs_an_sqlite_connection():
    holder = SnapshotHolder(lambda: _snap("a"))
    assert not holder.changed()                           # nothing loaded yet
    holder.rebuild()
    assert holder._current.data_version is None and not holder.changed()


def test_until_the_index_is_loaded_only_what_needs_it_is_503(tmp_path):
    from src.api.app import create_app
    from tests._api import SID, api_config

    gate = threading.Event()

    def never(_=None):
        gate.wait(10)
        raise RuntimeError("still loading")

    app = create_app(api_config(tmp_path), snapshot_factory=never, job_runner=lambda job: {},
                     llm_probe=lambda: False)
    eid = "example-bestiary-a34e3167-creature-ash-wyrmling-p12"
    with serve(app, wait=False) as client:
        for method, path, body in (
                ("GET", "/api/ask?q=ash", None), ("GET", f"/api/entities/{eid}", None),
                ("GET", f"/api/entities/{eid}/source", None),
                ("GET", f"/api/entities/{eid}/foundry", None),
                ("GET", "/api/books/example-bestiary-a34e3167/pages/1", None),
                ("GET", "/api/foundry/library.zip", None),
                ("POST", "/api/chat", {"session_id": SID, "message": "roll it", "llm": LLM})):
            r = client.request(method, path, json=body)
            assert r.status_code == 503, path
            assert r.json() == {"error": "unavailable",
                                "message": "The index is still loading. Try again shortly."}
        status = client.get("/api/status").json()
        assert status["ready"] is False and status["stats"] is None
        assert client.get("/health").status_code == 200
        assert client.get("/api/jobs").status_code == 200
        assert client.delete(f"/api/chat/sessions/{SID}").status_code == 204
        assert client.post("/api/books/preflight", json={"name": "a.pdf", "size": 9}
                           ).status_code == 204
        gate.set()



def test_a_load_that_fails_late_is_logged_inside_its_own_test(tmp_path, caplog):
    import logging

    from src.api.app import create_app
    from tests._api import api_config

    gate = threading.Event()

    def late():
        gate.wait(10)
        time.sleep(0.05)               # still in the factory when the server shuts down
        raise RuntimeError("no index")

    app = create_app(api_config(tmp_path), snapshot_factory=late, job_runner=lambda job: {},
                     llm_probe=lambda: False)
    with caplog.at_level(logging.ERROR, logger="src.api.state"), serve(app, wait=False):
        gate.set()
    # the record is here already, not in whichever test runs next
    assert [r.getMessage() for r in caplog.records if r.name == "src.api.state"] == [
        "loading the index failed; retrying in 30s"]
    assert not [t for t in threading.enumerate() if t.name == "rag-index-loader"]
